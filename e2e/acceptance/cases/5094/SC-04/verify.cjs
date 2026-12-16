'use strict';

const { run } = require('../../../shared/mcp-cases.cjs');
const { verifyNativeRoundtrip, verifyManualDiscovery } = require('../../../shared/codex-native.cjs');

run(({ evidence }) => {
  verifyNativeRoundtrip(evidence);
  verifyManualDiscovery(evidence);
  return 'Shared native TUI and App Server roundtrip, inactive history inventory and exact resume verified.';
});
