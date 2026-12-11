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
    ['build', '--bin', 'nession-server', '--bin', 'nession-agent'],
    {
      cwd: REPO_ROOT,
      stdio: 'pipe',
      timeout: 600_000,
    },
  );

  const out = crateTests(
    'nession-server',
    [
      '--test',
      'integration',
      'runtime_telemetry::sc02_isolated_server_and_agent_loopback_otlp_and_collector_fault_injection',
      '--exact',
      '--nocapture',
    ],
    600_000,
  );
  assertRan(out, [
    'runtime_telemetry::sc02_isolated_server_and_agent_loopback_otlp_and_collector_fault_injection',
  ]);

  evidence.push({
    type: 'runtime',
    value:
      sha +
      ': actual nession-server and nession-agent binaries exported bounded OTLP metrics ' +
      'and correlated span/log trace IDs to an isolated loopback OTLP HTTP/protobuf receiver ' +
      'with zero secret leakage; collector stall/503 fault injection preserved healthy WS ' +
      'message progress and bounded shutdown',
  });
  return (
    'Isolated loopback OTLP Case verified actual Server and Agent entrypoints emit ' +
    'bounded metrics and redacted trace/log correlation, and maintain healthy WS message ' +
    'progress under collector stall fault injection'
  );
});
