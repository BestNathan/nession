'use strict';
// #4505 SC-02: isolated loopback OTLP receiver with actual nession-server and
// nession-agent entrypoints, correlated WS traffic from both runtimes with
// bounded labels and redacted trace/log correlation, plus collector fault
// injection verifying healthy message progress and bounded exporter behavior.
const { execFileSync } = require('node:child_process');
const { run, targetSha, assertRan, crateTests, REPO_ROOT } = require('../../../shared/control-mode-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  // Ensure both actual runtime binaries exist in target/debug before running the
  // isolated loopback OTLP integration test.
  execFileSync(
    'cargo',
    ['build', '--locked', '--bin', 'nession-server', '--bin', 'nession-agent'],
    {
      cwd: REPO_ROOT,
      stdio: 'pipe',
      timeout: 600_000,
    },
  );

  const out = crateTests(
    'nession-server',
    [
      '--locked',
      '--test',
      'integration',
      'runtime_telemetry::sc02_isolated_server_and_agent_loopback_otlp_and_collector_fault_injection',
    ],
    600_000,
  );
  assertRan(out, [
    'runtime_telemetry::sc02_isolated_server_and_agent_loopback_otlp_and_collector_fault_injection',
  ]);
  const prefix = 'SC02_RUNTIME_REPORT ';
  const records = out.split('\n').filter(line => line.startsWith(prefix));
  if (records.length !== 1) {
    throw new Error('SC-02 requires one measured runtime report');
  }
  const measurements = JSON.parse(records[0].slice(prefix.length));
  if (measurements.schema_version !== 1) {
    throw new Error('Unsupported SC-02 measurement schema');
  }

  evidence.push({
    type: 'runtime',
    value: JSON.stringify({ ...measurements, source_sha: sha }),
  });
  return (
    'Actual Server and Agent processes streamed terminal output during slow and unreachable ' +
    'collector faults, recovered OTLP exports, and reported bounded delivery queues'
  );
});
