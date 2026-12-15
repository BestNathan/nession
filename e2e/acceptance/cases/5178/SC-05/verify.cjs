'use strict';

const { execFile, spawnSync } = require('node:child_process');
const { promisify } = require('node:util');
const {
  assert, fs, path, root, targetSha, mkdirPrivate, freePort, waitFor,
  readIdentity, sha256File, downloadOfficialRelease, realBinaryPath,
  makeRealReleaseTarball, startInstallerFixture, runBinary, BINARIES,
} = require('../../../shared/release-hardening-cases.cjs');
const {
  createRunRoot, removeRunRoot, sanitizedEnv,
} = require('../../../../runner/runtime/test-runtime.js');
const { waitForTcp } = require('../../../../runner/runtime/full-stack.js');

const exec = promisify(execFile);
const unit = 'nession-agent.service';
const label = 'com.nession.agent';
const binaries = dir => BINARIES.map(name => sha256File(path.join(dir, name)));

function receiptOf(output) {
  const lines = output.split('\n').filter(line => line.startsWith('nession-install-result-v1 '));
  assert.equal(lines.length, 1, 'expected one authoritative installer receipt');
  return lines[0];
}

function registrationExists(file) {
  try { fs.lstatSync(file); return true; } catch (error) {
    if (error.code === 'ENOENT') return false;
    throw error;
  }
}

function ownsRegistration(file, markers) {
  if (!registrationExists(file) || !fs.lstatSync(file).isFile()) return false;
  const text = fs.readFileSync(file, 'utf8');
  return markers.every(value => {
    const canonical = fs.realpathSync(path.dirname(value)) + path.sep + path.basename(value);
    return text.includes(value) || text.includes(canonical);
  });
}

