'use strict';

// Shared real-provider + deterministic Acceptance Matrix verifier for
// #5689 SC-07 and #5695 SC-07.
//
// Strictly uses disposable tempdirs and private tmux sockets — never mutates
// user ~/.claude, ~/.codex, or ~/.gemini state. Uses honest real-binary
// capability probing and emits `status: "pending"` whenever any required real
// CLI binary is absent or fails `--version` (never fabricates Pass).

const { execFileSync, spawnSync } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('./mcp-cases.cjs');

const repoRoot = path.resolve(__dirname, '../../..');

function resolveProviderBinary(name, envKey) {
  const userHome = (() => {
    try {
      return os.userInfo().homedir;
    } catch {
      return os.homedir();
    }
  })();
  const candidates = [
    process.env[envKey],
    path.join(userHome, '.local', 'bin', name),
    path.join('/opt/homebrew/bin', name),
    path.join('/usr/local/bin', name),
  ].filter(Boolean);
  for (const candidate of candidates) {
    try {
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
        return fs.realpathSync(candidate);
      }
    } catch {
      // continue probing
    }
  }
  try {
    const found = execFileSync('which', [name], {
      encoding: 'utf8',
      timeout: 5000,
      stdio: ['ignore', 'pipe', 'pipe'],
    }).trim();
    if (found && fs.existsSync(found)) {
      return fs.realpathSync(found);
    }
  } catch {
    // not found on PATH
  }
  return null;
}

function probeBinary(name, envKey, probeHome) {
  const binary = resolveProviderBinary(name, envKey);
  if (!binary) {
    return { name, ok: false, reason: `${name} binary not found (checked ${envKey}, ~/.local/bin, /opt/homebrew/bin, /usr/local/bin, PATH)` };
  }
  const digest = crypto.createHash('sha256').update(fs.readFileSync(binary)).digest('hex');
  const result = spawnSync(binary, ['--version'], {
    encoding: 'utf8',
    timeout: 15000,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: {
      PATH: process.env.PATH || '/usr/bin:/bin',
      HOME: probeHome,
      LANG: 'C.UTF-8',
      TERM: 'xterm-256color',
      CLAUDE_CONFIG_DIR: path.join(probeHome, 'claude-cfg'),
      CODEX_HOME: path.join(probeHome, 'codex-home'),
    },
  });
  if (result.error || result.status !== 0) {
    return {
      name,
      ok: false,
      binary,
      digest,
      reason: `${name} --version failed (${result.error ? result.error.message : 'exit ' + result.status})`,
    };
  }
  const version = String(result.stdout || result.stderr || '').trim().split('\n')[0];
  return { name, ok: true, binary, digest, version };
}

function runCargoIgnored(args, timeout, extraEnv) {
  const result = spawnSync('cargo', args, {
    cwd: repoRoot,
    encoding: 'utf8',
    timeout,
    maxBuffer: 16 * 1024 * 1024,
    env: { ...process.env, GH_TOKEN: '', GITHUB_TOKEN: '', RUSTC_WRAPPER: '', ...extraEnv },
  });
  if (result.error) throw result.error;
  const stdout = String(result.stdout || '');
  const stderr = String(result.stderr || '');
  if (result.status !== 0) {
    throw new Error(
      `cargo ${args.join(' ')} failed (exit ${result.status}):\n` +
      stdout.slice(-2400) + '\n' + stderr.slice(-1600),
    );
  }
  return stdout + '\n' + stderr;
}

function cleanupTmuxEnv(env) {
  if (!env) return;
  if (env.NESSION_TMUX_SOCKET) {
    try {
      spawnSync('tmux', ['-S', env.NESSION_TMUX_SOCKET, 'kill-server'], {
        timeout: 5000,
        stdio: 'ignore',
      });
    } catch {
      // server may already be stopped
    }
    const sockDir = path.dirname(env.NESSION_TMUX_SOCKET);
    if (sockDir.startsWith('/tmp/ns-') || sockDir.includes('nession-sc07-')) {
      try { fs.rmSync(sockDir, { recursive: true, force: true }); } catch {}
    }
  }
  if (env.NESSION_HOME) {
    const homeParent = path.dirname(env.NESSION_HOME);
    if (homeParent.includes('nession-sc07-')) {
      try { fs.rmSync(homeParent, { recursive: true, force: true }); } catch {}
    }
  }
}

