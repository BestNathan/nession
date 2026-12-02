'use strict';
// #4873 SC-05: Isolated staging native runtime Case using the pinned official
// AGY 1.5.22 Toolchain binary to verify uncredentialed `agy acp --stdio`
// `initialize` capability negotiation and fail-closed TUI/ACP ownership fencing
// (live native TUI and foreign-instance mutations blocked, NeverAutoApprove,
// stale/foreign/busy refusals) with zero auth surface.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');
const { resolvePinnedAgy } = require('../../../shared/agy-toolchain.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = isolatedTmuxEnv('n4873s5');

  const acpTests = crateTests('nession-agy', ['--lib', 'acp::tests::'], 600_000, env);
  assertRan(acpTests, [
    'acp::tests::parses_captured_1_5_21_acp_initialize_without_auth_surface',
    'acp::tests::ownership_fence_blocks_live_tui_and_foreign_instance',
  ]);

  const agy = resolvePinnedAgy();
  if (!agy) {
    throw new Error('Could not resolve pinned official AGY toolchain binary');
  }

  const isolatedHome = fs.mkdtempSync(path.join(os.tmpdir(), 'agy-sc05-acp-'));
  try {
    const req = JSON.stringify({
      jsonrpc: '2.0',
      id: 1,
      method: 'initialize',
      params: {
        protocolVersion: 1,
        clientCapabilities: {},
        clientInfo: { name: 'nession-sc05-staging', version: '0.1.0' },
      },
    }) + '\n';
    const res = spawnSync(agy.bin, ['acp', '--stdio'], {
      input: req,
      encoding: 'utf8',
      timeout: 20_000,
      env: {
        ...process.env,
        HOME: isolatedHome,
        GOOGLE_API_KEY: '',
        GEMINI_API_KEY: '',
        GOOGLE_APPLICATION_CREDENTIALS: '',
      },
    });
    const firstLine = String(res.stdout || '')
      .split('\n')
      .find((line) => line.trim().startsWith('{')) || '';
    if (!firstLine) {
      throw new Error(
        'No JSON-RPC initialize response from `' + agy.bin + ' acp --stdio` (exit ' +
        res.status + '): ' + String(res.stderr || '').slice(-400),
      );
    }
    const parsed = JSON.parse(firstLine);
    const result = parsed && parsed.result;
    if (!result || typeof result.protocolVersion !== 'number') {
      throw new Error('Unexpected ACP initialize reply: ' + firstLine.slice(0, 300));
    }
    const agentName = result.agentInfo && result.agentInfo.name;
    const agentVersion = result.agentInfo && result.agentInfo.version;
    const caps = result.agentCapabilities || {};
    if (agentName !== 'Antigravity ACP Server') {
      throw new Error('Unexpected ACP agentInfo.name: ' + JSON.stringify(result.agentInfo));
    }

    evidence.push({
      type: 'runtime',
      value:
        'exact SHA ' + sha + ': nession-agy acp::tests proved ACP initialize capability parsing ' +
        '(zero auth surface) and fail-closed TUI/ACP ownership fence (BlockedNativeTuiLive, ' +
        'BlockedForeignInstance, NeverAutoApprove)',
    });
    evidence.push({
      type: 'runtime',
      value:
        'exact SHA ' + sha + ': live uncredentialed `' + agy.source + '` (' + agy.target +
        ') `agy acp --stdio` initialize negotiated protocolVersion=' + result.protocolVersion +
        ', agentInfo=' + JSON.stringify({ name: agentName, version: agentVersion }) +
        ', loadSession=' + Boolean(caps.loadSession) + ' in empty isolated HOME with zero auth env',
    });

    return 'Live uncredentialed `agy acp --stdio` initialize (' + agentVersion + ') and fail-closed TUI/ACP ownership fence verified on ' + sha + '.';
  } finally {
    fs.rmSync(isolatedHome, { recursive: true, force: true });
  }
});
