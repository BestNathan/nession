'use strict';
// #4904 SC-06: canonical SessionManager create/apply/clear lifecycle with
// synthetic prepared ImageRuntimeEnvironment (defaults + path_prepend),
// Agent restart over durable state, failed materialization fail-closed guard,
// protected mask preservation, and Agent provenance invariance.
const { run, targetSha, checked, crateTests, assertRan, isolatedTmuxEnv } =
  require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const tmuxVer = checked('tmux', ['-V'], 5000).trim();
  const out = crateTests(
    'nession-agent',
    ['--test', 'integration', 'env_isolation_4904::sc06_canonical_session_manager_image_path_lifecycle_and_restart'],
    900000,
    isolatedTmuxEnv('nession-4904-sc06'),
  );
  assertRan(out, [
    'env_isolation_4904::sc06_canonical_session_manager_image_path_lifecycle_and_restart',
  ]);
  evidence.push({
    type: 'runtime',
    value:
      'post-merge ' + sha + ' (' + tmuxVer + '): canonical SessionManager create with ' +
      'prepared image defaults/path_prepend, Profile override, Agent restart, and clear ' +
      'restored exact image defaults and composed PATH while preserving -r mask and provenance',
  });
  return 'Canonical SessionManager image/PATH lifecycle and Agent restart restore exact pre-binding base';
});
