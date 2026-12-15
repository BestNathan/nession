'use strict';
// #4904 SC-04: real private tmux end-to-end — stale global canary masking (-r),
// authorized Profile apply -> reapply -> clear restoring -r (not -u) so future
// panes never inherit stale global credentials, preserved TMUX/TMUX_PANE, and
// bare Native required pre-start refusal without send-keys fallback.
const { run, targetSha, checked, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const tmuxVer = checked('tmux', ['-V'], 5000).trim();
  const out = crateTests(
    'nession-agent',
    ['--test', 'integration', 'env_isolation_4904::sc04_real_private_tmux_mask_profile_clear_future_pane_and_prestart_failure'],
    900000,
    isolatedTmuxEnv('nession-4904-sc04'),
  );
  assertRan(out, [
    'env_isolation_4904::sc04_real_private_tmux_mask_profile_clear_future_pane_and_prestart_failure',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'post-merge ' + sha + ' (' + tmuxVer + '): real private tmux proved mask (-r) -> ' +
      'authorized NESSION_MCP_TOKEN apply -> reapply -> clear restores -r (never -u), ' +
      'future panes never inherit stale global canary, global env stays untouched, ' +
      'TMUX/TMUX_PANE preserved, and bare Native pre-start failure never falls back to send-keys',
  });
  return 'Real private tmux preserves -r masks across Profile clear and refuses pre-start send-keys fallback';
});
