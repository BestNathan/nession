'use strict';

const { run } = require('../../../shared/mcp-cases.cjs');
const { verifyNativeRoundtrip } = require('../../../shared/codex-native.cjs');

run(({ evidence }) => {
  verifyNativeRoundtrip(evidence, 'nession-4950');
  return 'Pinned Codex native TUI/RPC staging roundtrip verified.';
});
