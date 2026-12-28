'use strict';
const assert = require('node:assert/strict');
const { run, targetSha, checked } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const log = checked('node', ['scripts/ci/web-build-artifact.mjs', 'self-test'], 120000);
  assert.match(log, /self-test: .*pass/);
  evidence.push({type: 'runtime', value: sha + ': ' + log.trim()});
  return 'Exact Web artifact restore accepted the producer and rejected stale toolchain, lock, identity and tampered bytes.';
});