function runMatrixCase(issueLabel, summaryText) {
  const probeRoot = fs.mkdtempSync(path.join('/tmp', 'ns-ca-probe-'));
  let nativeEnv = null;
  let envDet = null;
  try {
    const sha = targetSha();
    const claude = probeBinary('claude', 'NESSION_TEST_CLAUDE_BIN', probeRoot);
    const codex = probeBinary('codex', 'NESSION_TEST_CODEX_BIN', probeRoot);
    const agy = probeBinary('agy', 'NESSION_TEST_AGY_BIN', probeRoot);
    const probes = [claude, codex, agy];
    const missing = probes.filter((p) => !p.ok);

    if (missing.length > 0) {
      const evidence = probes.map((p) => ({
        type: 'runtime',
        value: p.ok
          ? `${p.name}=${p.version} sha256=${p.digest.slice(0, 16)}`
          : `${p.name}=unavailable (${p.reason})`,
      }));
      process.stdout.write(JSON.stringify({
        status: 'pending',
        summary: `${issueLabel}: real-provider binary capability missing on runner: ${missing.map((m) => m.name).join(', ')}`,
        evidence,
      }) + '\n');
      return;
    }

    const evidence = [
      {
        type: 'runtime',
        value: [
          sha,
          os.platform(),
          os.release(),
          process.arch,
          `claude=${claude.version} sha256=${claude.digest}`,
          `codex=${codex.version} sha256=${codex.digest}`,
          `agy=${agy.version} sha256=${agy.digest}`,
        ].join(', '),
      },
    ];

    nativeEnv = {
      ...(process.platform === 'darwin' ? { TMPDIR: '/tmp' } : {}),
      ...isolatedTmuxEnv('nession-sc07-native'),
      NESSION_TEST_CLAUDE_BIN: claude.binary,
      NESSION_TEST_CODEX_BIN: codex.binary,
      NESSION_TEST_AGY_BIN: agy.binary,
    };

    // Layer A: Real installed provider binaries (isolated disposable HOME & private tmux sockets).
    const matrixNativeTests = [
      'native_agy_plugin_hooks_strict_validate_and_zero_leak',
      'native_claude_manual_observation_only_and_stream_json_zero_leak',
    ];
    for (const testName of matrixNativeTests) {
      const out = runCargoIgnored(
        ['test', '-p', 'nession-agent', '--test', 'coding_agent_matrix_native', testName, '--', '--exact', '--ignored', '--show-output'],
        300000,
        nativeEnv,
      );
      assertRan(out, [testName]);
      evidence.push({
        type: 'runtime',
        value: [testName, ...out.split('\n').filter((l) => l.startsWith('native-process '))].join(', '),
      });
    }

    const agyNative = 'agy_session_host::tests::native_agy_manual_discovery_enter_resume_refusal_and_exit';
    const agyOut = runCargoIgnored(
      ['test', '-p', 'nession-agent', '--lib', agyNative, '--', '--exact', '--ignored', '--show-output'],
      300000,
      nativeEnv,
    );
    assertRan(agyOut, [agyNative]);
    evidence.push({
      type: 'runtime',
      value: [agyNative, ...agyOut.split('\n').filter((l) => l.startsWith('native-process '))].join(', '),
    });

    const codexNative = 'codex_session_host::tests::native_codex_reattaches_after_service_recreation_and_cleans_socket_on_exit';
    const codexOut = runCargoIgnored(
      ['test', '-p', 'nession-agent', '--lib', codexNative, '--', '--exact', '--ignored', '--show-output'],
      300000,
      nativeEnv,
    );
    assertRan(codexOut, [codexNative]);
    evidence.push({
      type: 'runtime',
      value: [codexNative, ...codexOut.split('\n').filter((l) => l.startsWith('native-process '))].join(', '),
    });

    // Layer B: Full deterministic Acceptance Matrix across all 3 providers and both driver classes.
    envDet = {
      ...(process.platform === 'darwin' ? { TMPDIR: '/tmp' } : {}),
      ...isolatedTmuxEnv('nession-sc07-matrix'),
    };
    const codingAgentOut = crateTests('nession-coding-agent', ['--locked'], 300000, envDet);
    assertRan(codingAgentOut, [
      'refuses_dirty_waiting_and_unknown_screens_without_writing',
      'maps_lease_refusal_partial_and_write_only_honestly',
      'upgrades_to_accepted_only_with_native_readback_confirmation',
      'cancel_exit_and_switch_enforce_readiness_and_shell_retention',
    ]);

    const claudeOut = crateTests('nession-claude-code', ['--locked', '--test', 'provider_contract'], 300000, envDet);
    assertRan(claudeOut, [
      'managed_enter_empty_baseline_submit_cancel_and_clean_exit',
      'slow_start_returns_pending_and_emits_binding_established_when_ready',
      'permission_request_surfaces_waiting_without_auto_approval_and_refuses_submit',
      'manual_tui_is_observation_only_and_refuses_mutations_with_unsupported',
      'resume_validates_scope_and_existence_and_restart_reports_orphaned',
      'durable_receipt_store_replays_matching_and_conflicts_on_mismatch_across_restart',
      'auth_failure_maps_to_forbidden',
      'claude_provider_dual_drivers_preserve_zero_silent_fallback_and_emit_uniform_events',
    ]);

    const agyContractOut = crateTests('nession-agy', ['--locked', '--test', 'provider_contract'], 300000, envDet);
    assertRan(agyContractOut, [
      'sc01_sc03_static_descriptor_and_history_independent_of_missing_binary',
      'sc02_process_identity_pid_reuse_ambiguity_and_incomplete_inventory',
      'sc04_two_account_isolation_and_revocation_invalidation',
      'sc07_managed_acp_submit_cancel_permission_replay_and_writer_fence',
      'issue_5663_slow_handshake_hands_off_pending_and_converges_without_timeout',
      'acp_process_per_session_permission_respond_and_empty_live_baseline',
    ]);

    const agyUnitOut = crateTests('nession-agy', ['--locked', '--lib'], 300000, envDet);
    assertRan(agyUnitOut, [
      'binding::tests::subagent_events_do_not_poison_binding_or_flip_parent_idle',
      'binding::tests::same_pid_in_process_switch_rebinds_to_latest_conversation',
      'binding::tests::post_invocation_post_tool_use_and_stop_fully_idle_map_accurately',
      'binding::tests::shared_server_hook_crosstalk_fails_closed_to_unbound',
      'pty::tests::classifies_agy_1_6_4_startup_permission_overlay_ready_and_dirty_screens',
      'pty::tests::agy_pty_driver_upgrades_submit_on_transcript_readback',
    ]);

    const codexOutDet = crateTests('nession-codex', ['--locked', '--lib'], 300000, envDet);
    assertRan(codexOutDet, [
      'pty::tests::codex_screen_classifier_reuses_startup_reason_and_prompt_checks',
    ]);

    const agentOut = crateTests('nession-agent', ['--locked', '--lib', 'coding_agent::tests::'], 300000, envDet);
    assertRan(agentOut, [
      'coding_agent::tests::routed_history_scope_resolver_dispatches_by_provider_id',
      'coding_agent::tests::uniform_5581_events_forward_across_claude_codex_and_agy_hosts',
    ]);

    const claudeHostOut = crateTests('nession-agent', ['--locked', '--lib', 'claude_session_host::tests::'], 300000, envDet);
    assertRan(claudeHostOut, [
      'claude_session_host::tests::lifecycle_events_forward_to_session_event_outbox',
      'claude_session_host::tests::claude_provider_and_legacy_reader_share_authorized_storage_without_duplication',
    ]);

    evidence.push({
      type: 'runtime',
      value: `${issueLabel}: deterministic matrix passed across coding-agent, claude-code, codex, agy, and agent (zero silent RPC-to-PTY fallback, uniform #5581 events, legacy read compatibility, durable ReceiptStore, NeverAutoApprove, 5-layer fence).`,
    });

    process.stdout.write(JSON.stringify({
      status: 'pass',
      summary: summaryText,
      evidence,
    }) + '\n');
  } catch (error) {
    process.stdout.write(JSON.stringify({
      status: 'fail',
      summary: String(error && error.message ? error.message : error).replace(/\s+/g, ' ').slice(-4400),
      evidence: [{ type: 'runtime', value: `${issueLabel}: matrix verification failed` }],
    }) + '\n');
    process.exitCode = 1;
  } finally {
    cleanupTmuxEnv(nativeEnv);
    cleanupTmuxEnv(envDet);
    fs.rmSync(probeRoot, { recursive: true, force: true });
  }
}

module.exports = { runMatrixCase };
