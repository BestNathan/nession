//! Deterministic regression tests for AGY readiness probing and structured
//! `enter` refusal diagnostics (#5899).
//!
//! Uses only isolated temp directories and disposable mock executables — never
//! reads real credentials or touches live Sessions.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nession_agy::acp_client::classify_acp_failure;
use nession_agy::compat::{
    is_supported_agy_version, probe_session_runtime_with_timeout,
    readiness_from_compatibility_report, AvailabilityState, EnvProvenance, SessionExecutionContext,
    PROBE_SCOPE_SESSION_REQUIRED, PROBE_SCOPE_SESSION_TMUX,
};
use nession_agy::conversations::ParsedConversationList;
use nession_agy::provider::{
    AgyHandshakeTimeouts, AgyHost, AgyLaunchContext, AgyObservedSession, AgyProvider,
    AgySpawnedPty, AGY_PROVIDER_ID,
};
use nession_coding_agent::{
    CodingAgentService, EnterMode, EnterTarget, HistoryScope, HistoryScopeResolver,
    HistorySelector, MutationAuthority, Provider, ProviderReadinessState, Refusal, RefusalDetail,
    RuntimeControlTransport, SessionRef,
};
use tokio::sync::Mutex;

const FAKE_TOKEN: &str = "ya29.fake_secret_token_5899";
const FAKE_OAUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth?code=fake_code_5899";
const FAKE_CRED_PATH: &str = "/Users/fake/.gemini/antigravity-cli/antigravity-oauth-token-unified";
const FAKE_SCOPE_ID: &str = "scope-secret-5899-do-not-leak";

fn write_exec_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    let tmp_path = dir.join(format!(".tmp-{}-{name}", std::process::id()));
    {
        fs::write(&tmp_path, body).expect("write script");
        let mut perms = fs::metadata(&tmp_path).expect("stat script").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&tmp_path, perms).expect("chmod script");
    }
    fs::rename(&tmp_path, &path).expect("rename script");
    path
}

fn make_ctx(path_env: Option<String>, cwd: &Path) -> SessionExecutionContext {
    let env_provenance = if path_env.is_some() {
        Some(EnvProvenance::SessionObserved)
    } else {
        Some(EnvProvenance::Unobservable)
    };
    SessionExecutionContext {
        effective_home: Some(cwd.to_path_buf()),
        effective_path: path_env,
        effective_cwd: Some(cwd.to_path_buf()),
        effective_os_user: Some("tester".to_string()),
        sandbox_contained: Some(false),
        env_provenance,
    }
}

fn assert_no_secret_leakage(text: &str) {
    assert!(
        !text.contains(FAKE_TOKEN),
        "leaked bearer/oauth token: {text}"
    );
    assert!(
        !text.contains("accounts.google.com"),
        "leaked oauth url: {text}"
    );
    assert!(
        !text.contains("fake_code_5899"),
        "leaked oauth code: {text}"
    );
    assert!(
        !text.contains("antigravity-oauth-token-unified"),
        "leaked credential path: {text}"
    );
    assert!(
        !text.contains(FAKE_SCOPE_ID),
        "leaked storage_scope_id: {text}"
    );
}

#[derive(Default)]
struct DiagHostState {
    binary: Option<PathBuf>,
    launch_err: Option<RefusalDetail>,
    spawn_pty_err: Option<RefusalDetail>,
    spawn_pty_ok: Option<AgySpawnedPty>,
    captured_pane: Option<Vec<u8>>,
}

struct DiagHost {
    state: Arc<Mutex<DiagHostState>>,
    root: PathBuf,
    cwd: PathBuf,
}

#[async_trait]
impl HistoryScopeResolver for DiagHost {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        _selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        Ok(HistoryScope {
            agent_id: agent_id.to_string(),
            provider_id: provider_id.to_string(),
            storage_scope_id: "default".to_string(),
        })
    }
}

