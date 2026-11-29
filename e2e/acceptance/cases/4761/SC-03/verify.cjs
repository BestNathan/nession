'use strict';
// #4761 SC-03: invalid input and unsupported peers are refused before side
// effects; a create whose Agent cannot confirm the requested metadata or
// Project binding is an explicit readback-before-retry partial outcome; a
// duplicate name or same-name replacement never mutates the live incarnation.
// The Agent owner's #4081 identity-guarded rollback/fencing tests remain the
// canonical failure-recovery proof reused by this route.
const { run, targetSha, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = isolatedTmuxEnv('nession-4761-sc03');

  const unit = crateTests(
    'nession-mcp',
    ['--lib', 'tools::nession_server_project_session_create::tests::'],
    600_000,
    env,
  );
  assertRan(unit, [
    'tools::nession_server_project_session_create::tests::invalid_initial_metadata_is_refused_before_the_backend',
    'tools::nession_server_project_session_create::tests::owner_written_or_unknown_metadata_fields_are_refused',
    'tools::nession_server_project_session_create::tests::a_requested_metadata_that_the_peer_does_not_confirm_is_a_partial_outcome',
    'tools::nession_server_project_session_create::tests::a_different_committed_metadata_is_not_reported_as_the_requested_context',
    'tools::nession_server_project_session_create::tests::an_unconfirmed_project_association_is_not_reported_as_success',
    'tools::nession_server_project_session_create::tests::an_ambiguous_create_with_metadata_requires_readback_before_retry',
  ]);

  const server = crateTests(
    'nession-server',
    ['--lib', 'server::handler::tests::server_session_create_v1'],
    600_000,
    env,
  );
  assertRan(server, [
    'server::handler::tests::server_session_create_v1::project_session_create_refuses_invalid_initial_metadata_before_the_agent',
    'server::handler::tests::server_session_create_v1::project_session_create_with_unconfirmed_metadata_is_a_partial_outcome',
  ]);

  const managed = crateTests(
    'nession-server',
    ['--lib', 'managed_create_with_unconfirmed_metadata_is_a_partial_outcome'],
    600_000,
    env,
  );
  assertRan(managed, [
    'server::handler::tests::server_session_managed_v1::managed_create_with_unconfirmed_metadata_is_a_partial_outcome',
  ]);

  const managedPeer = crateTests(
    'nession-server',
    ['--lib', 'a_managed_success_without_a_workspace_is_a_partial_outcome'],
    600_000,
    env,
  );
  assertRan(managedPeer, [
    'server::handler::tests::server_session_managed_v1::a_managed_success_without_a_workspace_is_a_partial_outcome',
  ]);

  // The same real fixture also exercises a duplicate-name Project create: the
  // refusal leaves the live incarnation and its committed record unchanged.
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

  // The Agent owner remains the single writer of the committed record. These
  // tests are the existing #4081 rollback/fencing contract this route reuses.
  const owner = crateTests(
    'nession-agent',
    ['--lib', 'metadata_create_tests'],
    600_000,
    env,
  );
  assertRan(owner, [
    'tmux::manager::metadata_create_tests::a_duplicate_name_refusal_leaves_the_existing_metadata_intact',
    'tmux::manager::metadata_create_tests::a_metadata_failure_removes_the_new_session_and_binding_state',
  ]);

  const fencing = crateTests(
    'nession-agent',
    ['--lib', 'initial_metadata_is_fenced_to_the_incarnation_it_was_created_with'],
    600_000,
    env,
  );
  assertRan(fencing, [
    'session::metadata::tests::initial_metadata_is_fenced_to_the_incarnation_it_was_created_with',
  ]);

  const route = crateTests(
    'nession-agent',
    [
      '--test',
      'integration',
      'server::integration_session_create_rejects_invalid_initial_metadata_before_side_effects',
    ],
    600_000,
    env,
  );
  assertRan(route, [
    'server::integration_session_create_rejects_invalid_initial_metadata_before_side_effects',
  ]);

  // An Agent that cannot honour a Managed create refuses it instead of
  // silently creating a Native Session that the Server would record as ready.
  const peer = crateTests(
    'nession-agent',
    ['--lib', 'a_managed_create_without_a_sandbox_runtime_is_refused_not_created_native'],
    600_000,
    env,
  );
  assertRan(peer, [
    'connection::server_client::tests::a_managed_create_without_a_sandbox_runtime_is_refused_not_created_native',
  ]);

  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': invalid/owner-written metadata was refused before the backend; ' +
      'an unsupported peer or unconfirmed/malformed/foreign committed record produced an ' +
      'explicit partial outcome naming the created Session and requiring readback, never a ' +
      'successful create with the field silently dropped',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': the real Server + Agent duplicate-name Project create was refused ' +
      'and the live incarnation kept its instance identity and revision-1 metadata; the Agent ' +
      'owner tests prove metadata-write failure removes only the attempt\'s Session/binding and ' +
      'same-name recreation is fenced to its own incarnation',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': a Managed create on an Agent without a Sandbox runtime was refused ' +
      'with no tmux Session created, and a Managed success that did not confirm the prepared ' +
      'workspace was a partial outcome with the context marked failed, closing the previous ' +
      'silent Native fallback for the relayed managed payload',
  });
  return 'Duplicate, invalid, unsupported-peer and partial Project creates fail truthfully without mutating a foreign or live incarnation';
});
