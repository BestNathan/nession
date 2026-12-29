'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const intProof = 'timer_execution::timer_3809_sc02_durable_journal_dedupe_overlap_timeout_and_crash_unknown';
  const out = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(out, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified durable 0600 journal deduplication, overlap skip, timeout ambiguous cancel -> unknown, and post-receipt crash recovery -> unknown without blind retry.',
  });
  return 'Duplicate native triggers create one logical Run per slot and interrupted/timeout runs preserve truthful unknown durable state.';
});
