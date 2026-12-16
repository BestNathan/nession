//! Verified binary handoff. The parent prepares the artifact and never holds
//! the lifecycle lock across the target process.
use crate::update::install::LocalArtifact;
use crate::update::progress::{CancelToken, Phase};
use crate::update::{download, policy, transaction};
use crate::versions::{self, Layout};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

pub(super) fn owned_directory(path: &Path) -> Result<PathBuf> {
    if fs::symlink_metadata(path)?.is_symlink() {
        bail!(
            "installation scope {} must not be a symlink",
            path.display()
        );
    }
    let resolved = fs::canonicalize(path)?;
    let metadata = fs::metadata(&resolved)?;
    if !metadata.is_dir() || metadata.uid() != effective_uid() || metadata.mode() & 0o022 != 0 {
        bail!("installation scope {} must be a directory owned by the effective user and protected from other users' writes", resolved.display());
    }
    Ok(resolved)
}

pub(super) fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and has no memory preconditions.
    unsafe { libc::geteuid() }
}

pub(super) fn validate_installed_cli(directory: &Path) -> Result<()> {
    let path = directory.join("nession");
    let metadata = fs::symlink_metadata(&path)
        .with_context(|| format!("inspect the installed CLI at {}", path.display()))?;
    validate_binary(&path, &metadata, effective_uid())
}

fn validate_binary(path: &Path, metadata: &fs::Metadata, uid: u32) -> Result<()> {
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.mode() & 0o022 != 0
        || metadata.mode() & 0o100 == 0
    {
        bail!(
            "{} must be a regular executable owned by the effective user",
            path.display()
        );
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct CurrentPin {
    home: PathBuf,
    bin: PathBuf,
    runtime: PathBuf,
    uid: u32,
    version: String,
    digests: BTreeMap<String, String>,
}

impl CurrentPin {
    pub(super) fn capture(layout: &Layout) -> Result<Self> {
        let bin = fs::canonicalize(&layout.install_dir)?;
        let uid = effective_uid();
        let bin_metadata = fs::metadata(&bin)?;
        if bin_metadata.mode() & 0o022 != 0 {
            bail!(
                "installation directory {} is writable by other users",
                bin.display()
            );
        }
        let mut digests = BTreeMap::new();
        for name in versions::RELEASE_BINARIES {
            let path = bin.join(name);
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && name != "nession" => {
                    continue
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("inspect {}", path.display()))
                }
            };
            validate_binary(&path, &metadata, uid)?;
            digests.insert(name.to_owned(), download::sha256_file(&path)?);
        }
        let home = if layout.home.exists() {
            owned_directory(&layout.home)?
        } else {
            layout.home.clone()
        };
        Ok(Self {
            home,
            bin,
            runtime: nession_common::paths::runtime_dir()?,
            uid,
            version: layout.current.to_string(),
            digests,
        })
    }

    pub(super) fn check(&self, encoded: &str) -> Result<()> {
        let expected: Self =
            serde_json::from_str(encoded).context("invalid Current handoff pin")?;
        self.check_pin(&expected)
    }

    pub(super) fn check_current(&self, current: &Layout) -> Result<()> {
        self.check_pin(&Self::capture(current)?)
    }

    fn check_pin(&self, expected: &Self) -> Result<()> {
        if self != expected {
            bail!("Current installation identity or binaries changed during preparation; re-run install");
        }
        Ok(())
    }
}

pub(crate) fn resolve_directory(explicit: Option<&Path>, bootstrap: bool) -> Result<PathBuf> {
    let configured = std::env::var_os(versions::NESSION_INSTALL_DIR_ENV)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from);
    if let Some(path) = explicit {
        let selected = resolve_path(path)?;
        if let Some(configured) = configured {
            let configured = resolve_path(&configured)?;
            if selected != configured {
                bail!(
                    "conflicting installation paths: {} and {}",
                    selected.display(),
                    configured.display()
                );
            }
        }
        return Ok(selected);
    }
    if let Some(configured) = configured {
        return resolve_path(&configured);
    }
    if !bootstrap {
        return resolve_path(&versions::current_install_dir()?);
    }
    discover_on_path()
}

fn resolve_path(path: &Path) -> Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(resolved) => Ok(resolved),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(std::path::absolute(path)?)
        }
        Err(error) => Err(error).with_context(|| format!("resolve {}", path.display())),
    }
}

