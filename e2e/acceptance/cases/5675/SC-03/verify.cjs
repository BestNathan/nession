'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const intProof = 'timer_session_executor::timer_5675_sc03_new_session_lineage_and_server_projection';
  const out = checked('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration', intProof, '--', '--exact',
  ], 600000, { CARGO_BUILD_JOBS: '2' });
  assertRan(out, [intProof]);
  evidence.push({
    type: 'runtime',
    value: sha + ': ' + intProof + ' verified new_session mode creates one managed Session per logical slot, persists exact session/provider/conversation/turn lineage in SQLite m019, and separates execution outcome from business_outcome.',
  });
  return 'New Session uses authorized project/provider config with one logical Run per slot and exact identity/result lineage persisted on Server.';
});
