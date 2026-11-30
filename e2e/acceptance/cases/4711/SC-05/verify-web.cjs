'use strict';
// #4711 SC-05 companion: the exact checkout's named Web tests prove the
// conflict/draft fence, a retired Session's late answer, content-generation
// preview invalidation and offline mutation gating that a fixture route cannot
// produce.
const { base } = require('../../../shared/session-env-capsule-cases.cjs');

function run() {
  const web = base.runWebTestsWithNames(
    [
      'src/capabilities/env/hooks/__tests__/integration/useSessionEnvBinding.test.ts',
      'src/capabilities/env/hooks/__tests__/integration/useEnvironmentWorkspace.test.ts',
      'src/capabilities/env/hooks/__tests__/integration/useEnvironmentScreen.test.ts',
      'src/capabilities/env/hooks/__tests__/integration/useBindingPreview.test.ts',
      'src/capabilities/env/components/__tests__/integration/EnvironmentPeek.test.tsx',
    ],
    [
      'never lets a retired Session’s late read publish under the new Session',
      're-reads the binding after a revision conflict instead of retrying blindly',
      'preserves Session B dirty draft when Session A binding Apply finishes late (#3444)',
      'a conflict re-read keeps the draft and moves its pinned revision',
      'invalidates a cached preview body when the same profile identity changes (#4711)',
      'disables reapply and management while the connection is offline',
    ],
  );
  return {
    summary:
      'The exact checkout ran the Session-keyed fence, conflict draft rebase, content-generation ' +
      'preview invalidation and offline mutation-gating tests',
    evidence: [
      {
        type: 'runtime',
        value:
          'target checkout Web tests: ' +
          web.names.length +
          ' named assertions across ' +
          web.files.length +
          ' files passed',
      },
    ],
  };
}

try {
  const result = run();
  process.stdout.write(
    JSON.stringify({ status: 'pass', summary: result.summary, evidence: result.evidence }) + '\n',
  );
} catch (error) {
  process.stdout.write(
    JSON.stringify({
      status: 'fail',
      summary: String(error && error.stack ? error.stack : error).slice(-4400),
      evidence: [{ type: 'runtime', value: 'the exact-SHA #4711 SC-05 Web assertions did not pass' }],
    }) + '\n',
  );
  process.exitCode = 1;
}
