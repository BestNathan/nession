'use strict';
const { run, targetSha, checked, assertRan, isolatedTmuxEnv } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const proof = 'standalone::coding_agent_routes_share_one_admission_and_receipt';
  const output = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', proof, '--', '--exact',
  ], 900000, isolatedTmuxEnv('nession-5543-sc01'));
  assertRan(output, [proof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + proof + ' verified the published provider discovery input requires only agent_id and the v2 result agrees across Agent, Server, routed and direct MCP.',
  });
  return 'Provider discovery schema and native registry result agree across four real MCP routes.';
});