#[async_trait]
impl AgyHost for DiagHost {
    async fn discover(&self, _session: &SessionRef) -> Result<AgyObservedSession, Refusal> {
        Ok(AgyObservedSession {
            session_instance_id: "inst-1".to_string(),
            inventory_complete: true,
            processes: Vec::new(),
            hook_events: Vec::new(),
            authorized_app_data_root: Some(self.root.clone()),
            scope: Some(HistoryScope {
                agent_id: "agent-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                storage_scope_id: "default".to_string(),
            }),
            shared_server_pid: None,
            hook_env_present: true,
            plugin_installed: true,
            process_descendants: Default::default(),
        })
    }

    async fn launch_context(&self, target: &EnterTarget) -> Result<AgyLaunchContext, Refusal> {
        self.launch_context_detailed(target)
            .await
            .map_err(|d| d.refusal)
    }

    async fn launch_context_detailed(
        &self,
        target: &EnterTarget,
    ) -> Result<AgyLaunchContext, RefusalDetail> {
        let state = self.state.lock().await;
        if let Some(err) = state.launch_err.clone() {
            return Err(err);
        }
        let binary = state.binary.clone().ok_or_else(|| {
            RefusalDetail::new(
                Refusal::Unavailable,
                "executable_not_found_in_session_path",
                false,
                "agy missing from Session tmux inherited PATH vs interactive shell PATH",
            )
        })?;
        Ok(AgyLaunchContext {
            session: target.session.clone(),
            instance_id: target.expected_session_instance_id.clone(),
            native_session_id: "$1".to_string(),
            cwd: self.cwd.clone(),
            binary,
            app_data_root: self.root.clone(),
            scope: HistoryScope {
                agent_id: target.session.agent_id.clone(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                storage_scope_id: "default".to_string(),
            },
            env: vec![
                ("PATH".to_string(), "/usr/bin:/bin".to_string()),
                ("HOME".to_string(), self.cwd.to_string_lossy().to_string()),
            ],
            acp_extra_args: Vec::new(),
        })
    }

    async fn history_root(&self, _scope: &HistoryScope) -> Result<PathBuf, Refusal> {
        Ok(self.root.clone())
    }

    async fn has_competing_tui(
        &self,
        _target_session: &SessionRef,
        _scope: &HistoryScope,
        _target_conversation_id: Option<&str>,
        _strict_unbound_fence: bool,
    ) -> Result<bool, Refusal> {
        Ok(false)
    }

    async fn spawn_pty_window(
        &self,
        ctx: &AgyLaunchContext,
        args: Vec<String>,
    ) -> Result<AgySpawnedPty, Refusal> {
        self.spawn_pty_window_detailed(ctx, args)
            .await
            .map_err(|d| d.refusal)
    }

    async fn spawn_pty_window_detailed(
        &self,
        _ctx: &AgyLaunchContext,
        _args: Vec<String>,
    ) -> Result<AgySpawnedPty, RefusalDetail> {
        let state = self.state.lock().await;
        if let Some(err) = state.spawn_pty_err.clone() {
            return Err(err);
        }
        state.spawn_pty_ok.clone().ok_or_else(|| {
            RefusalDetail::new(
                Refusal::Unavailable,
                "pty_spawn_failed",
                true,
                "tmux new-window failed to spawn managed PTY",
            )
        })
    }

    async fn capture_pty_pane(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        _owned: &nession_agy::provider::AgyOwnedPtyIdentity,
        _lines: u32,
    ) -> Result<Vec<u8>, Refusal> {
        let state = self.state.lock().await;
        state.captured_pane.clone().ok_or(Refusal::NotFound)
    }

    async fn cli_list_conversations(
        &self,
        _scope: &HistoryScope,
    ) -> Option<ParsedConversationList> {
        None
    }
}

#[tokio::test]
async fn probe_accepts_1_6_3_and_reports_absent_vs_external_binary_without_daemon_fallback() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let external_bin = tmp.path().join("external-bin");
    let empty_bin = tmp.path().join("empty-bin");
    let work = tmp.path().join("work");
    fs::create_dir_all(&external_bin).unwrap();
    fs::create_dir_all(&empty_bin).unwrap();
    fs::create_dir_all(&work).unwrap();

