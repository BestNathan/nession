'use strict';
// #4873 SC-05: Isolated staging native runtime Case for ACP initialize
// capability negotiation and fail-closed TUI/ACP ownership fence.
//
// Always executes the exact-SHA ACP capability parser and ownership-fence tests.
// When a genuine `agy` binary is not installed on the staging runner, emits an
// honest `pending` result naming the missing genuine-binary / permitted
// isolated execution lane prerequisite.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const {
  targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

function probeGenuineAgyAcp() {
  const which = spawnSync('which', ['agy'], { encoding: 'utf8', timeout: 5000 });
  if (which.status !== 0) return null;
  const bin = String(which.stdout || '').trim();
  if (!bin) return null;
  const isolatedHome = fs.mkdtempSync(path.join(os.tmpdir(), 'agy-sc05-acp-'));
  const req = JSON.stringify({
    jsonrpc: '2.0',
    id: 1,
    method: 'initialize',
    params: {
      protocolVersion: 1,
      clientCapabilities: {},
      clientInfo: { name: 'nession-sc05-probe', version: '0.1.0' },
    },
  }) + '\n';
  const res = spawnSync(bin, ['acp', '--stdio'], {
    input: req,
    encoding: 'utf8',
    timeout: 15_000,
    env: { ...process.env, HOME: isolatedHome },
  });
  const firstLine = String(res.stdout || '').split('\n').find((l) => l.trim().startsWith('{')) || '';
  return { bin, status: res.status, firstLine };
}

try {
  const sha = targetSha();
  const env = isolatedTmuxEnv('n4873s5');

  const acpTests = crateTests('nession-agy', ['--lib', 'acp::tests::'], 600_000, env);
  assertRan(acpTests, [
    'acp::tests::parses_captured_1_5_21_acp_initialize_without_auth_surface',
    'acp::tests::ownership_fence_blocks_live_tui_and_foreign_instance',
  ]);

  const evidence = [
    {
      type: 'runtime',
      value:
        'exact SHA ' + sha + ': nession-agy acp::tests proved ACP initialize capability parsing ' +
        '(zero auth surface) and fail-closed TUI/ACP ownership fence (BlockedNativeTuiLive, ' +
        'BlockedForeignInstance, NeverAutoApprove)',
    },
  ];

  const liveAcp = probeGenuineAgyAcp();
  if (!liveAcp) {
    evidence.push({
      type: 'blocked',
      value:
        'No pinned genuine `agy` binary is installed on this staging runner; live `agy acp --stdio` ' +
        'co-presence probe and credential-dependent native interaction paths remain Pending until an ' +
        'approved isolated native execution lane with pinned `agy` is available',
    });
    process.stdout.write(JSON.stringify({
      status: 'pending',
      summary:
        'ACP capability parser and fail-closed TUI/ACP ownership fence verified on ' + sha +
        '; live genuine `agy acp` probe is Pending because `agy` is not installed on this runner.',
      evidence,
    }) + '\n');
  } else {
    const parsed = JSON.parse(liveAcp.firstLine);
    if (!parsed || !parsed.result || typeof parsed.result.protocolVersion !== 'number') {
      throw new Error('Unexpected ACP initialize reply: ' + liveAcp.firstLine.slice(0, 300));
    }
    evidence.push({
      type: 'runtime',
      value:
        'exact SHA ' + sha + ': live uncredentialed `' + liveAcp.bin + ' acp --stdio` initialize ' +
        'returned protocolVersion=' + parsed.result.protocolVersion + ' agentInfo=' +
        JSON.stringify(parsed.result.agentInfo || {}),
    });
    evidence.push({
      type: 'blocked',
      value:
        'Credential-dependent live ACP prompt/cancel/co-presence mutation paths remain Pending until ' +
        'an approved permitted isolated native execution lane is configured (per SC-05)',
    });
    process.stdout.write(JSON.stringify({
      status: 'pending',
      summary:
        'Live uncredentialed `agy acp --stdio` initialize and fail-closed TUI/ACP ownership fence ' +
        'verified on ' + sha + '; credential-dependent native interaction paths remain Pending per SC-05.',
      evidence,
    }) + '\n');
  }
} catch (error) {
  process.stdout.write(JSON.stringify({
    status: 'fail',
    summary: String(error && error.message ? error.message : error).slice(-4400),
    evidence: [{ type: 'runtime', value: 'AGY SC-05 ACP/ownership verification failed' }],
  }) + '\n');
  process.exitCode = 1;
}
