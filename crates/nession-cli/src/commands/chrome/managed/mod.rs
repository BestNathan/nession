//! Keep the Chrome load path stable across version changes and serialize writers.
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use nession_chrome_bridge::installation::Identity;
use rustix::fs::{renameat_with, RenameFlags, CWD};
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::args::ChromeReleaseArgs;
use crate::lifecycle::{discovery, pid_file};
use crate::update::chrome::{Bundle, Receipt, FILES};

const RECORD: &str = ".nession-chrome-release.json";

pub(super) fn store(host: &Path) -> Result<PathBuf> {
    let key = Sha256::digest(host.as_os_str().as_encoded_bytes());
    Ok(nession_common::paths::installation_home()?
        .join("chrome")
        .join(format!("{key:x}")))
}

pub(super) fn lock(root: &Path) -> Result<File> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    let meta = root.symlink_metadata()?;
    ensure!(
        meta.is_dir()
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.mode() & 0o077 == 0,
        "invalid managed Chrome directory"
    );
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(root.join(".lock"))?;
    ensure!(
        lock.metadata()?.is_file(),
        "invalid Chrome installation lock"
    );
    lock.lock()?;
    Ok(lock)
}

const HASHES: &str = ".nession-chrome-files.json";

fn file_hashes(path: &Path) -> Result<BTreeMap<String, String>> {
    FILES
        .into_iter()
        .map(|name| {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path.join(name))?;
            ensure!(
                file.metadata()?.is_file() && file.metadata()?.len() <= 4 * 1024 * 1024,
                "invalid installed Chrome file"
            );
            let mut hash = Sha256::new();
            std::io::copy(&mut file.take(4 * 1024 * 1024 + 1), &mut hash)?;
            Ok((name.to_owned(), format!("{:x}", hash.finalize())))
        })
        .collect()
}

pub(super) fn owned(path: &Path) -> Result<Option<Receipt>> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    ensure!(meta.is_dir(), "invalid managed Chrome path");
    for item in path.read_dir()? {
        let item = item?;
        let name = item.file_name();
        let name = name.to_str().context("invalid managed Chrome filename")?;
        ensure!(
            item.file_type()?.is_file()
                && (FILES.contains(&name) || name == RECORD || name == HASHES),
            "unexpected managed Chrome file"
        );
    }
    let receipt: Receipt = serde_json::from_slice(&fs::read(path.join(RECORD))?)
        .context("unrecognized Chrome directory")?;
    let hashes: BTreeMap<String, String> = serde_json::from_slice(&fs::read(path.join(HASHES))?)?;
    ensure!(
        hashes == file_hashes(path)?,
        "installed Chrome files differ from verified release"
    );
    Ok(Some(receipt))
}

