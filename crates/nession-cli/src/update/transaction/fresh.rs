//! First publication has no old release to archive. A private staging
//! directory beside the destination provides same-filesystem, no-clobber
//! publication and lets recovery identify links created by this transaction.
use super::{
    copy_binary, journal_path, recover_journal_locked, remove_dir_if_exists, sync_directory,
    write_journal, Recovery, TransactionFailure,
};
use crate::update::download;
use crate::versions;
use anyhow::{bail, Context, Result};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use std::os::unix::fs::MetadataExt;

pub(super) const SCHEMA: u64 = 3;
const PREFIX: &str = ".nession-bootstrap-";

#[derive(Serialize, Deserialize)]
pub(super) struct Journal {
    schema: u64,
    home: PathBuf,
    install_dir: PathBuf,
    stage: PathBuf,
    target: String,
    digests: BTreeMap<String, String>,
    finished: Option<bool>,
}

pub(in crate::update) fn publish(
    home: &Path,
    install_dir: &Path,
    staged: &Path,
    target: &Version,
    names: &[&str],
) -> Result<()> {
    let file = journal_path(home);
    if fs::symlink_metadata(&file).is_ok() {
        bail!("an install journal is pending at {}", file.display());
    }
    // Refuse partial installs, including unselected components and dangling
    // symlinks, before creating a transaction.
    for name in versions::RELEASE_BINARIES {
        absent(&install_dir.join(name))?;
    }
    let stage = tempfile::Builder::new()
        .prefix(PREFIX)
        .tempdir_in(install_dir)?;
    let mut digests = BTreeMap::new();
    for &name in names {
        let destination = stage.path().join(name);
        copy_binary(&staged.join(name), &destination)?;
        fs::File::open(&destination)?.sync_all()?;
        digests.insert(name.to_owned(), download::sha256_file(&destination)?);
    }
    sync_directory(stage.path());
    sync_directory(install_dir);
    let mut journal = Journal {
        schema: SCHEMA,
        home: home.to_path_buf(),
        install_dir: install_dir.to_path_buf(),
        stage: stage.path().to_path_buf(),
        target: target.to_string(),
        digests,
        finished: None,
    };
    write_journal(&file, &journal)?;
    let _ = stage.keep();

    let result = journal.digests.keys().try_for_each(|name| {
        fs::hard_link(journal.stage.join(name), install_dir.join(name))
            .with_context(|| format!("publish {name} without replacing an existing file"))
    });
    if let Err(error) = result {
        return match recover_journal_locked(home) {
            Ok(Recovery::Fresh {
                committed: true, ..
            }) => {
                eprintln!("Warning: recovered a verified fresh publication: {error:#}");
                Ok(())
            }
            Ok(_) => Err(error.context(TransactionFailure::RolledBack)),
            Err(recovery) => Err(error
                .context(format!("automatic recovery failed: {recovery:#}"))
                .context(TransactionFailure::RecoveryBlocked)),
        };
    }
    sync_directory(install_dir);
    journal.finished = Some(true);
    if let Err(error) = write_journal(&file, &journal).and_then(|()| clean_stage(&journal)) {
        // The verified links are all published. Keep the journal for cleanup
        // instead of inviting a duplicate installation.
        eprintln!("Warning: fresh publication completed; pending journal cleanup: {error:#}");
        return Ok(());
    }
    if let Err(error) = fs::remove_file(&file) {
        eprintln!("Warning: fresh publication completed; pending journal cleanup: {error}");
    }
    sync_directory(home);
    Ok(())
}

