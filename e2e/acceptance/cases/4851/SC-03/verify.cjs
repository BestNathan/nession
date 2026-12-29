'use strict';
const { run, targetSha, assertRan, crateTests } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const out = crateTests('nession-workspace-tests',
    ['--locked', '--test', 'integration', 'telemetry_capability::sc03_multi_agent_policy_reconcile_and_otlp_capture'],
    600_000,
  );
  assertRan(out, ['telemetry_capability::sc03_multi_agent_policy_reconcile_and_otlp_capture']);
  const prefix = 'SC03_RUNTIME_REPORT ';
  const records = out.split('\n').filter(line => line.startsWith(prefix));
  if (records.length !== 1) throw new Error('SC-03 requires one measured runtime report');
  const measurements = JSON.parse(records[0].slice(prefix.length));
  evidence.push({ type: 'runtime', value: JSON.stringify({ ...measurements, source_sha: sha }) });
  return 'Multi-agent inherited/override OTLP routing, stale revision rejection, reconnect reconcile, and last-good retention passed without session restart';
});
