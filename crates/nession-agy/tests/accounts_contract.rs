//! `#5239` contract tests for AGY extension-managed local OAuth credential
//! persistence, reconciliation, authorized capability operations, and
//! signed-out native directory isolation probing (SC-02, SC-04, SC-05).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use nession_agy::accounts::{
    probe_native_dir_isolation, validate_account_alias, AccountState, AccountStoreError,
    AgyAccountStore, NativeIsolationSupport, NATIVE_APP_DATA_DIR_ENV_KEY,
    NATIVE_OAUTH_TOKEN_FILENAME, NATIVE_OAUTH_UNIFIED_SESSION_FILENAME,
    NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
};
use nession_agy::agent::AgyAgentExtension;
use nession_agy::protocol::accounts::v1::{
    AgyAccountsActionV1, AgyAccountsRequestV1, AgyAccountsResponseV1, AgyAccountsStateV1,
};
use nession_agy::session_context::{AgySessionContext, AgySessionSnapshot};
use nession_agy::tools::AgyToolProvider;
use nession_common::extension::AgentExtension;
use nession_common::paths::ExtensionDataRootAllocator;
use nession_mcp::backend::{
    ClusterBackend, NodeBackend, UnavailableClusterBackend, UnavailableNodeBackend,
};
use nession_mcp::provider::McpToolProvider;
use nession_mcp::ToolContext;
use serde_json::{json, Map, Value};
use tempfile::tempdir;

struct StaticActiveContext {
    active_aliases: BTreeSet<String>,
}

#[async_trait]
impl AgySessionContext for StaticActiveContext {
    async fn session_snapshot(&self, _session_id: &str) -> Option<AgySessionSnapshot> {
        None
    }

    async fn active_selected_agy_accounts(&self) -> BTreeSet<String> {
        self.active_aliases.clone()
    }
}

#[cfg(unix)]
fn write_executable_script(
    dir: &Path,
    name: &str,
    body: &str,
) -> std::io::Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, body)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

