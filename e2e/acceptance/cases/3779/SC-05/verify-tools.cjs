'use strict';
// #3779 SC-05 (1/4): every Tool owns one target/selector-validation rule and
// one closed typed contract. A Tool that loses its guard or typed output cannot
// be hidden by the others. #4767 reduced the exposed surface to five Tools and
// moved the read Tools to explicit selectors, so this Case asserts the current
// contracts rather than the removed raw Transcript Tool.
//
// The Case owns several verifier steps because the single-verifier form
// exceeded the runner's per-process verification window once the Rust test
// profile was cold (#3779 acceptance run 44310361123). `result_policy:
// all-pass` keeps every step mandatory; this split changes no assertion.
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const tools = crateTests(
    'nession-claude-code',
    ['--lib', 'tools::nession_claude_'],
    600000,
    isolatedTmuxEnv('nession-3779-sc05-tools'),
  );
  assertRan(tools, [
    'tools::nession_claude_status::tests::a_foreign_agent_is_refused_not_observed_locally',
    'tools::nession_claude_status::tests::both_identity_fields_are_required_and_unexpected_keys_are_refused',
    'tools::nession_claude_enter::tests::a_foreign_target_is_refused',
    'tools::nession_claude_enter::tests::the_contract_requires_the_target_and_mode',
    'tools::nession_claude_submit::tests::a_foreign_target_is_refused_before_any_input',
    'tools::nession_claude_submit::tests::the_contract_requires_every_routing_and_content_field',
    'tools::nession_claude_list_conversations::tests::the_contract_is_a_resource_list_with_optional_agent_and_session',
    'tools::nession_claude_list_conversations::tests::conflicting_agent_and_session_locators_are_refused',
    'tools::nession_claude_get_conversation::tests::the_contract_advertises_the_resource_search_routing_and_optional_selectors',
    'tools::nession_claude_get_conversation::tests::no_selector_is_refused',
    'tools::nession_claude_get_conversation::tests::conflicting_agent_and_session_locators_are_refused',
  ]);
  evidence.push({
    type: 'runtime',
    value: 'exact SHA ' + sha + ': each of the five Claude Tools refused a contradictory/foreign target or invalid selector and advertised a closed typed input contract with its Unit-owned/resource output schema',
  });
  return 'each of the five Tools enforces its target/selector rule and closed typed contract';
});
