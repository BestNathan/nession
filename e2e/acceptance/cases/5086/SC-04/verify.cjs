'use strict';

const net = require('node:net');
const crypto = require('node:crypto');
const { spawn } = require('node:child_process');
const {
  assert, fs, path, targetSha, makeRoot, mkdirPrivate, nessionBin, realBinaryPath,
  spawnBinary, waitForExit, waitForTcp, waitFor, main,
} = require('../../../shared/release-hardening-cases.cjs');
const { command, configure, reap } = require('../../../shared/persistent-daemon-cases.cjs');

main(async () => {
  const sha = targetSha();
  const root = makeRoot('5086-negative');
  const home = mkdirPrivate(path.join(root, 'home'));
  const runtime = mkdirPrivate(path.join(root, 'run'));
  const env = { PATH: process.env.PATH, HOME: home, NESSION_HOME: home,
    NESSION_RUNTIME_DIR: runtime, NESSION_NO_UPDATE_CHECK: '1' };
  const f = { role: 'server', config: path.join(root, 'server.toml') };
  const current = nessionBin();
  const state = path.join(runtime, 'server.pid');
  const children = [];
  const cli = (action, options = [], success = true, scoped = env) =>
    command(current, ['server', action, ...options], scoped, success);
  let foreign;
  try {
    // A foreign program can present Nession's argv[0]. Its kernel executable
    // must still rule it out, and an unrelated listener stays reachable.
    const spoof = spawn('sleep', ['180'], { env, argv0: 'nession', stdio: 'ignore' });
    children.push(spoof);
    foreign = net.createServer(socket => socket.destroy());
    await new Promise((resolve, reject) => foreign.once('error', reject).listen(0, '127.0.0.1', resolve));
    const bound = foreign.address().port;
    const blocked = path.join(root, 'foreign.toml');
    fs.writeFileSync(blocked, `listen_address = "127.0.0.1:${bound}"\nauth_token = ""\ntls_cert_path = ""\ntls_key_path = ""\n`);
    assert.match(cli('start', ['--config', blocked], false), /foreign or unproven listener/);
    assert.ok(!fs.existsSync(state));
    await waitForTcp(bound);
    assert.equal(spoof.exitCode, null);

    const primaryPort = await configure(f);
    const daemon = spawnBinary(current, ['server', 'start', '-f', '--config', f.config], env);
    children.push(daemon);
    await waitForTcp(primaryPort);
    await waitFor(() => fs.existsSync(state) && fs.readFileSync(state, 'utf8').includes('serving=true'),
      12000, 'owned foreground process ready');
    const original = fs.readFileSync(state, 'utf8');
    assert.match(original, /^native_start=\d+$/m);
    assert.match(original, /^boot=.+$/m);

    // Inject a successor record before the foreground process exits.
    const successor = original.replace(/^attempt=.*$/m, 'attempt=' + crypto.randomUUID());
    fs.writeFileSync(state, successor, { mode: 0o600 });
    daemon.kill('SIGTERM');
    await waitForExit(daemon);
    assert.equal(fs.readFileSync(state, 'utf8'), successor, 'exit removed a different attempt');
    fs.unlinkSync(state);

    const reused = original.replace(/^pid=.*$/m, 'pid=' + spoof.pid)
      .replace(/^native_start=.*$/m, 'native_start=0');
    const priorBoot = reused.replace(/^boot=.*$/m, 'boot=' + crypto.randomUUID());
    for (const value of [reused, priorBoot]) {
      fs.writeFileSync(state, value, { mode: 0o600 });
      assert.match(cli('status'), /Status: stopped/);
      cli('stop');
      assert.ok(!fs.existsSync(state));
      assert.equal(spoof.exitCode, null, 'stale record signalled the PID occupant');
    }

    // Real filesystem denial, with a matching fixture PID. Status distinguishes
    // an uninspectable record from verified absence and stop preserves bytes.
    fs.writeFileSync(state, reused, { mode: 0o600 });
    fs.chmodSync(state, 0);
    try {
      assert.throws(() => fs.readFileSync(state), { code: 'EACCES' });
      assert.match(cli('status', [], false), /Status: unknown/);
      assert.match(cli('stop', [], false), /cannot prove.*ownership/);
      assert.equal(spoof.exitCode, null);
    } finally {
      fs.chmodSync(state, 0o600);
    }
    assert.equal(fs.readFileSync(state, 'utf8'), reused);
    fs.unlinkSync(state);

    const otherHome = mkdirPrivate(path.join(root, 'other-home'));
    const otherRuntime = mkdirPrivate(path.join(root, 'other-run'));
    const otherEnv = { ...env, HOME: otherHome, NESSION_HOME: otherHome, NESSION_RUNTIME_DIR: otherRuntime };
    const configs = ['first', 'second'].map(name => path.join(root, name + '.toml'));
    const ports = [];
    for (const config of configs) {
      const port = await configure(f, config, true);
      children.push(spawnBinary(realBinaryPath('nession-server'), [config], otherEnv));
      await waitForTcp(port);
      ports.push(port);
    }
    assert.match(cli('status'), /Status: stopped/);
    cli('stop');
    for (const action of ['status', 'stop']) {
      assert.match(cli(action, [], false, otherEnv), /ambiguous server ownership/);
      for (const port of ports) await waitForTcp(port);
    }

    return {
      summary: `${process.platform} ${process.arch} lifecycle safety negatives at ${sha}`,
      evidence: [{ type: 'runtime', value: 'Reused and stale boot records cleaned without signals, unknown permissions blocked, foreign listener and spoof survived, another scope was excluded, duplicate listening daemons were refused, and foreground exit preserved a different attempt' }],
    };
  } finally {
    try { await reap(children); } finally {
      if (foreign) await new Promise(resolve => foreign.close(resolve));
      fs.rmSync(root, { recursive: true, force: true });
    }
  }
});
