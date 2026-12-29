'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const intProof = 'timer_session_executor::timer_5675_sc06_permissions_secrets_readonly_and_cross_project';
  const out = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(out, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified unauthorized lease refusal, secret redaction in prompt and run records, read_only enforcement refusal, agy sandbox_profile capability refusal, and cross-project owner refusal.',
  });
  return 'Permission, secret redaction, offline lease, read_only enforcement, provider capability, and cross-project negative cases fail closed.';
});
