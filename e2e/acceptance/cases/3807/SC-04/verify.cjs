'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const staleProof = 'timer::tests::stale_epoch_or_revision_observation_is_rejected';
  const staleReadyProof = 'timer::tests::stale_applied_revision_observation_never_marks_ready';
  const casProof = 'timer::tests::concurrent_cas_writers_allow_exactly_one_winner';
  const intProof = 'timer_definitions::timer_sc04_fencing_reordered_ack_and_concurrent_cas_no_silent_migration';
  const sOut = checked('cargo', [
    'test', '-p', 'nession-server', '--lib', staleProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(sOut, [staleProof]);
  const rOut = checked('cargo', [
    'test', '-p', 'nession-server', '--lib', staleReadyProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(rOut, [staleReadyProof]);
  const cOut = checked('cargo', [
    'test', '-p', 'nession-server', '--lib', casProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(cOut, [casProof]);
  const iOut = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(iOut, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + staleProof + ' verified stale epoch, foreign Agent, and older revision observations are ignored without silent migration.',
  });
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + staleReadyProof + ' verified stale applied_revision < desired_revision never marks Ready.',
  });
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + casProof + ' verified competing CAS writers produce exactly one winner and one revision_conflict.',
  });
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified real WS concurrent CAS, stale Ready observation fencing, and no silent migration on Agent disconnect.',
  });
  return 'Stale epoch/revision observations and competing CAS writers cannot overwrite or migrate current Timer state.';
});
