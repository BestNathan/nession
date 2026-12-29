'use strict';
// #4825 SC-02 (4/4): the remaining hosting modes and the dispatch fence.
//
// - the release-pinned descriptor matrix: the captured v1.1.0 registration
//   payload is the fixture, unchanged contracts stay compatible, and changed
//   input/output/routing/owner claims are refused or isolated;
// - a superseded capability generation is refused before dispatch, and a
//   matching one can be answered;
// - standalone Server-routed and Agent-embedded hosts route the contributed
//   Tool to exactly the named Agent (the accepted #3778 host matrix);
// - the owning Agent executes the same contribution on its direct P2P surface,
//   including foreign-Agent and unadvertised-Tool refusal.
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  // Short prefix: the Acceptance run root already consumes most of the
  // platform Unix-socket path limit.
  const env = isolatedTmuxEnv('n4825h');

  const matrix = crateTests(
    'nession-server',
    ['--lib', 'extension_tools::tests::'],
    600_000,
    env,
  );
  assertRan(matrix, [
    'server::extension_tools::tests::the_release_pinned_v1_1_0_manifest_is_the_captured_artifact_payload',
    'server::extension_tools::tests::the_release_pinned_v1_1_0_target_serves_unchanged_tools_and_refuses_changed_ones',
    'server::extension_tools::tests::both_mixed_release_registration_orders_publish_one_catalog_and_evaluate_each_target',
    'server::extension_tools::tests::a_modern_caller_naming_the_approved_contract_is_refused_by_the_old_target',
    'server::extension_tools::tests::a_routing_only_change_is_incompatible',
    'server::extension_tools::tests::an_output_only_change_is_incompatible',
    'server::extension_tools::tests::a_different_owner_is_incompatible',
    'server::extension_tools::tests::a_malformed_claim_does_not_displace_another_agents_valid_capability',
  ]);

  const fence = crateTests(
    'nession-server',
    ['--lib', 'capability_generation'],
    300_000,
    env,
  );
  assertRan(fence, [
    'server::command_broker::tests::a_superseded_capability_generation_is_refused_before_dispatch',
    'server::command_broker::tests::a_matching_capability_generation_dispatches_and_can_be_answered',
    'server::command_broker::tests::a_capability_generation_without_a_connection_is_refused',
  ]);

  const hosts = crateTests('nession-workspace-tests',
    ['--test', 'integration', 'standalone::extension_tool_routes_to_the_named_agent_across_hosts'],
    540_000,
    env,
  );
  assertRan(hosts, [
    'standalone::extension_tool_routes_to_the_named_agent_across_hosts',
  ]);

  const direct = crateTests(
    'nession-agent',
    ['--test', 'integration', 'mcp::agent_p2p_mcp_tool_call_executes_its_own_contribution'],
    540_000,
    env,
  );
  assertRan(direct, [
    'mcp::agent_p2p_mcp_tool_call_executes_its_own_contribution',
  ]);

  evidence.push({
    type: 'runtime',
    value:
      sha + ': the captured v1.1.0 registration manifest is the checked-in fixture; the release-pinned ' +
      'matrix kept unchanged contracts compatible and refused changed input/output/routing/owner claims, ' +
      'while a malformed claim did not displace another Agent\'s valid capability',
  });
  evidence.push({
    type: 'runtime',
    value:
      sha + ': a superseded capability generation was refused before dispatch and a matching generation ' +
      'dispatched exactly once; standalone Server-routed, Agent-embedded and direct-Agent P2P hosts served ' +
      'the named owner and refused a foreign agent_id or an unadvertised Tool',
  });
  return 'The release-pinned descriptor matrix, the registration-generation fence and the standalone/Agent-hosted routing paths all match the per-Tool compatibility contract.';
});
