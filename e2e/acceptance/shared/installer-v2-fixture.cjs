'use strict';

// Shared v2 -> newer-v2 real-binary fixture helpers for #5178 SC-02 and SC-04.
// Uses isolated run roots and private tmux sockets; never mutates the repo root
// or host service managers.
const { execFile, execFileSync, spawnSync } = require('node:child_process');
const http = require('node:http');
const { promisify } = require('node:util');
const {
  assert, fs, path, root, mkdirPrivate, freePort, waitFor, readIdentity,
  sha256File, realBinaryPath, startInstallerFixture, runBinary, BINARIES,
  platformString,
} = require('./release-hardening-cases.cjs');
const { waitForTcp } = require('../../runner/runtime/full-stack.js');

const exec = promisify(execFile);

function bumpPatch(version) {
  const clean = String(version).replace(/^v/, '');
  const parts = clean.split('.').map(Number);
  assert.ok(parts.length === 3 && parts.every(Number.isInteger), 'invalid SemVer: ' + version);
  return `${parts[0]}.${parts[1]}.${parts[2] + 1}`;
}

function binaries(dir) {
  return BINARIES.map(name => sha256File(path.join(dir, name)));
}

function receiptOf(output) {
  const lines = output.split('\n').filter(line => line.startsWith('nession-install-result-v1 '));
  assert.equal(lines.length, 1, 'expected exactly one authoritative installer receipt:\n' + output.slice(-1500));
  return lines[0];
}

function installCurrentFromReal(destDir) {
  mkdirPrivate(destDir);
  for (const name of BINARIES) {
    const dst = path.join(destDir, name);
    fs.copyFileSync(realBinaryPath(name), dst);
    fs.chmodSync(dst, 0o755);
  }
  return binaries(destDir);
}

/**
 * Build a strictly-newer candidate release from the exact same source tree
 * inside `workRoot`, without modifying the repository checkout.
 */
function buildNextReleaseTarball(workRoot, currentVersion) {
  const nextVersion = bumpPatch(currentVersion);
  const srcDir = mkdirPrivate(path.join(workRoot, 'candidate-src'));
  const targetDir = mkdirPrivate(path.join(workRoot, 'candidate-target'));
  for (const entry of fs.readdirSync(root)) {
    if (entry === 'Cargo.toml' || entry === 'Cargo.lock' || entry === 'target' || entry === '.git') continue;
    fs.symlinkSync(path.join(root, entry), path.join(srcDir, entry));
  }
  const cargoToml = fs.readFileSync(path.join(root, 'Cargo.toml'), 'utf8');
  const needle = `version = "${currentVersion}"`;
  assert.ok(cargoToml.includes(needle), `workspace Cargo.toml missing ${needle}`);
  fs.writeFileSync(path.join(srcDir, 'Cargo.toml'), cargoToml.replace(needle, `version = "${nextVersion}"`));
  fs.copyFileSync(path.join(root, 'Cargo.lock'), path.join(srcDir, 'Cargo.lock'));

  const buildEnv = {
    ...process.env,
    CARGO_TARGET_DIR: targetDir,
    CARGO_INCREMENTAL: '0',
    CARGO_PROFILE_DEV_DEBUG: '0',
  };
  const build = spawnSync(
    'cargo',
    ['build', '--manifest-path', path.join(srcDir, 'Cargo.toml'),
      '-p', 'nession-cli', '-p', 'nession-agent', '-p', 'nession-server'],
    { env: buildEnv, encoding: 'utf8', timeout: 600_000 },
  );
  if (build.error) throw build.error;
  assert.equal(build.status, 0, 'candidate build failed:\n' + (build.stderr || build.stdout).slice(-3000));

  const binDir = path.join(targetDir, 'debug');
  const stageDir = mkdirPrivate(path.join(workRoot, 'candidate-bins-' + nextVersion));
  for (const name of BINARIES) {
    const src = path.join(binDir, name);
    assert.ok(fs.existsSync(src), 'missing built candidate binary: ' + name);
    const dst = path.join(stageDir, name);
    fs.copyFileSync(src, dst);
    fs.chmodSync(dst, 0o755);
  }
  const probe = runBinary(path.join(stageDir, 'nession'), ['--version'], process.env);
  assert.equal(probe.status, 0);
  assert.equal(probe.stdout.trim(), 'nession ' + nextVersion);

  const assetName = `nession-${nextVersion}-${platformString()}.tar.gz`;
  const tarball = path.join(workRoot, assetName);
  execFileSync('tar', ['-czf', tarball, '-C', stageDir, ...BINARIES], { stdio: 'ignore' });
  return {
    version: nextVersion,
    assetName,
    tarball,
    checksum: sha256File(tarball),
    binDir: stageDir,
    digests: binaries(stageDir),
  };
}

