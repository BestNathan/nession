'use strict';
// #4768 SC-02: build the standalone host and the test Server for this exact
// target SHA. Kept separate so the image build reads prepared state instead of
// spending one verifier's deadline compiling everything.
const { run, targetSha, checked } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const output = checked(
    'node',
    ['scripts/mcp-standalone-container.test.mjs', 'build-binary'],
    100000,
  );
  if (!output.includes('"status":"pass"')) {
    throw new Error('standalone MCP binary build did not report pass');
  }
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': cargo build produced the nession-mcp standalone host and the test Server from this checkout',
  });
  return 'Built the standalone MCP host and test Server at the exact target SHA';
});
