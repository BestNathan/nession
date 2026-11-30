'use strict';
// #4729 SC-03: the child's initial process sees the two own-identity variables
// and, when declared, the two parent variables; a no-parent / same-name
// replacement sees none; ENV reapply cannot overwrite the reserved context.
const { run, targetSha, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const created = crateTests(
    'nession-agent',
    ['--lib', 'parent_create_tests'],
    300000,
    isolatedTmuxEnv('nession-4729-sc03-create'),
  );
  assertRan(created, [
    'tmux::manager::parent_create_tests::a_create_commits_and_exposes_the_declared_parent',
    'tmux::manager::parent_create_tests::no_parent_and_same_name_replacement_receive_no_stale_parent',
    'tmux::manager::parent_create_tests::env_reapply_cannot_overwrite_the_reserved_identity_context',
  ]);
  const reserved = crateTests(
    'nession-agent',
    ['--lib', 'tmux::env::tests'],
    300000,
    isolatedTmuxEnv('nession-4729-sc03-reserved'),
  );
  assertRan(reserved, [
    'tmux::env::tests::mcp_token_is_bindable_while_internal_identity_is_protected',
    'tmux::env::tests::reserved_policy_covers_runtime_keys_but_allows_path',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'nession-agent at exact SHA ' + sha + ': the real tmux initial environment ' +
      'carried NESSION_SESSION_ID/INSTANCE_ID and the two parent variables only ' +
      'for a declared parent; a no-parent replacement carried no parent value; ' +
      'an ENV reapply proposing all four keys left the Session-owned values ' +
      'unchanged and reported the reserved keys',
  });
  return 'Reserved own/parent identity context reaches the initial process and survives ENV reapply';
});
