'use strict';
// #4729 SC-02: at the owning Agent, a create with a declared cross-Agent parent
// commits that exact reference with the new incarnation, exposes it through the
// existing list, and a no-parent create remains valid.
const { run, targetSha, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const out = crateTests(
    'nession-agent',
    ['--lib', 'parent_create_tests'],
    300000,
    isolatedTmuxEnv('nession-4729-sc02-agent'),
  );
  assertRan(out, [
    'tmux::manager::parent_create_tests::a_create_commits_and_exposes_the_declared_parent',
    'tmux::manager::parent_create_tests::no_parent_and_same_name_replacement_receive_no_stale_parent',
    'tmux::manager::parent_create_tests::malformed_and_self_parents_are_refused_before_creation',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'nession-agent at exact SHA ' + sha + ': a real private tmux create with a ' +
      'declared parent committed the exact (session_id, instance_id) pair on the ' +
      'child incarnation; the existing list reported the same parent and child ' +
      'instance; a no-parent create and a same-name replacement reported none',
  });
  return 'The owning Agent commits the parent to the exact child incarnation and the existing list reads it back';
});
