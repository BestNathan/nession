'use strict';
// #4729 SC-04: duplicate-name refusal, create failure/compensation, Agent
// restart cache preservation, parent deletion/replacement isolation and the
// explicit unsupported-peer outcome are proven at their owning boundaries.
const { run, targetSha, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const recovery = crateTests(
    'nession-agent',
    ['--lib', 'create_recovery_tests'],
    300000,
    isolatedTmuxEnv('nession-4729-sc04-recovery'),
  );
  assertRan(recovery, [
    'tmux::manager::create_recovery_tests::a_pre_existing_same_named_session_is_not_touched',
    'tmux::manager::create_recovery_tests::a_cancelled_create_removes_a_session_it_can_prove_it_created',
    'tmux::manager::create_recovery_tests::a_cancelled_create_that_cannot_prove_ownership_leaves_the_session_and_says_so',
    'tmux::manager::create_recovery_tests::a_fallback_create_that_cannot_deliver_the_token_reports_the_session_it_left',
  ]);
  const registry = crateTests(
    'nession-server',
    ['--lib', 'parent_association_is_preserved'],
    300000,
    isolatedTmuxEnv('nession-4729-sc04-registry'),
  );
  assertRan(registry, [
    'registry::session::tests::parent_association_is_preserved_for_same_incarnation_and_never_inherited',
  ]);
  const database = crateTests(
    'nession-server',
    ['--lib', 'session_parent_is_cached'],
    300000,
    isolatedTmuxEnv('nession-4729-sc04-db'),
  );
  assertRan(database, ['db::tests::session_parent_is_cached_with_its_incarnation']);
  const partial = crateTests(
    'nession-server',
    ['--lib', 'server_session_create_v1'],
    300000,
    isolatedTmuxEnv('nession-4729-sc04-partial'),
  );
  assertRan(partial, [
    'server::handler::tests::server_session_create_v1::a_requested_parent_the_agent_does_not_confirm_is_a_partial_failure',
    'server::handler::tests::server_session_create_v1::session_create_refuses_a_known_parent_incarnation_mismatch',
    'server::handler::tests::server_session_create_v1::session_create_refuses_malformed_and_self_parents_before_side_effects',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': duplicate-name creates touched nothing and ' +
      'identity-guarded compensation removed only provable own Sessions; the ' +
      'Server cache preserved the parent for the same incarnation across a ' +
      'partial report/refresh and inherited nothing into a replacement; a ' +
      'known incarnation mismatch, malformed/self reference and an Agent that ' +
      'did not confirm a requested parent were explicit refusals/partial ' +
      'outcomes, never silent success',
  });
  return 'The association is committed to exactly the child incarnation or the operation reports a safe failure';
});
