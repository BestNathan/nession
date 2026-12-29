//! Real native AGY managed ACP task-control acceptance test (#5416 SC-06).
//!
//! Kept in an integration test target (outside `src/`) so `#[ignore]` native
//! harness code does not dilute `nession-agent` library coverage.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_agent::agy_session_host::{load_or_create_scope_key, AgySessionHost};
use nession_agent::tmux::manager::SessionManager;
use nession_agy::accounts::{
    AgyAccountStore, NATIVE_APP_DATA_DIR_ENV_KEY, NATIVE_GEMINI_DIR_ENV_KEY,
};
use nession_agy::agent::{AgyAgentExtension, AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY};
use nession_agy::provider::{
    AgyHandshakeTimeouts, AgyHost, AgyProvider, AGY_CONTROL_MODE_ENV_KEY, AGY_PROVIDER_ID,
};
use nession_agy::session_context::{AgySessionContext, AgySessionSnapshot};
use nession_coding_agent::{
    Binding, CancelOutcome, CancelTarget, CodingAgentService, Discovery, EnterMode, EnterOutcome,
    EnterTarget, ExitOutcome, GuardedRuntime, HistoryQuery, HistoryScopeResolver, HistorySelector,
    MessageBlock, MessageKind, MessageQuery, MutationAuthority, ProcessPresence, Provider,
    RuntimeActivity, SessionRef, SubmitOutcome,
};
use nession_common::extension::ExtensionContext;

struct NullAgyContext;

#[async_trait]
impl AgySessionContext for NullAgyContext {
    async fn session_snapshot(&self, _session_id: &str) -> Option<AgySessionSnapshot> {
        None
    }
}

