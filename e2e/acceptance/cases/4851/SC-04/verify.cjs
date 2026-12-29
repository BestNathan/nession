'use strict';
const { run, targetSha, assertRan, crateTests } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const out = crateTests('nession-workspace-tests',
    ['--locked', '--test', 'integration', 'telemetry_capability::sc04_backend_free_live_snapshots_and_otlp_resume'],
    600_000,
  );
  assertRan(out, ['telemetry_capability::sc04_backend_free_live_snapshots_and_otlp_resume']);
  const prefix = 'SC04_RUNTIME_REPORT ';
  const records = out.split('\n').filter(line => line.startsWith(prefix));
  if (records.length !== 1) throw new Error('SC-04 requires one measured runtime report');
  const measurements = JSON.parse(records[0].slice(prefix.length));
  evidence.push({ type: 'runtime', value: JSON.stringify({ ...measurements, source_sha: sha }) });
  return 'Backend-free live cumulative snapshots preserved counters across repeated reads and resumed OTLP export cleanly';
});
