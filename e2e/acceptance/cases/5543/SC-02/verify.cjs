'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');
const { verifyNativePending } = require('../../../shared/codex-native.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const proof = 'native::tests::startup_diagnostics_fail_closed_for_unrecognized_screens';
  const output = checked('cargo', ['test', '-p', 'nession-codex', '--lib', proof, '--', '--exact'], 900000);
  assertRan(output, [proof]);
  evidence.push({ type: 'runtime', value: sha + ': ' + proof + ' passed.' });
  verifyNativePending(evidence);
  return 'Delayed native Enter reports Pending and later establishes the exact verified conversation binding; startup diagnostics classify known prompts and fail closed for unknown screens.';
});
