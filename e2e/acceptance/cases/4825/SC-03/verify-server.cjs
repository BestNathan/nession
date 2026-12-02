'use strict';
// #4825 SC-03 (3/3): the real multi-Agent Server proof.
//
// A real Server MCP endpoint coordinates resource reads across two registered
// Agent WebSocket connections and routes one contributed call to its explicit
// owner. This is the observed-JSON, real-process companion to the pure
// distributed unit proof.
const { run, targetSha, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const server = crateTests(
    'nession-server',
    ['--test', 'integration', 'mcp::embedded_mcp_coordinates_resource_reads_across_agents'],
    600_000,
  );
  assertRan(server, [
    'mcp::embedded_mcp_coordinates_resource_reads_across_agents',
  ]);

  const routed = crateTests(
    'nession-server',
    ['--test', 'integration', 'mcp::a_registered_agent_can_route_a_tool_call_through_the_server'],
    600_000,
  );
  assertRan(routed, [
    'mcp::a_registered_agent_can_route_a_tool_call_through_the_server',
  ]);

  evidence.push({
    type: 'runtime',
    value:
      sha + ': a real Server MCP endpoint coordinated conversation reads across two registered Agent ' +
      'protocol connections: an id present on both nodes was ambiguous with both sources, an explicit ' +
      'Agent never fell back, an incomplete scope stayed incomplete, and the merged listing was stable ' +
      'and source-scoped with observed JSON responses',
  });
  evidence.push({
    type: 'runtime',
    value:
      sha + ': a registered Agent routed one contributed Tool call through the Server to the explicitly ' +
      'named owner; the Server did not substitute another Agent for the target',
  });
  return 'The real multi-Agent Server wire proves the same coverage, ambiguity, explicit-target and pagination contract the distributed unit tests state.';
});
