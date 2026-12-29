'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const intProof = 'timer_execution::timer_3809_sc03_two_agent_partition_epoch_fencing_leases_and_stale_session';
  const out = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(out, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified two-Agent network partition refusal for online_required, epoch fencing, offline_allowed lease expiry, stale Session instance failure, and zero cross-Agent retry.',
  });
  return 'Two-Agent partition, epoch fencing, offline lease expiry, and stale Session instance refusal all hold with zero cross-Agent retry.';
});