#[tokio::test]
#[ignore = "requires real installed agy binary and owner-authorized local auth (SC-06)"]
async fn native_agy_managed_acp_prompt_cancel_and_history_readback() {
    let agy_bin = PathBuf::from(
        std::env::var("NESSION_TEST_AGY_BIN").expect("NESSION_TEST_AGY_BIN must be set"),
    );
    assert!(agy_bin.is_file(), "NESSION_TEST_AGY_BIN must exist");
    let bin_dir = agy_bin
        .parent()
        .expect("agy binary parent dir")
        .to_path_buf();
    let store_dir =
        PathBuf::from(std::env::var("NESSION_AGY_SC06_STORE_DIR").expect(
            "NESSION_AGY_SC06_STORE_DIR must point to the enrolled nession-agy plugin store",
        ));
    let account_alias =
        std::env::var("NESSION_AGY_SC06_ALIAS").unwrap_or_else(|_| "sc06-acceptance".to_string());

    let dir = tempfile::tempdir().expect("tempdir");
    let iso_home = dir.path().join("iso-home");
    let work_dir = dir.path().join("work");
    let iso_gemini = dir.path().join("iso-gemini");
    let ext_data = dir.path().join("agy-ext-data");
    std::fs::create_dir_all(&iso_home).expect("mkdir iso-home");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");
    std::fs::create_dir_all(&iso_gemini).expect("mkdir iso-gemini");
    std::fs::create_dir_all(&ext_data).expect("mkdir ext-data");
    let iso_home_str = iso_home.to_string_lossy().to_string();

    let key = load_or_create_scope_key(&dir.path().join("agy-scope-key")).expect("scope key");
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ExtensionContext::new("agy", ext_data),
    ));
    let tmux = Arc::new(SessionManager::new());
    let host = Arc::new(AgySessionHost::new(Arc::clone(&tmux), agy_ext, Some(key)));
    let provider = Arc::new(AgyProvider::new(host.clone()));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .expect("construct CodingAgentService");

    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() % 1_000_000);
    let acp_sess = format!("agy-native-sc06-acp-{suffix}");
    let path_val = format!(
        "{}:{}",
        bin_dir.to_string_lossy(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
    );
    let iso_gemini_canon = std::fs::canonicalize(&iso_gemini).expect("canonical iso_gemini");
    let iso_app_data = iso_gemini_canon.join("antigravity-cli");

    // Stage the owner-enrolled file-backed OAuth token from AgyAccountStore into
    // this run's disposable `iso_app_data` (0700 dir / 0600 file, UID + O_NOFOLLOW
    // verified). Fails closed if the enrolled alias is missing, logged out, or
    // revoked — never falls back to Keychain or interactive login.
    let account_store = AgyAccountStore::new(store_dir).expect("open enrolled AgyAccountStore");
    let _staged_token_filename = account_store
        .stage_verified_token_into_isolated_dir(&account_alias, &iso_app_data)
        .expect("stage verified file-backed token for enrolled SC-06 alias");

    // 1. Create isolated Session WITHOUT NESSION_AGY_CONTROL_MODE (native enter
    //    must default to managed ACP with no special mode env).
    tmux.create_session(
        &acp_sess,
        100,
        30,
        &work_dir.to_string_lossy(),
        &[
            ("HOME".to_string(), iso_home_str),
            ("PATH".to_string(), path_val),
            (
                NATIVE_GEMINI_DIR_ENV_KEY.to_string(),
                iso_gemini_canon.to_string_lossy().to_string(),
            ),
            (
                NATIVE_APP_DATA_DIR_ENV_KEY.to_string(),
                iso_app_data.to_string_lossy().to_string(),
            ),
            (
                AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY.to_string(),
                "true".to_string(),
            ),
        ],
    )
    .await
    .expect("create isolated acp session");
    tmux.tmux_dep()
        .ops()
        .set_environment(
            &acp_sess,
            NATIVE_GEMINI_DIR_ENV_KEY,
            &iso_gemini_canon.to_string_lossy(),
        )
        .await
        .expect("set session ANTIGRAVITY_GEMINI_DIR");
    tmux.tmux_dep()
        .ops()
        .set_environment(
            &acp_sess,
            NATIVE_APP_DATA_DIR_ENV_KEY,
            &iso_app_data.to_string_lossy(),
        )
        .await
        .expect("set session ANTIGRAVITY_APP_DATA_DIR");
    tmux.tmux_dep()
        .ops()
        .set_environment(&acp_sess, AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY, "true")
        .await
        .expect("set session AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true");

    let session_ref = SessionRef {
        agent_id: "agent-1".to_string(),
        session: acp_sess.clone(),
    };
    let instance_id = host
        .discover(&session_ref)
        .await
        .expect("discover acp session")
        .session_instance_id;
    let authority = MutationAuthority {
        caller: "sc06-acceptance",
        session: &session_ref,
        instance: &instance_id,
    };

    // Fail closed before launching ACP if storage root is not strictly inside iso_gemini.
    let pre_scope = host
        .resolve(
            "agent-1",
            AGY_PROVIDER_ID,
            HistorySelector::Session(&session_ref),
        )
        .await
        .expect("resolve isolated scope");
    let pre_root = host
        .history_root(&pre_scope)
        .await
        .expect("unseal isolated root");
    assert!(
        pre_root.starts_with(&iso_gemini_canon),
        "SC-06 storage root must be strictly isolated under {iso_gemini_canon:?}, got {pre_root:?}"
    );

    // 2. Conversation 1 through full CodingAgentService: Enter(New) -> structured Submit -> completion -> Exit -> readback.
    let entered1 = service
        .enter(
            &authority,
            &EnterTarget {
                session: session_ref.clone(),
                expected_session_instance_id: instance_id.clone(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
            },
            "sc06-enter-1",
        )
        .await
        .expect("Enter(New) managed ACP conv1");
    let (rt1, conv1) = match entered1 {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(conv_ref),
        } => (*runtime_ref, conv_ref),
        other => panic!("expected Entered with conversation_ref, got {other:?}"),
    };
    let guarded1 = GuardedRuntime {
        runtime_ref: rt1.clone(),
        expected_conversation_ref: Some(conv1.clone()),
    };

    let status1 = service
        .status(&session_ref, Some(AGY_PROVIDER_ID))
        .await
        .expect("status conv1");
    match &status1[0].1 {
        Discovery::Present { observation } => {
            assert_eq!(observation.runtime_ref, rt1);
            assert_eq!(observation.process, ProcessPresence::Running);
            assert_eq!(observation.activity, RuntimeActivity::Idle);
            assert_eq!(
                observation.binding,
                Binding::Verified {
                    conversation_ref: conv1.clone(),
                }
            );
        }
        other => panic!("expected Present Idle, got {other:?}"),
    }

    let sub1 = service
        .submit(
            &authority,
            &guarded1,
            "sc06-submit-1",
            "Reply with exactly the single token: NESSION_SC06_OK",
        )
        .await
        .expect("submit conv1");
    assert!(
        matches!(
            sub1,
            SubmitOutcome::Accepted { .. } | SubmitOutcome::InputDispatched
        ),
        "expected Accepted or InputDispatched, got {sub1:?}"
    );

    let mut completed = false;
    for _ in 0..180 {
        if let Ok(rows) = service.status(&session_ref, Some(AGY_PROVIDER_ID)).await {
            if let Some((_, Discovery::Present { observation })) = rows.first() {
                if observation.activity == RuntimeActivity::Idle {
                    completed = true;
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(completed, "conv1 ACP turn must complete and return to Idle");

    let exit1 = service
        .exit(&authority, &guarded1, "sc06-exit-1")
        .await
        .expect("exit conv1");
    assert_eq!(exit1, ExitOutcome::Exited);
    assert_eq!(
        service
            .status(&session_ref, Some(AGY_PROVIDER_ID))
            .await
            .expect("absent after exit1")[0]
            .1,
        Discovery::Absent
    );

    let msg_snap1 = service
        .messages(&MessageQuery {
            conversation_ref: conv1.clone(),
            cursor: None,
            limit: Some(50),
        })
        .await
        .expect("read conv1 messages after exit");
    assert!(
        msg_snap1.items.len() >= 2,
        "expected at least user + assistant messages in conv1, got {}",
        msg_snap1.items.len()
    );
    let saw_assistant_token = msg_snap1.items.iter().any(|m| {
        m.kind == MessageKind::Assistant
            && m.blocks.iter().any(|b| match b {
                MessageBlock::Text { text } => text.contains("NESSION_SC06_OK"),
                _ => false,
            })
    });
    assert!(
        saw_assistant_token,
        "conv1 persisted transcript must contain real assistant output token NESSION_SC06_OK"
    );

    // 3. Conversation 2 with legacy NESSION_AGY_CONTROL_MODE=tui set (must still enter ACP!) + Cancel + Exit.
    tmux.tmux_dep()
        .ops()
        .set_environment(&acp_sess, AGY_CONTROL_MODE_ENV_KEY, "tui")
        .await
        .expect("set legacy NESSION_AGY_CONTROL_MODE=tui");
    let entered2 = service
        .enter(
            &authority,
            &EnterTarget {
                session: session_ref.clone(),
                expected_session_instance_id: instance_id.clone(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
            },
            "sc06-enter-2",
        )
        .await
        .expect("Enter(New) managed ACP conv2 even with legacy tui env");
    let (rt2, conv2) = match entered2 {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(conv_ref),
        } => (*runtime_ref, conv_ref),
        other => panic!("expected Entered conv2, got {other:?}"),
    };
    assert_ne!(
        conv2.provider_conversation_id,
        conv1.provider_conversation_id
    );
    assert_ne!(rt2, rt1);

    let guarded2 = GuardedRuntime {
        runtime_ref: rt2,
        expected_conversation_ref: Some(conv2.clone()),
    };
    let sub2 = service
        .submit(
            &authority,
            &guarded2,
            "sc06-submit-2",
            "Write a comprehensive 2000-word essay covering every decade of computing history from 1800 to 2026 in ten numbered sections.",
        )
        .await
        .expect("submit conv2");
    assert!(
        matches!(
            sub2,
            SubmitOutcome::Accepted { .. } | SubmitOutcome::InputDispatched
        ),
        "expected Accepted or InputDispatched for conv2, got {sub2:?}"
    );

    let observed_turn_ref = match &sub2 {
        SubmitOutcome::Accepted {
            native_turn_ref, ..
        } => native_turn_ref.clone(),
        _ => service
            .status(&session_ref, Some(AGY_PROVIDER_ID))
            .await
            .ok()
            .and_then(|rows| match rows.into_iter().next().map(|(_, d)| d) {
                Some(Discovery::Present { observation }) => observation.native_turn_ref,
                _ => None,
            }),
    };
    let cancel_outcome = service
        .cancel(
            &authority,
            &CancelTarget {
                target: guarded2.clone(),
                expected_native_turn_ref: observed_turn_ref,
            },
            "sc06-cancel-2",
        )
        .await
        .expect("native cancel on conv2");
    assert!(
        matches!(
            cancel_outcome,
            CancelOutcome::Requested | CancelOutcome::Confirmed
        ),
        "expected Requested or Confirmed cancel outcome, got {cancel_outcome:?}"
    );

    let mut conv2_idle = false;
    for _ in 0..80 {
        if let Ok(rows) = service.status(&session_ref, Some(AGY_PROVIDER_ID)).await {
            if let Some((_, Discovery::Present { observation })) = rows.first() {
                if observation.activity == RuntimeActivity::Idle {
                    conv2_idle = true;
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(conv2_idle, "conv2 must return to Idle after native cancel");

    let exit2 = service
        .exit(&authority, &guarded2, "sc06-exit-2")
        .await
        .expect("exit conv2");
    assert_eq!(exit2, ExitOutcome::Exited);

    // 4. Verify exactly the two real conversations exist in isolated scope.
    let history_snap = service
        .conversations(&HistoryQuery {
            scope: conv1.scope.clone(),
            cwd: None,
            cursor: None,
            limit: Some(20),
        })
        .await
        .expect("list isolated conversations");
    let ids: Vec<&str> = history_snap
        .items
        .iter()
        .map(|c| c.conversation_ref.provider_conversation_id.as_str())
        .collect();
    assert_eq!(
        history_snap.items.len(),
        2,
        "isolated scope must contain exactly the 2 test conversations, got {ids:?}"
    );
    assert!(
        ids.contains(&conv1.provider_conversation_id.as_str())
            && ids.contains(&conv2.provider_conversation_id.as_str()),
        "isolated scope must contain both real conversations ({} and {}), got {:?}",
        conv1.provider_conversation_id,
        conv2.provider_conversation_id,
        ids
    );

    println!(
        "native-acp transport=acp-stdio conv1={} conv2={} conv1_messages={} conversations_total={} cancel={:?}",
        conv1.provider_conversation_id,
        conv2.provider_conversation_id,
        msg_snap1.items.len(),
        history_snap.items.len(),
        cancel_outcome
    );

    let _ = tmux.kill_session(&acp_sess).await;
}

/// Real local/staging AGY CLI cold-start `EnterOutcome::Pending` handoff and
/// convergence test (#5663 SC-02).
///
/// Uses a tight `enter_inline_wait` (500ms) so even a warm local `agy acp --stdio`
/// (~3.3s `session/new`) deterministically traverses `EnterOutcome::Pending`,
/// `status()` Waiting -> Idle/Verified convergence with stable `runtime_ref`,
/// `submit()`, `messages()` readback, and clean `exit()`, without ever hitting
/// the 15s `server.mcp.tool.call` deadline.
#[tokio::test]
#[ignore = "requires real installed agy binary and owner-authorized local/staging auth (#5663 SC-02)"]
async fn native_agy_5663_cold_start_pending_handoff_and_convergence() {
    let agy_bin = std::env::var("NESSION_TEST_AGY_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/Users/admin/.local/bin/agy"));
    assert!(
        agy_bin.is_file(),
        "real agy binary must exist at {agy_bin:?}"
    );
    let bin_dir = agy_bin
        .parent()
        .expect("agy binary parent dir")
        .to_path_buf();

    let dir = tempfile::tempdir().expect("tempdir");
    let work_dir = dir.path().join("work");
    let ext_data = dir.path().join("agy-ext-data");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");
    std::fs::create_dir_all(&ext_data).expect("mkdir ext-data");

    let key = load_or_create_scope_key(&dir.path().join("agy-scope-key")).expect("scope key");
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ExtensionContext::new("agy", ext_data),
    ));
    let tmux = Arc::new(SessionManager::new());
    let host = Arc::new(AgySessionHost::new(Arc::clone(&tmux), agy_ext, Some(key)));
    let timeouts = AgyHandshakeTimeouts {
        enter_inline_wait: Duration::from_millis(500),
        ..AgyHandshakeTimeouts::default()
    };
    let provider = Arc::new(AgyProvider::with_timeouts(host.clone(), timeouts));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .expect("construct CodingAgentService");

    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() % 1_000_000);
    let acp_sess = format!("agy-5663-pending-{suffix}");
    let path_val = format!(
        "{}:{}",
        bin_dir.to_string_lossy(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
    );
    let home_val = std::env::var("HOME").expect("HOME must be set");

    let mut env_pairs = vec![
        ("HOME".to_string(), home_val),
        ("PATH".to_string(), path_val),
    ];

    // If an enrolled SC-06 store is configured, stage into an isolated root;
    // otherwise use the local owner-authorized AGY environment.
    if let Ok(store_dir) = std::env::var("NESSION_AGY_SC06_STORE_DIR") {
        let alias = std::env::var("NESSION_AGY_SC06_ALIAS")
            .unwrap_or_else(|_| "sc06-acceptance".to_string());
        let iso_gemini = dir.path().join("iso-gemini");
        std::fs::create_dir_all(&iso_gemini).expect("mkdir iso-gemini");
        let iso_gemini_canon = std::fs::canonicalize(&iso_gemini).expect("canonical iso-gemini");
        let iso_app_data = iso_gemini_canon.join("antigravity-cli");
        let account_store =
            AgyAccountStore::new(PathBuf::from(store_dir)).expect("open AgyAccountStore");
        account_store
            .stage_verified_token_into_isolated_dir(&alias, &iso_app_data)
            .expect("stage verified token");
        env_pairs.push((
            NATIVE_GEMINI_DIR_ENV_KEY.to_string(),
            iso_gemini_canon.to_string_lossy().to_string(),
        ));
        env_pairs.push((
            NATIVE_APP_DATA_DIR_ENV_KEY.to_string(),
            iso_app_data.to_string_lossy().to_string(),
        ));
        env_pairs.push((
            AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY.to_string(),
            "true".to_string(),
        ));
    }

    tmux.create_session(&acp_sess, 100, 30, &work_dir.to_string_lossy(), &env_pairs)
        .await
        .expect("create session");
    for (k, v) in &env_pairs {
        if k == NATIVE_GEMINI_DIR_ENV_KEY
            || k == NATIVE_APP_DATA_DIR_ENV_KEY
            || k == AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY
        {
            tmux.tmux_dep()
                .ops()
                .set_environment(&acp_sess, k, v)
                .await
                .expect("set session env");
        }
    }

    let session_ref = SessionRef {
        agent_id: "agent-1".to_string(),
        session: acp_sess.clone(),
    };
    let instance_id = host
        .discover(&session_ref)
        .await
        .expect("discover session")
        .session_instance_id;
    let authority = MutationAuthority {
        caller: "issue-5663-sc02",
        session: &session_ref,
        instance: &instance_id,
    };

    let enter_started = std::time::Instant::now();
    let enter_outcome = service
        .enter(
            &authority,
            &EnterTarget {
                session: session_ref.clone(),
                expected_session_instance_id: instance_id.clone(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
            },
            "issue-5663-enter-1",
        )
        .await
        .expect("enter must not fail or time out");
    let enter_elapsed = enter_started.elapsed();
    assert!(
        enter_elapsed < Duration::from_secs(15),
        "enter() must return well before MCP 15s deadline, took {enter_elapsed:?}"
    );
    assert_eq!(
        enter_outcome,
        EnterOutcome::Pending,
        "real agy acp cold/warm startup should hand off via EnterOutcome::Pending under 500ms inline wait"
    );

    // Poll status() until Idle + Verified conversation binding.
    let mut ready = None;
    let mut saw_pending_waiting = false;
    for _ in 0..180 {
        let rows = service
            .status(&session_ref, Some(AGY_PROVIDER_ID))
            .await
            .expect("status during convergence");
        if let Discovery::Present { observation } = &rows[0].1 {
            if observation.activity == RuntimeActivity::Waiting
                && observation.binding == Binding::Unbound
            {
                saw_pending_waiting = true;
            }
            if observation.process == ProcessPresence::Running
                && observation.activity == RuntimeActivity::Idle
            {
                if let Binding::Verified { conversation_ref } = &observation.binding {
                    ready = Some((observation.runtime_ref.clone(), conversation_ref.clone()));
                    break;
                }
            }
            assert_ne!(
                observation.process,
                ProcessPresence::NotRunning,
                "ACP handshake failed unexpectedly: waiting_reason={:?}",
                observation.waiting_reason
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let (rt, conv) = ready.expect("Pending real AGY handshake must converge to Idle/Verified");

    let guarded = GuardedRuntime {
        runtime_ref: rt.clone(),
        expected_conversation_ref: Some(conv.clone()),
    };
    let sub = service
        .submit(
            &authority,
            &guarded,
            "issue-5663-submit-1",
            "Reply with exactly the single token: NESSION_5663_OK",
        )
        .await
        .expect("submit after Pending convergence");
    assert!(matches!(
        sub,
        SubmitOutcome::Accepted { .. } | SubmitOutcome::InputDispatched
    ));

    let mut turn_idle = false;
    for _ in 0..180 {
        let rows = service
            .status(&session_ref, Some(AGY_PROVIDER_ID))
            .await
            .expect("status during turn");
        if let Discovery::Present { observation } = &rows[0].1 {
            if observation.activity == RuntimeActivity::Idle {
                turn_idle = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(turn_idle, "turn must return to Idle");

    let messages = service
        .messages(&MessageQuery {
            conversation_ref: conv.clone(),
            cursor: None,
            limit: Some(20),
        })
        .await
        .expect("readback conversation messages");
    assert!(
        !messages.items.is_empty(),
        "conversation messages readback must be non-empty"
    );

    let exited = service
        .exit(&authority, &guarded, "issue-5663-exit-1")
        .await
        .expect("exit converged runtime");
    assert_eq!(exited, ExitOutcome::Exited);

    println!(
        "issue-5663-sc02 enter_elapsed_ms={} saw_pending_waiting={} conv={} messages={}",
        enter_elapsed.as_millis(),
        saw_pending_waiting,
        conv.provider_conversation_id,
        messages.items.len()
    );

    let _ = tmux.kill_session(&acp_sess).await;
}
