'use strict';

const { run } = require('../../../shared/mcp-cases.cjs');
const { verifyManualDiscovery } = require('../../../shared/codex-native.cjs');

run(({ evidence }) => {
  verifyManualDiscovery(evidence);
  return 'Manual native TUI observation survived service recreation and fenced a replacement.';
});
