use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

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

struct RegistryLock(File);

impl Drop for RegistryLock {
    fn drop(&mut self) {
        // Explicitly unlock the open file description before closing the fd.
        // On Unix, flock(2) is associated with the open file description; a
        // concurrent fork() in the same process (e.g. Process::spawn pre_exec)
        // temporarily duplicates every fd until execve() closes O_CLOEXEC
        // descriptors. Without LOCK_UN, close() alone leaves the flock held
        // across that window and causes an immediate reopen to fail with
        // WouldBlock (#5603).
        // SAFETY: self.0 is a live owned file descriptor.
        unsafe {
            let _ = libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

pub(crate) struct Storage {
    instances: PathBuf,
    _lock: RegistryLock,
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
        if context.identity() != "chrome"
            || !root.is_absolute()
            || root
                .components()
                .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
        {
            return Err(invalid());
        }
        // Reject a symlink at `root` itself, non-directory, foreign UID, or
        // loose permissions before canonicalizing OS ancestor symlinks (e.g.
        // macOS `/tmp -> /private/tmp`, `/var -> /private/var`, #5539).
        private_dir(root)?;
        let canonical = root.canonicalize()?;
        if canonical.file_name() != root.file_name() {
            return Err(invalid());
        }
        private_dir(&canonical)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(canonical.join("registry.lock"))?;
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
        let lock = RegistryLock(lock);
        let instances = canonical.join("instances");
        match mkdir(&instances) {
            Ok(()) => File::open(&canonical)?.sync_all()?,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn make_private_dir(path: &Path) {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn open_succeeds_under_symlinked_ancestor_and_preserves_data_and_flock() {
        let base = tempfile::tempdir().unwrap();
        let real_home = base.path().join("real-home");
        let chrome_dir = real_home.join("agent").join("plugins").join("chrome");
        make_private_dir(&chrome_dir);

        let symlink_home = base.path().join("link-home");
        symlink(&real_home, &symlink_home).unwrap();
        let aliased_chrome = symlink_home.join("agent").join("plugins").join("chrome");

        // Fresh open via symlinked ancestor (mirrors macOS /tmp -> /private/tmp).
        let aliased_ctx = ExtensionContext::new("chrome", aliased_chrome);
        let storage = Storage::open(&aliased_ctx).expect("real 0700 dir under symlinked ancestor");
        let rec = Record {
            agent_id: "agent-1".to_string(),
            id: Uuid::new_v4(),
            name: "Primary".to_string(),
            source: Source::External {
                profile_id: Uuid::new_v4(),
            },
        };
        storage.insert(&rec).unwrap();

        // Exclusive flock must still block a second opener via the canonical path.
        let canonical_ctx = ExtensionContext::new("chrome", chrome_dir.canonicalize().unwrap());
        let contention = Storage::open(&canonical_ctx)
            .err()
            .expect("second opener must fail closed while lock is held");
        assert_eq!(contention.kind(), io::ErrorKind::WouldBlock);

        // After release, reopening via canonical path sees persisted records (upgrade/reload parity).
        drop(storage);
        let reopened = Storage::open(&canonical_ctx).expect("reopen via canonical path");
        let loaded = reopened.records("agent-1").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, rec.id);
        assert_eq!(loaded[0].name, "Primary");
    }

    #[test]
    fn open_refuses_symlink_at_root_traversal_loose_mode_and_wrong_identity() {
        let base = tempfile::tempdir().unwrap();
        let real_target = base.path().join("target");
        make_private_dir(&real_target);

        // 1. Symlink at `root` itself must fail closed.
        let link_root = base.path().join("chrome");
        symlink(&real_target, &link_root).unwrap();
        let err = Storage::open(&ExtensionContext::new("chrome", link_root))
            .err()
            .expect("symlinked root must be refused");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // 2. Relative path and `..` traversal must fail closed.
        let rel_err = Storage::open(&ExtensionContext::new("chrome", PathBuf::from("chrome")))
            .err()
            .expect("relative root must be refused");
        assert_eq!(rel_err.kind(), io::ErrorKind::InvalidData);
        let dotdot = base.path().join("sub").join("..").join("target");
        let dotdot_err = Storage::open(&ExtensionContext::new("chrome", dotdot))
            .err()
            .expect("parent traversal must be refused");
        assert_eq!(dotdot_err.kind(), io::ErrorKind::InvalidData);

        // 3. Loose permissions (0755) on root must fail closed.
        let loose = base.path().join("loose-chrome");
        fs::create_dir_all(&loose).unwrap();
        fs::set_permissions(&loose, fs::Permissions::from_mode(0o755)).unwrap();
        let loose_err = Storage::open(&ExtensionContext::new("chrome", loose))
            .err()
            .expect("0755 root must be refused");
        assert_eq!(loose_err.kind(), io::ErrorKind::InvalidData);

        // 4. Wrong extension identity must fail closed.
        let wrong_id_err = Storage::open(&ExtensionContext::new("other", real_target))
            .err()
            .expect("wrong identity must be refused");
        assert_eq!(wrong_id_err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn drop_releases_flock_deterministically_while_forked_child_is_pre_exec() {
        use std::os::unix::net::UnixStream;
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        let base = tempfile::tempdir().unwrap();
        let chrome_dir = base.path().join("chrome");
        make_private_dir(&chrome_dir);
        let ctx = ExtensionContext::new("chrome", chrome_dir);

        let storage = Storage::open(&ctx).expect("initial storage open");
        assert_eq!(
            Storage::open(&ctx)
                .err()
                .expect("live owner must block second opener")
                .kind(),
            io::ErrorKind::WouldBlock
        );

        let (mut parent_ready, child_ready) = UnixStream::pair().unwrap();
        let (mut parent_release, child_release) = UnixStream::pair().unwrap();

        let spawner = std::thread::spawn(move || {
            let ready_fd = child_ready.as_raw_fd();
            let release_fd = child_release.as_raw_fd();
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", "exit 0"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            // SAFETY: pre_exec invokes only async-signal-safe write/read syscalls
            // on live file descriptors owned by this thread until spawn returns.
            unsafe {
                cmd.pre_exec(move || {
                    let byte: u8 = 1;
                    loop {
                        let written =
                            libc::write(ready_fd, (&byte as *const u8).cast::<libc::c_void>(), 1);
                        if written == 1 {
                            break;
                        }
                        let err = io::Error::last_os_error();
                        if err.kind() != io::ErrorKind::Interrupted {
                            return Err(err);
                        }
                    }
                    let mut ack: u8 = 0;
                    loop {
                        let read =
                            libc::read(release_fd, (&mut ack as *mut u8).cast::<libc::c_void>(), 1);
                        if read == 1 {
                            break;
                        }
                        let err = io::Error::last_os_error();
                        if err.kind() != io::ErrorKind::Interrupted {
                            return Err(err);
                        }
                    }
                    Ok(())
                });
            }
            let status = cmd.status().expect("spawn pre_exec child");
            drop(child_ready);
            drop(child_release);
            assert!(status.success());
        });

        // Wait until the child has forked (inheriting O_CLOEXEC fds) and paused before execve.
        let mut ready = [0u8; 1];
        parent_ready.read_exact(&mut ready).unwrap();

        drop(storage);
        let reopen_result = Storage::open(&ctx);

        // Always release the forked child before asserting so it can never hang.
        parent_release.write_all(&[1]).unwrap();
        spawner.join().unwrap();

        let reopened = reopen_result.expect(
            "reopen must succeed immediately after drop even while a forked child is pre-exec",
        );
        assert_eq!(
            Storage::open(&ctx)
                .err()
                .expect("reopened owner must still fail closed on second opener")
                .kind(),
            io::ErrorKind::WouldBlock
        );
        drop(reopened);
    }
}