    write_exec_script(
        &external_bin,
        "agy",
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "1.6.3"
  exit 0
fi
if [ "$1" = "--help" ]; then
  echo "Available subcommands:"
  echo "  acp             Start ACP server"
  echo "  conversations   Manage conversations"
  exit 0
fi
if [ "$1" = "conversations" ] && [ "$2" = "list" ] && [ "$3" = "--help" ]; then
  echo "Usage: agy conversations list [flags]"
  echo "  --limit  Max conversations (0 for all)"
  exit 0
fi
if [ "$1" = "acp" ] && [ "$2" = "--help" ]; then
  echo "Usage: agy acp [flags]"
  echo "  --stdio  Use stdio transport"
  exit 0
fi
exit 1
"#,
    );

    assert!(is_supported_agy_version("1.6.3"));
    assert!(is_supported_agy_version("1.5.21"));
    assert!(!is_supported_agy_version("0.9.9"));

    // 1. Present in Session PATH -> Ready, version 1.6.3, native_acp available.
    let ready_ctx = make_ctx(Some(external_bin.to_string_lossy().to_string()), &work);
    let ready_report = probe_session_runtime_with_timeout(&ready_ctx, Duration::from_secs(3)).await;
    assert_eq!(ready_report.availability, AvailabilityState::Available);
    assert_eq!(
        ready_report.version.as_deref(),
        Some("1.6.3"),
        "report: {ready_report:?}"
    );
    let ready = readiness_from_compatibility_report(&ready_report);
    assert_eq!(ready.state, ProviderReadinessState::Ready);
    assert_eq!(ready.probe_scope, PROBE_SCOPE_SESSION_TMUX);
    assert_eq!(ready.version.as_deref(), Some("1.6.3"));
    assert_eq!(ready.reason, None);
    let caps = ready.capabilities.expect("capabilities");
    assert_eq!(caps.managed_pty.as_deref(), Some("available"));
    assert_eq!(caps.native_acp.as_deref(), Some("available"));
    assert_eq!(caps.conversations_list.as_deref(), Some("available"));

    // 2. Empty Session PATH while agy exists elsewhere on disk -> Absent (zero daemon fallback).
    let absent_ctx = make_ctx(Some(empty_bin.to_string_lossy().to_string()), &work);
    let absent_report =
        probe_session_runtime_with_timeout(&absent_ctx, Duration::from_secs(3)).await;
    let absent = readiness_from_compatibility_report(&absent_report);
    assert_eq!(absent.state, ProviderReadinessState::Absent);
    assert_eq!(
        absent.reason.as_deref(),
        Some("executable_not_found_in_session_path")
    );
    assert_eq!(absent.retryable, Some(false));
    let rem = absent.remediation.expect("remediation");
    assert!(rem.contains("tmux inherited PATH"), "remediation: {rem}");
    assert!(rem.contains("interactive shell PATH"), "remediation: {rem}");

    // 3. Unobservable Session PATH -> Unobservable (never falls back to daemon PATH).
    let unobs_ctx = make_ctx(None, &work);
    let unobs_report = probe_session_runtime_with_timeout(&unobs_ctx, Duration::from_secs(3)).await;
    let unobs = readiness_from_compatibility_report(&unobs_report);
    assert_eq!(unobs.state, ProviderReadinessState::Unobservable);
    assert_eq!(unobs.reason.as_deref(), Some("session_env_unobservable"));
    assert_eq!(unobs.retryable, Some(true));

    // 4. Provider probe_readiness(None) refuses daemon PATH/HOME fallback.
    let host = Arc::new(DiagHost {
        state: Arc::new(Mutex::new(DiagHostState::default())),
        root: tmp.path().to_path_buf(),
        cwd: work,
    });
    let provider = AgyProvider::new(host);
    let no_session = provider.probe_readiness(None).await.expect("readiness");
    assert_eq!(no_session.state, ProviderReadinessState::Unobservable);
    assert_eq!(no_session.probe_scope, PROBE_SCOPE_SESSION_REQUIRED);
    assert_eq!(
        no_session.reason.as_deref(),
        Some("session_required_for_probe")
    );
}

