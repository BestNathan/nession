'use strict';
const { run, targetSha, assertRan, crateTests } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const out = crateTests('nession-workspace-tests',
    ['--locked', '--test', 'integration', 'telemetry_capability::sc06_security_negative_cases_and_fault_isolation'],
    600_000,
  );
  assertRan(out, ['telemetry_capability::sc06_security_negative_cases_and_fault_isolation']);
  const prefix = 'SC06_RUNTIME_REPORT ';
  const records = out.split('\n').filter(line => line.startsWith(prefix));
  if (records.length !== 1) throw new Error('SC-06 requires one measured runtime report');
  const measurements = JSON.parse(records[0].slice(prefix.length));
  evidence.push({ type: 'runtime', value: JSON.stringify({ ...measurements, source_sha: sha }) });
  return 'Security negative cases denied spoofed/oversized/loop/unauthorized requests, kept secrets redacted, and isolated spool exhaustion';
});
