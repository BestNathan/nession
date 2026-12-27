'use strict';
const assert = require('node:assert/strict');
const { run, targetSha, checked } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const result = checked('node', ['scripts/ci/web-preview-parity.mjs', '.'], 120000);
  const line = result.split('\n').find(row => row.startsWith('WEB_PREVIEW_PARITY_V1 '));
  assert.ok(line, 'missing preview receipt');
  const record = JSON.parse(line.slice(line.indexOf(' ') + 1));
  assert.equal(record.sha, sha);
  assert.ok(record.html && record.api && record.ws && record.licenses >= 2);
  evidence.push({type: 'runtime', value: line});
  return 'Exact Web dist HTML, HTTP proxy, WebSocket upgrade and font licenses verified.';
});
