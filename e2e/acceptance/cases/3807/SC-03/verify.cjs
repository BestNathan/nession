'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const serverProof = 'timer::tests::create_cas_update_pause_resume_and_tombstone_prevent_resurrection';
  const agentProof = 'timer::tests::apply_enforces_epoch_revision_and_tombstone_non_resurrection';
  const intProof = 'timer_definitions::timer_sc03_reconnect_reconcile_converges_and_offline_never_ready';
  const sOut = checked('cargo', [
    'test', '-p', 'nession-server', '--lib', serverProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(sOut, [serverProof]);
  const aOut = checked('cargo', [
    'test', '-p', 'nession-agent', '--lib', agentProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(aOut, [agentProof]);
  const iOut = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(iOut, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + serverProof + ' verified Server CAS lifecycle, reconcile snapshot, and tombstone persistence.',
  });
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + agentProof + ' verified Agent durable store reload, reconcile convergence, and tombstone non-resurrection.',
  });
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified real Server restart, offline degraded status, and reconnect reconcile convergence with tombstone persistence.',
  });
  return 'Server and Agent Timer lifecycle converges created, updated, disabled, and tombstoned entries across reload and reconnect.';
});