function writeFixtureHome(home, tmuxSocket, { serverPort, agentPort }) {
  const agentDir = mkdirPrivate(path.join(home, 'agent'));
  const serverDir = mkdirPrivate(path.join(home, 'server'));
  const identity = path.join(agentDir, 'identity');
  const credential = path.join(home, 'agent-config.token');
  const agentConfig = path.join(home, 'agent-config.toml');
  const serverConfig = path.join(home, 'server-config.toml');
  const dbPath = path.join(serverDir, 'server.db');

  fs.writeFileSync(identity, 'acceptance-5178-v2-agent\n', { mode: 0o600 });
  fs.writeFileSync(credential, 'acceptance-5178-v2-token\n', { mode: 0o600 });
  fs.writeFileSync(agentConfig, [
    'agent_id = "acceptance-5178-v2-agent"',
    'server_url = "ws://127.0.0.1:1"',
    'agent_token = "acceptance-5178-v2-token"',
    `listen_address = "127.0.0.1:${agentPort}"`,
    `tmux_socket_path = ${JSON.stringify(tmuxSocket)}`,
    'disable_address_autodetect = true',
  ].join('\n') + '\n', { mode: 0o600 });
  fs.writeFileSync(serverConfig, [
    `listen_address = "127.0.0.1:${serverPort}"`,
    'tls_cert_path = ""',
    'tls_key_path = ""',
    'auth_token = "acceptance-5178-server-token"',
    `db_path = ${JSON.stringify(dbPath)}`,
    `image_blob_dir = ${JSON.stringify(path.join(serverDir, 'images/blobs'))}`,
    `image_build_dir = ${JSON.stringify(path.join(serverDir, 'images/build'))}`,
  ].join('\n') + '\n', { mode: 0o600 });

  const retained = [agentConfig, serverConfig, identity, credential];
  return {
    agentConfig,
    serverConfig,
    identity,
    credential,
    dbPath,
    retained,
    retainedDigests: retained.map(sha256File),
  };
}

async function startDirectRole(cli, role, config, runtimeDir, port, env) {
  const res = runBinary(cli, [role, 'start', '--config', config], env, 60_000);
  assert.equal(res.status, 0, `${role} start failed:\n${res.stdout}\n${res.stderr}`);
  const pidFile = path.join(runtimeDir, `${role}.pid`);
  await waitForTcp(port, 15_000);
  await waitFor(() => fs.existsSync(pidFile) && readIdentity(pidFile).serving === true,
    15_000, `${role} serving PID record`);
  return { pidFile, identity: readIdentity(pidFile) };
}

function stopDirectRole(cli, role, runtimeDir, env) {
  runBinary(cli, [role, 'stop'], env, 30_000);
  const pidFile = path.join(runtimeDir, `${role}.pid`);
  if (fs.existsSync(pidFile)) {
    try {
      const { pid } = readIdentity(pidFile);
      if (Number.isInteger(pid) && pid > 1) process.kill(pid, 'SIGTERM');
    } catch { /* already exited */ }
  }
}

async function runShellInstall(env, dir, version, mirror, extraArgs = [], expectTransfers = 1) {
  const args = [path.join(root, 'scripts/install.sh'), '--dir', dir, '--version', version, ...extraArgs];
  const options = {
    env: { ...env, NESSION_RELEASE_BASE_URL: mirror.releaseBase },
    timeout: 180_000,
    maxBuffer: 2 * 1024 * 1024,
  };
  const before = mirror.counts.asset;
  try {
    const { stdout, stderr } = await exec('/bin/sh', args, options);
    return { status: 0, output: stdout + '\n' + stderr };
  } catch (error) {
    if (!Number.isInteger(error.code) || error.killed) {
      return { status: null, signal: error.signal, output: (error.stdout || '') + '\n' + (error.stderr || '') };
    }
    return { status: error.code, output: error.stdout + '\n' + error.stderr };
  } finally {
    if (expectTransfers !== null) {
      assert.equal(mirror.counts.asset - before, expectTransfers, 'unexpected shell asset transfer count');
    }
  }
}

async function runCliInstall(cli, env, dir, version, mirror, extraArgs = [], expectTransfers = 1) {
  const args = ['install', version, '--dir', dir, ...extraArgs];
  const options = {
    env: { ...env, NESSION_UPDATE_API_URL: mirror.apiBase },
    timeout: 180_000,
    maxBuffer: 2 * 1024 * 1024,
  };
  const before = mirror.counts.asset;
  try {
    const { stdout, stderr } = await exec(cli, args, options);
    return { status: 0, output: stdout + '\n' + stderr };
  } catch (error) {
    if (!Number.isInteger(error.code) || error.killed) {
      return { status: null, signal: error.signal, output: (error.stdout || '') + '\n' + (error.stderr || '') };
    }
    return { status: error.code, output: error.stdout + '\n' + error.stderr };
  } finally {
    if (expectTransfers !== null) {
      assert.equal(mirror.counts.asset - before, expectTransfers, 'unexpected CLI asset transfer count');
    }
  }
}

/**
 * Loopback mirror that delays serving the release tarball so a Case can assert
 * running services remain live during download.
 */
async function startDelayedInstallerFixture(release, delayMs) {
  const inner = await startInstallerFixture(release);
  let assetStartedResolve;
  const assetStarted = new Promise(resolve => { assetStartedResolve = resolve; });
  const proxy = http.createServer((req, res) => {
    const isAsset = req.url.endsWith('.tar.gz');
    if (isAsset && assetStartedResolve) {
      assetStartedResolve();
      assetStartedResolve = null;
    }
    const forward = () => {
      const targetUrl = new URL(req.url, inner.releaseBase);
      const upstream = http.get(targetUrl, upRes => {
        res.writeHead(upRes.statusCode, upRes.headers);
        upRes.pipe(res);
      });
      upstream.on('error', err => { res.statusCode = 502; res.end(String(err)); });
    };
    if (isAsset) setTimeout(forward, delayMs);
    else forward();
  });
  await new Promise(resolve => proxy.listen(0, '127.0.0.1', resolve));
  const { port } = proxy.address();
  const base = `http://127.0.0.1:${port}`;
  return {
    releaseBase: base,
    counts: inner.counts,
    assetStarted,
    async close() {
      await new Promise(resolve => proxy.close(resolve));
      await inner.close();
    },
  };
}

module.exports = {
  bumpPatch,
  binaries,
  receiptOf,
  installCurrentFromReal,
  buildNextReleaseTarball,
  writeFixtureHome,
  startDirectRole,
  stopDirectRole,
  runShellInstall,
  runCliInstall,
  startDelayedInstallerFixture,
};