#[test]
fn sc02_token_create_atomic_replace_refresh_restart_and_negative_security_checks() {
    let root = tempdir().expect("disposable root");
    let data_dir = root.path().join("plugins").join("agy");
    fs::create_dir_all(&data_dir).expect("create plugin data dir");
    let source_native = root.path().join("native_source");
    fs::create_dir_all(&source_native).expect("create native source dir");

    let store = AgyAccountStore::new(data_dir.clone()).expect("init account store");

    // 1. Explicit enrollment creates PendingLogin account with 0700 dirs.
    let enrolled = store
        .enroll_account(
            "personal",
            Some("user-personal@example.test"),
            Some("1.6.0"),
        )
        .expect("enroll personal");
    assert_eq!(enrolled.alias, "personal");
    assert_eq!(enrolled.state, AccountState::PendingLogin);
    assert_eq!(enrolled.credential_generation, 0);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let account_mode = fs::metadata(data_dir.join("accounts").join("personal"))
            .expect("stat account dir")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(account_mode, 0o700, "account dir must be 0700");
    }

    // 2. Native fixture creates opaque token -> discovery registers & persists it.
    let secret_v1 = "ya29.SYNTHETIC_SECRET_TOKEN_V1_DO_NOT_LEAK";
    let src_token = source_native.join(NATIVE_OAUTH_TOKEN_FILENAME);
    fs::write(&src_token, secret_v1).expect("write v1 token");

    let s1 = store
        .reconcile_account_from_native_root("personal", &source_native, None, Some("1.6.0"))
        .expect("reconcile v1");
    assert_eq!(s1.state, AccountState::Authenticated);
    assert_eq!(s1.credential_generation, 1);
    assert_eq!(
        s1.display_identity.as_deref(),
        Some("user-personal@example.test")
    );

    let persisted_token = data_dir
        .join("accounts")
        .join("personal")
        .join("native")
        .join(NATIVE_OAUTH_TOKEN_FILENAME);
    assert_eq!(
        fs::read_to_string(&persisted_token).expect("read persisted v1"),
        secret_v1
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let token_mode = fs::metadata(&persisted_token)
            .expect("stat token file")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(token_mode, 0o600, "persisted token file must be 0600");
    }

    // 3. Atomic replace (temp + rename) simulates native token refresh.
    let secret_v2 = "ya29.SYNTHETIC_SECRET_TOKEN_V2_REFRESHED";
    let tmp_src = source_native.join(".antigravity-oauth-token.tmp");
    fs::write(&tmp_src, secret_v2).expect("write temp v2");
    fs::rename(&tmp_src, &src_token).expect("atomic rename v2");

    let s2 = store
        .reconcile_account_from_native_root("personal", &source_native, None, Some("1.6.0"))
        .expect("reconcile v2");
    assert_eq!(s2.state, AccountState::Authenticated);
    assert_eq!(s2.credential_generation, 2);
    assert_eq!(s2.alias, "personal");
    assert_eq!(
        s2.display_identity.as_deref(),
        Some("user-personal@example.test")
    );
    assert_eq!(
        fs::read_to_string(&persisted_token).expect("read persisted v2"),
        secret_v2
    );

    // 4. Logout (source token removed) -> LoggedOut without deleting enrollment.
    fs::remove_file(&src_token).expect("remove source token");
    let s_logged_out = store
        .reconcile_account_from_native_root("personal", &source_native, None, None)
        .expect("reconcile logout");
    assert_eq!(s_logged_out.state, AccountState::LoggedOut);
    assert_eq!(s_logged_out.credential_generation, 2);

    // 5. Re-authenticate (v3) and survive Agent restart.
    let secret_v3 = "ya29.SYNTHETIC_SECRET_TOKEN_V3_REAUTH";
    fs::write(&src_token, secret_v3).expect("write v3");
    let s3 = store
        .reconcile_account_from_native_root("personal", &source_native, None, None)
        .expect("reconcile v3");
    assert_eq!(s3.state, AccountState::Authenticated);
    assert_eq!(s3.credential_generation, 3);

    // Simulate Agent restart: reopen store from same data_dir.
    let restarted = AgyAccountStore::new(data_dir.clone()).expect("reopen after restart");
    let listed = restarted
        .reconcile_all_persisted(&BTreeSet::new())
        .expect("reconcile after restart");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].alias, "personal");
    assert_eq!(listed[0].state, AccountState::Authenticated);
    assert_eq!(listed[0].credential_generation, 3);

    // 6. Negative security checks — zero secret leaks.
    for bad_alias in ["", "../escape", "UPPER", "a/b", "has.dot", "a b", "-dash"] {
        assert_eq!(
            validate_account_alias(bad_alias),
            Err(AccountStoreError::InvalidAlias),
            "alias {bad_alias:?} must be rejected"
        );
    }

    // Conflicting identity rejected.
    let conflict = store.reconcile_account_from_native_root(
        "personal",
        &source_native,
        Some("different-user@example.test"),
        None,
    );
    assert_eq!(conflict, Err(AccountStoreError::ConflictingIdentity));

    // Empty (transient/partial) token rejected without overwriting persisted v3.
    fs::write(&src_token, b"").expect("write empty transient file");
    let empty_err =
        store.reconcile_account_from_native_root("personal", &source_native, None, None);
    assert_eq!(
        empty_err,
        Err(AccountStoreError::TransientOrMalformedCredential)
    );
    assert_eq!(
        fs::read_to_string(&persisted_token).expect("v3 preserved"),
        secret_v3
    );

    // Symlink escape rejected.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = root.path().join("outside-secret");
        fs::write(&outside, "ya29.OUTSIDE_SECRET_MUST_NOT_BE_READ").expect("write outside");
        fs::remove_file(&src_token).expect("remove src token");
        symlink(&outside, &src_token).expect("create symlink escape");
        let sym_err =
            store.reconcile_account_from_native_root("personal", &source_native, None, None);
        assert_eq!(sym_err, Err(AccountStoreError::SymlinkDenied));
        let err_text = sym_err.unwrap_err().to_string();
        assert!(!err_text.contains("OUTSIDE_SECRET"));
        assert!(!err_text.contains(outside.to_string_lossy().as_ref()));
    }

    // Mismatched owner UID rejected.
    #[cfg(unix)]
    {
        let euid = unsafe { libc::geteuid() };
        let wrong_uid_store = AgyAccountStore::with_expected_uid(data_dir.clone(), euid + 1);
        assert_eq!(
            wrong_uid_store.unwrap_err(),
            AccountStoreError::OwnerMismatch
        );
    }

    // Serialized public summary never leaks token bytes or filesystem paths.
    let summary_json = serde_json::to_string(&listed).expect("serialize summaries");
    assert!(!summary_json.contains("SYNTHETIC_SECRET_TOKEN"));
    assert!(!summary_json.contains(data_dir.to_string_lossy().as_ref()));
    assert!(!summary_json.contains(NATIVE_OAUTH_TOKEN_FILENAME));
}

