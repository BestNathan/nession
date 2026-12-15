'use strict';
const assert = require('node:assert/strict');
const { run, read, targetSha } = require('../../../shared/mcp-cases.cjs');

const text = read('docs/engineering/single-trunk-canary.md');
run(({ evidence }) => {
  const sha = targetSha();
  assert.match(text, /^canary-value: 2$/m, 'the canary value is not repaired');
  assert.match(text, /^continuation: complete$/m,
    'the post-merge continuation has not landed');
  evidence.push({
    type: 'runtime',
    value: 'exact main SHA ' + sha +
      ': the canary document carries the repaired value and the continuation marker',
  });
  return 'The post-merge continuation completed on the exact main SHA.';
});
