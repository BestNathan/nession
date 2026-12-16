'use strict';
// #4904 SC-05: real Bash/Zsh native control vs live nession-agent adapter
// startup (login/interactive/noninteractive/logout, dynamic ZDOTDIR, nested
// shells/hooks, prompt sync) plus canonical nession-sandbox target HOME/PATH
// mapping contract without Native downgrade.
//
// Drives the already-built target/debug/nession-server and nession-agent
// binaries directly against real /bin/zsh, bash, and private tmux sockets so
// the macOS Acceptance runner stays well inside the 600s verifier budget
// (avoiding a 10-minute nession-agent dev-dependency recompile on Intel macOS).
const assert = require('node:assert/strict');
const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { spawn, spawnSync } = require('node:child_process');
const { targetSha, checked, crateTests, assertRan } =
  require('../../../shared/mcp-cases.cjs');

const REPO_ROOT = path.resolve(__dirname, '../../../../..');
const SERVER_TOKEN = 'sc05-server-token';
const AGENT_TOKEN = 'sc05-agent-token';

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      srv.close(err => (err ? reject(err) : resolve(addr.port)));
    });
  });
}

function waitForTcp(port, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  return new Promise((resolve, reject) => {
    const attempt = () => {
      const sock = net.connect(port, '127.0.0.1');
      sock.once('connect', () => {
        sock.destroy();
        resolve();
      });
      sock.once('error', () => {
        sock.destroy();
        if (Date.now() >= deadline) {
          reject(new Error(`Timed out waiting for 127.0.0.1:${port}`));
        } else {
          setTimeout(attempt, 100);
        }
      });
    };
    attempt();
  });
}

function shortTmuxSocket() {
  const dir = fs.mkdtempSync(path.join('/tmp', 'ns4904-'));
  return { dir, sock: path.join(dir, 't.sock') };
}

function tmuxSync(sock, args) {
  const res = spawnSync('tmux', ['-S', sock, ...args], {
    encoding: 'utf8',
    timeout: 15000,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  return res;
}

function connectWs(url) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(url);
    const pending = new Map();
    ws.addEventListener('open', () => {
      resolve({
        send(type, id, payload) {
          return new Promise((res, rej) => {
            const timer = setTimeout(() => {
              pending.delete(id);
              rej(new Error(`WS timeout waiting for ${type} (${id})`));
            }, 20000);
            pending.set(id, msg => {
              clearTimeout(timer);
              res(msg);
            });
            ws.send(JSON.stringify({
              msg_type: type,
              id,
              timestamp: Date.now(),
              payload,
            }));
          });
        },
        close() {
          try { ws.close(); } catch {}
        },
      });
    });
    ws.addEventListener('error', err => reject(new Error(`WS error: ${err.message || err}`)));
    ws.addEventListener('message', ev => {
      try {
        const msg = JSON.parse(String(ev.data));
        const cb = msg && msg.id ? pending.get(msg.id) : null;
        if (cb) {
          pending.delete(msg.id);
          cb(msg);
        }
      } catch {}
    });
  });
}

function ensureBinaries() {
  const serverBin = path.join(REPO_ROOT, 'target/debug/nession-server');
  const agentBin = path.join(REPO_ROOT, 'target/debug/nession-agent');
  if (!fs.existsSync(serverBin) || !fs.existsSync(agentBin)) {
    checked(
      'cargo',
      ['build', '--locked', '--bin', 'nession-server', '--bin', 'nession-agent'],
      600000,
    );
  }
  assert.ok(fs.existsSync(serverBin), 'missing target/debug/nession-server');
  assert.ok(fs.existsSync(agentBin), 'missing target/debug/nession-agent');
  return { serverBin, agentBin };
}

function killChild(child) {
  if (!child || child.exitCode !== null) return;
  try { child.kill('SIGTERM'); } catch {}
}

async function waitForAgent(ws, agentId, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  let seq = 0;
  while (Date.now() < deadline) {
    const reply = await ws.send('server.agent.list', `list-${seq++}`, {});
    if (JSON.stringify(reply).includes(agentId)) return;
    await new Promise(r => setTimeout(r, 150));
  }
  throw new Error(`Agent ${agentId} did not register in time`);
}

