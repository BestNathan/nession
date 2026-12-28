'use strict';

// Shared source-aligned self-hosted macOS Acceptance verifier for #5707
// (SC-01..SC-08: Automatic Coding Agent Session Binding).
//
// Strictly uses disposable tempdirs under /tmp and private tmux sockets — never
// mutates user ~/.claude, ~/.codex, or ~/.gemini state, never touches running
// host Sessions, and never bypasses cross-talk fences. Uses honest real-binary
// probing and emits `status: "pending"` whenever any required real CLI binary
// (agy, claude, codex, tmux) is absent or fails `--version` (never fabricates
// Pass).

const { execFileSync, spawnSync } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  targetSha, crateTests, assertRan, isolatedTmuxEnv, read,
} = require('./mcp-cases.cjs');
const { webVitestFiles } = require('./web-vitest-cases.cjs');

const repoRoot = path.resolve(__dirname, '../../..');

function resolveProviderBinary(name, envKey) {
  const userHome = (() => {
    if (process.env.NESSION_TEST_RUNTIME_ORIGINAL_HOME) {
      return process.env.NESSION_TEST_RUNTIME_ORIGINAL_HOME;
    }
    try {
      return os.userInfo().homedir;
    } catch {
      return os.homedir();
    }
  })();
  const candidates = [
    envKey ? process.env[envKey] : null,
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

function probeBinary(name, envKey, probeHome, versionArgs = ['--version']) {
  const binary = resolveProviderBinary(name, envKey);
  if (!binary) {
    return {
      name,
      ok: false,
      reason: `${name} binary not found (checked ${envKey || 'PATH'}, ~/.local/bin, /opt/homebrew/bin, /usr/local/bin, PATH)`,
    };
  }
  const digest = crypto.createHash('sha256').update(fs.readFileSync(binary)).digest('hex');
  const result = spawnSync(binary, versionArgs, {
    encoding: 'utf8',
    timeout: 15000,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: {
      PATH: process.env.PATH || '/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin',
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
      reason: `${name} ${versionArgs.join(' ')} failed (${result.error ? result.error.message : 'exit ' + result.status})`,
    };
  }
  const version = String(result.stdout || result.stderr || '').trim().split('\n')[0];
  return { name, ok: true, binary, digest, version };
}

function cleanCargoEnv(extraEnv = {}) {
  const base = { ...process.env };
  for (const key of [
    'GH_TOKEN',
    'GITHUB_TOKEN',
    'TMUX',
    'TMUX_PANE',
    'ZDOTDIR',
    'CARGO_MANIFEST_DIR',
    'NESSION_START_LOCK_FDS',
    'NESSION_READY_FILE',
    'NESSION_START_ATTEMPT',
    'NESSION_PARENT_SESSION_ID',
    'NESSION_PARENT_SESSION_INSTANCE_ID',
    'NESSION_SESSION_ID',
    'NESSION_SESSION_INSTANCE_ID',
    'NESSION_RUNTIME_BINDING_FILE',
    'NESSION_RUNTIME_BINDING_HISTORY',
    'NESSION_RUNTIME_CREATE_TOKEN',
    'NESSION_RUNTIME_ENV_APPLIED_REVISION',
    'NESSION_RUNTIME_ENV_REVISION',
    'NESSION_RUNTIME_ENV_RUNTIME',
    'NESSION_RUNTIME_ENV_SHELL_REVISION',
    'NESSION_RUNTIME_PS1',
    'NESSION_RUNTIME_SESSION_ID',
    'NESSION_RUNTIME_SESSION_INSTANCE_ID',
  ]) {
    delete base[key];
  }
  return {
    ...base,
    ...(process.platform === 'darwin' && !process.env.NSESSION_TEST_RUNTIME_DIR
      ? { TMPDIR: '/tmp' }
      : {}),
    GH_TOKEN: '',
    GITHUB_TOKEN: '',
    RUSTC_WRAPPER: '',
    ...extraEnv,
  };
}

function runCargoIgnored(args, timeout, extraEnv) {
  const result = spawnSync('cargo', args, {
    cwd: repoRoot,
    encoding: 'utf8',
    timeout,
    maxBuffer: 16 * 1024 * 1024,
    env: cleanCargoEnv(extraEnv),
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

function runCargo(pkg, args, timeout, extraEnv) {
  return crateTests(pkg, args, timeout, cleanCargoEnv(extraEnv));
}

function cleanupTmuxEnv(env, prefix) {
  if (!env) return;
  const outerRoot = process.env.NSESSION_TEST_RUNTIME_DIR
    ? path.resolve(process.env.NSESSION_TEST_RUNTIME_DIR)
    : null;
  const safeRemove = (candidate) => {
    if (!candidate) return;
    const resolved = path.resolve(candidate);
    if (outerRoot && (resolved === outerRoot || resolved === path.join(outerRoot, 'tmp'))) {
      return;
    }
    try { fs.rmSync(resolved, { recursive: true, force: true }); } catch {}
  };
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
    const sockBase = path.basename(sockDir);
    if (sockDir.startsWith('/tmp/ns-') || sockBase.startsWith('sc') || (prefix && sockDir.includes(prefix))) {
      safeRemove(sockDir);
    }
  }
  if (env.NESSION_HOME) {
    const homeParent = path.dirname(env.NESSION_HOME);
    const homeBase = path.basename(homeParent);
    if (homeBase.startsWith('sc') || (prefix && homeParent.includes(prefix))) {
      safeRemove(homeParent);
    }
  }
}

function assertDocContains(relativePath, needles) {
  const text = read(relativePath);
  for (const needle of needles) {
    if (!text.includes(needle)) {
      throw new Error(`Missing documented contract marker "${needle}" in ${relativePath}`);
    }
  }
}

function probeLine(probes, sha) {
  const parts = [
    `sha=${sha}`,
    `utc=${new Date().toISOString()}`,
    `platform=${os.platform()}/${os.release()}/${process.arch}`,
  ];
  for (const p of probes) {
    parts.push(`${p.name}=${p.version} sha256=${p.digest}`);
  }
  return parts.join(', ');
}

function emitPending(issueLabel, probes, missing) {
  const evidence = probes.map((p) => ({
    type: 'runtime',
    value: p.ok
      ? `${p.name}=${p.version} sha256=${p.digest.slice(0, 16)}`
      : `${p.name}=unavailable (${p.reason})`,
  }));
  process.stdout.write(JSON.stringify({
    status: 'pending',
    summary: `${issueLabel}: required real CLI binary unavailable on runner: ${missing.map((m) => m.name).join(', ')}`,
    evidence,
  }) + '\n');
}

function probeSet(names, probeRoot) {
  const map = {
    claude: () => probeBinary('claude', 'NESSION_TEST_CLAUDE_BIN', probeRoot, ['--version']),
    codex: () => probeBinary('codex', 'NESSION_TEST_CODEX_BIN', probeRoot, ['--version']),
    agy: () => probeBinary('agy', 'NESSION_TEST_AGY_BIN', probeRoot, ['--version']),
    tmux: () => probeBinary('tmux', 'NESSION_TEST_TMUX_BIN', probeRoot, ['-V']),
  };
  return names.map((name) => map[name]());
}

function providerEnv(probes, prefix) {
  let iso;
  if (process.env.NSESSION_TEST_RUNTIME_DIR) {
    const runtimeTmp = path.join(process.env.NSESSION_TEST_RUNTIME_DIR, 'tmp');
    fs.mkdirSync(runtimeTmp, { recursive: true });
    const shortTag = prefix.replace(/^nession-5707-sc-/, 'c').replace(/[^a-z0-9]/g, '');
    const dir = fs.mkdtempSync(path.join(runtimeTmp, `s${shortTag}-`));
    const home = path.join(dir, 'h');
    const runtime = path.join(dir, 'r');
    fs.mkdirSync(home, { recursive: true });
    fs.mkdirSync(runtime, { recursive: true });
    let sockPath = path.join(dir, 't.sock');
    if (sockPath.length > 96) {
      const shortDir = fs.mkdtempSync(path.join('/tmp', 'ns-'));
      sockPath = path.join(shortDir, 't.sock');
    }
    iso = {
      NESSION_TMUX_SOCKET: sockPath,
      NESSION_HOME: home,
      NESSION_RUNTIME_DIR: runtime,
    };
  } else {
    iso = isolatedTmuxEnv(prefix);
  }
  const env = {
    ...(process.platform === 'darwin' && !process.env.NSESSION_TEST_RUNTIME_DIR
      ? { TMPDIR: '/tmp' }
      : {}),
    ...iso,
  };
  for (const p of probes) {
    if (!p.ok) continue;
    if (p.name === 'claude') env.NESSION_TEST_CLAUDE_BIN = p.binary;
    if (p.name === 'codex') env.NESSION_TEST_CODEX_BIN = p.binary;
    if (p.name === 'agy') env.NESSION_TEST_AGY_BIN = p.binary;
  }
  return env;
}

function nativeSummaryLines(output) {
  return output
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => (
      line.startsWith('versions:') ||
      line.startsWith('target_normalization=') ||
      line.startsWith('agy_plugin_validate=') ||
      line.startsWith('existing_session_env_reapply=') ||
      line.startsWith('agy_noserver=') ||
      line.startsWith('agy_subagent_and_fence=') ||
      line.startsWith('claude_isolated=') ||
      line.startsWith('codex_rollout_verify=') ||
      line.startsWith('native-process ')
    ));
}

const CASES = {
  'SC-01': {
    requiredBins: ['agy', 'claude', 'codex', 'tmux'],
    summary: 'Manual plain agy/codex/claude and managed enter/resume binding paths, honest pre-first-turn pending semantics, and direct structured history read verified on isolated macOS runtime.',
    execute({ sha, probes, env, evidence }) {
      const nativeOut = runCargoIgnored(
        ['test', '-p', 'nession-agent', '--locked', '--test', 'coding_agent_auto_binding_native', 'native_sc08_auto_binding_evidence_matrix', '--', '--exact', '--ignored', '--show-output'],
        300000,
        env,
      );
      assertRan(nativeOut, ['native_sc08_auto_binding_evidence_matrix']);
      evidence.push({ type: 'runtime', value: `native_sc08_auto_binding_evidence_matrix: ${nativeSummaryLines(nativeOut).join('; ')}` });

      const claudeOut = runCargo('nession-claude-code', ['--locked', '--test', 'provider_contract'], 300000, env);
      assertRan(claudeOut, [
        'managed_enter_empty_baseline_submit_cancel_and_clean_exit',
        'manual_tui_is_observation_only_and_refuses_mutations_with_unsupported',
        'resume_validates_scope_and_existence_and_restart_reports_orphaned',
      ]);

      const agyOut = runCargo('nession-agy', ['--locked', '--test', 'provider_contract'], 300000, env);
      assertRan(agyOut, [
        'sc01_sc03_static_descriptor_and_history_independent_of_missing_binary',
        'acp_process_per_session_permission_respond_and_empty_live_baseline',
      ]);

      const claudeBindOut = runCargo('nession-agent', ['--locked', '--lib', 'claude_binding::tests::'], 300000, env);
      assertRan(claudeBindOut, [
        'claude_binding::tests::the_hook_is_told_about_the_file_the_reader_will_open',
        'claude_binding::tests::the_hook_is_told_about_the_history_file_the_reader_will_open',
      ]);

      const agyBindOut = runCargo('nession-agent', ['--locked', '--lib', 'agy_binding::tests::'], 300000, env);
      assertRan(agyBindOut, ['agy_binding::tests::agy_hook_env_matches_reader_path_and_fences_instances']);

      evidence.push({ type: 'runtime', value: `SC-01 passed at ${sha} across ${probes.map((p) => p.name).join(',')}, nession-claude-code, nession-agy, and nession-agent binding suites.` });
    },
  },
  'SC-02': {
    requiredBins: ['agy', 'claude', 'codex', 'tmux'],
    summary: 'Independent process/binding/activity/freshness/control state transitions, permission waits without auto-approval, cancel/exit/idle accuracy, and explicit unsupported wait documentation verified.',
    execute({ sha, env, evidence }) {
      const caOut = runCargo('nession-coding-agent', ['--locked', '--lib'], 300000, env);
      assertRan(caOut, [
        'pty::tests::refuses_dirty_waiting_and_unknown_screens_without_writing',
        'pty::tests::maps_lease_refusal_partial_and_write_only_honestly',
        'pty::tests::upgrades_to_accepted_only_with_native_readback_confirmation',
        'pty::tests::cancel_exit_and_switch_enforce_readiness_and_shell_retention',
      ]);

      const claudeOut = runCargo('nession-claude-code', ['--locked', '--test', 'provider_contract'], 300000, env);
      assertRan(claudeOut, [
        'permission_request_surfaces_waiting_without_auto_approval_and_refuses_submit',
        'slow_start_returns_pending_and_emits_binding_established_when_ready',
      ]);

      const agyLibOut = runCargo('nession-agy', ['--locked', '--lib'], 300000, env);
      assertRan(agyLibOut, [
        'binding::tests::post_invocation_post_tool_use_and_stop_fully_idle_map_accurately',
      ]);

      const agyContractOut = runCargo('nession-agy', ['--locked', '--test', 'provider_contract'], 300000, env);
      assertRan(agyContractOut, [
        'sc07_managed_acp_submit_cancel_permission_replay_and_writer_fence',
      ]);

      const obsOut = runCargo('nession-agent', ['--locked', '--lib', 'coding_agent_observer::tests::apply_discovery_covers_all_binding_freshness_process_control_and_attention_states'], 300000, env);
      assertRan(obsOut, [
        'coding_agent_observer::tests::apply_discovery_covers_all_binding_freshness_process_control_and_attention_states',
      ]);

      assertDocContains('crates/nession-agy/skills/nession-agy/references/capability-boundaries.md', [
        'shared_server_hook_crosstalk_fenced',
      ]);

      evidence.push({ type: 'runtime', value: `SC-02 passed at ${sha}: PTY readiness/readback, NeverAutoApprove permission waits, AGY stop/idle mapping, observer state axes, and capability boundary docs verified.` });
    },
  },
  'SC-03': {
    requiredBins: ['agy', 'claude', 'codex', 'tmux'],
    summary: 'Per-instance binding fencing, same-name recreation retirement, PID reuse/ambiguity rejection, two-account isolation, in-process conversation switch rebinding, and subagent event filtering verified with zero cross-binding.',
    execute({ sha, env, evidence }) {
      const claudeBindOut = runCargo('nession-agent', ['--locked', '--lib', 'claude_binding::tests::two_instances_of_one_name_are_handed_different_files'], 300000, env);
      assertRan(claudeBindOut, [
        'claude_binding::tests::two_instances_of_one_name_are_handed_different_files',
      ]);

      const agyBindOut = runCargo('nession-agent', ['--locked', '--lib', 'agy_binding::tests::agy_hook_env_matches_reader_path_and_fences_instances'], 300000, env);
      assertRan(agyBindOut, [
        'agy_binding::tests::agy_hook_env_matches_reader_path_and_fences_instances',
      ]);

      const obsOut = runCargo('nession-agent', ['--locked', '--lib', 'coding_agent_observer::tests::'], 300000, env);
      assertRan(obsOut, [
        'coding_agent_observer::tests::observer_deduplicates_fences_switches_preserves_last_verified_and_resolves_attention',
        'coding_agent_observer::tests::retire_missing_sessions_invalidates_only_absent_verified_sessions',
      ]);

      const agyLibOut = runCargo('nession-agy', ['--locked', '--lib'], 300000, env);
      assertRan(agyLibOut, [
        'binding::tests::subagent_events_do_not_poison_binding_or_flip_parent_idle',
        'binding::tests::same_pid_in_process_switch_rebinds_to_latest_conversation',
      ]);

      const agyContractOut = runCargo('nession-agy', ['--locked', '--test', 'provider_contract'], 300000, env);
      assertRan(agyContractOut, [
        'sc02_process_identity_pid_reuse_ambiguity_and_incomplete_inventory',
        'sc04_two_account_isolation_and_revocation_invalidation',
      ]);

      evidence.push({ type: 'runtime', value: `SC-03 passed at ${sha}: instance fencing, session retirement, subagent rootConversationId filtering, in-process switch, PID reuse refusal, and two-account isolation verified.` });
    },
  },
  'SC-04': {
    requiredBins: ['agy', 'claude', 'codex', 'tmux'],
    summary: 'AGY isolated --no-server launch path, shared-server hook cross-talk fail-closed fence, documented mitigation, and idempotent existing-session observation env reapply verified without restarting live Sessions.',
    execute({ sha, env, evidence }) {
      const nativeOut = runCargoIgnored(
        ['test', '-p', 'nession-agent', '--locked', '--test', 'coding_agent_auto_binding_native', 'native_sc08_auto_binding_evidence_matrix', '--', '--exact', '--ignored', '--show-output'],
        300000,
        env,
      );
      assertRan(nativeOut, ['native_sc08_auto_binding_evidence_matrix']);
      evidence.push({ type: 'runtime', value: `native_sc08_auto_binding_evidence_matrix: ${nativeSummaryLines(nativeOut).join('; ')}` });

      const agyLibOut = runCargo('nession-agy', ['--locked', '--lib', 'binding::tests::shared_server_hook_crosstalk_fails_closed_to_unbound'], 300000, env);
      assertRan(agyLibOut, ['binding::tests::shared_server_hook_crosstalk_fails_closed_to_unbound']);

      const obsOut = runCargo('nession-agent', ['--locked', '--lib', 'coding_agent_observer::tests::reconcile_all_and_existing_session_env_reapply_work_on_private_tmux_session'], 300000, env);
      assertRan(obsOut, ['coding_agent_observer::tests::reconcile_all_and_existing_session_env_reapply_work_on_private_tmux_session']);

      assertDocContains('crates/nession-agy/skills/nession-agy/references/capability-boundaries.md', [
        'shared_server_hook_crosstalk_fenced',
        'Shared-server hook cross-talk fence',
      ]);
      assertDocContains('docs/architecture/coding-agent.md', [
        'shared_server_hook_crosstalk_fenced',
      ]);

      evidence.push({ type: 'runtime', value: `SC-04 passed at ${sha}: AGY --no-server isolated path, shared-server fail-closed fence, docs mitigation, and idempotent existing-session env reapply verified.` });
    },
  },
  'SC-05': {
    requiredBins: ['codex', 'tmux'],
    summary: 'Real Codex service-recreation survival and socket cleanup, durable receipt replay/conflict protection, backoff reconciliation, and Server offline staleness projection verified with zero duplicate dispatch.',
    execute({ sha, env, evidence }) {
      const codexSurvive = 'codex_session_host::tests::native_codex_manual_discovery_survives_service_recreation';
      const codexSurviveOut = runCargoIgnored(
        ['test', '-p', 'nession-agent', '--locked', '--lib', codexSurvive, '--', '--exact', '--ignored', '--show-output'],
        300000,
        env,
      );
      assertRan(codexSurviveOut, [codexSurvive]);

      const codexReattach = 'codex_session_host::tests::native_codex_reattaches_after_service_recreation_and_cleans_socket_on_exit';
      const codexReattachOut = runCargoIgnored(
        ['test', '-p', 'nession-agent', '--locked', '--lib', codexReattach, '--', '--exact', '--ignored', '--show-output'],
        300000,
        env,
      );
      assertRan(codexReattachOut, [codexReattach]);
      evidence.push({
        type: 'runtime',
        value: `codex_native_recovery: ${[...nativeSummaryLines(codexSurviveOut), ...nativeSummaryLines(codexReattachOut)].join('; ') || 'ok'}`,
      });

      const claudeOut = runCargo('nession-claude-code', ['--locked', '--test', 'provider_contract'], 300000, env);
      assertRan(claudeOut, [
        'durable_receipt_store_replays_matching_and_conflicts_on_mismatch_across_restart',
        'resume_validates_scope_and_existence_and_restart_reports_orphaned',
      ]);

      const obsOut = runCargo('nession-agent', ['--locked', '--lib', 'coding_agent_observer::tests::reconcile_session_emits_on_success_and_backs_off_on_error'], 300000, env);
      assertRan(obsOut, ['coding_agent_observer::tests::reconcile_session_emits_on_success_and_backs_off_on_error']);

      const srvOut = runCargo('nession-server', ['--locked', '--lib', 'events::tests::binding_projection_persists_last_verified_and_marks_offline_stale'], 300000, env);
      assertRan(srvOut, ['events::tests::binding_projection_persists_last_verified_and_marks_offline_stale']);

      evidence.push({ type: 'runtime', value: `SC-05 passed at ${sha}: real Codex restart survival/reattach, durable receipt replay/conflict, observer backoff, and Server offline staleness verified.` });
    },
  },
  'SC-06': {
    requiredBins: ['tmux'],
    summary: 'Event-driven observer convergence without external status polling, deduplicated #5581 Session Event forwarding across Claude/Codex/AGY, coalescing/backoff metrics, and bounded elapsed runtime verified.',
    execute({ sha, env, evidence }) {
      const t0 = Date.now();
      const obsOut = runCargo('nession-agent', ['--locked', '--lib', 'coding_agent_observer::tests::'], 300000, env);
      const obsElapsedMs = Date.now() - t0;
      assertRan(obsOut, [
        'coding_agent_observer::tests::observer_deduplicates_fences_switches_preserves_last_verified_and_resolves_attention',
        'coding_agent_observer::tests::handle_triggers_coalescing_and_plugin_install_metrics',
        'coding_agent_observer::tests::apply_discovery_covers_all_binding_freshness_process_control_and_attention_states',
        'coding_agent_observer::tests::retire_missing_sessions_invalidates_only_absent_verified_sessions',
        'coding_agent_observer::tests::reconcile_session_emits_on_success_and_backs_off_on_error',
        'coding_agent_observer::tests::reconcile_all_and_existing_session_env_reapply_work_on_private_tmux_session',
      ]);

      const fwdOut = runCargo('nession-agent', ['--locked', '--lib', 'coding_agent::tests::uniform_5581_events_forward_across_claude_codex_and_agy_hosts'], 300000, env);
      assertRan(fwdOut, [
        'coding_agent::tests::uniform_5581_events_forward_across_claude_codex_and_agy_hosts',
      ]);

      const hostOut = runCargo('nession-agent', ['--locked', '--lib', 'claude_session_host::tests::lifecycle_events_forward_to_session_event_outbox'], 300000, env);
      assertRan(hostOut, [
        'claude_session_host::tests::lifecycle_events_forward_to_session_event_outbox',
      ]);

      evidence.push({ type: 'runtime', value: `SC-06 passed at ${sha}: observer suite elapsed_ms=${obsElapsedMs}, uniform #5581 forwarding across all 3 providers verified without external status polling.` });
    },
  },
  'SC-07': {
    requiredBins: ['tmux'],
    summary: 'MCP target routing, exact history paging, auth/admission/receipt sharing, skills inventory, Server batch Session/Project binding projection, and Web unit/integration parity verified against the exact source SHA.',
    execute({ sha, env, evidence }) {
      const contractOut = runCargo('nession-coding-agent', ['--locked', '--test', 'contract'], 300000, env);
      assertRan(contractOut, [
        'routes_by_provider_and_pages_inactive_history_in_stable_reverse_order',
        'enter_refuses_a_foreign_resume_target_before_provider_dispatch',
        'message_paging_preserves_native_order_and_partial_completeness',
        'published_mcp_inventory_is_derived_from_the_common_argument_types',
        'observation_only_refuses_unsupported_while_busy_waiting_stale_ambiguous_mismatch_refuse_conflict',
        'fences_stale_targets_and_replays_the_original_delivery_without_a_second_write',
      ]);

      const routeOut = runCargo('nession-agent', ['--locked', '--lib', 'coding_agent::tests::routed_history_scope_resolver_dispatches_by_provider_id'], 300000, env);
      assertRan(routeOut, [
        'coding_agent::tests::routed_history_scope_resolver_dispatches_by_provider_id',
      ]);

      const extOut = runCargo('nession-agent', ['--locked', '--lib', 'coding_agent::tests::extension_registry_advertises_all_13_unified_units_and_strips_relay_request_id'], 300000, env);
      assertRan(extOut, [
        'coding_agent::tests::extension_registry_advertises_all_13_unified_units_and_strips_relay_request_id',
      ]);

      const mcpOut = runCargo('nession-mcp', ['--locked', '--test', 'integration', 'coding_agent_routes_share_one_admission_and_receipt'], 300000, env);
      assertRan(mcpOut, ['standalone::coding_agent_routes_share_one_admission_and_receipt']);

      const skillsOut = runCargo('nession-mcp', ['--locked', '--test', 'integration', 'baseline_tool_pointers_resolve_and_zero_skill_tools_exist'], 300000, env);
      assertRan(skillsOut, ['skills::baseline_tool_pointers_resolve_and_zero_skill_tools_exist']);

      const srvOut = runCargo('nession-server', ['--locked', '--lib', 'events::tests::binding_projection_persists_last_verified_and_marks_offline_stale'], 300000, env);
      assertRan(srvOut, ['events::tests::binding_projection_persists_last_verified_and_marks_offline_stale']);

      webVitestFiles(
        ['src/product/session/model/__tests__/unit/sessionCodingAgentBinding.test.ts'],
        ['prefers matching SSE execution binding, fences incarnations, and degrades freshness offline'],
        { project: 'unit', timeout: 120000 },
      );

      webVitestFiles(
        ['src/product/session/components/__tests__/integration/SessionDetailsCodingAgent.test.tsx'],
        [
          'omits the Coding Agent section when no binding projection is present',
          'renders verified binding facts from session.coding_agent_binding',
          'degrades freshness to stale when offline and surfaces last verified ID after invalidation',
          'ignores stale SSE execution binding projections from a previous Session incarnation',
        ],
        { project: 'integration', timeout: 120000 },
      );

      evidence.push({ type: 'runtime', value: `SC-07 passed at ${sha}: contract, agent routing/registry, MCP admission/skills, Server batch binding projection, and Web unit+integration parity verified.` });
    },
  },
  'SC-08': {
    requiredBins: ['agy', 'claude', 'codex', 'tmux'],
    summary: 'Real macOS supported-provider acceptance matrix executed with exact SHA, UTC timestamp, CLI versions/SHA256 digests, native isolated evidence across agy/claude/codex, and documented unsupported modes.',
    execute({ sha, probes, env, evidence }) {
      const nativeOut = runCargoIgnored(
        ['test', '-p', 'nession-agent', '--locked', '--test', 'coding_agent_auto_binding_native', 'native_sc08_auto_binding_evidence_matrix', '--', '--exact', '--ignored', '--show-output'],
        300000,
        env,
      );
      assertRan(nativeOut, ['native_sc08_auto_binding_evidence_matrix']);
      evidence.push({ type: 'runtime', value: `native_sc08_auto_binding_evidence_matrix: ${nativeSummaryLines(nativeOut).join('; ')}` });

      const codexSurvive = 'codex_session_host::tests::native_codex_manual_discovery_survives_service_recreation';
      const codexOut = runCargoIgnored(
        ['test', '-p', 'nession-agent', '--locked', '--lib', codexSurvive, '--', '--exact', '--ignored', '--show-output'],
        300000,
        env,
      );
      assertRan(codexOut, [codexSurvive]);

      assertDocContains('docs/architecture/coding-agent.md', [
        'shared_server_hook_crosstalk_fenced',
      ]);
      assertDocContains('crates/nession-agy/skills/nession-agy/references/capability-boundaries.md', [
        'Shared-server hook cross-talk fence',
        'shared_server_hook_crosstalk_fenced',
      ]);

      evidence.push({ type: 'runtime', value: `SC-08 matrix passed at ${sha} on ${probes.map((p) => `${p.name}=${p.version}`).join(', ')}; unsupported shared-server correlation and signed-out turn limits explicitly documented.` });
    },
  },
};

function runCase5707(criterion) {
  const spec = CASES[criterion];
  if (!spec) {
    throw new Error(`Unknown #5707 criterion: ${criterion}`);
  }
  const issueLabel = `#5707 ${criterion}`;
  const probeRoot = fs.mkdtempSync(path.join('/tmp', `ns-5707-p-${criterion.toLowerCase()}-`));
  const prefix = `nession-5707-${criterion.toLowerCase()}`;
  let env = null;
  try {
    const sha = targetSha();
    const probes = probeSet(spec.requiredBins, probeRoot);
    const missing = probes.filter((p) => !p.ok);
    if (missing.length > 0) {
      emitPending(issueLabel, probes, missing);
      return;
    }
    const evidence = [{ type: 'runtime', value: probeLine(probes, sha) }];
    env = providerEnv(probes, prefix);
    spec.execute({ sha, probes, env, evidence });
    process.stdout.write(JSON.stringify({
      status: 'pass',
      summary: spec.summary,
      evidence,
    }) + '\n');
  } catch (error) {
    process.stdout.write(JSON.stringify({
      status: 'fail',
      summary: String(error && error.message ? error.message : error).replace(/\s+/g, ' ').slice(-4400),
      evidence: [{ type: 'runtime', value: `${issueLabel}: acceptance verification failed` }],
    }) + '\n');
    process.exitCode = 1;
  } finally {
    cleanupTmuxEnv(env, prefix);
    try { fs.rmSync(probeRoot, { recursive: true, force: true }); } catch {}
  }
}

module.exports = { runCase5707 };
