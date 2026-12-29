//! Relocated from `crates/nession-agent/src/tmux/manager.rs` (#5777 M5a).

use crate::test_support::TestSession;
use nession_agent::extension::ExtensionRegistry;
use nession_agent::tmux::manager::*;
use nession_agy::agent::{
    AgyAgentExtension, AGY_ACCOUNT_ENV_KEY, AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT,
    AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY,
};
use nession_protocol::contracts::env::v1::EnvSnapshot;
use nession_protocol::contracts::env::v1::SessionEnvProfile;
use nession_protocol::contracts::env::v1::{EnvFileRef, EnvSource};
use std::sync::Arc;

async fn tmux_available() -> bool {
    !nession_agent::tmux::util::tmux_version().await.is_empty()
}

fn manager_with_agy_registry(dir: &std::path::Path) -> Arc<SessionManager> {
    let mgr = Arc::new(SessionManager::new().with_env_state_dir(dir.join("env-bindings")));
    let mut alloc =
        nession_common::paths::ExtensionDataRootAllocator::with_plugins_root(dir.join("plugins"));
    let ctx = alloc.allocate("agy").expect("allocate agy plugin root");
    let agy = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(nession_agent::agy_session_context::TmuxAgySessionContext::new(Arc::clone(&mgr))),
        ctx,
    ));
    let registry = Arc::new(
        ExtensionRegistry::new("test-agent", vec![Box::new(agy)], vec![])
            .expect("compose AGY extension registry"),
    );
    // Verify AGY catalog declarations are registered without requiring the `agy` binary.
    let catalog = registry.session_env_catalog();
    assert!(catalog
        .native_defaults
        .iter()
        .any(|d| d.key == AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY
            && d.value == AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT
            && d.required_prestart));
    assert!(catalog
        .user_configs
        .iter()
        .any(|c| c.key == AGY_ACCOUNT_ENV_KEY && c.owner == "agy"));
    mgr.attach_extension_registry(registry);
    mgr
}

