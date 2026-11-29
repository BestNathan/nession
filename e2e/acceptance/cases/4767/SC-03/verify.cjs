'use strict';
// #4767 SC-03: with a real Server MCP endpoint and multiple registered Agent
// protocol connections advertising the same resource Tools, an agent_id-less
// call performs the bounded Server-coordinated search/listing; an explicit
// Agent never falls back; duplicate, incomplete and no-match outcomes stay
// distinct; and the reduced Tool inventory holds in the Agent-embedded host.
//
// The Cases only run source tests from the exact merged staging checkout. The
// Server test starts the real listener, authenticates a real MCP client, and
// drives real Agent WebSocket registrations; it does not run production.
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();

  const server = crateTests(
    'nession-server',
    ['--test', 'integration', 'embedded_mcp_coordinates_resource_reads_across_agents'],
    900_000,
  );
  assertRan(server, [
    'mcp::embedded_mcp_coordinates_resource_reads_across_agents',
  ]);

  const peer = crateTests(
    'nession-server',
    ['--test', 'integration', 'a_registered_agent_can_route_a_tool_call_through_the_server'],
    900_000,
  );
  assertRan(peer, [
    'mcp::a_registered_agent_can_route_a_tool_call_through_the_server',
  ]);

  const distributed = crateTests(
    'nession-mcp',
    ['--lib', 'distributed::tests::'],
    600_000,
  );
  assertRan(distributed, [
    'distributed::tests::a_unique_match_returns_the_owners_reply_with_complete_coverage',
    'distributed::tests::two_matches_are_an_explicit_ambiguity',
    'distributed::tests::no_match_with_an_unavailable_agent_is_incomplete_not_not_found',
    'distributed::tests::an_offline_agent_makes_a_no_match_search_incomplete',
    'distributed::tests::a_missing_fanout_outcome_is_partial_coverage_not_a_complete_search',
    'distributed::tests::an_owner_argument_refusal_is_not_reported_as_incomplete_coverage',
    'distributed::tests::cluster_discovery_unavailable_never_becomes_a_local_search',
    'distributed::tests::listing_merges_pages_stably_without_duplicates',
    'distributed::tests::a_multi_page_listing_follows_the_cursor_without_duplicates_or_loss',
    'distributed::tests::a_session_filtered_listing_terminates_when_an_agent_lacks_the_session',
    'distributed::tests::a_provider_listing_change_is_a_conflict_not_an_endless_retry',
    'distributed::tests::an_unavailable_agent_stays_in_the_cursor_instead_of_becoming_done',
    'distributed::tests::a_crafted_cursor_cannot_bypass_the_agent_bound',
    'distributed::tests::a_cursor_from_another_query_is_refused',
  ]);

  const routed = crateTests(
    'nession-mcp',
    ['--lib', 'catalog::tests::a_routed_resource_search_accepts_an_absent_agent_and_reports_cluster_unavailable'],
    600_000,
  );
  assertRan(routed, [
    'catalog::tests::a_routed_resource_search_accepts_an_absent_agent_and_reports_cluster_unavailable',
  ]);

  const legacy = crateTests(
    'nession-mcp',
    ['--lib', 'provider::tests::a_legacy_both_id_call_is_not_routed_by_the_session_hint'],
    600_000,
  );
  assertRan(legacy, [
    'provider::tests::a_legacy_both_id_call_is_not_routed_by_the_session_hint',
  ]);

  const malformed = crateTests(
    'nession-mcp',
    ['--lib', 'provider::tests::malformed_resource_search_arguments_are_refused_before_any_fanout'],
    600_000,
  );
  assertRan(malformed, [
    'provider::tests::malformed_resource_search_arguments_are_refused_before_any_fanout',
  ]);

  const agent = crateTests(
    'nession-agent',
    ['--test', 'integration', 'agent_mcp_exposes_the_claude_conversation_readers_without_a_raw_transcript'],
    900_000,
    isolatedTmuxEnv('nession-4767-sc03-agent'),
  );
  assertRan(agent, [
    'mcp::agent_mcp_exposes_the_claude_conversation_readers_without_a_raw_transcript',
  ]);

  const embedded = crateTests(
    'nession-agent',
    ['--lib', 'routing_tests::the_local_agent_is_never_reentered_and_a_standalone_has_no_remote_route'],
    600_000,
    isolatedTmuxEnv('nession-4767-sc03-routing'),
  );
  assertRan(embedded, [
    'server::mcp::routing_tests::the_local_agent_is_never_reentered_and_a_standalone_has_no_remote_route',
  ]);

  evidence.push({
    type: 'runtime',
    value:
      sha +
      ': a real Server MCP endpoint + two registered Agent WebSocket protocol connections resolved a unique id on both Agents, reported a duplicate as ambiguous with two candidates, kept an explicit agent-a read of a resource only agent-b held as not_found, turned an unavailable agent into an incomplete search rather than not_found, merged a stable newest-first listing across Agents, scoped an explicit listing to agent-b, and kept the Agent-embedded catalog at five Claude Tools with no raw transcript Tool',
  });
  return (
    'Server-coordinated resource lookup/listing is bounded and explicit across real Agent protocol connections: explicit Agents never fall back, duplicates are ambiguous, unavailable candidates are incomplete rather than absent, merge order and source-scoped pagination hold, and the Agent-embedded endpoint advertises the reduced five-Tool inventory'
  );
});
