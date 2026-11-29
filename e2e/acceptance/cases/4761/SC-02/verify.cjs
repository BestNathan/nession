'use strict';
// #4761 SC-02: one Project-context create with initial metadata in an isolated
// real Server + Agent + tmux fixture commits that context to the same
// incarnation as the confirmed Project association. Immediate Get, Agent list
// and Project list agree, a fresh metadata store reads the record back
// (restart durability), no follow-up update is needed, and an omitted metadata
// object preserves the pre-#4761 behavior. The Managed route is exercised with
// the existing safe Server/Agent managed fixture: the normalized context rides
// the canonical Agent payload and the reply reports the committed record.
const { run, targetSha, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = isolatedTmuxEnv('nession-4761-sc02');

  const unit = crateTests(
    'nession-mcp',
    ['--lib', 'tools::nession_server_project_session_create::tests::'],
    600_000,
    env,
  );
  assertRan(unit, [
    'tools::nession_server_project_session_create::tests::initial_metadata_is_normalized_forwarded_and_reported',
    'tools::nession_server_project_session_create::tests::metadata_coexists_with_explicit_env_and_a_managed_target',
    'tools::nession_server_project_session_create::tests::omitted_metadata_preserves_the_existing_create',
    'tools::nession_server_project_session_create::tests::the_success_schema_publishes_the_committed_identity_and_context',
  ]);

  const runtime = crateTests(
    'nession-mcp',
    [
      '--test',
      'integration',
      'standalone::project_context_sessions_use_server_association_and_real_agent_runtime',
    ],
    900_000,
    env,
  );
  assertRan(runtime, [
    'standalone::project_context_sessions_use_server_association_and_real_agent_runtime',
  ]);

  // Managed target: the existing server handler fixture proves the canonical
  // Server -> Agent payload carries the normalized context and the reply
  // reports the Agent's committed record and instance.
  const managed = crateTests(
    'nession-server',
    ['--lib', 'managed_create_forwards_and_confirms_initial_metadata'],
    600_000,
    env,
  );
  assertRan(managed, [
    'server::handler::tests::server_session_managed_v1::managed_create_forwards_and_confirms_initial_metadata',
  ]);

  // The Server-embedded MCP host uses the same canonical Server route.
  const embedded = crateTests(
    'nession-server',
    ['--test', 'integration', 'mcp::embedded_mcp_project_tools_use_server_ownership'],
    600_000,
    env,
  );
  assertRan(embedded, [
    'mcp::embedded_mcp_project_tools_use_server_ownership',
  ]);

  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': one Project-context Existing create with title/description/tags ' +
      'in a real Server + Agent + tmux fixture returned the confirmed project_id, committed ' +
      'revision-1 metadata and authoritative instance_id; immediate Get (read twice), the Agent ' +
      'list summary and the Project-scoped list agreed; a fresh metadata store read the same ' +
      'record after the create, proving restart durability with no follow-up update call',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': an omitted metadata object kept the previous Project create ' +
      'shape and a confirmed revision-0 record, so no metadata was fabricated from the input',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': the supported Managed Project creation fixture received the ' +
      'normalized initial metadata on the canonical server.session.create -> agent.session.create ' +
      'payload and returned the Agent-committed metadata and instance identity; the ' +
      'Server-embedded MCP host returned the same committed context through the same route',
  });
  return 'A single Project create commits the requested metadata to the same confirmed incarnation, observed immediately and across a metadata-store restart';
});
