#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Tests for #5835 managed native `agy login --no-browser` orchestration,
//! host-local observation & export security, single-active-account host
//! materialization, and `agy_account_host_conflict` fail-closed behavior.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use nession_agy::accounts::{
    NATIVE_OAUTH_UNIFIED_SESSION_FILENAME, NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
};
use nession_agy::host_account::{compute_bundle_sha256, HostAgyAccountManager};
use nession_agy::managed_login::{
    extract_auth_code, extract_oauth_url, parse_login_status_identity, AgyManagedLoginCoordinator,
};
use nession_agy::session_context::{
    ActiveAgySessionOccupancy, AgySessionContext, AgySessionSnapshot,
};
use nession_protocol::contracts::agy_account::v1::{
    AgentAgyAccountActivatePayload, AgyMaterializationMode, HostAgyAccountObservationStatus,
    ServerAgyAccountErrorKind,
};

struct MockOccupancyContext {
    rows: Mutex<Vec<ActiveAgySessionOccupancy>>,
}

impl MockOccupancyContext {
    fn new(rows: Vec<ActiveAgySessionOccupancy>) -> Self {
        Self {
            rows: Mutex::new(rows),
        }
    }

    fn set_rows(&self, rows: Vec<ActiveAgySessionOccupancy>) {
        if let Ok(mut guard) = self.rows.lock() {
            *guard = rows;
        }
    }
}

#[async_trait]
impl AgySessionContext for MockOccupancyContext {
    async fn session_snapshot(&self, _session_id: &str) -> Option<AgySessionSnapshot> {
        None
    }

