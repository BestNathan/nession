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
    AgyControlMode, AgyHost, AgyProvider, AGY_CONTROL_MODE_ENV_KEY, AGY_PROVIDER_ID,
};
use nession_agy::session_context::{AgySessionContext, AgySessionSnapshot};
use nession_coding_agent::{
    Binding, CancelOutcome, CancelTarget, Discovery, EnterMode, EnterOutcome, EnterTarget,
    ExitOutcome, GuardedRuntime, HistoryScopeResolver, HistorySelector, MessageBlock, MessageKind,
    ProcessPresence, Provider, RuntimeActivity, SessionRef, SubmitOutcome,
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
    let provider = AgyProvider::new(host.clone());

    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() % 1_000_000);
    let acp_sess = format!("agy-native-sc06-acp-{suffix}");
    let tui_sess = format!("agy-native-sc06-tui-{suffix}");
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

    // 0. Verify no silent runtime switching: default Session without
    //    NESSION_AGY_CONTROL_MODE=acp resolves to AgyControlMode::Tui.
    tmux.create_session(
        &tui_sess,
        80,
        24,
        &work_dir.to_string_lossy(),
        &[
            ("HOME".to_string(), iso_home_str.clone()),
            ("PATH".to_string(), path_val.clone()),
            (
                NATIVE_GEMINI_DIR_ENV_KEY.to_string(),
                iso_gemini_canon.to_string_lossy().to_string(),
            ),
        ],
    )
    .await
    .expect("create default tui session");
    let tui_ref = SessionRef {
        agent_id: "agent-1".to_string(),
        session: tui_sess.clone(),
    };
    let tui_inst = host
        .discover(&tui_ref)
        .await
        .expect("discover tui session")
        .session_instance_id;
    let tui_ctx = host
        .launch_context(&EnterTarget {
            session: tui_ref,
            expected_session_instance_id: tui_inst,
            provider_id: AGY_PROVIDER_ID.to_string(),
            mode: EnterMode::New,
        })
        .await
        .expect("tui launch_context");
    assert_eq!(tui_ctx.control_mode, AgyControlMode::Tui);
    let _ = tmux.kill_session(&tui_sess).await;

    // 1. Create explicitly selected Managed ACP Session with strictly isolated
    //    HOME, ANTIGRAVITY_GEMINI_DIR, ANTIGRAVITY_APP_DATA_DIR, and
    //    AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true (no Keychain dependency).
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
            (AGY_CONTROL_MODE_ENV_KEY.to_string(), "acp".to_string()),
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
        .set_environment(&acp_sess, AGY_CONTROL_MODE_ENV_KEY, "acp")
        .await
        .expect("set session NESSION_AGY_CONTROL_MODE");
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

    // 2. Conversation 1: Enter(New) -> structured Submit -> turn completion -> Exit -> inactive readback.
    let entered1 = provider
        .enter(&EnterTarget {
            session: session_ref.clone(),
            expected_session_instance_id: instance_id.clone(),
            provider_id: AGY_PROVIDER_ID.to_string(),
            mode: EnterMode::New,
        })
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

    match provider.status(&session_ref).await.expect("status conv1") {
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

    let sub1 = provider
        .submit(
            &guarded1,
            "Reply with exactly the single token: NESSION_SC06_OK",
        )
        .await;
    assert!(
        matches!(
            sub1,
            SubmitOutcome::Accepted { .. } | SubmitOutcome::InputDispatched
        ),
        "expected Accepted or InputDispatched, got {sub1:?}"
    );

    let mut completed = false;
    for _ in 0..180 {
        if let Ok(Discovery::Present { observation }) = provider.status(&session_ref).await {
            if observation.activity == RuntimeActivity::Idle {
                completed = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(completed, "conv1 ACP turn must complete and return to Idle");

    let exit1 = provider.exit(&guarded1).await.expect("exit conv1");
    assert_eq!(exit1, ExitOutcome::Exited);
    assert_eq!(
        provider
            .status(&session_ref)
            .await
            .expect("absent after exit1"),
        Discovery::Absent
    );

    let msg_snap1 = provider
        .messages(&conv1)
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

    // 3. Conversation 2: second real conversation + native Cancel + Exit.
    let entered2 = provider
        .enter(&EnterTarget {
            session: session_ref.clone(),
            expected_session_instance_id: instance_id,
            provider_id: AGY_PROVIDER_ID.to_string(),
            mode: EnterMode::New,
        })
        .await
        .expect("Enter(New) managed ACP conv2");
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
    let sub2 = provider
        .submit(
            &guarded2,
            "Write a comprehensive 2000-word essay covering every decade of computing history from 1800 to 2026 in ten numbered sections.",
        )
        .await;
    assert!(
        matches!(
            sub2,
            SubmitOutcome::Accepted { .. } | SubmitOutcome::InputDispatched
        ),
        "expected Accepted or InputDispatched for conv2, got {sub2:?}"
    );

    let cancel_outcome = provider
        .cancel(&CancelTarget {
            target: guarded2.clone(),
            expected_native_turn_ref: None,
        })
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
        if let Ok(Discovery::Present { observation }) = provider.status(&session_ref).await {
            if observation.activity == RuntimeActivity::Idle {
                conv2_idle = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(conv2_idle, "conv2 must return to Idle after native cancel");

    let exit2 = provider.exit(&guarded2).await.expect("exit conv2");
    assert_eq!(exit2, ExitOutcome::Exited);

    // 4. Verify exactly the two real conversations exist in isolated scope.
    let history_snap = provider
        .conversations(&conv1.scope)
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
