'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const agentTests = [
    'ai_context::tests::unobservable_home_refuses_without_falling_back_to_daemon_home',
    'ai_context::tests::distinct_homes_yield_distinct_context_keys_and_instance_ids',
    'ai_context::tests::preview_token_store_enforces_incarnation_context_and_ttl',
    'skills::tests::sc02_home_isolation_shared_context_and_no_project_scan',
    'skills::tests::sc02_same_name_identical_content_does_not_falsely_merge',
    'skills::tests::sc02_partial_adapter_error_is_distinct_from_empty',
    'mcp_config::tests::sc02_no_false_same_name_merge_and_no_project_scan',
  ];
  const agentOut = checked(
    'cargo',
    ['test', '-p', 'nession-agent', '--lib', '--', ...agentTests],
    600000,
    { CARGO_BUILD_JOBS: '2' },
  );
  assertRan(agentOut, agentTests);

  const serverTests = [
    'server_ai_resources_v1::server_ai_resources_v1_enforces_auth_incarnation_online_and_manifest',
  ];
  const serverOut = checked(
    'cargo',
    ['test', '-p', 'nession-server', '--lib', '--', ...serverTests],
    600000,
    { CARGO_BUILD_JOBS: '2' },
  );
  assertRan(serverOut, serverTests);

  evidence.push({
    type: 'runtime',
    value: sha + ': ' + agentTests.length + ' agent + ' + serverTests.length + ' server incarnation/isolation/grouping/partial-error tests passed.',
  });
  return 'Server incarnation/manifest routing, isolated HOME scoping, no project scan, no false same-name merge, partial errors distinct from empty, and preview expiry verified.';
});