    async fn active_agy_host_occupancy(&self) -> Vec<ActiveAgySessionOccupancy> {
        self.rows.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

#[cfg(unix)]
fn write_fake_agy_script(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("write fake agy script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod 755");
    path
}

#[test]
fn parses_oauth_url_auth_code_and_login_status() {
    let line = "Open this URL: https://accounts.google.com/o/oauth2/auth?client_id=abc&response_type=code in your browser";
    let url = extract_oauth_url(line).expect("oauth url");
    assert!(url.starts_with("https://accounts.google.com/o/oauth2/auth?"));
    assert!(!url.contains(' '));

    assert_eq!(
        extract_auth_code("4/0AeanS0rawcode").unwrap(),
        "4/0AeanS0rawcode"
    );
    assert_eq!(
        extract_auth_code(
            "https://antigravity.google/oauth-callback?state=xyz&code=4%2F0Abc+Def&scope=openid"
        )
        .unwrap(),
        "4/0Abc Def"
    );
    let err = extract_auth_code("https://antigravity.google/oauth-callback?state=xyz").unwrap_err();
    assert_eq!(err.kind, ServerAgyAccountErrorKind::InvalidRequest);

    assert_eq!(
        parse_login_status_identity(true, "Signed in as alex.dev@example.test\n", ""),
        (true, Some("alex.dev@example.test".to_string()))
    );
    assert_eq!(
        parse_login_status_identity(false, "", "not signed in; run 'agy login'"),
        (false, None)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn managed_login_runs_in_disposable_home_and_never_touches_host_gemini() {
    let root = tempfile::tempdir().expect("tempdir");
    let host_home = root.path().join("host-home");
    let host_agy = host_home.join(".gemini/antigravity-cli");
    fs::create_dir_all(&host_agy).unwrap();
    fs::write(
        host_agy.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME),
        b"HOST_SENTINEL_TOKEN",
    )
    .unwrap();

    let recorded_home = root.path().join("recorded-home.txt");
    let recorded_flag = root.path().join("recorded-flag.txt");
    let recorded_code = root.path().join("recorded-code.txt");

    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "agy 1.6.7"
  exit 0
fi
if [ "$1" = "login" ] && [ "$2" = "--no-browser" ]; then
  printf '%s' "$HOME" > "{}"
  printf '%s' "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" > "{}"
  echo "Please visit: https://accounts.google.com/o/oauth2/auth?client_id=test&scope=openid"
  read -r CODE
  printf '%s' "$CODE" > "{}"
  mkdir -p "$HOME/.gemini/antigravity-cli"
  printf '%s' "DISPOSABLE_FAKE_TOKEN" > "$HOME/.gemini/antigravity-cli/antigravity-oauth-token-unified"
  : > "$HOME/.gemini/antigravity-cli/antigravity-oauth-token-unified-session"
  exit 0
fi
if [ "$1" = "login" ] && [ "$2" = "--status" ]; then
  if [ -f "$HOME/.gemini/antigravity-cli/antigravity-oauth-token-unified" ]; then
    echo "Signed in as new.user@example.test"
    exit 0
  fi
  echo "not signed in" >&2
  exit 1
fi
exit 1
"#,
        recorded_home.display(),
        recorded_flag.display(),
        recorded_code.display()
    );
    let bin = write_fake_agy_script(root.path(), "agy", &script);
    let coordinator = AgyManagedLoginCoordinator::new().with_binary_override(bin);

    let started = coordinator
        .start_login("flow-1".to_string(), Some(60))
        .await
        .expect("start_login");
    assert!(started
        .oauth_url
        .starts_with("https://accounts.google.com/o/oauth2/auth?"));

    // Single-flight rejects concurrent second login.
    let conflict = coordinator
        .start_login("flow-2".to_string(), Some(60))
        .await
        .unwrap_err();
    assert_eq!(conflict.kind, ServerAgyAccountErrorKind::LoginInProgress);

    let done = coordinator
        .complete_login(
            "flow-1",
            "https://antigravity.google/oauth-callback?code=CODE%2F12345",
        )
        .await
        .expect("complete_login");

    assert_eq!(
        done.display_identity.as_deref(),
        Some("new.user@example.test")
    );
    assert_eq!(done.cli_version.as_deref(), Some("1.6.7"));
    assert_eq!(
        BASE64_STANDARD.decode(&done.unified_token_b64).unwrap(),
        b"DISPOSABLE_FAKE_TOKEN"
    );
    assert!(done.unified_session_b64.is_some());

    // Redacted Debug never prints token material.
    let dbg = format!("{done:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains(&done.unified_token_b64));

    // Verified isolated temp HOME + force file token storage flag + decoded code.
    let temp_home_used = fs::read_to_string(&recorded_home).unwrap();
    assert_ne!(temp_home_used, host_home.to_string_lossy());
    assert_eq!(fs::read_to_string(&recorded_flag).unwrap(), "1");
    assert_eq!(fs::read_to_string(&recorded_code).unwrap(), "CODE/12345");

    // Guaranteed cleanup: disposable temp HOME no longer exists.
    assert!(
        !Path::new(&temp_home_used).exists(),
        "disposable login HOME must be deleted after completion"
    );

    // Host ~/.gemini/ remains completely untouched.
    assert_eq!(
        fs::read(host_agy.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME)).unwrap(),
        b"HOST_SENTINEL_TOKEN"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn managed_login_cancel_and_ttl_expiry_destroy_temp_home() {
    let root = tempfile::tempdir().expect("tempdir");
    let recorded_home = root.path().join("recorded-cancel-home.txt");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "login" ] && [ "$2" = "--no-browser" ]; then
  printf '%s' "$HOME" > "{}"
  echo "https://accounts.google.com/o/oauth2/auth?client_id=cancel"
  sleep 30
  exit 1
fi
exit 1
"#,
        recorded_home.display()
    );
    let bin = write_fake_agy_script(root.path(), "agy", &script);
    let coordinator = AgyManagedLoginCoordinator::new().with_binary_override(bin);

    // Cancel cleans up immediately.
    coordinator
        .start_login("flow-cancel".to_string(), Some(60))
        .await
        .unwrap();
    let canceled_home = fs::read_to_string(&recorded_home).unwrap();
    assert!(coordinator.cancel_login("flow-cancel").await);
    assert!(!Path::new(&canceled_home).exists());

    // TTL watchdog cleans up automatically without any further API call.
    coordinator
        .start_login("flow-ttl".to_string(), Some(5))
        .await
        .unwrap();
    let ttl_home = fs::read_to_string(&recorded_home).unwrap();
    assert!(Path::new(&ttl_home).exists());
    tokio::time::sleep(Duration::from_millis(5500)).await;
    assert!(!Path::new(&ttl_home).exists());
}

#[cfg(unix)]
#[tokio::test]
async fn host_observation_sync_activate_shared_config_and_conflict_fail_closed() {
    let root = tempfile::tempdir().expect("tempdir");
    let data_dir = root.path().join("agent-data");
    let host_home = root.path().join("host-home");
    let agy_dir = host_home.join(".gemini/antigravity-cli");
    let config_dir = host_home.join(".gemini/config");
    let skills_dir = host_home.join(".agents/skills");
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(&skills_dir).unwrap();
    fs::write(config_dir.join("mcp_config.json"), r#"{"shared":true}"#).unwrap();
    fs::write(skills_dir.join("my-skill.md"), "shared skill").unwrap();

    let script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "agy 1.6.7"
  exit 0
fi
if [ "$1" = "login" ] && [ "$2" = "--status" ]; then
  if [ -f "$HOME/.gemini/antigravity-cli/antigravity-oauth-token-unified" ]; then
    echo "Signed in as host.user@example.test"
    exit 0
  fi
  echo "not signed in" >&2
  exit 1
fi
if [ "$1" = "server" ] && [ "$2" = "stop" ]; then
  exit 0
fi
exit 1
"#;
    let bin = write_fake_agy_script(root.path(), "agy", script);
    let ctx = Arc::new(MockOccupancyContext::new(Vec::new()));
    let mgr = HostAgyAccountManager::new(data_dir.clone(), host_home.clone(), ctx.clone())
        .with_binary_override(bin);

    // 1. signed_out
    let obs = mgr.observe_host_status("agent-1").await;
    assert_eq!(
        obs.host_status.status,
        HostAgyAccountObservationStatus::SignedOut
    );

    // 2. unsynced_local -> export -> record_sync_only -> synced
    fs::create_dir_all(&agy_dir).unwrap();
    let token_a = b"TOKEN_A_OPAQUE_BYTES";
    fs::write(agy_dir.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME), token_a).unwrap();
    let obs = mgr.observe_host_status("agent-1").await;
    assert_eq!(
        obs.host_status.status,
        HostAgyAccountObservationStatus::UnsyncedLocal
    );
    assert_eq!(
        obs.observed_bundle_sha256.as_deref(),
        Some(compute_bundle_sha256(token_a, None).as_str())
    );

    let exported = mgr.export_host_bundle().await.expect("export");
    assert_eq!(
        BASE64_STANDARD.decode(&exported.unified_token_b64).unwrap(),
        token_a
    );

    let sync_record = AgentAgyAccountActivatePayload {
        request_id: "r1".to_string(),
        account_id: "acct-a".to_string(),
        alias: "work".to_string(),
        bundle_generation: 1,
        display_identity: Some("host.user@example.test".to_string()),
        unified_token_b64: BASE64_STANDARD.encode(token_a),
        unified_session_b64: None,
        mode: AgyMaterializationMode::HostHome,
        record_sync_only: true,
    };
    let synced_out = mgr
        .activate_host_account("agent-1", &sync_record)
        .await
        .unwrap();
    assert_eq!(
        synced_out.host_status.status,
        HostAgyAccountObservationStatus::Synced
    );

    // 3. drifted when on-disk token changes
    fs::write(
        agy_dir.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME),
        b"DRIFTED_BYTES",
    )
    .unwrap();
    let obs = mgr.observe_host_status("agent-1").await;
    assert_eq!(
        obs.host_status.status,
        HostAgyAccountObservationStatus::Drifted
    );

    // 4. activate account B while account A has an active AGY process -> fail closed with conflict
    ctx.set_rows(vec![ActiveAgySessionOccupancy {
        session_name: "dev-work".to_string(),
        session_instance_id: "inst-1".to_string(),
        selected_alias: Some("work".to_string()),
        live_agy_pids: vec![4242],
    }]);
    let token_b = b"TOKEN_B_OPAQUE_BYTES";
    let act_b = AgentAgyAccountActivatePayload {
        request_id: "r2".to_string(),
        account_id: "acct-b".to_string(),
        alias: "personal".to_string(),
        bundle_generation: 1,
        display_identity: Some("personal@example.test".to_string()),
        unified_token_b64: BASE64_STANDARD.encode(token_b),
        unified_session_b64: Some(BASE64_STANDARD.encode(b"")),
        mode: AgyMaterializationMode::HostHome,
        record_sync_only: false,
    };
    let err = mgr
        .activate_host_account("agent-1", &act_b)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ServerAgyAccountErrorKind::AgyAccountHostConflict);
    let conflict = err.conflict.expect("conflict details");
    assert_eq!(conflict.occupying_alias, "work");
    assert_eq!(conflict.occupying_sessions, vec!["dev-work"]);
    // Existing token must NOT have been overwritten.
    assert_eq!(
        fs::read(agy_dir.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME)).unwrap(),
        b"DRIFTED_BYTES"
    );

    // 5. Clear active process -> activate succeeds, 0600 mode, shared config/skills untouched
    ctx.set_rows(Vec::new());
    let out_b = mgr.activate_host_account("agent-1", &act_b).await.unwrap();
    assert!(!out_b.already_active);
    assert_eq!(
        out_b.host_status.status,
        HostAgyAccountObservationStatus::Synced
    );
    assert_eq!(
        fs::read(agy_dir.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME)).unwrap(),
        token_b
    );
    let mode = fs::metadata(agy_dir.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    assert!(agy_dir.join(NATIVE_OAUTH_UNIFIED_SESSION_FILENAME).exists());
    // Shared host ~/.gemini/config and ~/.agents/skills remain untouched.
    assert_eq!(
        fs::read_to_string(config_dir.join("mcp_config.json")).unwrap(),
        r#"{"shared":true}"#
    );
    assert_eq!(
        fs::read_to_string(skills_dir.join("my-skill.md")).unwrap(),
        "shared skill"
    );

    // 6. Idempotent fast path when already active at matching generation
    let repeat = mgr.activate_host_account("agent-1", &act_b).await.unwrap();
    assert!(repeat.already_active);
    assert!(!repeat.restarted_idle_server);
}