function supervisor(env, home) {
  const run = (binary, args) => {
    const res = spawnSync(binary, args, { env, encoding: 'utf8', timeout: 30_000 });
    if (res.error) throw res.error;
    return res;
  };
  const call = (binary, args) => {
    const res = run(binary, args);
    assert.equal(res.status, 0, res.stderr || res.stdout);
    return res.stdout;
  };
  if (process.platform === 'linux') {
    const ctl = (...args) => call('systemctl', ['--user', ...args]);
    const prop = name => ctl('show', '-P', name, unit).trim();
    return {
      kind: 'systemd',
      registration: path.join(env.XDG_CONFIG_HOME || path.join(home, '.config'), 'systemd/user', unit),
      read() {
        const load = prop('LoadState');
        assert.ok(['loaded', 'not-found'].includes(load), 'unproven systemd registration state');
        return {
          installed: load === 'loaded',
          pid: Number(prop('MainPID')),
          invocation: prop('InvocationID'),
          registration: prop('FragmentPath'),
        };
      },
      enablement: () => prop('UnitFileState'),
      cleanup(regFile) {
        run('systemctl', ['--user', 'stop', unit]);
        run('systemctl', ['--user', 'disable', unit]);
        if (registrationExists(regFile)) fs.unlinkSync(regFile);
        run('systemctl', ['--user', 'daemon-reload']);
      },
    };
  }
  const uid = process.getuid();
  const guiDomain = 'gui/' + uid;
  const userDomain = 'user/' + uid;
  let selected;
  const readDomain = domain => {
    if (run('launchctl', ['print', domain]).status !== 0) return { inspectable: false, job: null };
    const res = run('launchctl', ['print', domain + '/' + label]);
    if (res.status === 0) {
      return {
        inspectable: true,
        job: {
          domain,
          pid: Number(/^\s*pid = (\d+)$/m.exec(res.stdout)?.[1] || 0),
          registration: /^\s*path = (.+)$/m.exec(res.stdout)?.[1],
        },
      };
    }
    assert.match(res.stderr + res.stdout, /Could not find service ["']?com\.nession\.agent\b/);
    return { inspectable: true, job: null };
  };
  return {
    kind: 'launchd',
    registration: path.join(home, 'Library/LaunchAgents', label + '.plist'),
    read() {
      const gui = readDomain(guiDomain);
      const user = readDomain(userDomain);
      assert.ok(gui.inspectable || user.inspectable, 'no inspectable launchd domain');
      const found = gui.job || user.job;
      if (found) selected = found.domain;
      return {
        installed: Boolean(found),
        pid: found ? found.pid : 0,
        registration: found ? found.registration : undefined,
        domains: { [guiDomain]: gui.job, [userDomain]: user.job },
      };
    },
    enablement: () => call('launchctl', ['print-disabled', selected || guiDomain]).split('\n')
      .find(line => line.includes('"' + label + '"'))?.trim() || 'default',
    cleanup(regFile) {
      for (const domain of [selected, guiDomain, userDomain].filter(Boolean)) {
        run('launchctl', ['bootout', domain + '/' + label]);
      }
      if (registrationExists(regFile)) fs.unlinkSync(regFile);
    },
  };
}

async function bootstrap(env, dir, version, mirror) {
  const args = [path.join(root, 'scripts/install.sh'), '--dir', dir, '--version', version];
  const options = {
    env: { ...env, NESSION_RELEASE_BASE_URL: mirror.releaseBase },
    timeout: 180_000,
    maxBuffer: 1024 * 1024,
  };
  const transfers = mirror.counts.asset;
  try {
    const { stdout, stderr } = await exec('/bin/sh', args, options);
    return { status: 0, output: stdout + '\n' + stderr };
  } catch (error) {
    if (!Number.isInteger(error.code) || error.killed) throw error;
    return { status: error.code, output: error.stdout + '\n' + error.stderr };
  } finally {
    assert.equal(mirror.counts.asset - transfers, 1, 'expected exactly one release asset transfer');
  }
}

async function verify() {
  const evidence = [];
  if (process.env.NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER !== '1' ||
      process.env.GITHUB_ACTIONS !== 'true' || !process.env.RUNNER_TEMP ||
      !path.isAbsolute(process.env.NESSION_ACCEPTANCE_MANAGER_HOME || '') ||
      !['darwin', 'linux'].includes(process.platform)) {
    return { status: 'pending', summary: 'Requires the trusted disposable native service-manager lane', evidence };
  }
  const sha = targetSha();
  const fixture = createRunRoot('n5178-sc05');
  let mirror;
  let manager;
  let registrationOwned = false;
  let tmux;
  try {
    for (const name of BINARIES) assert.ok(fs.existsSync(realBinaryPath(name)), 'missing prebuilt runtime ' + name);
    const dir = path.join(fixture.root, 'bin');
    const stateRoot = mkdirPrivate(path.join(fixture.root, 'state'));
    const env = sanitizedEnv(fixture.root, fixture.tmuxSocket, {
      HOME: process.env.NESSION_ACCEPTANCE_MANAGER_HOME,
      NESSION_INSTALL_DIR: dir,
      NESSION_NO_UPDATE_CHECK: '1',
    });
    for (const key of ['XDG_RUNTIME_DIR', 'DBUS_SESSION_BUS_ADDRESS']) {
      if (process.env[key]) env[key] = process.env[key];
    }
    manager = supervisor(env, env.HOME);
    let clean = false;
    try { clean = !registrationExists(manager.registration) && !manager.read().installed; } catch {
      return { status: 'pending', summary: 'The manager service slot could not be inspected', evidence };
    }
    if (!clean) {
      return { status: 'pending', summary: 'The manager service slot already has an owner', evidence };
    }

    const cli = realBinaryPath('nession');
    const version = runBinary(cli, ['--version'], env).stdout.trim().split(' ').at(-1);
    const candidate = {
      ...makeRealReleaseTarball(fixture.root, version),
      digests: BINARIES.map(name => sha256File(realBinaryPath(name))),
    };
    mirror = await startInstallerFixture(candidate);

    downloadOfficialRelease('1.4.2', dir, { env, timeout: 120_000 });
    const oldCli = path.join(dir, 'nession');
    assert.equal(runBinary(oldCli, ['--version'], env).stdout.trim(), 'nession 1.4.2');

    const port = await freePort();
    const config = path.join(stateRoot, 'agent-config.toml');
    const stateFile = path.join(stateRoot, 'agent.pid');
    fs.writeFileSync(config, [
      'agent_id = "acceptance-5178-sc05-agent"',
      'server_url = "ws://127.0.0.1:1"',
      'auth_token = "acceptance-5178-sc05-fixture-only"',
      `listen_address = "127.0.0.1:${port}"`,
      `tmux_socket_path = ${JSON.stringify(fixture.tmuxSocket)}`,
      'disable_address_autodetect = true',
    ].join('\n') + '\n', { mode: 0o600 });

    tmux = (...args) => {
      const proc = spawnSync('tmux', ['-S', fixture.tmuxSocket, ...args], { env, encoding: 'utf8', timeout: 5_000 });
      if (proc.error) throw proc.error;
      assert.equal(proc.status, 0, proc.stderr);
      return proc.stdout.trim();
    };
    tmux('new-session', '-d', '-s', 'sc05-fixture', "printf 'sc05-sentinel\\n'; exec sleep 300");
    const panePid = tmux('display-message', '-p', '-t', 'sc05-fixture', '#{pane_pid}');

    try {
      const installSvc = runBinary(oldCli, ['agent', 'install-service', '--config', config, '--pid-file', stateFile], env);
      assert.equal(installSvc.status, 0, installSvc.stderr || installSvc.stdout);
    } finally {
      registrationOwned = ownsRegistration(manager.registration, [oldCli, config, stateFile]);
    }
    assert.ok(registrationOwned, 'disposable registration did not pin fixture paths');
    await waitForTcp(port, 15_000);
    await waitFor(() => manager.read().pid > 0 && fs.existsSync(stateFile), 15_000, 'managed Agent PID record');

    const before = manager.read();
    assert.equal(fs.realpathSync(before.registration), fs.realpathSync(manager.registration));
    assert.equal(readIdentity(stateFile).pid, before.pid);
    const readStart = pid => {
      const proc = spawnSync('ps', ['-p', String(pid), '-o', 'lstart='], { env, encoding: 'utf8', timeout: 5_000 });
      assert.equal(proc.status, 0, proc.stderr);
      return proc.stdout.trim();
    };
    const startBefore = readStart(before.pid);
    const regSha = sha256File(manager.registration);
    const enablementBefore = manager.enablement();
    const binBefore = binaries(dir);

    const refused = await bootstrap(env, dir, candidate.version, mirror);
    assert.notEqual(refused.status, 0, 'unsupported managed upgrade must fail closed');
    assert.match(receiptOf(refused.output), /outcome=unchanged result=failed/);
    if (process.platform === 'darwin') {
      assert.match(refused.output, /no verified maintenance contract/);
    }
    const after = manager.read();
    assert.equal(after.pid, before.pid, 'refusal changed managed PID');
    assert.equal(readStart(after.pid), startBefore, 'refusal restarted managed process');
    assert.equal(sha256File(manager.registration), regSha, 'refusal modified service registration');
    assert.equal(manager.enablement(), enablementBefore, 'refusal changed service enablement');
    assert.deepEqual(binaries(dir), binBefore, 'refusal mutated Current binaries');
    assert.equal(tmux('display-message', '-p', '-t', 'sc05-fixture', '#{pane_pid}'), panePid, 'tmux pane changed');
    await waitForTcp(port, 10_000);

    evidence.push({
      type: 'runtime',
      value: `${process.platform}/${process.arch} checkout ${sha} (${manager.kind}): exact-candidate CLI sha256 ${candidate.digests[0]} failed closed on managed Agent pid=${before.pid} with registration sha256=${regSha.slice(0, 12)}, enablement=${enablementBefore}, listener, binaries, and tmux pane=${panePid} intact`,
    });
    return {
      status: 'pending',
      summary: `${manager.kind} fail-closed refusal verified in authorized disposable lane; full cross-version managed upgrade/rollback proof remains pending`,
      evidence,
    };
  } finally {
    try {
      if (tmux) {
        spawnSync('tmux', ['-S', fixture.tmuxSocket, 'kill-server'], { encoding: 'utf8', timeout: 5_000 });
      }
      if (registrationOwned && manager) manager.cleanup(manager.registration);
      await mirror?.close();
    } finally {
      removeRunRoot(fixture.root);
    }
  }
}

verify().then(value => process.stdout.write(JSON.stringify(value) + '\n')).catch(error => {
  process.stdout.write(JSON.stringify({
    status: 'fail', summary: String(error.stack || error).slice(-3500),
    evidence: [{ type: 'runtime', value: 'Disposable native service-manager installer verification did not complete' }],
  }) + '\n');
  process.exitCode = 1;
});
