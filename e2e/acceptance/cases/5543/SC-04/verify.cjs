'use strict';
const { run } = require('../../../shared/mcp-cases.cjs');
const { verifyNativePending } = require('../../../shared/codex-native.cjs');

run(({ evidence }) => {
  verifyNativePending(evidence);
  return 'Digest-verified real Codex macOS regression covers pinned version refusal, delayed Enter, wrong conversation refusal, native reply readback and isolated fixture preservation.';
});
