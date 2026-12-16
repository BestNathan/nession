//! First-hop installer bridge contract (#4660 SC-05/SC-06): the official
//! `scripts/install.sh` downloads the release archive exactly once and hands
//! the verified staged artifact to the canonical target installer, which never
//! re-downloads it. The Rust owner checks lifecycle state under the lock.

use anyhow::{Context, Result};
use httptest::matchers::{all_of, request};
use httptest::{responders::status_code, Expectation, Server};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

const OLD_VERSION: &str = "1.0.1";

fn target_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn platform_string() -> String {
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    format!("{os}-{arch}")
}

fn install_script() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/install.sh"
    ))
}

fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn make_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .with_context(|| format!("chmod {}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// A fake V2-capable Current CLI: reports v1.0.1 and advertises the V2 handoff
/// contract floor. Any unexpected mutation fails the fixture.
fn write_fake_v2_cli(dir: &Path) -> Result<()> {
    let script = "#!/bin/sh\n\
        case \"$1\" in\n\
        \x20 --install-handoff-contract) echo \"nession-install-handoff-v2 1.0.1 journal=1,2,3,4,5 result=1\" ;;\n\
        \x20 --upgrade-contract) echo \"nession-upgrade-v1 1.0.1\" ;;\n\
        \x20 --version) echo \"nession 1.0.1\" ;;\n\
        \x20 install|update) echo \"legacy mutation was called\" >&2; exit 77 ;;\n\
        \x20 *) exit 2 ;;\n\
        esac\n";
    for name in ["nession", "nession-agent", "nession-server"] {
        let path = dir.join(name);
        fs::write(&path, script).with_context(|| format!("write {}", path.display()))?;
        make_executable(&path)?;
    }
    Ok(())
}

/// A fake pre-v2 Current CLI (either v1-token-only or no-token): lacks
/// `nession-install-handoff-v2`. Any unexpected mutation fails the fixture.
fn write_fake_pre_v2_cli(dir: &Path, v1_token: bool) -> Result<()> {
    let upgrade_branch = if v1_token {
        "echo \"nession-upgrade-v1 1.0.1\""
    } else {
        "exit 2"
    };
    let script = format!(
        "#!/bin/sh\n\
        case \"$1\" in\n\
        \x20 --upgrade-contract) {upgrade_branch} ;;\n\
        \x20 --install-handoff-contract) exit 2 ;;\n\
        \x20 --version) echo \"nession 1.0.1\" ;;\n\
        \x20 install|update) echo \"legacy mutation was called\" >&2; exit 77 ;;\n\
        \x20 *) exit 2 ;;\n\
        esac\n"
    );
    for name in ["nession", "nession-agent", "nession-server"] {
        let path = dir.join(name);
        fs::write(&path, &script).with_context(|| format!("write {}", path.display()))?;
        make_executable(&path)?;
    }
    Ok(())
}

/// A real target tarball: the built `nession` binary (advertises the upgrade
/// contract for the target version) plus placeholder agent/server binaries.
fn make_target_tarball(dir: &Path) -> Result<(PathBuf, String, String)> {
    let bin_dir = dir.join("target-binaries");
    fs::create_dir_all(&bin_dir).context("create target-binaries")?;
    fs::copy(env!("CARGO_BIN_EXE_nession"), bin_dir.join("nession"))
        .context("copy target nession")?;
    for name in ["nession-agent", "nession-server"] {
        let path = bin_dir.join(name);
        fs::write(&path, "#!/bin/sh\nexit 0\n")
            .with_context(|| format!("write {}", path.display()))?;
        make_executable(&path)?;
    }
    let asset = format!("nession-{}-{}.tar.gz", target_version(), platform_string());
    let tarball = dir.join(&asset);
    let status = Command::new("tar")
        .arg("-czf")
        .arg(&tarball)
        .arg("-C")
        .arg(&bin_dir)
        .arg(".")
        .status()
        .context("run tar")?;
    anyhow::ensure!(status.success(), "tar must build the target tarball");
    let checksum = sha256_file(&tarball)?;
    Ok((tarball, asset, checksum))
}

/// An Agent-only incident fixture: config/identity/token, an empty Server tree
/// (images/{blobs,build}+logs only, no DB/config) and an empty EROFS store.
fn write_agent_only_home(home: &Path) -> Result<()> {
    fs::write(
        home.join("agent-config.toml"),
        "server_url = \"ws://127.0.0.1:19099/ws\"\nauth_token = \"\"\n",
    )
    .context("write agent config")?;
    fs::create_dir_all(home.join("agent")).context("create agent dir")?;
    fs::write(home.join("agent/identity"), "agent-4660-bridge-identity\n")
        .context("write identity")?;
    fs::write(
        home.join("agent-config.token"),
        "fixture-token-not-a-real-secret\n",
    )
    .context("write token")?;
    for sub in [
        "server/images/blobs",
        "server/images/build",
        "server/logs",
        "erofs",
    ] {
        fs::create_dir_all(home.join(sub)).with_context(|| format!("create {sub}"))?;
    }
    Ok(())
}

struct Bridge {
    _root: tempfile::TempDir,
    home: PathBuf,
    install_dir: PathBuf,
    runtime: PathBuf,
}

fn bridge_fixture() -> Result<Bridge> {
    let root = tempfile::tempdir().context("tempdir")?;
    let home = root.path().join("home");
    let install_dir = root.path().join("install");
    let runtime = root.path().join("runtime");
    for dir in [&home, &install_dir, &runtime] {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    write_fake_v2_cli(&install_dir)?;
    write_agent_only_home(&home)?;
    Ok(Bridge {
        _root: root,
        home,
        install_dir,
        runtime,
    })
}

fn installer_command(bridge: &Bridge, release_base: &str, extra: &[(&str, &str)]) -> Command {
    let mut command = Command::new("sh");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("HOME", &bridge.home)
        .env("TMPDIR", bridge._root.path())
        .arg(install_script())
        .arg("--version")
        .arg(target_version())
        .env("NESSION_HOME", &bridge.home)
        .env("NESSION_INSTALL_DIR", &bridge.install_dir)
        .env("NESSION_RUNTIME_DIR", &bridge.runtime)
        .env("NESSION_RELEASE_BASE_URL", release_base)
        .env("NESSION_NO_UPDATE_CHECK", "1")
        .env_remove("NESSION_VERSION")
        .env_remove("NESSION_VERSION_DISPATCHED")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN");
    for (key, value) in extra {
        command.env(key, value);
    }
    command
}

fn run_installer(bridge: &Bridge, release_base: &str, extra: &[(&str, &str)]) -> Result<Output> {
    installer_command(bridge, release_base, extra)
        .output()
        .context("run install.sh")
}

/// Keep publication blocked until the test has observed progress emitted by
/// the target. A wrapper that buffers the child's output cannot pass this check.
fn run_with_streaming_check(mut command: Command, bridge: &Bridge) -> Result<Output> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    let lock = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(
            bridge
                .runtime
                .join(nession_cli::lifecycle::lock::LOCK_FILE_NAME),
        )?;
    // SAFETY: the fixture owns the open descriptor until the wait observation.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(std::io::Error::last_os_error()).context("hold the fixture lifecycle lock");
    }

    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .context("capture the installer output")?;
    let (seen, observation) = std::sync::mpsc::sync_channel(1);
    let output_reader = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut stdout = BufReader::new(stdout);
        let mut output = Vec::new();
        loop {
            let start = output.len();
            if stdout.read_until(b'\n', &mut output)? == 0 {
                return Ok(output);
            }
            if output
                .get(start..)
                .is_some_and(|line| line.starts_with(b"[wait-lock] waiting for the lifecycle lock"))
            {
                let _ = seen.try_send(());
            }
        }
    });

    let observed = observation.recv_timeout(Duration::from_secs(120));
    let early_exit = child.try_wait();
    drop(lock);
    let mut output = child.wait_with_output()?;
    output.stdout = output_reader
        .join()
        .map_err(|_| anyhow::anyhow!("installer output reader panicked"))??;
    let diagnostics = joined(&output);
    observed.with_context(|| format!("target lock-wait progress did not stream: {diagnostics}"))?;
    anyhow::ensure!(
        early_exit?.is_none(),
        "installer exited while the fixture held its lock: {diagnostics}"
    );
    Ok(output)
}

