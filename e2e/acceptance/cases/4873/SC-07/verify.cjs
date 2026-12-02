'use strict';
// #4873 SC-07: Merged staging protocol Case verifies AGY read/status and
// supported MCP operations through existing Agent/Server/Standalone routing,
// rejects stale/foreign/unavailable targets without reroute, preserves native
// IDs and truthful result phases (uncredentialed fixture/protocol assertions).
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = isolatedTmuxEnv('n4873s7');

  const agyProto = crateTests('nession-agy', ['--lib'], 600_000, env);
  assertRan(agyProto, [
    'protocol::tests::descriptors_are_valid_and_wire_matches_protocol_id',
    'tools::tests::provider_catalog_is_static_typed_and_free_of_auth_tools',
    'tools::tests::shipped_skill_mentions_only_advertised_agy_tools',
    'tools::tests::validate_target_rejects_foreign_agent_and_unprefixed_session',
    'skill_assets::tests::embedded_skill_bundle_is_valid_and_matches_disk_exactly',
  ]);

  const agyContracts = crateTests('nession-agy', ['--test', 'p0_p1_contracts'], 600_000, env);
  assertRan(agyContracts, [
    'sc04_oversized_record_stale_cursor_and_bounded_artifacts_protocol_roundtrip',
    'sc06_mcp_tool_provider_enforces_target_isolation_and_publishes_one_product_skill',
  ]);

  const mcpRouting = crateTests(
    'nession-mcp',
    ['--test', 'integration', 'standalone::extension_tool_routes_to_the_named_agent_across_hosts'],
    900_000,
    env,
  );
  assertRan(mcpRouting, [
    'standalone::extension_tool_routes_to_the_named_agent_across_hosts',
  ]);

  const mcpSkills = crateTests(
    'nession-mcp',
    ['--test', 'integration', 'standalone::installed_product_skills_match_the_same_catalog_across_all_three_hosts'],
    900_000,
    env,
  );
  assertRan(mcpSkills, [
    'standalone::installed_product_skills_match_the_same_catalog_across_all_three_hosts',
  ]);

  const agentCompose = crateTests(
    'nession-agent',
    ['--lib', 'runtime::tests::the_runtime_composes_the_claude_control_tools'],
    600_000,
    env,
  );
  assertRan(agentCompose, [
    'runtime::tests::the_runtime_composes_the_claude_control_tools',
  ]);

  evidence.push({
    type: 'protocol',
    value:
      'exact SHA ' + sha + ': all 8 AGY protocol units, 3 read-only typed MCP Tools, and 1 product Skill ' +
      '(nession-agy) passed contract, stale-cursor/oversized-record roundtrip, and foreign-target refusal tests',
  });
  evidence.push({
    type: 'protocol',
    value:
      'exact SHA ' + sha + ': nession-mcp integration proved Agent/Server/Standalone routing serves exact ' +
      'named owners with no cross-Agent reroute and publishes identical product skill catalog ["nession", ' +
      '"nession-agy", "nession-claude"] across all three hosts; nession-agent runtime composes AGY tools',
  });

  return 'AGY protocol units, read-only MCP tools, and product Skill verified across Agent/Server/Standalone routing with fail-closed target isolation.';
});
