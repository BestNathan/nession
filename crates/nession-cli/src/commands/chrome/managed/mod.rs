//! Keep the Chrome load path stable across version changes and serialize writers.
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use nession_chrome_bridge::installation::Identity;
use rustix::fs::{renameat_with, RenameFlags, CWD};
use sha2::{Digest, Sha256};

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
    if let Err(error) = super::install::run(host, load_path, id) {
        switch(active, staged).context("could not restore prior Chrome bundle")?;
        return Err(error);
    }
    Ok(())
}

pub async fn activate(
    host: &Path,
    id: &Identity,
    args: ChromeReleaseArgs,
    upgrade: bool,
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
    let root = store(host)?;
    let _guard = lock(&root)?;
    compatible(version).await?;
    let live = root.join("installed");
    let active = live.join("current");
    let current = owned(&active)?;
    if let Some(installed) = &current {
        if installed.sha256 == bundle.receipt.sha256 && installed.commit == bundle.receipt.commit {
            super::install::run(host, &active, id)?;
            return Ok(());
        }
        ensure!(
            upgrade,
            "use nession chrome upgrade to replace the installed bundle"
        );
    }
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
    if current.is_some() {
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
    } else {
        ensure!(
            !live.try_exists()?,
            "unrecognized managed Chrome installation"
        );
    }
    activate_path(host, id, staged.path(), &live, current.is_some(), &active)?;
    Ok(())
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
