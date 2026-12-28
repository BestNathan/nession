'use strict';
// #5755 SC-03: Managed PTY recognized prompt guard, held-lease/fingerprint/
// ambiguous zero-write refusal, startup prompt separation, terminal resolution
// reconciliation, and headless ACP unavailable fallback.
const { run, checked, targetSha } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  checked('cargo', ['test', '-p', 'nession-agy', 'classify_permission_prompt_separates_startup_recognized_and_ambiguous'], 180000);
  checked('cargo', ['test', '-p', 'nession-agy', 'agy_pty_driver_permission_guard_enforces_fingerprint_lease_and_readback'], 180000);
  checked('cargo', ['test', '-p', 'nession-agent', '--test', 'coding_agent_permission_workflow', 'observer_dedupes_permission_attention_and_durable_receipts_prevent_double_reply'], 180000);
  evidence.push({
    type: 'runtime',
    value: `exact SHA ${sha}: AGY PTY permission classifier separation, fingerprint+lease guard, AlreadyResolved reconciliation, and ambiguous zero-write refusal passed`,
  });
  return 'SC-03 verified via isolated AGY PTY permission guard tests';
});
