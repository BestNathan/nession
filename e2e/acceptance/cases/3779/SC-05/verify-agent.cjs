'use strict';
// #3779 SC-05 (2/4): the Agent's own shared catalog advertises the five Tools
// with their typed schemas, the two read Tools execute the same Session/resource
// truth the endpoint serves, and the direct P2P surface executes only its own
// contribution. #4767 removed the raw Transcript Tool from this surface.
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = isolatedTmuxEnv('nession-3779-sc05-agent');
  const agent = crateTests(
    'nession-agent',
    ['--test', 'integration',
      'mcp::agent_mcp_exposes_the_claude_conversation_readers_without_a_raw_transcript'],
    900000,
    env,
  );
  assertRan(agent, [
    'mcp::agent_mcp_exposes_the_claude_conversation_readers_without_a_raw_transcript',
  ]);
  const p2p = crateTests(
    'nession-agent',
    ['--test', 'integration',
      'mcp::agent_p2p_mcp_tool_call_executes_its_own_contribution'],
    900000,
    env,
  );
  assertRan(p2p, [
    'mcp::agent_p2p_mcp_tool_call_executes_its_own_contribution',
  ]);
  evidence.push({
    type: 'runtime',
    value: 'exact SHA ' + sha + ': the Agent catalog advertised the five Tools and the two read Tools executed the existing conversation/resource readers against a real Session (empty ready list, exact-id not_found, no substituted conversation, no path), while the removed raw Transcript Tool stayed absent',
  });
  evidence.push({
    type: 'runtime',
    value: 'exact SHA ' + sha + ': the direct P2P surface executed its own contribution and refused a foreign Agent and an unadvertised Tool',
  });
  return 'the Agent catalog and direct P2P surface serve exactly the contributed Claude Tools';
});
