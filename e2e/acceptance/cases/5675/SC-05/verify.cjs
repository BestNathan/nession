'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const intProof = 'timer_session_executor::timer_5675_sc05_reclaim_keep_session_fence_and_independent_cleanup';
  const out = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(out, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified managed Session reclaims only after confirmed success and all ownership checks, retains on attention/takeover/failure/replacement, server.timer.keep-session atomically detaches and fences reclaim, and cleanup failure stays independent of completed execution status.',
  });
  return 'Managed Session reclaims safely on confirmed success; keeps/fences on attention/takeover/replacement/keep_session; cleanup status is independent of run outcome.';
});
