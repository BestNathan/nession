'use strict';
// #4904 SC-03: real isolated Agent lifecycle — clean host persistence,
// nested restart from a contaminated parent Session Profile (proxy/model/
// credential/PATH canaries), child initial+future pane isolation, authorized
// toolchain preservation, unrelated Session invariance, and Unknown degradation.
const { run, targetSha, checked, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const tmuxVer = checked('tmux', ['-V'], 5000).trim();
  const out = crateTests(
    'nession-agent',
    ['--test', 'integration', 'env_isolation_4904::sc03_real_agent_lifecycle_nested_restart_isolation'],
    900000,
    isolatedTmuxEnv('nession-4904-sc03'),
  );
  assertRan(out, [
    'env_isolation_4904::sc03_real_agent_lifecycle_nested_restart_isolation',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'post-merge ' + sha + ' (' + tmuxVer + '): real isolated Agent+tmux lifecycle proved ' +
      'nested restart from contaminated parent Profile stripped HTTP_PROXY/MODEL/OPENAI_API_KEY ' +
      'and contaminated PATH on initial and future panes, preserved authorized toolchain PATH ' +
      'and env-baseline.json provenance, left unrelated Session unchanged, and degraded Unknown safely',
  });
  return 'Real isolated nested Agent restart strips parent Profile canaries and preserves provenance';
});
