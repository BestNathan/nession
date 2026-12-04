'use strict';

const { run } = require('../../../shared/mcp-cases.cjs');
const { verifyNativeRoundtrip } = require('../../../shared/codex-native.cjs');

run(({ evidence }) => {
  verifyNativeRoundtrip(evidence, 'nession-4950-busy');
  return 'The common submit endpoint returned Conflict during the native Codex TUI Turn. The refused prompt was absent from Thread history, and the idle submit succeeded on the same Thread.';
});
