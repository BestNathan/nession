//! Side-effect-free `--version` / `-V` regression tests for `nession-server` (#5647 SC-04).

use std::path::Path;
use std::process::Command;

fn dir_entries(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        entries.push(entry?.file_name().to_string_lossy().into_owned());
    }
    entries.sort();
    Ok(entries)
}

#[test]
fn nession_server_version_flags_have_no_side_effects() -> std::io::Result<()> {
    let expected_version = env!("CARGO_PKG_VERSION");
    let bin = env!("CARGO_BIN_EXE_nession-server");

    for flag in ["--version", "-V"] {
        let cwd = tempfile::tempdir()?;
        let state_home = tempfile::tempdir()?;

        let output = Command::new(bin)
            .arg(flag)
            .current_dir(cwd.path())
            .env("NESSION_HOME", state_home.path())
            .output()?;

        assert!(
            output.status.success(),
            "nession-server {flag} exited with {:?}, stderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(expected_version),
            "nession-server {flag} stdout did not contain version {expected_version}: {stdout:?}"
        );
        let cwd_entries = dir_entries(cwd.path())?;
        assert!(
            cwd_entries.is_empty(),
            "nession-server {flag} mutated cwd: {cwd_entries:?}"
        );
        let home_entries = dir_entries(state_home.path())?;
        assert!(
            home_entries.is_empty(),
            "nession-server {flag} mutated NESSION_HOME: {home_entries:?}"
        );
    }
    Ok(())
}
