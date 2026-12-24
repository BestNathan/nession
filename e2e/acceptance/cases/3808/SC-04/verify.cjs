'use strict';
// SC-04 (#3808): Real macOS user-scope launchd LaunchAgent firing the opaque
// `nession-agent --timer-dispatch` binary. Returns `pending` honestly when no
// live launchd user/GUI domain is available on the runner.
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

function escapeXml(raw) {
  return String(raw)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&apos;');
}

async function verify() {
  const evidence = [];
  if (process.platform !== 'darwin') {
    return { status: 'pending', summary: 'Native macOS launchd domain required for #3808 SC-04', evidence };
  }
  if (process.env.NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER !== '1' ||
      !path.isAbsolute(process.env.NESSION_ACCEPTANCE_MANAGER_HOME || '')) {
    return {
      status: 'pending',
      summary: 'Isolated hosted launchd authorization absent on runner; prerequisite for #3808 SC-04',
      evidence,
    };
  }
  const managerHome = process.env.NESSION_ACCEPTANCE_MANAGER_HOME;
  const managerEnv = { ...process.env, HOME: managerHome };
  const uid = process.getuid();
  const candidates = [`gui/${uid}`, `user/${uid}`];
  let domain = null;
  for (const cand of candidates) {
    const res = spawnSync('launchctl', ['print', cand], { env: managerEnv, encoding: 'utf8', timeout: 10000 });
    if (!res.error && res.status === 0) {
      domain = cand;
      break;
    }
  }
  if (!domain) {
    return {
      status: 'pending',
      summary: 'Native macOS launchd gui/user domain unavailable on runner; prerequisite for #3808 SC-04',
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

  const agentsDir = path.join(managerHome, 'Library', 'LaunchAgents');
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'n3808-sc04-'));
  const timerId = `sc04-${Date.now().toString(36)}`;
  const label = `com.nession.timer.${timerId}`;
  const plistFile = path.join(agentsDir, `${label}.plist`);
  const triggerDir = path.join(tmp, 'triggers');
  let bootstrapped = false;

  try {
    fs.mkdirSync(agentsDir, { recursive: true });
    fs.mkdirSync(triggerDir, { recursive: true });
    const argv = [
      agentBin,
      '--timer-dispatch',
      '--trigger-dir', triggerDir,
      '--agent-id', 'agent-sc04',
      '--timer-id', timerId,
      '--epoch', '1',
      '--revision', '1',
      '--provider', 'launchd',
    ];
    const plist = [
      '<?xml version="1.0" encoding="UTF-8"?>',
      '<!-- X-Nession-Managed-Timer: true -->',
      `<!-- X-Nession-Timer-Id: ${timerId} -->`,
      '<!-- X-Nession-Timer-Epoch: 1 -->',
      '<!-- X-Nession-Timer-Revision: 1 -->',
      '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">',
      '<plist version="1.0"><dict>',
      `  <key>Label</key><string>${escapeXml(label)}</string>`,
      '  <key>ProgramArguments</key><array>',
      ...argv.map((a) => `    <string>${escapeXml(a)}</string>`),
      '  </array>',
      '  <key>StartInterval</key><integer>2</integer>',
      '  <key>RunAtLoad</key><false/>',
      '</dict></plist>',
      '',
    ].join('\n');
    fs.writeFileSync(plistFile, plist, { mode: 0o600 });

    const boot = spawnSync('launchctl', ['bootstrap', domain, plistFile], { env: managerEnv, encoding: 'utf8', timeout: 15000 });
    assert.equal(boot.status, 0, boot.stderr || boot.stdout);
    bootstrapped = true;

    const pendingDir = path.join(triggerDir, 'pending');
    const deadline = Date.now() + 25000;
    let found = null;
    while (Date.now() < deadline) {
      if (fs.existsSync(pendingDir)) {
        const files = fs.readdirSync(pendingDir).filter((f) => f.endsWith('.json') && !f.startsWith('.'));
        if (files.length > 0) {
          found = JSON.parse(fs.readFileSync(path.join(pendingDir, files[0]), 'utf8'));
          break;
        }
      }
      await sleep(500);
    }
    assert.ok(found, 'timed out waiting for real macOS launchd timer to fire dispatcher');
    assert.equal(found.timer_id, timerId);
    assert.equal(found.epoch, 1);
    assert.equal(found.revision, 1);
    assert.equal(found.provider_kind, 'launchd');

    evidence.push({
      type: 'runtime',
      value: `${sha}: real launchd (${domain}) job ${label} fired nession-agent --timer-dispatch and enqueued ${found.trigger_id}; launchd does not claim systemd Persistent equivalence across logout/reboot.`,
    });
    return {
      status: 'pass',
      summary: 'Real macOS user launchd timer invoked the opaque dispatcher and enqueued the matching durable trigger.',
      evidence,
    };
  } finally {
    if (bootstrapped) {
      spawnSync('launchctl', ['bootout', `${domain}/${label}`], { env: managerEnv, encoding: 'utf8', timeout: 10000 });
    }
    try { fs.unlinkSync(plistFile); } catch {}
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
    evidence: [{ type: 'runtime', value: 'macOS launchd SC-04 verifier failed' }],
  }) + '\n');
  process.exitCode = 1;
});
