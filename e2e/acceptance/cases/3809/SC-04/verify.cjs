'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const intProof = 'timer_execution::timer_3809_sc04_reconnect_sanitized_projection_and_local_raw_logs';
  const out = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(out, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified real WebSocket Server projection over server.agent.timer-runs and server.timer.runs with raw logs local-only, secret redaction, next_due_at_ms, and exactly_once_guaranteed=false.',
  });
  return 'Agent-local raw logs remain local while Server sanitized run projection exposes lineage, outcome, next_due and redaction without claiming exactly-once.';
});
