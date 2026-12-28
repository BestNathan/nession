'use strict';
// #5755 SC-01: AGY ACP permission event registers structured choices and exact
// request; Claude stream-json and Codex App Server translate honestly; one
// correlated pending permission/attention for one request, unrelated kept.
const { run, checked, targetSha } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  checked('cargo', ['test', '-p', 'nession-agent', '--test', 'coding_agent_permission_workflow', 'agy_acp_permission_registers_structured_choices_redacts_secrets_and_verifies_reply'], 180000);
  checked('cargo', ['test', '-p', 'nession-agent', '--test', 'coding_agent_permission_workflow', 'claude_stream_json_permission_translates_and_refuses_unknown_choice'], 180000);
  checked('cargo', ['test', '-p', 'nession-agent', '--test', 'coding_agent_permission_workflow', 'observer_dedupes_permission_attention_and_durable_receipts_prevent_double_reply'], 180000);
  checked('cargo', ['test', '-p', 'nession-coding-agent', 'unified_native_permission_lifecycle_cas_replay_unknown_and_supersession'], 180000);
  evidence.push({
    type: 'runtime',
    value: `exact SHA ${sha}: AGY ACP structured permission registration + secret redaction, Claude stream-json permission translation, fallback supersession, and single correlated attention row passed`,
  });
  return 'SC-01 verified via isolated provider/observer/service permission tests';
});
