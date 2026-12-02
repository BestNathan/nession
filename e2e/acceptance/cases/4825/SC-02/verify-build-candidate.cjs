'use strict';
// #4825 SC-02 (2/4): build the candidate Agent binary from the exact target
// checkout. Kept separate so the mixed-version verifier reads a prepared binary
// instead of spending its own deadline compiling this workspace.
const fs = require('node:fs');
const path = require('node:path');

const { run, targetSha, checked } = require('../../../shared/mcp-cases.cjs');

/** The cargo target directory the Acceptance environment uses. */
function targetDir() {
  return process.env.CARGO_TARGET_DIR
    ? path.resolve(process.env.CARGO_TARGET_DIR)
    : path.join(path.resolve(__dirname, '../../../../..'), 'target');
}

run(({ evidence }) => {
  const sha = targetSha();
  const output = checked(
    'cargo',
    ['build', '-p', 'nession-agent', '--bin', 'nession-agent'],
    540_000,
  );
  if (!/Finished|Compiling nession-agent/.test(output)) {
    throw new Error('cargo build did not report a built nession-agent binary');
  }
  const candidate = path.join(targetDir(), 'debug', 'nession-agent');
  if (!fs.existsSync(candidate)) {
    throw new Error('the candidate Agent binary is missing at ' + candidate);
  }
  evidence.push({
    type: 'runtime',
    value:
      sha + ': cargo build produced the candidate nession-agent binary from this exact checkout at ' +
      candidate,
  });
  return 'Built the candidate Agent binary from the exact target SHA.';
});
