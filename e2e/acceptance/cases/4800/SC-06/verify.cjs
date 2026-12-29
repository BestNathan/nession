'use strict';
// #4800 SC-06: real Session ENV lifecycle with synthetic image defaults and
// path_prepend composition, apply/clear restoration to exact pre-binding values,
// target HOME resolution, and Agent provenance invariance.
const { run, targetSha, checked, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  checked('tmux', ['-V'], 5000);
  const out = crateTests(
    'nession-agent',
    ['--test', 'tmux_runtime', 'tmux::env::tests::env_baseline_sc06_'],
    900000,
    isolatedTmuxEnv('nession-4800-sc06'),
  );
  assertRan(out, [
    'tmux::env::tests::env_baseline_sc06_image_path_restoration_and_provenance_invariance',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'staging ' + sha + ': real private tmux verified Session ENV apply/clear ' +
      'restored exact pre-binding image defaults and composed path_prepend values ' +
      'while keeping Agent env-baseline.json provenance unchanged',
  });
  return 'Session ENV clear restores exact pre-binding image/PATH baseline and leaves Agent provenance intact';
});
