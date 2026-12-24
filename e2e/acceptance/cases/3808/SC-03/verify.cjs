'use strict';
// SC-03 (#3808): Real Linux user-scope systemd timer firing the opaque
// `nession-agent --timer-dispatch` binary. Returns `pending` honestly when no
// live user systemd D-Bus manager is available on the runner.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { targetSha } = require('../../../shared/mcp-cases.cjs');
const root = path.resolve(__dirname, '../../../../..');

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function verify() {
  const evidence = [];
  if (process.platform !== 'linux') {
    return { status: 'pending', summary: 'Native Linux systemd user-manager required for #3808 SC-03', evidence };
  }
  if (process.env.NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER !== '1' ||
      !path.isAbsolute(process.env.NESSION_ACCEPTANCE_MANAGER_HOME || '') ||
      !process.env.XDG_RUNTIME_DIR ||
      !process.env.DBUS_SESSION_BUS_ADDRESS) {
    return {
      status: 'pending',
      summary: 'Isolated hosted systemd user-manager authorization absent on runner; prerequisite for #3808 SC-03',
      evidence,
    };
  }
  const managerHome = process.env.NESSION_ACCEPTANCE_MANAGER_HOME;
  const managerEnv = {
    ...process.env,
    HOME: managerHome,
    XDG_CONFIG_HOME: path.join(managerHome, '.config'),
  };
  const probe = spawnSync('systemctl', ['--user', 'show-environment'], { env: managerEnv, encoding: 'utf8', timeout: 10000 });
  if (probe.error || probe.status !== 0) {
    return {
      status: 'pending',
      summary: `Native Linux systemd user-manager bus unavailable on runner (${(probe.stderr || probe.error || '').toString().trim() || 'exit ' + probe.status}); prerequisite for #3808 SC-03`,
      evidence,
    };
  }

  const sha = targetSha();
  const agentBin = path.join(root, 'target', 'debug', 'nession-agent');
  if (!fs.existsSync(agentBin)) {
    const build = spawnSync('cargo', ['build', '-p', 'nession-agent'], {
      cwd: root,
      encoding: 'utf8',
      timeout: 600000,
      env: { ...process.env, CARGO_BUILD_JOBS: '2' },
    });
    assert.equal(build.status, 0, build.stderr || build.stdout);
  }

  const unitDir = path.join(managerHome, '.config', 'systemd', 'user');
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'n3808-sc03-'));
  const timerId = `sc03-${Date.now().toString(36)}`;
  const unitStem = `nession-timer-${timerId}`;
  const serviceFile = path.join(unitDir, `${unitStem}.service`);
  const timerFile = path.join(unitDir, `${unitStem}.timer`);
  const triggerDir = path.join(tmp, 'triggers');
  let installed = false;

  try {
    // Prove permission/bus failure fails closed under an unavailable runtime bus.
    const badRuntimeDir = path.join(tmp, 'no-bus');
    const badProbe = spawnSync('systemctl', ['--user', 'show-environment'], {
      env: {
        ...managerEnv,
        XDG_RUNTIME_DIR: badRuntimeDir,
        DBUS_SESSION_BUS_ADDRESS: `unix:path=${path.join(badRuntimeDir, 'bus')}`,
      },
      encoding: 'utf8',
      timeout: 10000,
    });
    assert.notEqual(badProbe.status, 0, 'expected systemctl --user probe to fail on unavailable user bus');

    fs.mkdirSync(unitDir, { recursive: true });
    fs.mkdirSync(triggerDir, { recursive: true });
    fs.writeFileSync(serviceFile, [
      '# X-Nession-Managed-Timer=true',
      `# X-Nession-Timer-Id=${timerId}`,
      '# X-Nession-Timer-Epoch=1',
      '# X-Nession-Timer-Revision=1',
      '[Unit]',
      `Description=Nession SC-03 Timer (${timerId})`,
      '[Service]',
      'Type=oneshot',
      `ExecStart="${agentBin}" "--timer-dispatch" "--trigger-dir" "${triggerDir}" "--agent-id" "agent-sc03" "--timer-id" "${timerId}" "--epoch" "1" "--revision" "1" "--provider" "systemd"`,
      '',
    ].join('\n'), { mode: 0o600 });
    fs.writeFileSync(timerFile, [
      '# X-Nession-Managed-Timer=true',
      `# X-Nession-Timer-Id=${timerId}`,
      '# X-Nession-Timer-Epoch=1',
      '# X-Nession-Timer-Revision=1',
      '[Unit]',
      `Description=Nession SC-03 Timer (${timerId})`,
      '[Timer]',
      'OnActiveSec=1s',
      'AccuracySec=1s',
      `Unit=${unitStem}.service`,
      '[Install]',
      'WantedBy=timers.target',
      '',
    ].join('\n'), { mode: 0o600 });
    installed = true;

    const reload = spawnSync('systemctl', ['--user', 'daemon-reload'], { env: managerEnv, encoding: 'utf8', timeout: 15000 });
    assert.equal(reload.status, 0, reload.stderr || reload.stdout);
    const start = spawnSync('systemctl', ['--user', 'start', `${unitStem}.timer`], { env: managerEnv, encoding: 'utf8', timeout: 15000 });
    assert.equal(start.status, 0, start.stderr || start.stdout);

    const pendingDir = path.join(triggerDir, 'pending');
    const waitForTrigger = async (excludeNames) => {
      const deadline = Date.now() + 25000;
      while (Date.now() < deadline) {
        if (fs.existsSync(pendingDir)) {
          const files = fs.readdirSync(pendingDir)
            .filter((f) => f.endsWith('.json') && !f.startsWith('.') && !excludeNames.has(f));
          if (files.length > 0) {
            return { name: files[0], record: JSON.parse(fs.readFileSync(path.join(pendingDir, files[0]), 'utf8')) };
          }
        }
        await sleep(500);
      }
      return null;
    };

    const first = await waitForTrigger(new Set());
    assert.ok(first, 'timed out waiting for real systemd user timer to fire dispatcher');
    assert.equal(first.record.timer_id, timerId);
    assert.equal(first.record.epoch, 1);
    assert.equal(first.record.revision, 1);
    assert.equal(first.record.provider_kind, 'systemd');

    // Verify timer restart produces a second distinct durable trigger.
    const stop = spawnSync('systemctl', ['--user', 'stop', `${unitStem}.timer`], { env: managerEnv, encoding: 'utf8', timeout: 15000 });
    assert.equal(stop.status, 0, stop.stderr || stop.stdout);
    const restart = spawnSync('systemctl', ['--user', 'start', `${unitStem}.timer`], { env: managerEnv, encoding: 'utf8', timeout: 15000 });
    assert.equal(restart.status, 0, restart.stderr || restart.stdout);

    const second = await waitForTrigger(new Set([first.name]));
    assert.ok(second, 'timed out waiting for restarted systemd user timer to fire dispatcher');
    assert.equal(second.record.timer_id, timerId);
    assert.equal(second.record.epoch, 1);
    assert.equal(second.record.revision, 1);
    assert.equal(second.record.provider_kind, 'systemd');
    assert.notEqual(second.record.trigger_id, first.record.trigger_id, 'restart must enqueue a distinct trigger');

    evidence.push({
      type: 'runtime',
      value: `${sha}: real systemd --user timer ${unitStem}.timer fired nession-agent --timer-dispatch on initial start (${first.record.trigger_id}) and restart (${second.record.trigger_id}); unavailable-bus probe returned exit ${badProbe.status}.`,
    });
    return {
      status: 'pass',
      summary: 'Real Linux user systemd timer invoked the opaque dispatcher on start and restart, and unavailable-bus probes failed closed.',
      evidence,
    };
  } finally {
    if (installed) {
      spawnSync('systemctl', ['--user', 'stop', `${unitStem}.timer`], { env: managerEnv, encoding: 'utf8', timeout: 10000 });
      spawnSync('systemctl', ['--user', 'disable', `${unitStem}.timer`], { env: managerEnv, encoding: 'utf8', timeout: 10000 });
      try { fs.unlinkSync(timerFile); } catch {}
      try { fs.unlinkSync(serviceFile); } catch {}
      spawnSync('systemctl', ['--user', 'daemon-reload'], { env: managerEnv, encoding: 'utf8', timeout: 10000 });
    }
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

verify().then((result) => {
  process.stdout.write(JSON.stringify(result) + '\n');
  if (result.status === 'fail') process.exitCode = 1;
}).catch((err) => {
  process.stdout.write(JSON.stringify({
    status: 'fail',
    summary: String(err && err.stack || err).slice(-8000),
    evidence: [{ type: 'runtime', value: 'Linux systemd SC-03 verifier failed' }],
  }) + '\n');
  process.exitCode = 1;
});
