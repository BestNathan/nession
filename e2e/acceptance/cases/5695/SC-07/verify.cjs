'use strict';

const { runMatrixCase } = require('../../../shared/coding-agent-matrix.cjs');

runMatrixCase(
  '#5695 SC-07',
  'Isolated real-provider and deterministic Section 5 Acceptance Matrix (structured + first-class PTY drivers, AGY hooks.json strict validation, 5-layer fence, uniform #5581 events) verified across Claude Code, Codex, and AGY with zero silent RPC-to-PTY fallback and zero leaked child processes.',
);