#[tokio::test]
async fn sc04_authorized_capability_list_enroll_remove_in_use_refusal_and_non_secret_output() {
    let root = tempdir().expect("disposable root");
    let mut allocator = ExtensionDataRootAllocator::with_plugins_root(root.path().join("plugins"));
    let ext_ctx = allocator.allocate("agy").expect("allocate agy root");
    let data_dir = ext_ctx.data_dir().to_path_buf();

    let ctx = Arc::new(StaticActiveContext {
        active_aliases: BTreeSet::from(["personal".to_string()]),
    });
    let ext = Arc::new(AgyAgentExtension::with_extension_context(ctx, ext_ctx));
    let provider = AgyToolProvider::new("agent-alpha", Arc::clone(&ext));
    let accounts_tool = provider
        .tools()
        .expect("tools")
        .into_iter()
        .find(|t| t.name() == "nession_agy_accounts")
        .expect("nession_agy_accounts tool present");

    let cluster: Arc<dyn ClusterBackend> = Arc::new(UnavailableClusterBackend::new("no server"));
    let node: Arc<dyn NodeBackend> = Arc::new(UnavailableNodeBackend::new("no agent"));
    let tool_ctx = ToolContext::new(cluster, node);

    // Foreign agent_id is rejected immediately.
    let mut foreign_args = Map::new();
    foreign_args.insert("agent_id".to_string(), json!("agent-beta"));
    foreign_args.insert("action".to_string(), json!("list"));
    let foreign_err = accounts_tool.call(&tool_ctx, foreign_args).await;
    assert!(foreign_err.is_err(), "foreign agent_id must be rejected");

    // Enroll two accounts via MCP tool.
    for alias in ["personal", "work"] {
        let mut args = Map::new();
        args.insert("agent_id".to_string(), json!("agent-alpha"));
        args.insert("action".to_string(), json!("enroll"));
        args.insert("alias".to_string(), json!(alias));
        let reply = accounts_tool
            .call(&tool_ctx, args)
            .await
            .expect("enroll succeeds");
        assert_eq!(reply["result"]["state"], "ready");
        assert_eq!(reply["result"]["account"]["alias"], alias);
    }

    // Write a synthetic token directly into personal/native and reconcile.
    let synthetic_secret = "ya29.SC04_SUPER_SECRET_NEVER_EXPOSE";
    fs::write(
        data_dir
            .join("accounts")
            .join("personal")
            .join("native")
            .join(NATIVE_OAUTH_TOKEN_FILENAME),
        synthetic_secret,
    )
    .expect("write native token");

    let reconcile_raw = ext
        .handle_command(
            "agy.accounts",
            serde_json::to_value(AgyAccountsRequestV1 {
                action: AgyAccountsActionV1::Reconcile,
                alias: None,
                display_identity: None,
                observed_cli_version: None,
                account_id: None,
                explicit_import_consent: None,
                limit: None,
                cursor: None,
            })
            .unwrap(),
        )
        .await
        .expect("reconcile via protocol");
    let reconcile_resp: AgyAccountsResponseV1 =
        serde_json::from_value(reconcile_raw).expect("decode reconcile");
    assert_eq!(reconcile_resp.state, AgyAccountsStateV1::Ready);
    assert_eq!(reconcile_resp.accounts.len(), 2);

    // List via MCP tool: verify non-secret output & in_use flags.
    let mut list_args = Map::new();
    list_args.insert("agent_id".to_string(), json!("agent-alpha"));
    list_args.insert("action".to_string(), json!("list"));
    let list_reply: Value = accounts_tool
        .call(&tool_ctx, list_args)
        .await
        .expect("list succeeds");
    let list_json = serde_json::to_string(&list_reply).expect("serialize list");
    assert!(!list_json.contains("SC04_SUPER_SECRET"));
    assert!(!list_json.contains(data_dir.to_string_lossy().as_ref()));
    assert!(!list_json.contains(NATIVE_OAUTH_TOKEN_FILENAME));

    let accounts = list_reply["result"]["accounts"]
        .as_array()
        .expect("accounts array");
    let personal = accounts.iter().find(|a| a["alias"] == "personal").unwrap();
    let work = accounts.iter().find(|a| a["alias"] == "work").unwrap();
    assert_eq!(personal["in_use"], true);
    assert_eq!(personal["state"], "authenticated");
    assert_eq!(work["in_use"], false);
    assert_eq!(work["state"], "pending_login");

    // Removing in-use account `personal` is refused.
    let mut rm_personal = Map::new();
    rm_personal.insert("agent_id".to_string(), json!("agent-alpha"));
    rm_personal.insert("action".to_string(), json!("remove"));
    rm_personal.insert("alias".to_string(), json!("personal"));
    let rm_personal_reply = accounts_tool
        .call(&tool_ctx, rm_personal)
        .await
        .expect("remove returns structured denied response");
    assert_eq!(rm_personal_reply["result"]["state"], "denied");
    assert!(rm_personal_reply["result"]["error"]
        .as_str()
        .unwrap_or_default()
        .contains("agy_account_in_use"));

    // Removing unused account `work` succeeds without affecting `personal`.
    let mut rm_work = Map::new();
    rm_work.insert("agent_id".to_string(), json!("agent-alpha"));
    rm_work.insert("action".to_string(), json!("remove"));
    rm_work.insert("alias".to_string(), json!("work"));
    let rm_work_reply = accounts_tool
        .call(&tool_ctx, rm_work)
        .await
        .expect("remove work succeeds");
    assert_eq!(rm_work_reply["result"]["state"], "ready");
    assert!(data_dir.join("accounts").join("personal").is_dir());
    assert!(!data_dir.join("accounts").join("work").exists());
}