pub(super) async fn compatible(version: &str) -> Result<Option<(String, usize)>> {
    ensure!(
        version == env!("CARGO_PKG_VERSION"),
        "Chrome bundle requires matching CLI version {version}"
    );
    let socket = nession_chrome_bridge::endpoint::socket_path()?;
    match nession_chrome_bridge::local::installation_status(&socket).await {
        Ok((running, profiles)) => {
            ensure!(
                running == version,
                "running Agent {running} is incompatible with Chrome bundle {version}"
            );
            return Ok(Some((running, profiles)));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("could not verify the running Agent release"),
    }
    let component = pid_file::Component::Agent;
    let state = pid_file::StateFiles::from_cli(None, component)?;
    if let discovery::Observation::Running(agent) = discovery::observe(&state, component)? {
        ensure!(
            agent.identity.release_version.as_deref() == Some(version),
            "running Agent release is incompatible or unknown"
        );
    }
    Ok(None)
}

pub(super) fn activate_path(
    host: &Path,
    id: &Identity,
    staged: &Path,
    active: &Path,
    replace: bool,
    load_path: &Path,
    print_reload_hint: bool,
) -> Result<()> {
    let switch = |from: &Path, to: &Path| -> Result<()> {
        if replace {
            renameat_with(CWD, from, CWD, to, RenameFlags::EXCHANGE)?;
        } else {
            fs::rename(from, to)?;
        }
        Ok(())
    };
    switch(staged, active)?;
    if let Err(error) = super::install::run_with_hint(host, load_path, id, print_reload_hint) {
        switch(active, staged).context("could not restore prior Chrome bundle")?;
        return Err(error);
    }
    Ok(())
}

pub(super) async fn finish_hot_reload(
    id: &Identity,
    target_version: &str,
    target_commit: Option<&str>,
    no_reload: bool,
) {
    if no_reload {
        println!("Hot-reload skipped (--no-reload). Reload the extension in chrome://extensions.");
        return;
    }
    let Ok(socket) = nession_chrome_bridge::endpoint::socket_path() else {
        println!("Hot-reload: local Agent offline. Reload the extension in chrome://extensions.");
        return;
    };
    let Ok(before) = nession_chrome_bridge::local::installation_details(&socket).await else {
        println!("Hot-reload: local Agent offline. Reload the extension in chrome://extensions.");
        return;
    };
    let before_instances: HashMap<Uuid, Uuid> = before
        .profiles
        .into_iter()
        .filter(|profile| profile.supports_extension_reload)
        .map(|profile| (profile.profile_id, profile.instance_id))
        .collect();
    let summary = match nession_chrome_bridge::local::reload_extensions(
        &socket,
        Uuid::new_v4(),
        target_version.to_owned(),
        target_commit.map(str::to_owned),
        id.id.clone(),
    )
    .await
    {
        Ok(summary) => summary,
        Err(_) => {
            println!("Hot-reload: local Agent unavailable or rejected reload request. Reload the extension manually in chrome://extensions.");
            return;
        }
    };
    if summary.connected_profiles == 0 {
        println!("Hot-reload: no connected Chrome profiles (offline). Reload the extension in chrome://extensions when Chrome is running.");
        return;
    }
    if summary.notified_profiles == 0 {
        println!(
            "Hot-reload: unsupported ({} connected legacy Chrome profile(s)). Reload the extension manually in chrome://extensions.",
            summary.unsupported_profiles
        );
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut reloaded = 0usize;
    loop {
        if let Ok(details) = nession_chrome_bridge::local::installation_details(&socket).await {
            reloaded = details
                .profiles
                .iter()
                .filter(|profile| {
                    profile.supports_extension_reload
                        && profile.extension_version.as_deref() == Some(target_version)
                        && before_instances.get(&profile.profile_id) != Some(&profile.instance_id)
                })
                .count();
            if reloaded >= summary.notified_profiles {
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if reloaded >= summary.notified_profiles {
        if summary.unsupported_profiles == 0 {
            println!("Hot-reload: reloaded {reloaded} Chrome profile(s) to {target_version}.");
        } else {
            println!(
                "Hot-reload: reloaded {reloaded} Chrome profile(s) to {target_version}; {} legacy profile(s) unsupported. Reload legacy profiles manually in chrome://extensions.",
                summary.unsupported_profiles
            );
        }
    } else {
        println!(
            "Hot-reload: pending ({reloaded}/{} reloaded to {target_version} within 5s; {} unsupported). Reload the extension manually in chrome://extensions if it has not updated.",
            summary.notified_profiles, summary.unsupported_profiles
        );
    }
}

pub async fn activate(
    host: &Path,
    id: &Identity,
    args: ChromeReleaseArgs,
    upgrade: bool,
    no_reload: bool,
) -> Result<()> {
    let version = args.version.as_deref().unwrap_or(env!("CARGO_PKG_VERSION"));
    compatible(version).await?;
    let bundle = Bundle::resolve(
        version,
        &id.id,
        args.bundle_dir.as_deref(),
        args.metadata_sha256.as_deref(),
    )
    .await?;
    let (target_version, target_commit) = {
        let root = store(host)?;
        let _guard = lock(&root)?;
        compatible(version).await?;
        let live = root.join("installed");
        let active = live.join("current");
        let current = owned(&active)?;
        if let Some(installed) = &current {
            if installed.sha256 == bundle.receipt.sha256
                && installed.commit == bundle.receipt.commit
            {
                super::install::run_with_hint(host, &active, id, !upgrade)?;
                (
                    bundle.receipt.extension_version.clone(),
                    bundle.receipt.commit.clone(),
                )
            } else {
                ensure!(
                    upgrade,
                    "use nession chrome upgrade to replace the installed bundle"
                );
                let staged = tempfile::Builder::new()
                    .prefix(&format!("{version}-"))
                    .tempdir_in(&root)?;
                let next = staged.path().join("current");
                fs::create_dir(&next)?;
                bundle.extract(&next)?;
                ensure!(
                    nession_chrome_bridge::installation::bundle_version(&next, id)?
                        == bundle.receipt.extension_version,
                    "manifest version differs from verified receipt"
                );
                fs::write(next.join(RECORD), &bundle.metadata)?;
                fs::write(next.join(HASHES), serde_json::to_vec(&file_hashes(&next)?)?)?;
                // Both generations travel in one atomic directory exchange.
                owned(&live.join("previous"))?;
                for entry in live.read_dir()? {
                    ensure!(
                        matches!(entry?.file_name().to_str(), Some("current" | "previous")),
                        "unexpected Chrome installation entry"
                    );
                }
                let previous = staged.path().join("previous");
                fs::create_dir(&previous)?;
                for entry in active.read_dir()? {
                    let entry = entry?;
                    fs::hard_link(entry.path(), previous.join(entry.file_name()))?;
                }
                activate_path(host, id, staged.path(), &live, true, &active, false)?;
                (
                    bundle.receipt.extension_version.clone(),
                    bundle.receipt.commit.clone(),
                )
            }
        } else {
            let staged = tempfile::Builder::new()
                .prefix(&format!("{version}-"))
                .tempdir_in(&root)?;
            let next = staged.path().join("current");
            fs::create_dir(&next)?;
            bundle.extract(&next)?;
            ensure!(
                nession_chrome_bridge::installation::bundle_version(&next, id)?
                    == bundle.receipt.extension_version,
                "manifest version differs from verified receipt"
            );
            fs::write(next.join(RECORD), &bundle.metadata)?;
            fs::write(next.join(HASHES), serde_json::to_vec(&file_hashes(&next)?)?)?;
            ensure!(
                !live.try_exists()?,
                "unrecognized managed Chrome installation"
            );
            activate_path(host, id, staged.path(), &live, false, &active, !upgrade)?;
            (
                bundle.receipt.extension_version.clone(),
                bundle.receipt.commit.clone(),
            )
        }
    };
    if upgrade {
        finish_hot_reload(id, &target_version, Some(&target_commit), no_reload).await;
    }
    Ok(())
}

pub(crate) const CHROME_UPGRADE_REMEDIATION: &str =
    "Run `nession chrome upgrade` and click Reload on the Nession extension in chrome://extensions.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChromeExtensionCompatStatus {
    NotInstalled,
    Compatible,
    Mismatch,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChromeExtensionDiagnostics {
    pub status: ChromeExtensionCompatStatus,
    pub expected_nession_version: String,
    pub extension_version: Option<String>,
    pub compatible_nession: Option<String>,
    pub load_path: Option<String>,
    pub detail: String,
    pub remediation: Option<String>,
}

/// Pure, zero-side-effect inspection of a managed Chrome extension directory (#5818).
pub(crate) fn inspect_managed_chrome_extension_at(
    active: &Path,
    expected_version: &str,
) -> ChromeExtensionDiagnostics {
    match owned(active) {
        Ok(None) => ChromeExtensionDiagnostics {
            status: ChromeExtensionCompatStatus::NotInstalled,
            expected_nession_version: expected_version.to_string(),
            extension_version: None,
            compatible_nession: None,
            load_path: None,
            detail: "Managed Chrome extension is not installed.".to_string(),
            remediation: None,
        },
        Ok(Some(receipt)) => {
            let load_path = active
                .canonicalize()
                .ok()
                .map(|p| p.display().to_string())
                .or_else(|| Some(active.display().to_string()));
            if receipt.compatible_nession == expected_version {
                ChromeExtensionDiagnostics {
                    status: ChromeExtensionCompatStatus::Compatible,
                    expected_nession_version: expected_version.to_string(),
                    extension_version: Some(receipt.extension_version.clone()),
                    compatible_nession: Some(receipt.compatible_nession.clone()),
                    load_path,
                    detail: format!(
                        "Managed Chrome extension {} targets Nession {}.",
                        receipt.extension_version, receipt.compatible_nession
                    ),
                    remediation: None,
                }
            } else {
                ChromeExtensionDiagnostics {
                    status: ChromeExtensionCompatStatus::Mismatch,
                    expected_nession_version: expected_version.to_string(),
                    extension_version: Some(receipt.extension_version.clone()),
                    compatible_nession: Some(receipt.compatible_nession.clone()),
                    load_path,
                    detail: format!(
                        "Managed Chrome extension {} requires Nession {}, but current CLI/Agent is {}.",
                        receipt.extension_version, receipt.compatible_nession, expected_version
                    ),
                    remediation: Some(CHROME_UPGRADE_REMEDIATION.to_string()),
                }
            }
        }
        Err(error) => ChromeExtensionDiagnostics {
            status: ChromeExtensionCompatStatus::Unreadable,
            expected_nession_version: expected_version.to_string(),
            extension_version: None,
            compatible_nession: None,
            load_path: Some(active.display().to_string()),
            detail: format!("Managed Chrome extension metadata could not be verified: {error}"),
            remediation: Some(CHROME_UPGRADE_REMEDIATION.to_string()),
        },
    }
}

pub(crate) fn inspect_default_managed_chrome_extension(
    expected_version: &str,
) -> ChromeExtensionDiagnostics {
    let Ok(host) = nession_chrome_bridge::installation::host_directory(None) else {
        return ChromeExtensionDiagnostics {
            status: ChromeExtensionCompatStatus::NotInstalled,
            expected_nession_version: expected_version.to_string(),
            extension_version: None,
            compatible_nession: None,
            load_path: None,
            detail: "Chrome host directory could not be resolved on this environment.".to_string(),
            remediation: None,
        };
    };
    let Ok(root) = store(&host) else {
        return ChromeExtensionDiagnostics {
            status: ChromeExtensionCompatStatus::NotInstalled,
            expected_nession_version: expected_version.to_string(),
            extension_version: None,
            compatible_nession: None,
            load_path: None,
            detail: "Managed Chrome extension store path could not be resolved.".to_string(),
            remediation: None,
        };
    };
    inspect_managed_chrome_extension_at(&root.join("installed/current"), expected_version)
}

pub(crate) fn format_chrome_extension_mismatch_warning(
    diag: &ChromeExtensionDiagnostics,
) -> Option<String> {
    match diag.status {
        ChromeExtensionCompatStatus::Mismatch | ChromeExtensionCompatStatus::Unreadable => {
            let remediation = diag
                .remediation
                .as_deref()
                .unwrap_or(CHROME_UPGRADE_REMEDIATION);
            Some(format!("Warning: {} {remediation}", diag.detail))
        }
        ChromeExtensionCompatStatus::NotInstalled | ChromeExtensionCompatStatus::Compatible => None,
    }
}

pub async fn status(host: &Path) -> Result<()> {
    let active = store(host)?.join("installed/current");
    if let Some(record) = owned(&active)? {
        println!(
            "Chrome extension {} from {} ({})",
            record.extension_version, record.tag, record.commit
        );
        println!("Load unpacked: {}", active.canonicalize()?.display());
        println!("Requires CLI/Agent {}", record.compatible_nession);
        match compatible(&record.compatible_nession).await {
            Ok(Some((version, profiles))) => {
                println!("Agent {version}, connected Chrome profiles: {profiles}")
            }
            Ok(None) => println!("CLI compatible. Agent connection offline."),
            Err(error) => println!("Compatibility could not be established: {error}"),
        }
    }
    Ok(())
}

pub fn uninstall(host: &Path, id: &Identity) -> Result<()> {
    let root = store(host)?;
    if !root.try_exists()? {
        return super::uninstall::run(host, id);
    }
    let _guard = lock(&root)?;
    let root = root.join("installed");
    let dirs = [root.join("current"), root.join("previous")];
    for dir in &dirs {
        owned(dir)?;
    }
    super::uninstall::run(host, id)?;
    for dir in &dirs {
        if dir.try_exists()? {
            fs::remove_dir_all(dir)?;
        }
    }
    if root.try_exists()? {
        fs::remove_dir(root)?;
    }
    Ok(())
}