pub(super) fn recover(mut journal: Journal, home: &Path) -> Result<Recovery> {
    if journal.home != home
        || !journal.install_dir.is_absolute()
        || journal.stage.parent() != Some(journal.install_dir.as_path())
        || !journal
            .stage
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(PREFIX))
        || journal.digests.is_empty()
        || !journal
            .digests
            .keys()
            .all(|name| versions::RELEASE_BINARIES.contains(&name.as_str()))
    {
        bail!("fresh install journal does not match its installation scope");
    }
    super::super::handoff::owned_directory(&journal.install_dir)?;
    if journal.finished.is_none() {
        let mut linked = Vec::new();
        for (name, digest) in &journal.digests {
            let staged = journal.stage.join(name);
            let source = fs::symlink_metadata(&staged)?;
            if !source.is_file() || download::sha256_file(&staged)? != *digest {
                bail!("fresh install staging changed at {}", staged.display());
            }
            let destination = journal.install_dir.join(name);
            match fs::symlink_metadata(&destination) {
                Ok(metadata)
                    if metadata.dev() == source.dev() && metadata.ino() == source.ino() =>
                {
                    linked.push(destination);
                }
                Ok(_) => bail!(
                    "unrelated file appeared at {}; fresh install journal retained",
                    destination.display()
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let committed = linked.len() == journal.digests.len();
        if !committed {
            for path in linked {
                fs::remove_file(path)?;
            }
        }
        sync_directory(&journal.install_dir);
        journal.finished = Some(committed);
        write_journal(&journal_path(home), &journal)?;
    }
    for (name, digest) in &journal.digests {
        let path = journal.install_dir.join(name);
        if journal.finished == Some(true) {
            if !fs::symlink_metadata(&path)?.is_file() || download::sha256_file(&path)? != *digest {
                bail!(
                    "fresh publication changed at {}; journal retained",
                    path.display()
                );
            }
        } else {
            absent(&path)?;
        }
    }
    clean_stage(&journal)?;
    Ok(Recovery::Fresh {
        target: journal.target,
        committed: journal.finished == Some(true),
    })
}

fn absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => bail!(
            "{} already exists; refusing to overwrite an incomplete or unrelated installation",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn clean_stage(journal: &Journal) -> Result<()> {
    remove_dir_if_exists(&journal.stage)?;
    sync_directory(&journal.install_dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interrupted() -> (tempfile::TempDir, PathBuf, PathBuf, Journal) {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let bin = root.path().join("bin");
        let stage = bin.join(format!("{PREFIX}fixture"));
        fs::create_dir(&home).unwrap();
        fs::create_dir_all(&stage).unwrap();
        let mut digests = BTreeMap::new();
        for name in ["nession", "nession-agent"] {
            let path = stage.join(name);
            fs::write(&path, name).unwrap();
            digests.insert(name.to_string(), download::sha256_file(&path).unwrap());
        }
        fs::hard_link(stage.join("nession"), bin.join("nession")).unwrap();
        let journal = Journal {
            schema: SCHEMA,
            home: home.clone(),
            install_dir: bin.clone(),
            stage,
            target: "1.4.6".to_string(),
            digests,
            finished: None,
        };
        (root, home, bin, journal)
    }

    #[test]
    fn interrupted_bootstrap_rolls_back_partial_links() {
        let (_root, home, bin, journal) = interrupted();
        write_journal(&journal_path(&home), &journal).unwrap();
        assert!(matches!(
            recover_journal_locked(&home).unwrap(),
            Recovery::Fresh {
                committed: false,
                ..
            }
        ));
        assert!(!bin.join("nession").exists());
        assert!(!journal.stage.exists());
        assert_eq!(recover_journal_locked(&home).unwrap(), Recovery::NoJournal);
    }

    #[test]
    fn interrupted_bootstrap_commits_verified_links_before_stage_cleanup() {
        let (_root, home, bin, journal) = interrupted();
        fs::hard_link(
            journal.stage.join("nession-agent"),
            bin.join("nession-agent"),
        )
        .unwrap();
        write_journal(&journal_path(&home), &journal).unwrap();

        assert!(matches!(
            recover_journal_locked(&home).unwrap(),
            Recovery::Fresh {
                committed: true,
                ..
            }
        ));
        for (name, digest) in journal.digests {
            assert_eq!(download::sha256_file(&bin.join(name)).unwrap(), digest);
        }
        assert!(!journal.stage.exists());
        assert_eq!(recover_journal_locked(&home).unwrap(), Recovery::NoJournal);
    }

    #[test]
    fn interrupted_bootstrap_preserves_foreign_files_and_journal() {
        let (_root, home, bin, journal) = interrupted();
        let foreign = bin.join("nession-agent");
        fs::copy(journal.stage.join("nession-agent"), &foreign).unwrap();
        write_journal(&journal_path(&home), &journal).unwrap();
        assert!(recover_journal_locked(&home).is_err());
        assert!(bin.join("nession").exists());
        assert!(foreign.exists());
        assert!(journal_path(&home).exists());
    }
}