#[tokio::test]
async fn sc03_unbound_override_unbind_restore_and_generation_isolation() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mgr = manager_with_agy_registry(dir.path());

    // 1. Unbound new Session receives AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 pre-start.
    let s_unbound = TestSession::new("ext-unbound");
    mgr.create_session(s_unbound.name(), 80, 24, "/tmp", &[])
        .await
        .expect("create unbound session with AGY default");
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_unbound.name(), AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY)
            .await
            .unwrap()
            .as_deref(),
        Some(AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT),
        "unbound session must inherit extension native default"
    );

    // 2. Bound Session with explicit user override overrides plugin default,
    //    and unbinding restores the creation-time plugin default (`1`), not absent.
    let s_bound = TestSession::new("ext-bound");
    let profile_ref = SessionEnvProfile {
        profile: EnvFileRef {
            name: "override.env".to_string(),
            source: EnvSource::Server,
            agent_id: None,
        },
        phase: "create".to_string(),
        content_hash: None,
    };
    let snapshot = EnvSnapshot {
        name: "override.env".to_string(),
        source: EnvSource::Server,
        agent_id: None,
        vars: vec![(
            AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY.to_string(),
            "0".to_string(),
        )],
        warnings: vec![],
    };
    mgr.create_session_with_binding(
        s_bound.name(),
        80,
        24,
        "/tmp",
        SessionBindingInput {
            revision: 1,
            profiles: &[profile_ref],
            snapshots: &[snapshot],
        },
    )
    .await
    .expect("create bound session overriding plugin default");
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_bound.name(), AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY)
            .await
            .unwrap()
            .as_deref(),
        Some("0"),
        "explicit user overlay must override ordinary plugin default"
    );

    // Unbind (apply empty binding rev 2): must restore creation-time plugin default `1`!
    mgr.env()
        .apply_binding(s_bound.name(), 2, &[], &[])
        .await
        .expect("unbind session");
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_bound.name(), AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY)
            .await
            .unwrap()
            .as_deref(),
        Some(AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT),
        "unbinding must restore creation-time plugin default, not unset"
    );

    // 3. Another manager without the AGY extension creates a separate generation
    //    without cross-Session contamination.
    let mgr_plain = SessionManager::new().with_env_state_dir(dir.path().join("plain-bindings"));
    let s_plain = TestSession::new("ext-plain");
    mgr_plain
        .create_session(s_plain.name(), 80, 24, "/tmp", &[])
        .await
        .expect("create plain session without extension");
    assert_eq!(
        mgr_plain
            .tmux_dep()
            .ops()
            .show_environment(s_plain.name(), AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY)
            .await
            .unwrap(),
        None,
        "session without extension must not receive plugin default"
    );
    // Existing unbound session still keeps its creation-time default untouched.
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_unbound.name(), AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY)
            .await
            .unwrap()
            .as_deref(),
        Some(AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn sc01_and_sc03_agy_account_isolation_future_pane_and_fail_closed() {
    use nession_agy::accounts::NATIVE_APP_DATA_DIR_ENV_KEY;
    use nession_agy::agent::AGY_ACCOUNT_ENV_KEY;
    use nession_common::paths::ExtensionDataRootAllocator;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let (mgr, ext) = {
        let mgr =
            Arc::new(SessionManager::new().with_env_state_dir(dir.path().join("env-bindings")));
        let mut alloc = ExtensionDataRootAllocator::with_plugins_root(dir.path().join("plugins"));
        let ctx = alloc.allocate("agy").expect("allocate agy root");
        let ext = Arc::new(AgyAgentExtension::with_extension_context(
            Arc::new(
                nession_agent::agy_session_context::TmuxAgySessionContext::new(Arc::clone(&mgr)),
            ),
            ctx,
        ));
        let reg =
            ExtensionRegistry::new("test-agent", vec![Box::new(Arc::clone(&ext))], Vec::new())
                .expect("build registry");
        mgr.attach_extension_registry(Arc::new(reg));
        (mgr, ext)
    };

    // Enroll two distinct accounts explicitly.
    let store = ext.account_store().expect("account store");
    store
        .enroll_account("personal", Some("personal@example.test"), Some("1.6.0"))
        .expect("enroll personal");
    store
        .enroll_account("work", Some("work@example.test"), Some("1.6.0"))
        .expect("enroll work");

    let personal_native = store.account_native_dir("personal").expect("personal dir");
    let work_native = store.account_native_dir("work").expect("work dir");
    assert_ne!(personal_native, work_native);

    // Create an isolated-capable fixture `agy` binary on a disposable PATH.
    let iso_bin_dir = dir.path().join("bin-isolated");
    std::fs::create_dir_all(&iso_bin_dir).expect("mkdir iso bin");
    let iso_agy = iso_bin_dir.join("agy");
    std::fs::write(
        &iso_agy,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "1.6.0-fixture"
  exit 0
fi
if [ "$1" = "login" ] && [ "$2" = "--status" ]; then
  if [ -n "$ANTIGRAVITY_APP_DATA_DIR" ]; then
echo "auth_root=$ANTIGRAVITY_APP_DATA_DIR"
exit 1
  fi
  exit 1
fi
exit 0
"#,
    )
    .expect("write iso agy");
    std::fs::set_permissions(&iso_agy, std::fs::Permissions::from_mode(0o755))
        .expect("chmod iso agy");

    let base_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string());
    let iso_path = format!("{}:{base_path}", iso_bin_dir.display());
    let fake_home = dir.path().join("user-home");
    std::fs::create_dir_all(&fake_home).expect("mkdir fake home");
    let fake_home_str = fake_home.to_string_lossy().to_string();

    let make_binding = |name: &str, vars: Vec<(String, String)>| {
        let pref = SessionEnvProfile {
            profile: EnvFileRef {
                name: name.to_string(),
                source: EnvSource::Server,
                agent_id: None,
            },
            phase: "create".to_string(),
            content_hash: None,
        };
        let snap = EnvSnapshot {
            name: name.to_string(),
            source: EnvSource::Server,
            agent_id: None,
            vars,
            warnings: vec![],
        };
        (pref, snap)
    };

    // 1. Session A selects `personal` -> resolves to personal/native; HOME/PATH/cwd/unrelated unchanged.
    let s_personal = TestSession::new("agy-acct-personal");
    let (pref_p, snap_p) = make_binding(
        "agy-personal.env",
        vec![
            ("PATH".to_string(), iso_path.clone()),
            ("HOME".to_string(), fake_home_str.clone()),
            (AGY_ACCOUNT_ENV_KEY.to_string(), "personal".to_string()),
            ("UNRELATED_USER_VAR".to_string(), "alpha".to_string()),
        ],
    );
    mgr.create_session_with_binding(
        s_personal.name(),
        80,
        24,
        "/tmp",
        SessionBindingInput {
            revision: 1,
            profiles: &[pref_p],
            snapshots: &[snap_p],
        },
    )
    .await
    .expect("create personal session");

    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_personal.name(), NATIVE_APP_DATA_DIR_ENV_KEY)
            .await
            .unwrap()
            .as_deref(),
        Some(personal_native.to_string_lossy().as_ref()),
        "personal session must receive isolated personal/native root"
    );
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_personal.name(), AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY)
            .await
            .unwrap()
            .as_deref(),
        Some(AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT)
    );
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_personal.name(), "HOME")
            .await
            .unwrap()
            .as_deref(),
        Some(fake_home_str.as_str()),
        "HOME must remain unchanged"
    );
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_personal.name(), "PATH")
            .await
            .unwrap()
            .as_deref(),
        Some(iso_path.as_str()),
        "PATH must remain unchanged (no wrapper injection)"
    );
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_personal.name(), "UNRELATED_USER_VAR")
            .await
            .unwrap()
            .as_deref(),
        Some("alpha")
    );

    // 2. Session B selects `work` -> independent work/native root.
    let s_work = TestSession::new("agy-acct-work");
    let (pref_w, snap_w) = make_binding(
        "agy-work.env",
        vec![
            ("PATH".to_string(), iso_path.clone()),
            ("HOME".to_string(), fake_home_str.clone()),
            (AGY_ACCOUNT_ENV_KEY.to_string(), "work".to_string()),
            ("UNRELATED_USER_VAR".to_string(), "beta".to_string()),
        ],
    );
    mgr.create_session_with_binding(
        s_work.name(),
        80,
        24,
        "/tmp",
        SessionBindingInput {
            revision: 1,
            profiles: &[pref_w],
            snapshots: &[snap_w],
        },
    )
    .await
    .expect("create work session");

    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_work.name(), NATIVE_APP_DATA_DIR_ENV_KEY)
            .await
            .unwrap()
            .as_deref(),
        Some(work_native.to_string_lossy().as_ref()),
        "work session must receive independent work/native root"
    );
    // Session A still retains its personal root (no cross-Session contamination).
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_environment(s_personal.name(), NATIVE_APP_DATA_DIR_ENV_KEY)
            .await
            .unwrap()
            .as_deref(),
        Some(personal_native.to_string_lossy().as_ref())
    );

    // 3. Unknown alias fails explicitly pre-start.
    let s_unknown = TestSession::new("agy-acct-unknown");
    let (pref_u, snap_u) = make_binding(
        "agy-typo.env",
        vec![
            ("PATH".to_string(), iso_path.clone()),
            (AGY_ACCOUNT_ENV_KEY.to_string(), "typo".to_string()),
        ],
    );
    let unknown_err = mgr
        .create_session_with_binding(
            s_unknown.name(),
            80,
            24,
            "/tmp",
            SessionBindingInput {
                revision: 1,
                profiles: &[pref_u],
                snapshots: &[snap_u],
            },
        )
        .await
        .expect_err("unknown alias must fail closed pre-start");
    let unknown_chain = format!("{unknown_err:#}");
    assert!(
        unknown_chain.contains("unknown_agy_account"),
        "unexpected error: {unknown_chain}"
    );

    // 4. Conflicting vendor auth config fails explicitly pre-start.
    let s_conflict = TestSession::new("agy-acct-conflict");
    let (pref_c, snap_c) = make_binding(
        "agy-conflict.env",
        vec![
            ("PATH".to_string(), iso_path.clone()),
            (AGY_ACCOUNT_ENV_KEY.to_string(), "personal".to_string()),
            (
                "GEMINI_API_KEY".to_string(),
                "synthetic-api-key".to_string(),
            ),
        ],
    );
    let conflict_err = mgr
        .create_session_with_binding(
            s_conflict.name(),
            80,
            24,
            "/tmp",
            SessionBindingInput {
                revision: 1,
                profiles: &[pref_c],
                snapshots: &[snap_c],
            },
        )
        .await
        .expect_err("conflicting GEMINI_API_KEY must fail closed");
    let conflict_chain = format!("{conflict_err:#}");
    assert!(
        conflict_chain.contains("conflicting_vendor_auth_config"),
        "unexpected error: {conflict_chain}"
    );

    // 5. Unsupported 1.5.28-like CLI fails explicitly pre-start without
    //    touching shared $HOME/.gemini.
    let unsup_bin_dir = dir.path().join("bin-unsupported");
    std::fs::create_dir_all(&unsup_bin_dir).expect("mkdir unsup bin");
    let unsup_agy = unsup_bin_dir.join("agy");
    std::fs::write(
        &unsup_agy,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "1.5.28"
  exit 0
fi
if [ "$1" = "login" ] && [ "$2" = "--status" ]; then
  mkdir -p "$HOME/.gemini/antigravity-cli"
  echo "Error: not signed in" >&2
  exit 1
fi
exit 0
"#,
    )
    .expect("write unsup agy");
    std::fs::set_permissions(&unsup_agy, std::fs::Permissions::from_mode(0o755))
        .expect("chmod unsup agy");
    let unsup_path = format!("{}:{base_path}", unsup_bin_dir.display());

    let s_unsup = TestSession::new("agy-acct-unsup");
    let (pref_x, snap_x) = make_binding(
        "agy-unsup.env",
        vec![
            ("PATH".to_string(), unsup_path),
            ("HOME".to_string(), fake_home_str.clone()),
            (AGY_ACCOUNT_ENV_KEY.to_string(), "personal".to_string()),
        ],
    );
    let unsup_err = mgr
        .create_session_with_binding(
            s_unsup.name(),
            80,
            24,
            "/tmp",
            SessionBindingInput {
                revision: 1,
                profiles: &[pref_x],
                snapshots: &[snap_x],
            },
        )
        .await
        .expect_err("unsupported agy 1.5.28 must fail closed");
    let unsup_chain = format!("{unsup_err:#}");
    assert!(
        unsup_chain.contains("agy_account_isolation_unsupported"),
        "unexpected error: {unsup_chain}"
    );
    assert!(
        !fake_home.join(".gemini").exists(),
        "failed pre-start must never touch shared user $HOME/.gemini"
    );
}
