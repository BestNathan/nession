'use strict';
// #4930 SC-05: Session Tool ENV activation, deterministic PATH composition,
// conflict reporting, and Sandbox runtime mapping non-regression.
const {
  run,
  targetSha,
  crateTests,
  assertRan,
  isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const envOut = crateTests(
    'nession-agent',
    ['--lib', 'tmux::env::tests'],
    600_000,
    isolatedTmuxEnv('n4930s5e'),
  );
  assertRan(envOut, [
    'tmux::env::tests::env_baseline_sc03_lifecycle_clean_nested_parent_deleted_and_restart',
  ]);
  const sbxOut = crateTests(
    'nession-agent',
    ['--lib', 'sandbox_runtime::tests'],
    600_000,
    isolatedTmuxEnv('n4930s5s'),
  );
  assertRan(sbxOut, [
    'sandbox_runtime::tests::a_failed_cleanup_keeps_a_pending_identity_with_bounded_backoff',
  ]);
  const summary = `SC-05 verified Session Tool ENV PATH composition/restoration and Sandbox runtime isolation suites at ${sha.slice(0, 12)}`;
  evidence.push({ type: 'runtime', value: summary });
  return summary;
});
