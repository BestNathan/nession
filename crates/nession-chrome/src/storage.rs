use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use nession_common::extension::ExtensionContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::{ChromeMode, ChromePersistence};

pub(crate) const LIMIT: usize = 32;
const RECORD_LIMIT: u64 = 4096;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub agent_id: String,
    pub id: Uuid,
    pub name: String,
    pub source: Source,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Source {
    Managed {
        mode: ChromeMode,
        persistence: ChromePersistence,
    },
    External {
        profile_id: Uuid,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Launch {
    pub generation: Uuid,
    pub pid: Option<u32>,
    pub started_at_ms: i64,
}

pub(crate) struct Storage {
    instances: PathBuf,
    _lock: File,
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

fn private_dir(path: &Path) -> io::Result<()> {
    let metadata = path.symlink_metadata()?;
    // SAFETY: geteuid has no arguments or memory preconditions.
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o777 != 0o700
    {
        return Err(invalid());
    }
    Ok(())
}

fn mkdir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

fn read<T: serde::de::DeserializeOwned>(file: &Path) -> io::Result<T> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)?;
    let metadata = file.metadata()?;
    // SAFETY: geteuid has no arguments or memory preconditions.
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o777 != 0o600
        || metadata.len() > RECORD_LIMIT
    {
        return Err(invalid());
    }
    serde_json::from_reader(file.take(RECORD_LIMIT + 1)).map_err(|_| invalid())
}

fn write(dir: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut file, value).map_err(io::Error::other)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name)).map_err(|error| error.error)?;
    File::open(dir)?.sync_all()
}

impl Storage {
    pub fn open(context: &ExtensionContext) -> io::Result<Self> {
        let root = context.data_dir();
        if context.identity() != "chrome" || root.canonicalize()? != root {
            return Err(invalid());
        }
        private_dir(root)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join("registry.lock"))?;
        let meta = lock.metadata()?;
        // SAFETY: the effective UID is process-local; the open lock fd is live.
        if !meta.is_file()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o777 != 0o600
        {
            return Err(invalid());
        }
        // SAFETY: flock borrows only the live file descriptor.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let instances = root.join("instances");
        match mkdir(&instances) {
            Ok(()) => File::open(root)?.sync_all()?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        private_dir(&instances)?;
        Ok(Self {
            instances,
            _lock: lock,
        })
    }

    pub fn records(&self, agent_id: &str) -> io::Result<Vec<Record>> {
        let mut records = Vec::new();
        for entry in fs::read_dir(&self.instances)? {
            if records.len() >= LIMIT {
                return Err(invalid());
            }
            let entry = entry?;
            let name = entry.file_name();
            let id = name
                .to_str()
                .and_then(|name| Uuid::parse_str(name).ok())
                .ok_or_else(invalid)?;
            if entry.path() != self.path(id) {
                return Err(invalid());
            }
            private_dir(&entry.path())?;
            let record: Record = read(&entry.path().join("instance.json"))?;
            if record.id != id || record.agent_id != agent_id || id.is_nil() {
                return Err(invalid());
            }
            if crate::model::validate_display_name(&record.name).as_deref()
                != Ok(record.name.as_str())
                || matches!(
                    record.source,
                    Source::Managed {
                        mode: ChromeMode::Unknown,
                        ..
                    } | Source::Managed {
                        persistence: ChromePersistence::External,
                        ..
                    }
                )
            {
                return Err(invalid());
            }
            records.push(record);
        }
        Ok(records)
    }

    fn path(&self, id: Uuid) -> PathBuf {
        self.instances.join(id.to_string())
    }

    pub fn insert(&self, record: &Record) -> io::Result<()> {
        let path = self.path(record.id);
        mkdir(&path)?;
        if let Err(error) = self.update(record) {
            if path
                .join("instance.json")
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                fs::remove_dir(&path)?;
            }
            return Err(error);
        }
        File::open(&self.instances)?.sync_all()
    }

    pub fn update(&self, record: &Record) -> io::Result<()> {
        let path = self.path(record.id);
        private_dir(&path)?;
        write(&path, "instance.json", record)
    }

    pub fn launch(&self, id: Uuid) -> io::Result<Option<Launch>> {
        let dir = self.path(id);
        private_dir(&dir)?;
        match read(&dir.join("launch.json")) {
            Ok(launch) => Ok(Some(launch)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn mark(&self, id: Uuid, launch: &Launch) -> io::Result<()> {
        let dir = self.path(id);
        private_dir(&dir)?;
        write(&dir, "launch.json", launch)
    }

    pub fn clear_launch(&self, id: Uuid) -> io::Result<()> {
        let dir = self.path(id);
        private_dir(&dir)?;
        fs::remove_file(dir.join("launch.json"))?;
        File::open(dir)?.sync_all()
    }

    pub fn profile(&self, id: Uuid) -> io::Result<PathBuf> {
        let dir = self.path(id);
        private_dir(&dir)?;
        let profile = dir.join("profile");
        match mkdir(&profile) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        private_dir(&profile)?;
        Ok(profile)
    }

    pub fn clear_profile(&self, id: Uuid) -> io::Result<bool> {
        let dir = self.path(id);
        private_dir(&dir)?;
        let profile = dir.join("profile");
        match private_dir(&profile) {
            Ok(()) => {
                fs::remove_dir_all(profile)?;
                File::open(dir)?.sync_all()?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn remove(&self, id: Uuid) -> io::Result<()> {
        let dir = self.path(id);
        private_dir(&dir)?;
        fs::remove_dir_all(dir)?;
        File::open(&self.instances)?.sync_all()
    }
}
