'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const tests = [
    'mcp_config::tests::sc05_conversion_preserves_unrelated_fields_masks_secrets_and_never_executes_or_probes',
  ];
  const out = checked(
    'cargo',
    ['test', '-p', 'nession-agent', '--lib', '--', ...tests],
    600000,
    { CARGO_BUILD_JOBS: '2' },
  );
  assertRan(out, tests);
  evidence.push({
    type: 'runtime',
    value: sha + ': Claude/Codex/AGY/Global conversion, credential masking/exclusion, preserved unrelated config/comments/fields, SSE refusal, CAS, zero exec/probe verified.',
  });
  return 'Native user-level MCP adapters preserve unrelated config, mask/exclude credentials, refuse unsupported transports and stale writes, and never execute or probe MCP.';
});
