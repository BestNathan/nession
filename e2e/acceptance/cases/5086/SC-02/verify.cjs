'use strict';

const { execFileSync } = require('node:child_process');
const {
  assert, fs, targetSha, makeRoot, waitForTcp, waitForExit, readIdentity, main,
} = require('../../../shared/release-hardening-cases.cjs');
const { fixture, command, configure, launchOld, reap } =
  require('../../../shared/persistent-daemon-cases.cjs');

main(async () => {
  const sha = targetSha();
  const evidence = [];
  for (const role of ['agent', 'server']) {
    const root = makeRoot('5086-' + role);
    const children = [];
    let f;
    let replacement = false;
    let session = false;
    const tmux = (...args) =>
      execFileSync('tmux', ['-S', f.socket, ...args], { env: f.env, encoding: 'utf8', timeout: 10_000 });
    try {
      f = fixture(role, root);
      const port = await configure(f);
      let pane;
      if (role === 'agent') {
        tmux('new-session', '-d', '-s', 'lifecycle-fixture',
          "printf 'lifecycle-sentinel\\n'; exec sleep 300");
        session = true;
        pane = tmux('display-message', '-p', '-t', 'lifecycle-fixture', '#{pane_pid}');
      }
      const original = await launchOld(f, children);
      await waitForTcp(port);
      fs.unlinkSync(f.state);
      const state = ['--pid-file', f.state];
      const cli = (action, extra = []) => command(f.current, [role, action, ...state, ...extra], f.env);
      const recovered = cli('status');
      assert.match(recovered, new RegExp('PID: ' + original.pid + '\\b'));
      assert.match(recovered, /Identity: recovered/);
      assert.match(cli('start', ['--config', f.config]), /start is idempotent/);
      assert.ok(!fs.existsSync(f.state), 'readback and idempotent start left lost record absent');

      cli('restart', ['--config', f.config]);
      replacement = true;
      await waitForExit(original);
      await waitForTcp(port);
      const next = readIdentity(f.state);
      assert.notEqual(next.pid, original.pid);
      assert.match(cli('status'), new RegExp('PID: ' + next.pid + '\\b'));
      assert.equal(next.release_version, command(f.current, ['--version'], f.env).trim().split(/\s+/).at(-1));
      if (session) {
        assert.equal(tmux('display-message', '-p', '-t', 'lifecycle-fixture', '#{pane_pid}'), pane);
        assert.match(tmux('capture-pane', '-p', '-t', 'lifecycle-fixture'), /lifecycle-sentinel/);
      }
      fs.unlinkSync(f.state);
      cli('stop');
      replacement = false;
      assert.match(cli('status'), /Status: stopped/);
      const probe = require('node:net').createServer();
      await new Promise((resolve, reject) => probe.once('error', reject)
        .listen(port, '127.0.0.1', () => probe.close(resolve)));
      evidence.push({ type: 'runtime', value: `${role} v1.2.0 PID ${original.pid} recovered and replaced by ${next.pid}; replacement record loss recovered on stop, listener released` +
        (session ? ', same tmux pane and sentinel retained' : '') });
    } finally {
      try {
        if (replacement) command(f.current, [role, 'stop', '--pid-file', f.state], f.env);
      } finally {
        try {
          await reap(children);
          if (session) tmux('kill-server');
        } finally {
          fs.rmSync(root, { recursive: true, force: true });
        }
      }
    }
  }
  return { summary: `${process.platform} ${process.arch} published v1.2.0 lost-record recovery at ${sha}`, evidence };
});