fn joined(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// SC-06: a committed first-hop bridge transfers the full asset exactly once
/// (the shell download); the target installs the handed-off local artifact with
/// zero further asset GETs. The Agent-only fixture commits with honest coverage.
#[test]
fn first_hop_bridge_transfers_the_asset_exactly_once() -> Result<()> {
    let bridge = bridge_fixture()?;
    let (_server, release_base) = serve_target(&bridge)?;
    let path = format!(
        "{}:/usr/bin:/bin:/usr/sbin:/sbin",
        bridge.install_dir.display()
    );
    let command = installer_command(
        &bridge,
        &release_base,
        &[("PATH", &path), ("NESSION_INSTALL_DIR", "")],
    );
    let output = run_with_streaming_check(command, &bridge)?;
    let text = joined(&output);
    assert!(
        output.status.success(),
        "Agent-only bridge must commit (exit 0): {text}"
    );
    assert!(
        text.contains("nession-install-result-v1 outcome=committed result=ok"),
        "authoritative committed result line: {text}"
    );
    assert_eq!(
        text.matches("nession-install-result-v1 ").count(),
        1,
        "{text}"
    );
    assert!(
        !text.contains("was not snapshotted into the archive"),
        "no synthetic archive-directory requirement: {text}"
    );

    // The archive carries honest schema-2 coverage; the Agent-only fixture is
    // state-complete (no false missing from the empty Server tree / empty CAS).
    let archive = bridge.home.join("versions").join(OLD_VERSION);
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(archive.join("manifest.json")).context("read manifest")?)
            .context("parse manifest")?;
    assert_eq!(manifest["schema"], 2);
    assert_eq!(
        manifest["state_complete"], true,
        "gaps: {}",
        manifest["gaps"]
    );
    // Current is the verified target binary.
    assert_eq!(
        sha256_file(&bridge.install_dir.join("nession"))?,
        sha256_file(Path::new(env!("CARGO_BIN_EXE_nession")))?,
        "Current must be the verified target"
    );
    // Identity retained at Current.
    assert_eq!(
        fs::read_to_string(bridge.home.join("agent/identity")).context("read identity")?,
        "agent-4660-bridge-identity\n"
    );
    // httptest verifies the .times(1) asset expectation on drop.
    Ok(())
}