#[tokio::test]
async fn probe_classifies_version_failure_unsupported_non_exec_acp_missing_and_timeout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let work = tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();

    // Non-zero --version -> version_probe_failed.
    let fail_dir = tmp.path().join("fail-bin");
    fs::create_dir_all(&fail_dir).unwrap();
    write_exec_script(
        &fail_dir,
        "agy",
        "#!/bin/sh\necho 'broken runtime' >&2\nexit 1\n",
    );
    let fail_report = probe_session_runtime_with_timeout(
        &make_ctx(Some(fail_dir.to_string_lossy().to_string()), &work),
        Duration::from_secs(2),
    )
    .await;
    let fail_ready = readiness_from_compatibility_report(&fail_report);
    assert_eq!(fail_ready.state, ProviderReadinessState::Error);
    assert_eq!(fail_ready.reason.as_deref(), Some("version_probe_failed"));
    assert_eq!(fail_ready.retryable, Some(true));

    // Old 0.x version -> version_unsupported.
    let old_dir = tmp.path().join("old-bin");
    fs::create_dir_all(&old_dir).unwrap();
    write_exec_script(
        &old_dir,
        "agy",
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '0.9.1'; exit 0; fi\nexit 1\n",
    );
    let old_report = probe_session_runtime_with_timeout(
        &make_ctx(Some(old_dir.to_string_lossy().to_string()), &work),
        Duration::from_secs(2),
    )
    .await;
    let old_ready = readiness_from_compatibility_report(&old_report);
    assert_eq!(old_ready.state, ProviderReadinessState::Unsupported);
    assert_eq!(old_ready.reason.as_deref(), Some("version_unsupported"));
    assert_eq!(old_ready.retryable, Some(false));
    assert_eq!(old_ready.version.as_deref(), Some("0.9.1"));

    // Non-executable agy -> permission_denied.
    let noexec_dir = tmp.path().join("noexec-bin");
    fs::create_dir_all(&noexec_dir).unwrap();
    let noexec_path = noexec_dir.join("agy");
    fs::write(&noexec_path, "#!/bin/sh\necho 1.6.3\n").unwrap();
    let mut perms = fs::metadata(&noexec_path).unwrap().permissions();
    perms.set_mode(0o644);
    fs::set_permissions(&noexec_path, perms).unwrap();
    let noexec_report = probe_session_runtime_with_timeout(
        &make_ctx(Some(noexec_dir.to_string_lossy().to_string()), &work),
        Duration::from_secs(2),
    )
    .await;
    let noexec_ready = readiness_from_compatibility_report(&noexec_report);
    assert_eq!(noexec_ready.state, ProviderReadinessState::Blocked);
    assert_eq!(noexec_ready.reason.as_deref(), Some("permission_denied"));
    assert_eq!(noexec_ready.retryable, Some(false));

    // Missing acp subcommand -> Ready for managed_pty with reason acp_subcommand_unsupported.
    let noacp_dir = tmp.path().join("noacp-bin");
    fs::create_dir_all(&noacp_dir).unwrap();
    write_exec_script(
        &noacp_dir,
        "agy",
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "1.6.3"; exit 0; fi
if [ "$1" = "--help" ]; then echo "Available subcommands:\n  conversations  List"; exit 0; fi
exit 1
"#,
    );
    let noacp_report = probe_session_runtime_with_timeout(
        &make_ctx(Some(noacp_dir.to_string_lossy().to_string()), &work),
        Duration::from_secs(2),
    )
    .await;
    let noacp_ready = readiness_from_compatibility_report(&noacp_report);
    assert_eq!(noacp_ready.state, ProviderReadinessState::Ready);
    assert_eq!(
        noacp_ready.reason.as_deref(),
        Some("acp_subcommand_unsupported")
    );
    assert_eq!(
        noacp_ready.capabilities.unwrap().native_acp.as_deref(),
        Some("unsupported")
    );

    // Timeout short-circuits after 1x timeout (never 4x).
    let hang_dir = tmp.path().join("hang-bin");
    fs::create_dir_all(&hang_dir).unwrap();
    write_exec_script(&hang_dir, "agy", "#!/bin/sh\n/bin/sleep 5\n");
    let start = Instant::now();
    let timeout_report = probe_session_runtime_with_timeout(
        &make_ctx(Some(hang_dir.to_string_lossy().to_string()), &work),
        Duration::from_millis(250),
    )
    .await;
    let elapsed = start.elapsed();
    let timeout_ready = readiness_from_compatibility_report(&timeout_report);
    assert_eq!(timeout_ready.state, ProviderReadinessState::Error);
    assert_eq!(timeout_ready.reason.as_deref(), Some("probe_timeout"));
    assert_eq!(timeout_ready.retryable, Some(true));
    assert!(
        elapsed < Duration::from_millis(1200),
        "probe timeout must short-circuit instead of multiplying by 4x; elapsed={elapsed:?}"
    );
}

