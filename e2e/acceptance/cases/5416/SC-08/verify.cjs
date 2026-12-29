'use strict';

const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const routeTest = 'standalone::coding_agent_routes_share_one_admission_and_receipt';
  const env = isolatedTmuxEnv('nession-5416-sc08');

  assertRan(
    crateTests('nession-workspace-tests', ['--locked', '--test', 'integration', routeTest], 900_000, env),
    [routeTest],
  );
  assertRan(
    crateTests('nession-agy', ['--locked', '--test', 'provider_contract'], 300_000, env),
    [
      'sc01_sc03_static_descriptor_and_history_independent_of_missing_binary',
      'sc02_process_identity_pid_reuse_ambiguity_and_incomplete_inventory',
      'sc04_two_account_isolation_and_revocation_invalidation',
      'sc07_managed_acp_submit_cancel_permission_replay_and_writer_fence',
    ],
  );
  assertRan(
    crateTests('nession-agent', ['--locked', '--lib', 'coding_agent::tests::routed_history_scope_resolver_dispatches_by_provider_id'], 300_000, env),
    ['coding_agent::tests::routed_history_scope_resolver_dispatches_by_provider_id'],
  );

  evidence.push({
    type: 'runtime',
    value: 'Exact merged SHA ' + sha +
      ' verified authenticated common Coding Agent MCP/WS route parity, static agy provider contract, and provider-keyed HistoryScopeResolver alongside Codex.',
  });
  return 'Authenticated common MCP/WS route parity and AGY provider composition verified on merged main.';
});