fn discover_on_path() -> Result<PathBuf> {
    let search = std::env::var_os("PATH").unwrap_or_default();
    let mut candidates = BTreeSet::new();
    for dir in std::env::split_paths(&search) {
        let cli = dir.join("nession");
        match fs::metadata(&cli) {
            Ok(metadata) if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 => {
                let cli = fs::canonicalize(&cli)?;
                let directory = cli
                    .parent()
                    .context("installed CLI has no parent directory")?;
                if cli.file_name().and_then(|name| name.to_str()) != Some("nession") {
                    bail!("{} resolves to an unsupported CLI shim; select the managed directory with --dir", cli.display());
                }
                candidates.insert(directory.to_path_buf());
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !cli.is_symlink() => {}
            Err(error) => return Err(error).with_context(|| format!("inspect {}", cli.display())),
        }
    }
    match candidates.len() {
        0 => {
            let system = PathBuf::from("/usr/local/bin");
            if fs::metadata(&system)
                .is_ok_and(|m| m.uid() == effective_uid() && m.mode() & 0o200 != 0)
            {
                Ok(system)
            } else {
                let home =
                    std::env::var_os("HOME").context("HOME is required for a fresh install")?;
                Ok(PathBuf::from(home).join(".local/bin"))
            }
        }
        1 => candidates
            .pop_first()
            .context("no managed PATH installation"),
        _ => bail!(
            "multiple Nession installations on PATH: {}; select one with --dir",
            candidates
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn require_manager_maintenance(
    cli: &Path,
    version: &semver::Version,
    component: crate::lifecycle::pid_file::Component,
) -> Result<()> {
    use crate::lifecycle::pid_file::Component;
    let (manager_name, capability) = if cfg!(target_os = "linux") {
        (
            "systemd",
            match component {
                Component::Agent => "manager=systemd-user-v1",
                Component::Server => "manager=systemd-server-v1",
            },
        )
    } else {
        match component {
            Component::Agent => ("launchd", "manager=launchd-agent-v1"),
            Component::Server => {
                bail!("server supervisor has no verified maintenance contract on this platform")
            }
        }
    };
    let output = transaction::run_probe(
        cli,
        &["--install-handoff-contract"],
        policy::DEFAULT_METADATA_TIMEOUT,
    )?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut fields = stdout.split_whitespace();
    let version = version.to_string();
    let identity = fields.next() == Some(super::HANDOFF_CONTRACT_TOKEN)
        && fields.next() == Some(version.as_str());
    if !output.status.success() || !identity || !fields.any(|field| field == capability) {
        bail!("release {version} does not support {manager_name} maintenance and rollback");
    }
    Ok(())
}

fn has_handoff_capability(cli: &Path, version: &semver::Version) -> Result<bool> {
    let output = transaction::run_probe(
        cli,
        &["--install-handoff-contract"],
        policy::DEFAULT_METADATA_TIMEOUT,
    )?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut fields = stdout.split_whitespace();
    let version = version.to_string();
    let matches_identity = fields.next() == Some(super::HANDOFF_CONTRACT_TOKEN)
        && fields.next() == Some(version.as_str());
    let mut journals = None;
    let mut results = None;
    for field in fields {
        if let Some(schemas) = field.strip_prefix("journal=") {
            journals = Some(schemas);
        }
        if let Some(schemas) = field.strip_prefix("result=") {
            results = Some(schemas);
        }
    }
    Ok(output.status.success()
        && matches_identity
        && journals.is_some_and(|schemas| {
            ["1", "2", "3"]
                .iter()
                .all(|schema| schemas.split(',').any(|entry| entry == *schema))
        })
        && results.is_some_and(|schemas| schemas.split(',').any(|entry| entry == "1")))
}

pub(super) fn require_capability(cli: &Path, target: &semver::Version) -> Result<()> {
    if !has_handoff_capability(cli, target)? {
        bail!("release {target} does not support verified target-owned apply; install a compatible target");
    }
    Ok(())
}

pub(super) fn require_current_floor(cli: &Path, current: &semver::Version) -> Result<()> {
    if !has_handoff_capability(cli, current)? {
        bail!(
            "installed release {current} predates the supported {} upgrade floor; stop any running services and perform a clean reinstall instead of in-place migration",
            super::HANDOFF_CONTRACT_TOKEN
        );
    }
    Ok(())
}

pub(super) fn running_verified_target(cli: &Path) -> Result<bool> {
    let running = std::env::current_exe()?;
    Ok(download::sha256_file(&running)? == download::sha256_file(cli)?)
}

pub(super) const SERVICE_CONSENT_ENV: &str = "NESSION_INSTALL_SERVICE_CONSENT";

#[allow(clippy::too_many_arguments)]
pub(super) async fn delegate(
    cli: &Path,
    artifact: &LocalArtifact,
    layout: &Layout,
    target: &semver::Version,
    pin: &CurrentPin,
    lock_wait: Duration,
    no_restart: bool,
    approved_services: Option<&str>,
    cancel: &CancelToken,
) -> Result<ExitStatus> {
    cancel.check(Phase::WaitLock)?;
    // Verify again at the execution boundary. The archive and its extracted
    // binaries are owned by this invocation's private staging directory.
    if !download::sha256_file(&artifact.path)?.eq_ignore_ascii_case(&artifact.sha256) {
        bail!("staged artifact changed before target execution");
    }
    let mut command = tokio::process::Command::new(cli);
    command
        .args(["install", &target.to_string(), "--local-artifact"])
        .arg(&artifact.path)
        .args(["--artifact-sha256", &artifact.sha256, "--expected-current"])
        .arg(serde_json::to_string(pin)?)
        .args(["--lock-wait-secs", &lock_wait.as_secs().to_string()])
        .env_remove(versions::NESSION_VERSION_ENV)
        .env_remove(versions::NESSION_VERSION_DISPATCHED_ENV)
        .env(versions::NESSION_INSTALL_DIR_ENV, &pin.bin)
        .env(nession_common::paths::NESSION_HOME_ENV, &layout.home);
    command.env_remove(SERVICE_CONSENT_ENV);
    if let Some(consent) = approved_services {
        command.env(SERVICE_CONSENT_ENV, consent);
    }
    if no_restart {
        command.arg("--no-restart");
    }

    println!(
        "Applying verified release {target} at {}.",
        pin.bin.display()
    );
    let mut child = command
        .spawn()
        .context("launch the verified target installer")?;
    let pid = child.id().context("target installer has no process ID")?;
    let mut interval = tokio::time::interval(Duration::from_millis(50));
    loop {
        tokio::select! {
            status = child.wait() => return Ok(status?),
            _ = interval.tick() => {
                if cancel.is_cancelled() {
                    use nix::sys::signal::{kill, Signal};
                    use nix::unistd::Pid;
                    let _ = kill(Pid::from_raw(pid as i32), Signal::SIGTERM);
                    return Ok(child.wait().await?);
                }
            }
        }
    }
}
