'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const intProof = 'timer_session_executor::timer_5675_sc02_existing_session_borrow_skip_and_no_reclaim';
  const out = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(out, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified existing_session mode submits one prompt per admitted slot, rejects stale instance/conversation, skips busy/manual sessions, and never auto-reclaims.',
  });
  return 'Existing Session receives one prompt per admitted slot, skips busy/manual control, rejects stale instance, and never auto-reclaims.';
});
