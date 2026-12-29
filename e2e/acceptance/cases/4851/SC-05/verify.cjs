'use strict';
const { run, targetSha, assertRan, crateTests } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const out = crateTests('nession-workspace-tests',
    ['--locked', '--test', 'integration', 'telemetry_capability::sc05_protected_otlp_ingest_sqlite_modes_and_forward_outage'],
    600_000,
  );
  assertRan(out, ['telemetry_capability::sc05_protected_otlp_ingest_sqlite_modes_and_forward_outage']);
  const prefix = 'SC05_RUNTIME_REPORT ';
  const records = out.split('\n').filter(line => line.startsWith(prefix));
  if (records.length !== 1) throw new Error('SC-05 requires one measured runtime report');
  const measurements = JSON.parse(records[0].slice(prefix.length));
  evidence.push({ type: 'runtime', value: JSON.stringify({ ...measurements, source_sha: sha }) });
  return 'Protected OTLP ingest verified commit-before-ACK, dedup/quarantine, independent forward retry, restart recovery, and all 4 ingest modes';
});
