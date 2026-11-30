'use strict';
// #4729 SC-02: both existing MCP create Tools forward the same typed parent and
// require the Agent-confirmed value; the Server Project create route persists it
// and the existing Server list (including the Project membership) reads it back.
// A direct route declares the reference without claiming remote verification.
const { run, targetSha, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const tools = crateTests(
    'nession-mcp',
    ['--lib', 'nession_agent_create_session'],
    300000,
    isolatedTmuxEnv('nession-4729-sc02-tools'),
  );
  assertRan(tools, [
    'tools::nession_agent_create_session::tests::it_forwards_and_confirms_a_declared_parent',
    'tools::nession_agent_create_session::tests::a_requested_parent_missing_from_the_reply_is_a_partial_failure',
    'tools::nession_agent_create_session::tests::malformed_and_self_parents_are_refused_before_the_backend',
  ]);
  const project = crateTests(
    'nession-mcp',
    ['--lib', 'nession_server_project_session'],
    300000,
    isolatedTmuxEnv('nession-4729-sc02-project'),
  );
  assertRan(project, [
    'tools::nession_server_project_session_create::tests::it_forwards_and_confirms_a_declared_parent',
    'tools::nession_server_project_session_create::tests::an_unconfirmed_parent_is_a_partial_outcome',
    'tools::nession_server_project_session_list::tests::it_projects_the_declared_parent_association',
  ]);
  const lists = crateTests(
    'nession-mcp',
    ['--lib', 'it_projects_the_declared_parent'],
    300000,
    isolatedTmuxEnv('nession-4729-sc02-lists'),
  );
  assertRan(lists, [
    'tools::nession_agent_list_sessions::tests::it_projects_the_declared_parent_with_the_incarnation',
    'tools::nession_server_project_session_list::tests::it_projects_the_declared_parent_association',
  ]);
  const server = crateTests(
    'nession-server',
    ['--lib', 'server_session_create_v1'],
    300000,
    isolatedTmuxEnv('nession-4729-sc02-server'),
  );
  assertRan(server, [
    'server::handler::tests::server_session_create_v1::session_create_forwards_and_confirms_a_declared_parent',
    'server::handler::tests::server_session_create_v1::project_create_commits_the_parent_and_the_existing_list_projects_it',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'nession-mcp and nession-server at exact SHA ' + sha + ': both existing MCP ' +
      'create Tools forwarded the same typed parent and treated an unconfirmed ' +
      'value as a partial outcome; Project create persisted the association and ' +
      'the existing Server list returned the child with the same parent, ' +
      'instance and project_id; both list Tools projected the parent',
  });
  return 'Every supported create host preserves the declared parent and the existing lists read the committed incarnation';
});
