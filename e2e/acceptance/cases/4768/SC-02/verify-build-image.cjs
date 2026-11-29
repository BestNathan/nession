'use strict';
// #4768 SC-02: the release-style standalone image must still build from the
// architecture-matched binary at the exact target SHA (the scripted build is
// the same one `Dockerfile.mcp.prebuilt` ships).
const { run, targetSha, checked } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const output = checked(
    'node',
    ['scripts/mcp-standalone-container.test.mjs', 'build-image'],
    100000,
  );
  if (!output.includes('"status":"pass"')) {
    throw new Error('standalone MCP image build did not report pass');
  }
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': Dockerfile.mcp.prebuilt built the standalone MCP image from the architecture-matched nession-mcp binary of this checkout, inspected inside the image, so the verified host behavior above is the behavior of the binary the release lane packages',
  });
  return 'Built the dedicated standalone MCP image at the exact target SHA';
});
