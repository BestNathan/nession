'use strict';
// #4800 SC-03: real isolated Agent+tmux+zsh lifecycle — clean launch persists
// Agent-owned DefaultHome provenance, survives parent Session deletion and
// nested contaminated Agent restart without spurious Unknown degradation, and
// preserves unrelated Session state/bindings.
const { run, targetSha, checked, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  checked('zsh', ['--version'], 5000);
  checked('tmux', ['-V'], 5000);
  const out = crateTests(
    'nession-agent',
    ['--test', 'tmux_runtime', 'tmux::env::tests::env_baseline_sc03_'],
    900000,
    isolatedTmuxEnv('nession-4800-sc03'),
  );
  assertRan(out, [
    'tmux::env::tests::env_baseline_sc03_lifecycle_clean_nested_parent_deleted_and_restart',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'staging ' + sha + ': real isolated tmux+zsh lifecycle proved clean Agent launch ' +
      'persisted DefaultHome provenance, survived parent Session deletion and nested ' +
      'contaminated Agent restart via AgentRecord without spurious Unknown warnings, ' +
      'gave child Sessions distinct adapters, and preserved unrelated Session bindings',
  });
  return 'Agent-owned baseline survives parent deletion and nested restart on real tmux+zsh';
});
