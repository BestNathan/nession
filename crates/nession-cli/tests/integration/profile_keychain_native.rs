//! Native macOS Keychain smoke for #4791.
//!
//! This test is **ignored by default** and must run alone. It temporarily
//! points the user-domain default keychain at a freshly created temporary
//! keychain, then restores the previous default on drop. Every credential in
//! this test is synthetic; the test never opens or mutates a pre-existing user
//! keychain entry and never prints a credential value.
//!
//! Run explicitly:
//!
//! ```text
//! cargo test -p nession-cli --test integration profile_keychain_native \
//!   -- --ignored --test-threads=1
//! ```
//!
//! If this environment does not allow creating/selecting a temporary keychain,
//! the test fails before touching a real entry; record that as the native
//! blocker instead of claiming mock evidence.

#![cfg(target_os = "macos")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use super::profile_support::{combined, run, run_with_stdin, Auth, Endpoint};

const PROBE_ACCOUNT: &str = "__nession_availability_probe__";

fn security(args: &[&str]) -> Output {
    Command::new("security")
        .args(args)
        .output()
        .expect("run security")
}

fn security_ok(args: &[&str]) -> String {
    let output = security(args);
    assert!(
        output.status.success(),
        "security {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn default_keychain() -> String {
    let raw = security_ok(&["default-keychain", "-d", "user"]);
    raw.trim().trim_matches('"').to_string()
}

fn entry_exists(keychain: &Path, account: &str) -> bool {
    security(&[
        "find-generic-password",
        "-s",
        "nession-cli",
        "-a",
        account,
        keychain.to_str().unwrap(),
    ])
    .status
    .success()
}

struct IsolatedKeychain {
    original: String,
    temp: PathBuf,
}

impl Drop for IsolatedKeychain {
    fn drop(&mut self) {
        let _ = security(&[
            "default-keychain",
            "-d",
            "user",
            "-s",
            self.original.as_str(),
        ]);
        let _ = security(&["delete-keychain", self.temp.to_str().unwrap()]);
    }
}

fn cli_home(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nession"));
    command
        .env("NESSION_HOME", home)
        .env("NESSION_RUNTIME_DIR", home.join("runtime"))
        .env("NESSION_NO_UPDATE_CHECK", "1")
        .env("NESSION_CREDENTIAL_STORE", "keychain")
        .env_remove("NESSION_SERVER_URL")
        .env_remove("NENSION_SERVER_URL")
        .env_remove("NESSION_AUTH_TOKEN")
        .env_remove("NENSION_AUTH_TOKEN")
        .env_remove("NESSION_PROFILE")
        .env_remove("NESSION_VERSION")
        .env_remove("NESSION_VERSION_DISPATCHED")
        .env_remove("NESSION_CLIENT_HOME");
    command
}

#[test]
#[ignore = "native macOS Keychain smoke; temporarily switches the user default keychain, run alone"]
fn native_keychain_operations_address_the_profile_account() {
    let work = tempfile::tempdir().expect("tempdir");
    let keychain = work.path().join("nession-4791-smoke.keychain-db");
    let password = format!("nession-4791-smoke-{}", std::process::id());
    let keychain_arg = keychain.to_str().unwrap().to_string();
    security_ok(&["create-keychain", "-p", &password, &keychain_arg]);
    security_ok(&["unlock-keychain", "-p", &password, &keychain_arg]);

    let original = default_keychain();
    let guard = IsolatedKeychain {
        original,
        temp: keychain.clone(),
    };
    security_ok(&["default-keychain", "-d", "user", "-s", &keychain_arg]);

    let home = tempfile::tempdir().expect("home");
    let endpoint = Endpoint::start(Auth::Accept);
    let profile = "native4791";
    let canary = format!("native-keychain-canary-{}", std::process::id());

    let output = run(cli_home(home.path()).args([
        "profile",
        "add",
        profile,
        "--server-url",
        &endpoint.url(),
    ]));
    assert!(output.status.success(), "{}", combined(&output));

    let output = run_with_stdin(
        cli_home(home.path()).args(["profile", "credential", "set", profile, "--stdin"]),
        &canary,
    );
    assert!(output.status.success(), "{}", combined(&output));
    let text = combined(&output);
    assert!(text.contains("verified by readback"), "{text}");
    assert!(!text.contains(&canary), "no secret output: {text}");

    assert!(
        entry_exists(&keychain, profile),
        "the profile account holds the record"
    );
    // The exact value is proven without reading the item through a third
    // party: `credential set` verified its own readback above, and the
    // separate `profile test` process below must authenticate with the exact
    // synthetic canary. `find-generic-password -w` is deliberately not used:
    // it can trigger an OS access prompt for the synthetic item.
    assert!(
        !entry_exists(&keychain, PROBE_ACCOUNT),
        "the availability probe is never a write target"
    );

    let output = run(cli_home(home.path()).args(["profile", "show", profile]));
    assert!(output.status.success(), "{}", combined(&output));
    assert!(combined(&output).contains("configured (keychain; unverified)"));
    assert!(!combined(&output).contains(&canary));

    let output = run(cli_home(home.path()).args(["profile", "test", profile]));
    assert!(output.status.success(), "{}", combined(&output));
    assert_eq!(
        endpoint.presented_token().as_deref(),
        Some(canary.as_str()),
        "the native second process read the intended profile account"
    );

    let output = run(cli_home(home.path()).args(["profile", "credential", "clear", profile]));
    assert!(output.status.success(), "{}", combined(&output));
    assert!(
        !entry_exists(&keychain, profile),
        "clear deletes the profile account"
    );
    assert!(!entry_exists(&keychain, PROBE_ACCOUNT));

    // Explicit legacy cleanup: create only a synthetic reserved probe entry,
    // prove the dry run preserves it, then delete exactly that entry.
    let legacy = format!("legacy-probe-canary-{}", std::process::id());
    security_ok(&[
        "add-generic-password",
        "-s",
        "nession-cli",
        "-a",
        PROBE_ACCOUNT,
        "-w",
        &legacy,
        // Disposable temporary keychain, synthetic value: let the CLI-like
        // reader inspect it without an interactive ACL prompt. A real legacy
        // entry was written by nession itself and carries its own ACL.
        "-A",
        &keychain_arg,
    ]);
    let output = run(cli_home(home.path()).args(["profile", "credential", "cleanup-legacy-probe"]));
    assert!(output.status.success(), "{}", combined(&output));
    let text = combined(&output);
    assert!(text.contains("legacy availability-probe"), "{text}");
    assert!(!text.contains(&legacy), "no secret output: {text}");
    assert!(
        entry_exists(&keychain, PROBE_ACCOUNT),
        "the dry run deletes nothing"
    );

    let output =
        run(cli_home(home.path()).args(["profile", "credential", "cleanup-legacy-probe", "--yes"]));
    assert!(output.status.success(), "{}", combined(&output));
    assert!(
        !entry_exists(&keychain, PROBE_ACCOUNT),
        "confirmed cleanup deletes only the reserved probe entry"
    );

    let original = guard.original.clone();
    drop(guard);
    assert_eq!(
        default_keychain(),
        original,
        "the original default keychain must be restored"
    );
}
