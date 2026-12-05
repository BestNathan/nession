'use strict';
// #4930 SC-05: Session Tool ENV activation, deterministic PATH composition,
// conflict reporting, and Sandbox runtime mapping non-regression.
const { run, targetSha, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const envOut = crateTests('nession-agent', ['--lib', 'tmux::env'], 600_000);
  assertRan(envOut, 'tmux::env');
  const sbxOut = crateTests('nession-agent', ['--lib', 'sandbox_runtime'], 600_000);
  assertRan(sbxOut, 'sandbox_runtime');
  evidence.push({
    type: 'runtime',
    value: `SC-05 verified Session Tool ENV PATH composition/restoration and Sandbox runtime isolation suites at ${sha.slice(0, 12)}`,
  });
});