#[test]
fn unprovable_writer_record_refuses_after_transfer() -> Result<()> {
    let bridge = bridge_fixture()?;
    fs::write(bridge.runtime.join("agent.pid"), "not an identity")?;
    let old_cli_digest = sha256_file(&bridge.install_dir.join("nession"))?;
    let (server, release_base) = serve_target(&bridge)?;
    let output = run_installer(&bridge, &release_base, &[])?;
    let text = joined(&output);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("cannot prove agent ownership"), "{text}");
    assert_eq!(
        text.matches("nession-install-result-v1 ").count(),
        1,
        "{text}"
    );
    assert_eq!(
        sha256_file(&bridge.install_dir.join("nession"))?,
        old_cli_digest
    );
    assert!(!bridge.home.join("versions").join(OLD_VERSION).exists());
    assert!(bridge.runtime.join("agent.pid").exists());
    drop(server);
    Ok(())
}

#[test]
fn fresh_bootstrap_publishes_selected_binaries_through_rust() -> Result<()> {
    let bridge = bridge_fixture()?;
    for name in ["nession", "nession-agent", "nession-server"] {
        fs::remove_file(bridge.install_dir.join(name))?;
    }
    let (server, release_base) = serve_target(&bridge)?;
    let output = run_installer(
        &bridge,
        &release_base,
        &[("NESSION_BINS", "nession,nession-agent")],
    )?;
    let text = joined(&output);
    assert!(output.status.success(), "{text}");
    assert_eq!(
        text.matches("nession-install-result-v1 outcome=committed result=ok")
            .count(),
        1,
        "{text}"
    );
    assert!(bridge.install_dir.join("nession").is_file());
    assert!(bridge.install_dir.join("nession-agent").is_file());
    assert!(!bridge.install_dir.join("nession-server").exists());
    assert!(!bridge.home.join(".install-transaction.json").exists());
    drop(server);
    Ok(())
}

