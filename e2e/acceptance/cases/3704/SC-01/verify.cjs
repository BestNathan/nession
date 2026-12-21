'use strict';
// #3704 SC-01: real authenticated Agent MCP HTTP timeout while the shared
// Session lane is held, then authoritative tmux readback after FIFO release.
const {run, targetSha, crateTests, assertRan, isolatedTmuxEnv} = require('../../../shared/mcp-cases.cjs');

run(({evidence}) => {
  const sha = targetSha();
  const out = crateTests('nession-agent', [
    '--test', 'integration', 'mcp::agent_mcp_abandoned_queued_kill_preserves_tmux_state',
  ], 900000, isolatedTmuxEnv('nession-3704-sc01'));
  assertRan(out, ['mcp::agent_mcp_abandoned_queued_kill_preserves_tmux_state']);
  const create = 'mcp::embedded_mcp_abandons_a_queued_scoped_create';
  const server = crateTests('nession-server', ['--test', 'integration', create], 900000,
    isolatedTmuxEnv('nession-3704-sc01-server'));
  assertRan(server, [create]);
  evidence.push({
    type: 'runtime',
    value: 'exact staging ' + sha + ': Server HTTP scoped create timed out behind a held kill and dispatched zero Agent create commands after FIFO release; the Agent HTTP kill timeout preserved the live tmux Session until explicit readback and retry',
  });
  return 'Abandoned queued Agent MCP create and kill have no late Session side effect';
});
