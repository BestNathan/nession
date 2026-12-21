'use strict';
const { run } = require('../../../shared/mcp-cases.cjs');
const { verifyNativePending } = require('../../../shared/codex-native.cjs');

run(({ evidence }) => {
  verifyNativePending(evidence);
  return 'The exact native Submit is Accepted and the reply and final idle binding are read through native APIs, with no terminal input.';
});
