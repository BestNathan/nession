'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');
const root = path.resolve(__dirname, '../../../../..');

run(({ evidence }) => {
  const sha = targetSha();
  const proofs = [
    'timer::scheduler::tests::systemd_install_remove_and_foreign_unit_protection',
    'timer::scheduler::tests::launchd_probe_install_remove_and_foreign_plist_protection',
    'timer::tests::store_converges_with_scheduler_sweeps_orphans_and_surfaces_blocked',
    'timer::trigger::tests::dispatch_enqueues_durable_0600_record_and_lists_and_acks',
  ];
  for (const proof of proofs) {
    const out = checked('cargo', [
      'test', '-p', 'nession-agent', '--lib', proof, '--', '--exact',
    ], 600000, { CARGO_BUILD_JOBS: '2' });
    assertRan(out, [proof]);
  }

  // Exercise the real built nession-agent binary's opaque --timer-dispatch path.
  const agentBin = path.join(root, 'target', 'debug', 'nession-agent');
  if (!fs.existsSync(agentBin)) {
    checked('cargo', ['build', '-p', 'nession-agent'], 600000, { CARGO_BUILD_JOBS: '2' });
  }
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'n3808-sc02-'));
  try {
    const triggerDir = path.join(tmp, 'triggers');
    const res = spawnSync(agentBin, [
      '--timer-dispatch',
      '--trigger-dir', triggerDir,
      '--agent-id', 'agent-sc02',
      '--timer-id', 'daily-check',
      '--epoch', '2',
      '--revision', '4',
      '--provider', 'systemd',
    ], { encoding: 'utf8', timeout: 15000 });
    assert.equal(res.status, 0, res.stderr || res.stdout);
    const rec = JSON.parse(res.stdout.trim());
    assert.equal(rec.timer_id, 'daily-check');
    assert.equal(rec.epoch, 2);
    assert.equal(rec.revision, 4);
    const file = path.join(triggerDir, 'pending', `${rec.trigger_id}.json`);
    assert.ok(fs.existsSync(file), 'expected durable trigger file');
    const mode = fs.statSync(file).mode & 0o777;
    assert.equal(mode, 0o600, `expected 0600 trigger file, got ${mode.toString(8)}`);

    // Unknown flag must fail closed.
    const bad = spawnSync(agentBin, [
      '--timer-dispatch',
      '--trigger-dir', triggerDir,
      '--agent-id', 'agent-sc02',
      '--timer-id', 'daily-check',
      '--epoch', '2',
      '--revision', '4',
      '--cmd', 'echo nope',
    ], { encoding: 'utf8', timeout: 15000 });
    assert.notEqual(bad.status, 0, 'unknown --cmd flag must fail closed');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }

  evidence.push({
    type: 'runtime',
    value: sha + ': verified systemd/launchd ownership markers, orphan sweep, foreign unit/plist non-mutation, and real nession-agent --timer-dispatch 0600 enqueue + unknown-flag refusal.',
  });
  return 'Agent Timer scheduler converges Nession-owned resources across reload/reconcile/tombstones while leaving foreign units untouched and enforcing opaque dispatcher validation.';
});
