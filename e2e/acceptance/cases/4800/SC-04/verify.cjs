'use strict';
// #4800 SC-04: real private tmux stale-global canary masking (-r removal marker
// + pre-start suppression) without mutating global tmux state, plus SDK
// pre-start failure / ambiguous create / required future-pane replay guards.
const { run, targetSha, checked, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  checked('tmux', ['-V'], 5000);
  const tmuxOut = crateTests(
    'nession-tmux',
    ['--lib', 'ops::tests::new_session_'],
    600000,
    isolatedTmuxEnv('nession-4800-sc04-sdk'),
  );
  assertRan(tmuxOut, [
    'ops::tests::new_session_with_required_prestart_never_falls_back_to_send_keys',
    'ops::tests::new_session_legacy_fallback_refuses_retry_when_session_already_exists',
    'ops::tests::new_session_required_future_pane_key_failure_fails_create',
  ]);
  const agentOut = crateTests(
    'nession-agent',
    ['--test', 'tmux_runtime', 'tmux::env::tests::env_baseline_sc04_'],
    900000,
    isolatedTmuxEnv('nession-4800-sc04-agent'),
  );
  assertRan(agentOut, [
    'tmux::env::tests::env_baseline_sc04_stale_global_canary_masked_on_initial_and_future_panes',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'staging ' + sha + ': real private tmux verified stale global NESSION_MCP_TOKEN ' +
      'canary was masked via -r without mutating tmux global env, explicit Profile ' +
      'binding still delivered authorized NESSION_MCP_TOKEN, and SDK required pre-start ' +
      'and future-pane contracts refused send-keys fallback and ambiguous retries',
  });
  return 'Stale tmux global canaries are masked and pre-start failures never inject send-keys';
});