#[cfg(unix)]
#[test]
fn sc05_signed_out_isolation_probe_on_fixtures_and_installed_agy() {
    let dir = tempdir().expect("disposable fixture bin dir");

    // 1. Fixture CLI that genuinely isolates via ANTIGRAVITY_APP_DATA_DIR.
    let isolated_bin = write_executable_script(
        dir.path(),
        "agy-isolated",
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "1.6.0-fixture"
  exit 0
fi
if [ "$1" = "login" ] && [ "$2" = "--status" ]; then
  if [ -n "$ANTIGRAVITY_APP_DATA_DIR" ]; then
    echo "auth_root=$ANTIGRAVITY_APP_DATA_DIR"
    echo "not signed in"
    exit 1
  fi
  exit 1
fi
exit 0
"#,
    )
    .expect("write isolated fixture");
    assert_eq!(
        probe_native_dir_isolation(&isolated_bin),
        NativeIsolationSupport::Supported {
            env_var: NATIVE_APP_DATA_DIR_ENV_KEY,
            version: Some("1.6.0-fixture".to_string()),
        }
    );

    // 2. Fixture CLI behaving like real agy 1.5.28 (ignores ANTIGRAVITY_APP_DATA_DIR).
    let non_isolated_bin = write_executable_script(
        dir.path(),
        "agy-1528-like",
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "1.5.28"
  exit 0
fi
if [ "$1" = "login" ] && [ "$2" = "--status" ]; then
  mkdir -p "$HOME/.gemini/antigravity-cli"
  echo "Error: not signed in; run 'agy login' to sign in" >&2
  exit 1
fi
exit 0
"#,
    )
    .expect("write non-isolated fixture");
    match probe_native_dir_isolation(&non_isolated_bin) {
        NativeIsolationSupport::Unsupported { version, .. } => {
            assert_eq!(version.as_deref(), Some("1.5.28"));
        }
        other => panic!("1.5.28-like fixture must be Unsupported, got {other:?}"),
    }

    // 3. If a real `agy` binary is installed on this host, run the signed-out
    //    probe strictly in a disposable temp HOME (never touching real $HOME).
    if let Ok(path_env) = std::env::var("PATH") {
        if let Some(real_agy) = nession_agy::compat::find_agy_in_path(&path_env) {
            let result = probe_native_dir_isolation(&real_agy);
            if let NativeIsolationSupport::Supported { version, .. } = &result {
                assert_ne!(
                    version.as_deref(),
                    Some("1.5.28"),
                    "agy 1.5.28 ignores directory override ENV and must never be classified Supported"
                );
            }
        }
    }
}