#[test]
fn cli_update_delegates_to_the_verified_target() -> Result<()> {
    let bridge = bridge_fixture()?;
    let (server, _) = serve_target(&bridge)?;
    let ver = target_version();
    let asset = format!("nession-{ver}-{}.tar.gz", platform_string());
    let release = serde_json::json!({
        "tag_name": format!("v{ver}"),
        "prerelease": false,
        "assets": [
            { "name": asset, "browser_download_url": server.url(&format!("/releases/download/v{ver}/{asset}")).to_string() },
            { "name": "checksums.txt", "browser_download_url": server.url(&format!("/releases/download/v{ver}/checksums.txt")).to_string() }
        ]
    });
    server.expect(
        Expectation::matching(request::path(format!(
            "/repos/BestNathan/nession/releases/tags/v{ver}"
        )))
        .times(1)
        .respond_with(status_code(200).body(release.to_string())),
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_nession"));
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("HOME", &bridge.home)
        .env("TMPDIR", bridge._root.path())
        .env("NESSION_HOME", &bridge.home)
        .env("NESSION_RUNTIME_DIR", &bridge.runtime)
        .env("NESSION_INSTALL_DIR", &bridge.install_dir)
        .env(
            "NESSION_UPDATE_API_URL",
            server.url("/").to_string().trim_end_matches('/'),
        )
        .args(["update", "--yes", "--version", ver]);
    // The binary swap has been verified by this boundary. A commit-forward
    // recovery must emit the same successful receipt as a normal commit.
    if cfg!(debug_assertions) {
        command.env("NESSION_INSTALL_FAULT", "commit");
    }
    let output = run_with_streaming_check(command, &bridge)?;
    let text = joined(&output);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("Applying verified release"), "{text}");
    if cfg!(debug_assertions) {
        assert!(
            text.contains("recovered a verified install at the commit boundary"),
            "{text}"
        );
    }
    assert_eq!(
        text.matches("nession-install-result-v1 ").count(),
        1,
        "{text}"
    );
    assert!(text.contains("outcome=committed result=ok"), "{text}");
    assert_eq!(
        sha256_file(&bridge.install_dir.join("nession"))?,
        sha256_file(Path::new(env!("CARGO_BIN_EXE_nession")))?
    );
    Ok(())
}

#[test]
fn explicit_same_version_is_a_no_op_with_an_unresolved_record() -> Result<()> {
    let bridge = bridge_fixture()?;
    let record = bridge.runtime.join("agent.pid");
    fs::write(&record, "unresolved record")?;
    let output = Command::new(env!("CARGO_BIN_EXE_nession"))
        .env_clear()
        .env("HOME", &bridge.home)
        .env("NESSION_HOME", &bridge.home)
        .env("NESSION_RUNTIME_DIR", &bridge.runtime)
        .args(["install", OLD_VERSION, "--no-restart", "--dir"])
        .arg(&bridge.install_dir)
        .output()?;
    let text = joined(&output);
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("outcome=unchanged result=ok from=1.0.1 to=1.0.1"),
        "{text}"
    );
    assert_eq!(fs::read_to_string(&record)?, "unresolved record");
    assert!(!bridge.home.join("versions").exists());
    Ok(())
}

