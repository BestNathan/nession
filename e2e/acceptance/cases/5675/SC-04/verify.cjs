'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const intProof = 'timer_session_executor::timer_5675_sc04_recovery_expired_cursor_and_indeterminate';
  const out = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(out, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified quiet terminal never completes, expired cursor triggers snapshot reconciliation, indeterminate submit maps to unknown, duplicate trigger deduplicates, and ambiguous cancel preserves unknown.',
  });
  return 'Restart, duplicate trigger, ambiguous submit, expired cursor, quiet terminal, and cancel reconcile without blind retry or fabricated success.';
});