#[test]
fn classify_acp_failure_distinguishes_all_reasons_and_redacts_secrets() {
    let auth_req_stderr = format!(
        "not signed in; run 'agy login'. Bearer {FAKE_TOKEN} {FAKE_OAUTH_URL} {FAKE_CRED_PATH} storage_scope_id={FAKE_SCOPE_ID}"
    );
    let auth_req = classify_acp_failure(&auth_req_stderr, None, false);
    assert_eq!(auth_req.refusal, Refusal::Forbidden);
    assert_eq!(auth_req.reason, "auth_required");
    assert!(!auth_req.retryable);
    assert_no_secret_leakage(&auth_req.remediation);
    assert_no_secret_leakage(auth_req.message.as_deref().unwrap_or_default());

    let auth_fail = classify_acp_failure("oauth error: invalid_grant token revoked", None, false);
    assert_eq!(auth_fail.refusal, Refusal::Forbidden);
    assert_eq!(auth_fail.reason, "auth_failed");
    assert!(!auth_fail.retryable);

    let trust = classify_acp_failure("error: workspace not trusted", None, false);
    assert_eq!(trust.refusal, Refusal::Forbidden);
    assert_eq!(trust.reason, "workspace_trust_refused");
    assert!(!trust.retryable);

    let perm = classify_acp_failure("EACCES: permission denied", None, false);
    assert_eq!(perm.refusal, Refusal::Forbidden);
    assert_eq!(perm.reason, "permission_denied");
    assert!(!perm.retryable);

    let no_acp = classify_acp_failure("unknown subcommand: acp", None, false);
    assert_eq!(no_acp.refusal, Refusal::Unsupported);
    assert_eq!(no_acp.reason, "acp_subcommand_unsupported");
    assert!(!no_acp.retryable);

    let bad_ver = classify_acp_failure("unsupported protocol version 99", None, false);
    assert_eq!(bad_ver.refusal, Refusal::Unsupported);
    assert_eq!(bad_ver.reason, "version_unsupported");
    assert!(!bad_ver.retryable);

    let timeout = classify_acp_failure("", None, true);
    assert_eq!(timeout.refusal, Refusal::Unavailable);
    assert_eq!(timeout.reason, "acp_handshake_timeout");
    assert!(timeout.retryable);

    let generic = classify_acp_failure("unexpected EOF", None, false);
    assert_eq!(generic.refusal, Refusal::Unavailable);
    assert_eq!(generic.reason, "acp_handshake_failed");
    assert!(generic.retryable);
}

