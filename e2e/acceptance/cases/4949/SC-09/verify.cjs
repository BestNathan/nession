'use strict';

const { run, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');
const { verifyNativeRoundtrip } = require('../../../shared/codex-native.cjs');
const {
  codingAgentBaseline, existingProviderBaseline, verifySourceTrees,
} = require('../../../shared/coding-agent-contract.cjs');

run(({ evidence }) => {
  const sha = verifySourceTrees({ ...codingAgentBaseline, ...existingProviderBaseline });
  verifyNativeRoundtrip(evidence, 'nession-4949-sc09');

  const agy = [
    'sc01_absent_and_unobservable_sessions_fail_honestly_without_daemon_fallback',
    'sc04_two_same_cwd_sessions_cannot_misbind_and_history_reads_stay_separate',
    'sc04_oversized_record_stale_cursor_and_bounded_artifacts_protocol_roundtrip',
    'sc06_mcp_tool_provider_enforces_target_isolation_and_publishes_one_product_skill',
  ];
  assertRan(crateTests('nession-agy', ['--test', 'p0_p1_contracts'], 900000), agy);
  const claude = crateTests('nession-claude-code', ['--lib'], 900000);
  const summary = claude.match(/test result: ok\. (\d+) passed; 0 failed/);
  if (!summary || Number(summary[1]) < 569) {
    throw new Error('The full Claude provider unit regression did not run and pass');
  }

  evidence.push({
    type: 'runtime',
    value: 'exact SHA ' + sha + ': all common contract/consumer and Claude/AGY source trees matched the original #4949 merge. The four AGY contract regressions and ' + summary[1] + ' Claude unit regressions passed.',
  });
  return 'Codex staging roundtrip and existing provider regressions verified on the common contract.';
});
