'use strict';

const { createRunRoot, removeRunRoot } = require('../../runner/runtime/test-runtime.js');

const {
  assert, fs, path, mkdirPrivate, downloadOfficialRelease, freePort,
  nessionBin, runBinary, spawnBinary, waitForExit, waitForTcp, waitFor, readIdentity,
} = require('./release-hardening-cases.cjs');

const OLD_RELEASE = '1.2.0';

// Start at the runtime harness's short /tmp base, outside the nested TMPDIR.
// Published releases reject tmux socket paths longer than 103 bytes.
function makeDaemonFixtureRoot() {
  return createRunRoot('n5086').root;
}

function fixture(role, root) {
  const home = mkdirPrivate(path.join(root, 'home'));
  const runtime = mkdirPrivate(path.join(root, 'run'));
  const install = downloadOfficialRelease(OLD_RELEASE, path.join(root, 'old'));
  const env = {
    PATH: process.env.PATH,
    HOME: home,
    NESSION_HOME: home,
    NESSION_RUNTIME_DIR: runtime,
    NESSION_INSTALL_DIR: install,
    NESSION_NO_UPDATE_CHECK: '1',
  };

  return {
    role, root, home, runtime, install, env,
    old: path.join(install, 'nession'),
    current: nessionBin(),
    state: path.join(root, role + '.pinned'),
    config: path.join(home, role + '-config.toml'),
    socket: path.join(root, 'tmux.sock'),
  };
}

function command(binary, args, env, success = true) {
  const result = runBinary(binary, args, env, 180_000);
  const output = result.stdout + result.stderr;
  assert.equal(result.status === 0, success, output.slice(-3500));
  return output;
}

async function configure(f, basename = f.config, isolatedStorage = false) {
  const port = await freePort();
  const fields = ['listen_address = "127.0.0.1:' + port + '"', 'auth_token = ""'];
  if (f.role === 'server') {
    fields.push('tls_cert_path = ""', 'tls_key_path = ""');
    if (isolatedStorage) {
      fields.push('db_path = ' + JSON.stringify(basename + '.sqlite'),
        'image_build_dir = ' + JSON.stringify(basename + '-build'),
        'image_blob_dir = ' + JSON.stringify(basename + '-blobs'));
    }
  } else {
    fields.push('agent_id = "acceptance-5086-agent"', 'server_url = "ws://127.0.0.1:1"',
      'tmux_socket_path = ' + JSON.stringify(f.socket),
      'disable_address_autodetect = true');
  }
  fs.writeFileSync(basename, fields.join('\n') + '\n', { mode: 0o600 });
  return port;
}

async function launchOld(f, children, config = f.config, record = f.state) {
  const child = spawnBinary(f.old, [f.role, 'start', '--foreground', '--config', config,
    '--pid-file', record], f.env);
  children.push(child);
  try {
    await waitFor(() => {
      if (child.exitCode !== null || child.signalCode !== null) {
        throw new Error('legacy child exited before publishing its record');
      }
      return fs.existsSync(record) && readIdentity(record).pid === child.pid;
    }, 12000, 'old daemon PID record');
  } catch (error) {
    const diagnostic = (child.errors || child.output).trim().slice(-1400);
    throw new Error(`${f.role} v${OLD_RELEASE} startup: ${error.message} ` +
      `(exit=${child.exitCode}, signal=${child.signalCode})` +
      (diagnostic ? '\n' + diagnostic : ''), { cause: error });
  }
  assert.equal(readIdentity(record).release_version, OLD_RELEASE);
  return child;
}

async function reap(children) {
  for (const child of children.reverse()) {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM');
    await waitForExit(child);
  }
}

module.exports = { makeDaemonFixtureRoot, removeRunRoot, fixture, command, configure, launchOld, reap };
