'use strict';
// #4825 SC-03 (1/3): distributed search semantics.
//
// Every in-scope candidate is accounted for in typed coverage; an explicit
// target never falls back; a unique answer, an all-not-found complete search,
// a pending owner, an unsupported route, an offline Agent, an owner error and a
// missing fan-out outcome are distinct results. A route-level NotFound is a
// capability gap, never resource absence.
const { run, targetSha, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const search = crateTests(
    'nession-mcp',
    ['--lib', 'distributed::tests::'],
    600_000,
  );
  assertRan(search, [
    'distributed::tests::a_unique_match_returns_the_owners_reply_with_complete_coverage',
    'distributed::tests::two_matches_are_an_explicit_ambiguity',
    'distributed::tests::all_not_found_with_full_coverage_is_an_authoritative_absence',
    'distributed::tests::an_unsupported_route_is_a_coverage_gap_not_resource_absence',
    'distributed::tests::a_route_level_not_found_is_unsupported_not_a_missing_resource',
    'distributed::tests::all_unsupported_candidates_are_incomplete_not_not_found',
    'distributed::tests::no_match_with_an_unavailable_agent_is_incomplete_not_not_found',
    'distributed::tests::an_offline_agent_makes_a_no_match_search_incomplete',
    'distributed::tests::a_pending_owner_answer_preserves_its_source_and_coverage',
    'distributed::tests::an_owner_argument_refusal_is_not_reported_as_incomplete_coverage',
    'distributed::tests::a_missing_fanout_outcome_is_partial_coverage_not_a_complete_search',
    'distributed::tests::cluster_discovery_unavailable_never_becomes_a_local_search',
  ]);

  evidence.push({
    type: 'runtime',
    value:
      sha + ': a unique match keeps its source and complete coverage; the same id on two Agents is ' +
      'ambiguous with source-qualified candidates; all-not-found with complete coverage is not_found; ' +
      'unsupported routes and all-unsupported candidates are typed incomplete answers; an offline Agent, ' +
      'an owner pending/error, a rejected argument and a missing fan-out outcome each stay distinct and ' +
      'never become authoritative absence',
  });
  return 'Distributed search reports truthful per-Agent coverage and never converts a missing Tool, an offline node or an incomplete fan-out into a global not_found.';
});