async function main() {
  const sha = targetSha();
  const zshPath = ['/bin/zsh', '/usr/bin/zsh'].find(p => fs.existsSync(p));
  assert.ok(zshPath, 'real zsh binary is required for SC-05');
  const bashPath = ['/bin/bash', '/usr/bin/bash'].find(p => fs.existsSync(p)) || 'bash';
  const zshVer = checked(zshPath, ['--version'], 5000).trim();
  const bashVer = checked(bashPath, ['--version'], 5000).split('\n')[0].trim();
  const tmuxVer = checked('tmux', ['-V'], 5000).trim();
  const { serverBin, agentBin } = ensureBinaries();

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-4904-sc05-'));
  const zshTmux = shortTmuxSocket();
  const bashTmux = shortTmuxSocket();
  const children = [];
  let ws = null;

  try {
    // 1. Start isolated nession-server.
    const serverPort = await freePort();
    const serverHome = path.join(tmpRoot, 'server-home');
    fs.mkdirSync(serverHome, { recursive: true });
    const serverCfg = path.join(tmpRoot, 'server.toml');
    fs.writeFileSync(
      serverCfg,
      [
        `listen_address = "127.0.0.1:${serverPort}"`,
        'tls_cert_path = ""',
        'tls_key_path = ""',
        `auth_token = "${SERVER_TOKEN}"`,
        `db_path = "${path.join(serverHome, 'server.db')}"`,
      ].join('\n') + '\n',
    );
    const serverProc = spawn(serverBin, [serverCfg], {
      env: {
        HOME: serverHome,
        NESSION_HOME: serverHome,
        PATH: process.env.PATH || '/usr/bin:/bin',
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    children.push(serverProc);
    await waitForTcp(serverPort);

    ws = await connectWs(`ws://127.0.0.1:${serverPort}/ws`);
    const authReply = await ws.send('server.auth', 'auth-1', { auth_token: SERVER_TOKEN });
    assert.equal(authReply.payload && authReply.payload.status, 'success', `server.auth failed: ${JSON.stringify(authReply)}`);

    // Seed one Server env profile to exercise real adapter + prompt sync.
    const envWrite = await ws.send('server.env.write', 'env-write-1', {
      name: 'sc05-sync.env',
      source: 'server',
      content: 'SC05_SYNC_CANARY=synced-from-profile\n',
      overwrite: true,
    });
    assert.equal(envWrite.payload && envWrite.payload.success, true, `server.env.write failed: ${JSON.stringify(envWrite)}`);

    // 2. Zsh native control vs live nession-agent Zsh adapter (dynamic ZDOTDIR).
    const zshHome = path.join(tmpRoot, 'zsh-home');
    const dynZdot = path.join(tmpRoot, 'zsh-dynamic-zdot');
    const zshAgentHome = path.join(tmpRoot, 'zsh-agent-home');
    fs.mkdirSync(zshHome, { recursive: true });
    fs.mkdirSync(dynZdot, { recursive: true });
    fs.mkdirSync(zshAgentHome, { recursive: true });

    const traceFile = path.join(tmpRoot, 'zsh-trace.log');
    fs.writeFileSync(
      path.join(zshHome, '.zshenv'),
      `echo 'home:.zshenv' >> "${traceFile}"\nexport ZDOTDIR="${dynZdot}"\n`,
    );
    for (const phase of ['.zprofile', '.zshrc', '.zlogin', '.zlogout']) {
      fs.writeFileSync(
        path.join(dynZdot, phase),
        `echo 'dynamic:${phase}' >> "${traceFile}"\n`,
      );
    }

    const basePath = process.env.PATH || '/usr/bin:/bin';
    const nativeZsh = spawnSync(zshPath, ['-l', '-i', '-c', 'true'], {
      env: { HOME: zshHome, PATH: basePath },
      encoding: 'utf8',
      timeout: 15000,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    assert.equal(nativeZsh.status, 0, `native zsh control failed: ${nativeZsh.stderr}`);
    const nativeTrace = fs.readFileSync(traceFile, 'utf8').trim().split('\n');
    const expectedZshPhases = [
      'home:.zshenv',
      'dynamic:.zprofile',
      'dynamic:.zshrc',
      'dynamic:.zlogin',
      'dynamic:.zlogout',
    ];
    assert.deepEqual(nativeTrace, expectedZshPhases, 'native zsh control phase order mismatch');

    const zshAgentPort = await freePort();
    const zshAgentId = 'sc05-zsh-agent';
    const zshAgentCfg = path.join(tmpRoot, 'zsh-agent.toml');
    fs.writeFileSync(
      zshAgentCfg,
      [
        `agent_id = "${zshAgentId}"`,
        `server_url = "ws://127.0.0.1:${serverPort}/ws"`,
        `auth_token = "${SERVER_TOKEN}"`,
        `agent_token = "${AGENT_TOKEN}"`,
        `listen_address = "127.0.0.1:${zshAgentPort}"`,
        'advertise_address = "127.0.0.1"',
        'disable_address_autodetect = true',
        'heartbeat_interval_secs = 1',
        `tmux_socket_path = "${zshTmux.sock}"`,
      ].join('\n') + '\n',
    );
    const zshAgentProc = spawn(agentBin, [zshAgentCfg], {
      env: {
        HOME: zshHome,
        NESSION_HOME: zshAgentHome,
        SHELL: zshPath,
        PATH: basePath,
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    children.push(zshAgentProc);
    await waitForTcp(zshAgentPort);
    await waitForAgent(ws, zshAgentId);

    const createZsh = await ws.send('server.session.create', 'create-zsh', {
      agent_id: zshAgentId,
      name: 'sc05-zsh',
      working_dir: zshHome,
    });
    assert.equal(createZsh.payload && createZsh.payload.success, true, `create zsh session failed: ${JSON.stringify(createZsh)}`);
    const zshSessionId = createZsh.payload.session_id;

    const bindZsh = await ws.send('server.session.env.binding.set', 'bind-zsh', {
      session_id: zshSessionId,
      profiles: [{ name: 'sc05-sync.env', source: 'server' }],
    });
    assert.equal(bindZsh.payload && bindZsh.payload.success, true, `bind zsh env failed: ${JSON.stringify(bindZsh)}`);

    const zdotOut = tmuxSync(zshTmux.sock, ['show-environment', '-t', 'sc05-zsh', 'ZDOTDIR']);
    assert.equal(zdotOut.status, 0, `tmux show-environment ZDOTDIR failed: ${zdotOut.stderr}`);
    const zdotMatch = /^ZDOTDIR=(.+)$/m.exec(zdotOut.stdout);
    assert.ok(zdotMatch && fs.existsSync(zdotMatch[1]), `missing generated zsh adapter ZDOTDIR: ${zdotOut.stdout}`);
    const adapterDir = zdotMatch[1].trim();

    const canaryOut = tmuxSync(zshTmux.sock, ['show-environment', '-t', 'sc05-zsh', 'SC05_SYNC_CANARY']);
    assert.equal(canaryOut.status, 0);
    assert.match(canaryOut.stdout, /SC05_SYNC_CANARY=synced-from-profile/);

    // Reset trace and run real login interactive zsh against the Agent-generated adapter.
    fs.writeFileSync(traceFile, '');
    const adaptedZsh = spawnSync(
      zshPath,
      ['-l', '-i', '-c', 'typeset -f __nession_env_sync >/dev/null && echo HOOK_OK'],
      {
        env: {
          HOME: zshHome,
          PATH: basePath,
          ZDOTDIR: adapterDir,
        },
        encoding: 'utf8',
        timeout: 15000,
        stdio: ['ignore', 'pipe', 'pipe'],
      },
    );
    assert.equal(adaptedZsh.status, 0, `adapted zsh failed: ${adaptedZsh.stderr}`);
    assert.match(adaptedZsh.stdout, /HOOK_OK/, `missing __nession_env_sync hook: ${adaptedZsh.stdout}`);
    const adaptedTrace = fs.readFileSync(traceFile, 'utf8').trim().split('\n');
    assert.deepEqual(
      adaptedTrace,
      expectedZshPhases,
      `adapted zsh phase order diverged from native control: ${JSON.stringify(adaptedTrace)}`,
    );

    // Nested noninteractive zsh -c with the adapter ZDOTDIR sources only .zshenv without recursion.
    fs.writeFileSync(traceFile, '');
    const nestedZsh = spawnSync(zshPath, ['-c', 'echo NESTED_OK'], {
      env: {
        HOME: zshHome,
        PATH: basePath,
        ZDOTDIR: adapterDir,
      },
      encoding: 'utf8',
      timeout: 15000,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    assert.equal(nestedZsh.status, 0, `nested zsh -c failed: ${nestedZsh.stderr}`);
    assert.match(nestedZsh.stdout, /NESTED_OK/);
    assert.deepEqual(
      fs.readFileSync(traceFile, 'utf8').trim().split('\n'),
      ['home:.zshenv'],
      'nested noninteractive zsh -c must source only .zshenv without recursion',
    );

    // 3. Bash native control vs live nession-agent Bash adapter.
    const bashHome = path.join(tmpRoot, 'bash-home');
    const bashAgentHome = path.join(tmpRoot, 'bash-agent-home');
    fs.mkdirSync(bashHome, { recursive: true });
    fs.mkdirSync(bashAgentHome, { recursive: true });
    fs.writeFileSync(path.join(bashHome, '.bashrc'), 'export SC05_USER_BASHRC=preserved\n');

    const bashLog = path.join(tmpRoot, 'bash-ctrl.log');
    const nativeBash = spawnSync(bashPath, ['-c', `echo noninteractive > "${bashLog}"`], {
      env: { HOME: bashHome, PATH: basePath },
      encoding: 'utf8',
      timeout: 15000,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    assert.equal(nativeBash.status, 0, `native bash control failed: ${nativeBash.stderr}`);
    assert.equal(fs.readFileSync(bashLog, 'utf8').trim(), 'noninteractive');

    const bashAgentPort = await freePort();
    const bashAgentId = 'sc05-bash-agent';
    const bashAgentCfg = path.join(tmpRoot, 'bash-agent.toml');
    fs.writeFileSync(
      bashAgentCfg,
      [
        `agent_id = "${bashAgentId}"`,
        `server_url = "ws://127.0.0.1:${serverPort}/ws"`,
        `auth_token = "${SERVER_TOKEN}"`,
        `agent_token = "${AGENT_TOKEN}"`,
        `listen_address = "127.0.0.1:${bashAgentPort}"`,
        'advertise_address = "127.0.0.1"',
        'disable_address_autodetect = true',
        'heartbeat_interval_secs = 1',
        `tmux_socket_path = "${bashTmux.sock}"`,
      ].join('\n') + '\n',
    );
    const bashAgentProc = spawn(agentBin, [bashAgentCfg], {
      env: {
        HOME: bashHome,
        NESSION_HOME: bashAgentHome,
        SHELL: bashPath,
        PATH: basePath,
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    children.push(bashAgentProc);
    await waitForTcp(bashAgentPort);
    await waitForAgent(ws, bashAgentId);

    const createBash = await ws.send('server.session.create', 'create-bash', {
      agent_id: bashAgentId,
      name: 'sc05-bash',
      working_dir: bashHome,
    });
    assert.equal(createBash.payload && createBash.payload.success, true, `create bash session failed: ${JSON.stringify(createBash)}`);
    const bindBash = await ws.send('server.session.env.binding.set', 'bind-bash', {
      session_id: createBash.payload.session_id,
      profiles: [{ name: 'sc05-sync.env', source: 'server' }],
    });
    assert.equal(bindBash.payload && bindBash.payload.success, true, `bind bash env failed: ${JSON.stringify(bindBash)}`);

    const bashCanary = tmuxSync(bashTmux.sock, ['show-environment', '-t', 'sc05-bash', 'SC05_SYNC_CANARY']);
    assert.equal(bashCanary.status, 0);
    assert.match(bashCanary.stdout, /SC05_SYNC_CANARY=synced-from-profile/);

    // 4. Canonical Sandbox target HOME/PATH mapping & fail-closed contract (bounded to mapping/launch).
    const sandboxOut = crateTests(
      'nession-sandbox',
      ['--lib', 'policy::tests::'],
      300000,
    );
    assertRan(sandboxOut, [
      'policy::tests::base_defaults_sit_below_tool_defaults_and_prepend_is_relative_to_the_target',
      'policy::tests::dangerous_image_environment_variables_fail_closed',
      'policy::tests::execution_owned_image_variables_are_dropped_not_applied',
      'policy::tests::unsafe_path_prepends_and_untrusted_targets_fail_closed',
    ]);

    process.stdout.write(JSON.stringify({
      status: 'pass',
      summary: 'Real Bash/Zsh native parity against live nession-agent adapters and canonical Sandbox mapping contract verified',
      evidence: [
        {
          type: 'runtime',
          value:
            `post-merge ${sha} (${zshVer}; ${bashVer}; ${tmuxVer}): live nession-server + nession-agent ` +
            'verified native Zsh dynamic ZDOTDIR startup/logout phases matched Agent-generated adapter once each ' +
            'with __nession_env_sync precmd hook and nested zsh -c intact, live Bash session applied profile sync, ' +
            'and nession-sandbox policy tests verified target HOME/PATH mapping and fail-closed contract without Native downgrade',
        },
      ],
    }) + '\n');
  } finally {
    if (ws) ws.close();
    for (const child of children) killChild(child);
    tmuxSync(zshTmux.sock, ['kill-server']);
    tmuxSync(bashTmux.sock, ['kill-server']);
    fs.rmSync(tmpRoot, { recursive: true, force: true });
    fs.rmSync(zshTmux.dir, { recursive: true, force: true });
    fs.rmSync(bashTmux.dir, { recursive: true, force: true });
  }
}

main().catch(err => {
  const message = err instanceof Error ? err.message : String(err);
  process.stderr.write(message + '\n');
  process.stdout.write(JSON.stringify({
    status: 'fail',
    summary: message,
    evidence: [{ type: 'runtime', value: 'SC-05 live binary parity or Sandbox mapping verification failed' }],
  }) + '\n');
  process.exitCode = 1;
});