#[tokio::test]
async fn enter_detailed_reports_acp_timeout_eof_auth_and_pty_spawn_and_boot_timeout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("antigravity-cli");
    let work = tmp.path().join("work");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&work).unwrap();

    let timeouts = AgyHandshakeTimeouts {
        enter_inline_wait: Duration::from_secs(2),
        init_timeout: Duration::from_millis(600),
        session_timeout: Duration::from_millis(600),
        total_handshake_timeout: Duration::from_millis(900),
        failure_retention: Duration::from_secs(60),
        pty_boot_wait: Duration::from_millis(120),
        pty_boot_poll_interval: Duration::from_millis(20),
    };
    let state = Arc::new(Mutex::new(DiagHostState::default()));
    let host = Arc::new(DiagHost {
        state: Arc::clone(&state),
        root,
        cwd: work,
    });
    let provider = Arc::new(AgyProvider::with_timeouts(host.clone(), timeouts));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host).unwrap();
    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "diag-s1".to_string(),
    };
    let authority = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };

    // 1. ACP handshake timeout.
    let hang_acp = write_exec_script(tmp.path(), "agy-hang-acp", "#!/bin/sh\n/bin/sleep 5\n");
    state.lock().await.binary = Some(hang_acp);
    let err = service
        .enter_detailed(
            &authority,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
                control_transport: Some(RuntimeControlTransport::NativeAcp),
            },
            "req-acp-timeout",
        )
        .await
        .expect_err("expected acp timeout");
    assert_eq!(err.reason, "acp_handshake_timeout");
    assert!(err.retryable);

    // 2. ACP EOF with auth-required stderr carrying secrets -> redacted auth_required.
    let auth_acp = write_exec_script(
        tmp.path(),
        "agy-auth-acp",
        &format!(
            "#!/bin/sh\necho \"not signed in; Bearer {FAKE_TOKEN} {FAKE_OAUTH_URL} {FAKE_CRED_PATH} storage_scope_id={FAKE_SCOPE_ID}\" >&2\nexit 1\n"
        ),
    );
    state.lock().await.binary = Some(auth_acp);
    let err = service
        .enter_detailed(
            &authority,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
                control_transport: Some(RuntimeControlTransport::NativeAcp),
            },
            "req-acp-auth",
        )
        .await
        .expect_err("expected auth_required");
    assert_eq!(err.refusal, Refusal::Forbidden, "unexpected err: {err:?}");
    assert_eq!(err.reason, "auth_required");
    assert!(!err.retryable);
    assert_no_secret_leakage(&err.remediation);
    assert_no_secret_leakage(err.message.as_deref().unwrap_or_default());

    // 3. Managed PTY spawn failure -> pty_spawn_failed.
    let good_bin = write_exec_script(
        tmp.path(),
        "agy-noop",
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 1.6.3; exit 0; fi\nexit 0\n",
    );
    state.lock().await.binary = Some(good_bin);
    state.lock().await.spawn_pty_err = Some(RefusalDetail::new(
        Refusal::Unavailable,
        "pty_spawn_failed",
        true,
        "tmux new-window failed to spawn managed AGY PTY",
    ));
    let err = service
        .enter_detailed(
            &authority,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
                control_transport: Some(RuntimeControlTransport::ManagedPty),
            },
            "req-pty-spawn-fail",
        )
        .await
        .expect_err("expected pty_spawn_failed");
    assert_eq!(err.reason, "pty_spawn_failed");
    assert!(err.retryable);

    // 4. Managed PTY spawned but exits immediately -> boot_timeout (or workspace_trust_refused on trust prompt).
    state.lock().await.spawn_pty_err = None;
    state.lock().await.spawn_pty_ok = Some(AgySpawnedPty {
        owned: nession_agy::provider::AgyOwnedPtyIdentity {
            window_id: "@99".to_string(),
            pane_id: "%99".to_string(),
            pid: 99999,
            start: (1, 1),
        },
        runtime_ref: nession_agy::provider::agy_runtime_reference(
            &session,
            "inst-1",
            "%99",
            99999,
            (1, 1),
        ),
        hook_log_path: None,
    });
    state.lock().await.captured_pane = None;
    let err = service
        .enter_detailed(
            &authority,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
                control_transport: Some(RuntimeControlTransport::ManagedPty),
            },
            "req-pty-boot-timeout",
        )
        .await
        .expect_err("expected boot_timeout");
    assert_eq!(err.reason, "boot_timeout");
    assert!(err.retryable);

    // 5. Managed PTY exits after displaying workspace trust refusal -> workspace_trust_refused.
    state.lock().await.captured_pane = Some(b"error: workspace not trusted\n".to_vec());
    let err = service
        .enter_detailed(
            &authority,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
                control_transport: Some(RuntimeControlTransport::ManagedPty),
            },
            "req-pty-trust-refused",
        )
        .await
        .expect_err("expected workspace_trust_refused");
    assert_eq!(err.refusal, Refusal::Forbidden, "unexpected err: {err:?}");
    assert_eq!(err.reason, "workspace_trust_refused");
    assert!(!err.retryable);

    let _ = HashMap::<String, String>::new();
}
