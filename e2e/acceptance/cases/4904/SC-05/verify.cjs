'use strict';
// #4904 SC-05: native Bash and Zsh startup phase parity (including dynamic
// ZDOTDIR redirection and precmd hook preservation) plus canonical Sandbox
// target HOME/ZDOTDIR mapping (mapped/unmapped/missing) without Native downgrade.
// Runs both unit-target proofs in a single `--lib` invocation so the macOS
// runner does not compile the heavy integration test binary within the 600s
// per-verifier budget.
const { run, targetSha, checked, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const zshVer = checked('zsh', ['--version'], 5000).trim();
  const bashVer = checked('bash', ['--version'], 5000).split('\n')[0].trim();
  const out = crateTests(
    'nession-agent',
    ['--lib', 'sc05_'],
    900000,
    isolatedTmuxEnv('nession-4904-sc05'),
  );
  assertRan(out, [
    'tmux::env::tests::env_baseline_sc05_zsh_dynamic_zdotdir_and_bash_phases',
    'tmux::env::tests::env_baseline_4904_sc05_bash_zsh_native_parity_and_sandbox_mapping',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'post-merge ' + sha + ' (' + zshVer + '; ' + bashVer + '): real native Bash/Zsh ' +
      'controls matched adapted startup phases and dynamic ZDOTDIR without recursion, and ' +
      'canonical Sandbox target HOME/ZDOTDIR mapping handled mapped/unmapped/missing paths safely',
  });
  return 'Real Bash/Zsh native parity and Sandbox target HOME/ZDOTDIR mapping verified';
});
