'use strict';

const { spawnSync } = require('node:child_process');
const {
  assert, fs, path, targetSha, makeRoot, waitForTcp, waitFor, readIdentity, sha256File,
} = require('../../../shared/release-hardening-cases.cjs');
const { fixture, command, configure } = require('../../../shared/persistent-daemon-cases.cjs');

const unit = 'nession-agent.service';
const label = 'com.nession.agent';
function supervisor(env, home) {
  const run = (binary, args) => {
    const result = spawnSync(binary, args, { env, encoding: 'utf8', timeout: 30_000 });
    if (result.error) throw result.error;
    return result;
  };
  const call = (binary, args) => {
    const result = run(binary, args);
    assert.equal(result.status, 0, result.stderr);
    return result.stdout;
  };
  if (process.platform === 'linux') {
    const ctl = (...args) => call('systemctl', ['--user', ...args]);
    const property = name => ctl('show', '-P', name, unit).trim();
    return {
      registration: path.join(env.XDG_CONFIG_HOME || path.join(home, '.config'), 'systemd/user', unit),
      read() {
        const load = property('LoadState');
        assert.ok(['loaded', 'not-found'].includes(load), 'unproven systemd registration state');
        return { installed: load === 'loaded', pid: Number(property('MainPID')),
          registration: property('FragmentPath') };
      },
      enablement: () => property('UnitFileState'),
      restart: () => ctl('restart', unit),
      stop: () => ctl('stop', unit),
    };
  }
  const domains = ['gui', 'user'].map(domain => domain + '/' + process.getuid());
  let selected;
  return {
    registration: path.join(home, 'Library/LaunchAgents', label + '.plist'),
    read() {
      let inspected = false;
      for (const domain of domains) {
        if (run('launchctl', ['print', domain]).status !== 0) continue;
        inspected = true;
        const result = run('launchctl', ['print', domain + '/' + label]);
        if (result.status === 0) {
          selected = domain;
          return { installed: true, pid: Number(/^\s*pid = (\d+)$/m.exec(result.stdout)?.[1] || 0),
            registration: /^\s*path = (.+)$/m.exec(result.stdout)?.[1] };
        }
        assert.match(result.stderr + result.stdout, /Could not find service ["']?com\.nession\.agent\b/);
      }
      assert.ok(inspected, 'no inspectable launchd domain');
      return { installed: false, pid: 0 };
    },
    enablement: () => call('launchctl', ['print-disabled', selected]).split('\n')
      .find(line => line.includes('"' + label + '"'))?.trim() || 'default',
    restart: () => call('launchctl', ['kickstart', '-k', selected + '/' + label]),
    stop: () => call('launchctl', ['bootout', selected + '/' + label]),
  };
}

function registrationExists(file) {
  try { fs.lstatSync(file); return true; } catch (error) {
    if (error.code === 'ENOENT') return false;
    throw error;
  }
}

function ownsRegistration(file, f) {
  if (!registrationExists(file) || !fs.lstatSync(file).isFile()) return false;
  const text = fs.readFileSync(file, 'utf8');
  const realPath = value => fs.realpathSync(value);
  return [f.old, f.config, f.state].every(value => {
    const canonical = realPath(path.dirname(value)) + path.sep + path.basename(value);
    return text.includes(value) || text.includes(canonical);
  });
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
  const root = makeRoot('5086-manager');
  let f;
  let manager;
  let registrationOwned = false;
  let tmux;
  try {
    f = fixture('agent', root);
    // The trusted workflow authorizes the real user manager on its disposable
    // runner. Keep its actual registration directory and bus environment.
    f.env.HOME = process.env.NESSION_ACCEPTANCE_MANAGER_HOME;
    for (const key of ['XDG_RUNTIME_DIR', 'DBUS_SESSION_BUS_ADDRESS']) {
      if (process.env[key]) f.env[key] = process.env[key];
    }
    manager = supervisor(f.env, f.env.HOME);
    let clean = false;
    try { clean = !registrationExists(manager.registration) && !manager.read().installed; } catch {
      return { status: 'pending', summary: 'The manager service slot could not be inspected', evidence };
    }
    if (!clean) {
      return { status: 'pending', summary: 'The manager service slot already has an owner', evidence };
    }

    const port = await configure(f);
    tmux = (...args) => {
      const proc = spawnSync('tmux', ['-S', f.socket, ...args], { env: f.env, encoding: 'utf8', timeout: 5_000 });
      if (proc.error) throw proc.error;
      assert.equal(proc.status, 0, proc.stderr);
      return proc.stdout.trim();
    };
    tmux('new-session', '-d', '-s', 'managed-fixture', "printf 'managed-sentinel\\n'; exec sleep 300");
    const readPane = () => tmux('display-message', '-p', '-t', 'managed-fixture', '#{pane_pid}');
    const pane = readPane();
    try {
      command(f.old, ['agent', 'install-service', '--config', f.config, '--pid-file', f.state], f.env);
    } finally {
      registrationOwned = ownsRegistration(manager.registration, f);
    }
    assert.ok(registrationOwned, 'legacy installer did not create the fixture registration');
    await waitForTcp(port);
    await waitFor(() => manager.read().pid > 0 && fs.existsSync(f.state), 12000, 'old pinned service identity');
    const before = manager.read();
    assert.equal(fs.realpathSync(before.registration), fs.realpathSync(manager.registration));
    const readStart = pid => {
      const proc = spawnSync('ps', ['-p', String(pid), '-o', 'lstart='], {
        env: f.env, encoding: 'utf8', timeout: 5_000,
      });
      assert.equal(proc.status, 0, proc.stderr);
      assert.ok(proc.stdout.trim());
      return proc.stdout.trim();
    };
    const start = readStart(before.pid);
    assert.equal(readIdentity(f.state).pid, before.pid);
    assert.equal(readIdentity(f.state).release_version, '1.2.0');
    const registration = sha256File(manager.registration);
    const enabled = manager.enablement();
    fs.unlinkSync(f.state);
    const pin = ['--pid-file', f.state];
    const status = command(f.current, ['agent', 'status', ...pin], f.env);
    assert.match(status, new RegExp('PID: ' + before.pid + '\\b'));
    assert.match(status, /Identity: recovered/);
    assert.match(command(f.current, ['agent', 'start', '--config', f.config, ...pin], f.env), /already running/);
    for (const action of ['stop', 'restart']) {
      const extra = action === 'restart' ? ['--config', f.config] : [];
      assert.match(command(f.current, ['agent', action, ...pin, ...extra], f.env, false), /managed by|supervisor/);
      assert.equal(manager.read().pid, before.pid);
      assert.equal(readStart(before.pid), start);
      assert.equal(manager.enablement(), enabled);
      assert.equal(sha256File(manager.registration), registration);
      await waitForTcp(port);
    }
    assert.ok(ownsRegistration(manager.registration, f));
    manager.restart();
    await waitFor(() => manager.read().pid > 0 && manager.read().pid !== before.pid && fs.existsSync(f.state),
      16000, 'native manager restart on legacy pin');
    const after = manager.read();
    assert.equal(fs.realpathSync(after.registration), fs.realpathSync(manager.registration));
    assert.equal(readIdentity(f.state).pid, after.pid);
    assert.equal(readIdentity(f.state).release_version, '1.2.0');
    assert.equal(manager.enablement(), enabled);
    assert.equal(sha256File(manager.registration), registration);
    await waitForTcp(port);
    assert.equal(readPane(), pane);
    assert.match(tmux('capture-pane', '-p', '-t', 'managed-fixture'), /managed-sentinel/);
    evidence.push({ type: 'runtime', value: `${process.platform} manager PID ${before.pid} survived direct lifecycle after record loss; native restart produced PID ${after.pid} at pinned release 1.2.0 with registration, enablement and tmux pane intact` });
    return { status: 'pass', summary: `Native legacy supervisor ownership at ${sha}`, evidence };
  } finally {
    try {
      if (registrationOwned) {
        assert.ok(ownsRegistration(manager.registration, f), 'registration changed before cleanup');
        const loaded = manager.read();
        if (loaded.installed) {
          assert.equal(fs.realpathSync(loaded.registration), fs.realpathSync(manager.registration));
          manager.stop();
        }
        command(f.old, ['agent', 'uninstall-service'], f.env);
      }
    } finally {
      try {
        if (tmux && fs.existsSync(f.socket)) tmux('kill-server');
      } finally {
        fs.rmSync(root, { recursive: true, force: true });
      }
    }
  }
}

verify().then(result => process.stdout.write(JSON.stringify(result) + '\n')).catch(error => {
  process.stdout.write(JSON.stringify({ status: 'fail', summary: String(error.stack || error).slice(-3500),
    evidence: [{ type: 'runtime', value: 'Native supervisor proof did not complete' }] }) + '\n');
  process.exitCode = 1;
});