#[test]
fn unified_token_reconcile_and_isolated_staging_contract() {
    let dir = tempdir().expect("tempdir");
    let store = AgyAccountStore::new(dir.path().join("agy-plugin")).expect("init store");
    let src_dir = dir.path().join("native-src");
    fs::create_dir_all(&src_dir).expect("mkdir src");

    let summary = store
        .enroll_account("sc06-test", Some("test@example.invalid"), Some("1.5.32"))
        .expect("enroll");
    assert_eq!(summary.state, AccountState::PendingLogin);

    // Staging before authentication fails closed.
    let iso_target = dir.path().join("iso-app-data");
    assert_eq!(
        store.stage_verified_token_into_isolated_dir("sc06-test", &iso_target),
        Err(AccountStoreError::TransientOrMalformedCredential)
    );

    // Reconcile unified token (`antigravity-oauth-token-unified`).
    let unified_src = src_dir.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME);
    fs::write(&unified_src, b"SYNTHETIC_UNIFIED_V1").expect("write unified token");
    let auth = store
        .reconcile_account_from_native_root(
            "sc06-test",
            &src_dir,
            Some("test@example.invalid"),
            Some("1.5.32"),
        )
        .expect("reconcile unified");
    assert_eq!(auth.state, AccountState::Authenticated);
    assert_eq!(auth.credential_generation, 1);

    let staged_name = store
        .stage_verified_token_into_isolated_dir("sc06-test", &iso_target)
        .expect("stage verified unified token");
    assert_eq!(staged_name, NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME);
    let staged_path = iso_target.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME);
    let staged_session = iso_target.join(NATIVE_OAUTH_UNIFIED_SESSION_FILENAME);
    assert_eq!(
        fs::read(&staged_path).expect("read staged"),
        b"SYNTHETIC_UNIFIED_V1"
    );
    assert!(
        staged_session.is_file(),
        "unified session marker must exist"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&iso_target).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&staged_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&staged_session).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    // Symlink target directory is rejected fail-closed.
    #[cfg(unix)]
    {
        let real_outside = dir.path().join("outside");
        fs::create_dir_all(&real_outside).expect("mkdir outside");
        let sym_target = dir.path().join("sym-target");
        std::os::unix::fs::symlink(&real_outside, &sym_target).expect("symlink");
        assert_eq!(
            store.stage_verified_token_into_isolated_dir("sc06-test", &sym_target),
            Err(AccountStoreError::SymlinkDenied)
        );
    }

    // Missing token transitions to LoggedOut and refuses staging.
    fs::remove_file(&unified_src).expect("remove source unified token");
    let logged_out = store
        .reconcile_account_from_native_root("sc06-test", &src_dir, None, None)
        .expect("reconcile logout");
    assert_eq!(logged_out.state, AccountState::LoggedOut);
    assert_eq!(
        store.stage_verified_token_into_isolated_dir("sc06-test", &dir.path().join("iso-after")),
        Err(AccountStoreError::TransientOrMalformedCredential)
    );
}