#[test]
fn pre_v2_no_token_current_is_refused_without_mutation() -> Result<()> {
    assert_pre_v2_refused_without_mutation(false)
}

#[test]
fn pre_v2_v1_token_only_current_is_refused_without_mutation() -> Result<()> {
    assert_pre_v2_refused_without_mutation(true)
}

fn assert_pre_v2_refused_without_mutation(v1_token: bool) -> Result<()> {
    let bridge = bridge_fixture()?;
    write_fake_pre_v2_cli(&bridge.install_dir, v1_token)?;
    let old_cli_digest = sha256_file(&bridge.install_dir.join("nession"))?;
    let old_config_digest = sha256_file(&bridge.home.join("agent-config.toml"))?;
    let old_identity_digest = sha256_file(&bridge.home.join("agent/identity"))?;
    let old_token_digest = sha256_file(&bridge.home.join("agent-config.token"))?;
    let (server, release_base) = serve_target(&bridge)?;
    let output = run_installer(&bridge, &release_base, &[])?;
    let text = joined(&output);
    assert!(!output.status.success(), "{text}");
    assert!(
        text.contains("predates the supported nession-install-handoff-v2 upgrade floor"),
        "{text}"
    );
    assert!(
        !text.contains("legacy mutation was called"),
        "legacy CLI must never be invoked for mutation: {text}"
    );
    assert_eq!(
        text.matches("nession-install-result-v1 outcome=unchanged result=failed")
            .count(),
        1,
        "{text}"
    );
    assert_eq!(
        sha256_file(&bridge.install_dir.join("nession"))?,
        old_cli_digest
    );
    assert_eq!(
        sha256_file(&bridge.home.join("agent-config.toml"))?,
        old_config_digest
    );
    assert_eq!(
        sha256_file(&bridge.home.join("agent/identity"))?,
        old_identity_digest
    );
    assert_eq!(
        sha256_file(&bridge.home.join("agent-config.token"))?,
        old_token_digest
    );
    assert!(!bridge.home.join("versions").exists());
    assert!(!bridge.home.join(".install-transaction.json").exists());
    drop(server);
    Ok(())
}

#[test]
fn activation_marker_without_inherited_lock_cannot_start_a_daemon() -> Result<()> {
    let bridge = bridge_fixture()?;
    let output = Command::new(env!("CARGO_BIN_EXE_nession"))
        .env_clear()
        .env("HOME", &bridge.home)
        .env("NESSION_HOME", &bridge.home)
        .env("NESSION_RUNTIME_DIR", &bridge.runtime)
        .env(
            "NESSION_INSTALL_ACTIVATION",
            "00000000-0000-0000-0000-000000000001",
        )
        .args(["server", "start", "--foreground"])
        .output()?;
    let text = joined(&output);
    assert!(!output.status.success(), "{text}");
    assert!(
        text.contains("requires inherited lifecycle exclusion"),
        "{text}"
    );
    assert!(!bridge.runtime.join("server.pid").exists());
    Ok(())
}

fn serve_target(bridge: &Bridge) -> Result<(Server, String)> {
    let (tarball, asset, checksum) = make_target_tarball(bridge._root.path())?;
    let ver = target_version();
    let server = Server::run();
    server.expect(
        Expectation::matching(all_of![
            request::method("GET"),
            request::path(format!("/releases/download/v{ver}/{asset}"))
        ])
        .times(1)
        .respond_with(status_code(200).body(fs::read(tarball)?)),
    );
    server.expect(
        Expectation::matching(all_of![
            request::method("GET"),
            request::path(format!("/releases/download/v{ver}/checksums.txt"))
        ])
        .times(1)
        .respond_with(status_code(200).body(format!("{checksum}  {asset}\n"))),
    );
    let base = format!("{}releases/download", server.url("/"));
    Ok((server, base))
}
