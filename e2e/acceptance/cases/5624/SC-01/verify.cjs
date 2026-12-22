'use strict';

const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = isolatedTmuxEnv('nession-5624-sc01');

  assertRan(
    crateTests('nession-agy', ['--locked', '--test', 'account_manager_5624'], 300_000, env),
    [
      'sc01_discovery_without_session_ignores_unauthorized_roots_and_converges_on_overflow_and_restart',
      'sc02_identity_dedupe_unknown_separation_switch_isolation_and_idempotent_legacy_migration',
      'sc03_security_rejections_tombstone_non_resurrection_and_redaction',
      'sc04_managed_acp_binding_fail_closed_isolation_writer_fence_and_no_live_swap',
      'sc06_protocol_v1_backward_compatibility_and_additive_discovery_fields',
    ],
  );
  assertRan(
    crateTests('nession-agy', ['--locked', '--test', 'accounts_contract'], 300_000, env),
    [
      'sc02_token_create_atomic_replace_refresh_restart_and_negative_security_checks',
      'sc04_authorized_capability_list_enroll_remove_in_use_refusal_and_non_secret_output',
      'unified_token_reconcile_and_isolated_staging_contract',
    ],
  );

  evidence.push({
    type: 'runtime',
    value: 'Exact SHA ' + sha +
      ' verified synthetic authorized-root discovery without Session/alias, unauthorized-root exclusion, atomic replacement, watcher overflow recovery, restart convergence, identity separation, tombstones, Managed ACP fail-closed binding, and v1 compatibility.',
  });
  return 'Discovery-first AGY Account Manager runtime Case (SC-01) verified on exact SHA ' + sha + '.';
});
