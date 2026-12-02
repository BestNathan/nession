'use strict';
// #4800 SC-05: native zsh/bash phase fixtures — dynamic ZDOTDIR change in
// .zshenv drives later startup phases once each while keeping __nession_env_sync
// precmd hook intact, plus bash reentrancy and prompt sync non-regression.
const { run, targetSha, checked, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  checked('zsh', ['--version'], 5000);
  checked('bash', ['--version'], 5000);
  const out = crateTests(
    'nession-agent',
    ['--lib', 'tmux::env::tests::env_baseline_sc05_'],
    900000,
    isolatedTmuxEnv('nession-4800-sc05'),
  );
  assertRan(out, [
    'tmux::env::tests::env_baseline_sc05_zsh_dynamic_zdotdir_and_bash_phases',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'staging ' + sha + ': real native zsh verified user .zshenv dynamic ZDOTDIR ' +
      'redirection drove .zprofile/.zshrc/.zlogin once each while preserving the ' +
      '__nession_env_sync precmd hook without recursion',
  });
  return 'Generated zsh/bash adapters preserve native startup phases and dynamic ZDOTDIR';
});
