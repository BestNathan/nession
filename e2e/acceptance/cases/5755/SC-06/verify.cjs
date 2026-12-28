'use strict';
// #5755 SC-06: Advertised MCP nession_coding_agent_permissions (read-only) and
// nession_coding_agent_permission_respond (mutating) use the same canonical
// endpoint, explicit choice/operation ID, durable receipt, and safe refusal.
const { run, checked, targetSha } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  checked('cargo', ['test', '-p', 'nession-mcp', '--lib', 'annotations::tests::every_baseline_and_canonical_contribution_has_an_explicit_audit'], 180000);
  checked('cargo', ['test', '-p', 'nession-coding-agent', '--test', 'contract', 'published_mcp_inventory_is_derived_from_the_common_argument_types'], 180000);
  checked('cargo', ['test', '-p', 'nession-agent', '--test', 'coding_agent_permission_workflow', 'observer_dedupes_permission_attention_and_durable_receipts_prevent_double_reply'], 180000);
  evidence.push({
    type: 'runtime',
    value: `exact SHA ${sha}: MCP tool annotations, owner inventory contract (10 tools), and canonical permission query/respond receipt replay passed`,
  });
  return 'SC-06 verified via MCP catalog, annotation, and canonical endpoint receipt tests';
});
