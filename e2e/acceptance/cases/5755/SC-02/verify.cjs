'use strict';
// #5755 SC-02: single-winner CAS, idempotent replay, invalid/stale/unauthorized
// zero writes, readback confirmation, and lost-ACK unknown pending reconcile.
const { run, checked, targetSha } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  checked('cargo', ['test', '-p', 'nession-coding-agent', 'unified_native_permission_lifecycle_cas_replay_unknown_and_supersession'], 180000);
  checked('cargo', ['test', '-p', 'nession-agent', '--test', 'coding_agent_permission_workflow', 'agy_acp_eof_after_reply_reports_unknown_never_fake_success'], 180000);
  checked('cargo', ['test', '-p', 'nession-agent', '--test', 'coding_agent_permission_workflow', 'observer_dedupes_permission_attention_and_durable_receipts_prevent_double_reply'], 180000);
  evidence.push({
    type: 'runtime',
    value: `exact SHA ${sha}: single-winner permission CAS, idempotent replay, conflicting fingerprint refusal, invalid choice zero-write, and EOF-after-reply Unknown outcome passed`,
  });
  return 'SC-02 verified via isolated permission CAS, replay, and readback tests';
});
