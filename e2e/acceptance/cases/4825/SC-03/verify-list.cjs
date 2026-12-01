'use strict';
// #4825 SC-03 (2/3): distributed list semantics.
//
// A fully searched empty listing is ready; a partially unsupported page is a
// typed gap without a continuation cursor; a list with only unsupported sources
// is unavailable with coverage; a route-level NotFound is not an empty
// inventory. Stable fully covered pagination preserves deterministic order and
// source-qualified identity, a revision change or crafted cursor is refused,
// and the bounded retry never turns a permanent gap into a silent end.
const { run, targetSha, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const list = crateTests(
    'nession-mcp',
    ['--lib', 'distributed::tests::'],
    600_000,
  );
  assertRan(list, [
    'distributed::tests::a_fully_searched_empty_listing_is_ready_and_complete',
    'distributed::tests::an_unsupported_list_source_is_a_typed_gap_without_a_cursor',
    'distributed::tests::a_list_with_only_unsupported_sources_is_unavailable_with_coverage',
    'distributed::tests::a_route_level_not_found_list_source_is_not_an_empty_inventory',
    'distributed::tests::listing_merges_pages_stably_without_duplicates',
    'distributed::tests::a_multi_page_listing_follows_the_cursor_without_duplicates_or_loss',
    'distributed::tests::a_session_filtered_listing_terminates_when_an_agent_lacks_the_session',
    'distributed::tests::a_provider_listing_change_is_a_conflict_not_an_endless_retry',
    'distributed::tests::an_unavailable_agent_stays_in_the_cursor_instead_of_becoming_done',
    'distributed::tests::a_crafted_cursor_cannot_bypass_the_agent_bound',
    'distributed::tests::a_cursor_from_another_query_is_refused',
  ]);

  evidence.push({
    type: 'runtime',
    value:
      sha + ': a fully searched empty listing was ready and complete; an unsupported source was a typed ' +
      'gap, not an empty inventory and not a continuation cursor; only-unsupported was unavailable with ' +
      'coverage; merged pages kept (agent_id, resource_id) identity, newest-first deterministic order and ' +
      'no duplicates or losses; a provider revision change and a crafted/foreign cursor were refused, ' +
      'and a permanently unavailable source stayed recorded instead of becoming done',
  });
  return 'Distributed list pagination is bounded, source-qualified and coverage-truthful; unsupported, revision and cursor cases obey the contract instead of inventing completeness.';
});
