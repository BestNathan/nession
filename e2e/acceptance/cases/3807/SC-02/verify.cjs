'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const unitProof = 'timer::tests::placement_fails_closed_for_multi_location_and_stale_session_instance';
  const intProof = 'timer_definitions::timer_sc02_two_agents_multi_location_and_capability_fail_closed';
  const uOut = checked('cargo', [
    'test', '-p', 'nession-server', '--lib', unitProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(uOut, [unitProof]);
  const iOut = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(iOut, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + unitProof + ' verified multi-location ambiguity, exact resolution, foreign Project refusal, Session instance fencing, and capability_unavailable fail-closed behavior.',
  });
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified real WebSocket Server + two Agents + multi-Location Project + Session instance fencing + capability_unavailable with no cross-Agent fallback.',
  });
  return 'Timer placement resolves exact Agent/Location/Session affinity and fails closed without cross-Agent fallback.';
});
