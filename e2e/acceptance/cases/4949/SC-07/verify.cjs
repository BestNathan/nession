'use strict';

const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const name = 'standalone::coding_agent_routes_share_one_admission_and_receipt';
  const env = isolatedTmuxEnv('nession-4949-sc07');
  assertRan(crateTests('nession-workspace-tests', ['--test', 'integration', name], 900000, env), [name]);
  evidence.push({
    type: 'runtime',
    value: 'exact SHA ' + sha + ': real direct and relayed WebSocket plus Agent-embedded, Server-embedded, Server-routed standalone and direct-Agent standalone MCP reached the same terminal conformance adapter. The shared request produced one write across all six routes. Foreign Agent, stale target, unsupported operation, and incompatible version assertions ran against the real hosts.',
  });
  return 'Common Coding Agent runtime routing and receipt parity verified.';
});
