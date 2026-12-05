#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt};

use nession_codex::{native_activity, require_idle, verifies_version, VERSION};
use nession_coding_agent::{Refusal, RuntimeActivity};
use serde_json::json;

#[test]
fn refuses_active_waiting_and_unknown_before_sending() {
    let active = json!({"type":"active","activeFlags":[]});
    let waiting = json!({"type":"active","activeFlags":["waitingOnApproval"]});
    assert_eq!(native_activity(&active), RuntimeActivity::Busy);
    assert_eq!(native_activity(&waiting), RuntimeActivity::Waiting);
    assert_eq!(require_idle(&active), Err(Refusal::Conflict));
    assert_eq!(require_idle(&waiting), Err(Refusal::Conflict));
    assert_eq!(
        require_idle(&json!({"type":"notLoaded"})),
        Err(Refusal::Unavailable)
    );
    assert_eq!(
        require_idle(&json!({"type":"newStatus"})),
        Err(Refusal::Unavailable)
    );
    assert_eq!(require_idle(&json!({"type":"idle"})), Ok(()));
}

#[tokio::test]
async fn version_probe_requires_the_exact_successful_cli_version() {
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("codex-fixture");
    for (version, status, accepted) in [
        (format!("codex-cli {VERSION}"), 0, true),
        (format!("codex-cli {VERSION}-dev"), 0, false),
        ("codex-cli 0.0.0".into(), 0, false),
        (format!("codex-cli {VERSION}"), 1, false),
    ] {
        fs::write(
            &cli,
            format!("#!/bin/sh\n[ \"$1\" = --version ] || exit 2\nprintf '%s\\n' '{version}'\nexit {status}\n"),
        )
        .unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            verifies_version(&cli).await,
            accepted,
            "{version} ({status})"
        );
    }
    assert!(!verifies_version(&dir.path().join("missing")).await);
}
