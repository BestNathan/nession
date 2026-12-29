'use strict';

const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const test = 'standalone::coding_agent_routes_share_one_admission_and_receipt';
  const env = isolatedTmuxEnv('nession-5093-sc05');
  assertRan(crateTests('nession-workspace-tests', ['--locked', '--test', 'integration', test], 900_000, env), [test]);
  evidence.push({
    type: 'runtime',
    value: 'Exact merged SHA ' + sha + ' passed ' + test +
      '. Direct and relayed WebSocket plus all four embedded and standalone MCP routes ' +
      'read the same inactive conversation and partial transcript without a runtime. ' +
      'Unsupported history and stale Session writes were refused. Matching submissions ' +
      'produced one literal write across all routes. Released v1 projections were exercised.',
  });
  return 'Shared Coding Agent service route parity verified in an isolated fixture.';
});
