//! Cross-process lifecycle mutex in the shared runtime directory.
//!
//! `start`, `stop`, `restart` and a Current-replacing install mutate the same
//! process identity and (for install) the same durable paths. A per-command
//! check followed by a spawn is not atomic: two concurrent starts can both see
//! "not running" and create two daemons. This advisory `flock` serialises those
//! commands across every installed release, because every release resolves the
//! same OS runtime directory from #3155.
//!
//! The lock is advisory and process-scoped: it serialises the Nession commands
//! that take it, not arbitrary writers. It deliberately does not live under a
//! version home — that would give each release its own lock and defeat the
//! single-active invariant.

use anyhow::{Context, Result};
use std::fs::{File, OpenOptions};

pub const LOCK_FILE_NAME: &str = "lifecycle.lock";

/// Internal marker on the re-executed foreground child of a background start.
///
/// The parent holds the lock across spawn/readiness. Without this marker the
/// child would try to take the same lock and deadlock against its own parent.
const LOCK_HELD_BY_PARENT_ENV: &str = "NESSION_START_LOCK_FDS";

/// An acquired exclusive lifecycle lock.
///
/// Dropping it releases the lock explicitly (see the [`Drop`] implementation),
/// so a child that inherited the descriptor during the critical section cannot
/// keep the advisory lock after this process is done.
#[derive(Debug)]
pub struct LifecycleLock {
    files: Vec<File>,
    unlock: bool,
    manager_attempt: Option<uuid::Uuid>,
}

impl LifecycleLock {
    /// Acquire the exclusive lock, blocking until another command releases it.
    pub fn acquire() -> Result<Self> {
        let mut guard = Self {
            files: Vec::new(),
            unlock: true,
            manager_attempt: None,
        };
        for file in open_lock_files()? {
            lock_exclusive(&file).context("failed to acquire the lifecycle lock")?;
            guard.files.push(file);
        }
        Ok(guard)
    }

    /// The re-executed startup child must either acquire exclusion itself or
    /// inherit the parent's actual locked file descriptions.
    pub fn for_start(foreground: bool) -> Result<Self> {
        let guard = match (foreground, std::env::var(LOCK_HELD_BY_PARENT_ENV).ok()) {
            (true, Some(descriptors)) => Self::inherit(&descriptors)?,
            _ => Self::acquire()?,
        };
        guard.require_no_pending_install()?;
        Ok(guard)
    }

    pub(crate) fn for_install_activation() -> Result<Self> {
        Self::inherit(
            &std::env::var(LOCK_HELD_BY_PARENT_ENV)
                .context("installer activation requires inherited lifecycle exclusion")?,
        )
    }

    pub(crate) fn require_activation_parent(&self, pid: u32, boot: &str, start: u64) -> Result<()> {
        // SAFETY: getppid takes no arguments and returns the current parent.
        let parent = unsafe { libc::getppid() };
        anyhow::ensure!(
            self.inherited() && u32::try_from(parent)? == pid,
            "installer activation parent does not match the journal"
        );
        anyhow::ensure!(
            super::native::current_instance(pid)?
                .is_some_and(|instance| instance.boot == boot && instance.start == start),
            "installer activation parent changed"
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn require_manager_peer(pid: u32, boot: &str, start: u64) -> Result<()> {
        anyhow::ensure!(
            super::native::current_instance(pid)?
                .is_some_and(|instance| instance.boot == boot && instance.start == start),
            "manager activation installer instance changed"
        );
        Ok(())
    }

    pub fn require_no_pending_install(&self) -> Result<()> {
        let home = nession_common::paths::installation_home()?;
        let journal = crate::update::transaction::journal_path(&home);
        match std::fs::symlink_metadata(&journal) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
            Ok(_) => anyhow::bail!(
                "installation recovery at {} is unresolved; finish recovery first",
                journal.display()
            ),
        }
    }

    #[cfg(unix)]
    fn inherit(descriptors: &str) -> Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::fs::MetadataExt;
        let expected = open_lock_files()?;
        let given = descriptors
            .split(',')
            .map(str::parse::<i32>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        anyhow::ensure!(
            given.len() == expected.len(),
            "invalid startup lock descriptor count"
        );
        anyhow::ensure!(
            expected
                .iter()
                .all(|file| !given.contains(&file.as_raw_fd())),
            "startup lock descriptors were not inherited"
        );
        let mut files = Vec::new();
        for (raw, expected) in given.into_iter().zip(expected) {
            anyhow::ensure!(raw > 2, "invalid startup lock descriptor");
            // SAFETY: fcntl validates raw and returns an independently owned descriptor.
            let copy = unsafe { libc::fcntl(raw, libc::F_DUPFD_CLOEXEC, 3) };
            anyhow::ensure!(copy >= 0, "missing inherited startup lock");
            // SAFETY: the successful duplication transferred ownership of copy.
            let file = unsafe { File::from_raw_fd(copy) };
            let actual = file.metadata()?;
            let expected_metadata = expected.metadata()?;
            anyhow::ensure!(
                actual.dev() == expected_metadata.dev() && actual.ino() == expected_metadata.ino(),
                "inherited startup lock refers to a different runtime"
            );
            anyhow::ensure!(
                lock_exclusive_nonblocking(&file)?,
                "inherited startup lock has no exclusion"
            );
            // SAFETY: raw is the inherited descriptor; file retains its description.
            // Mark it close-on-exec so unrelated descendants cannot retain the lock.
            let rc = unsafe { libc::fcntl(raw, libc::F_SETFD, libc::FD_CLOEXEC) };
            anyhow::ensure!(
                rc == 0 && file.as_raw_fd() != raw,
                "cannot secure inherited startup lock"
            );
            // SAFETY: raw is the inherited descriptor just validated above.
            unsafe { libc::close(raw) };
            files.push(file);
        }
        Ok(Self {
            files,
            unlock: false,
            manager_attempt: None,
        })
    }

    #[cfg(any(target_os = "linux", all(target_os = "macos", test)))]
    fn verify_handoff(files: Vec<File>, manager_attempt: Option<uuid::Uuid>) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let expected = open_lock_files()?;
        anyhow::ensure!(
            files.len() == expected.len(),
            "invalid startup lock descriptor count"
        );
        for (file, expected) in files.iter().zip(expected) {
            let metadata = file.metadata()?;
            let expected_metadata = expected.metadata()?;
            anyhow::ensure!(
                metadata.dev() == expected_metadata.dev()
                    && metadata.ino() == expected_metadata.ino(),
                "startup lock refers to a different runtime"
            );
            anyhow::ensure!(
                !lock_exclusive_nonblocking(&expected)?,
                "installer was not holding lifecycle exclusion"
            );
            anyhow::ensure!(
                lock_exclusive_nonblocking(file)?,
                "startup lock has no exclusion"
            );
        }
        Ok(Self {
            files,
            unlock: false,
            manager_attempt,
        })
    }

    #[cfg(any(target_os = "linux", all(target_os = "macos", test)))]
    pub(crate) fn lend_to_manager_child(
        &self,
        channel: &std::os::unix::net::UnixStream,
    ) -> Result<()> {
        use nix::sys::socket::{sendmsg, ControlMessage, MsgFlags};
        use std::{io::IoSlice, os::fd::AsRawFd};

        #[cfg(target_os = "macos")]
        {
            let enabled: libc::c_int = 1;
            // SAFETY: the live socket and integer option value outlive the call.
            let result = unsafe {
                libc::setsockopt(
                    channel.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_NOSIGPIPE,
                    std::ptr::from_ref(&enabled).cast(),
                    std::mem::size_of_val(&enabled).try_into()?,
                )
            };
            nix::errno::Errno::result(result).context("cannot suppress handoff SIGPIPE")?;
        }
        #[cfg(target_os = "macos")]
        let flags = MsgFlags::empty();
        #[cfg(target_os = "linux")]
        let flags = MsgFlags::MSG_NOSIGNAL;
        let descriptors: Vec<_> = self.files.iter().map(AsRawFd::as_raw_fd).collect();
        let sent = sendmsg::<()>(
            channel.as_raw_fd(),
            &[IoSlice::new(b"L")],
            &[ControlMessage::ScmRights(&descriptors)],
            flags,
            None,
        )?;
        anyhow::ensure!(sent == 1, "failed to lend lifecycle exclusion");
        Ok(())
    }

    #[cfg(any(target_os = "linux", all(target_os = "macos", test)))]
    pub(crate) fn receive_from_installer(
        channel: &std::os::unix::net::UnixStream,
        attempt: uuid::Uuid,
    ) -> Result<Self> {
        use nix::sys::socket::{recvmsg, ControlMessageOwned, MsgFlags};
        use std::{
            io::IoSliceMut,
            os::fd::{AsRawFd, FromRawFd, RawFd},
        };

        let mut byte = [0];
        let mut buffers = [IoSliceMut::new(&mut byte)];
        let mut control = nix::cmsg_space!([RawFd; 8]);
        #[cfg(target_os = "macos")]
        let flags = MsgFlags::empty();
        #[cfg(target_os = "linux")]
        let flags = MsgFlags::MSG_CMSG_CLOEXEC;
        let message = recvmsg::<()>(channel.as_raw_fd(), &mut buffers, Some(&mut control), flags)?;
        let mut files = Vec::new();
        for message in message.cmsgs() {
            if let ControlMessageOwned::ScmRights(descriptors) = message {
                for descriptor in descriptors {
                    // SAFETY: recvmsg transfers ownership of SCM_RIGHTS descriptors.
                    files.push(unsafe { File::from_raw_fd(descriptor) });
                }
            }
        }
        anyhow::ensure!(
            message.bytes == 1 && !message.flags.contains(MsgFlags::MSG_CTRUNC) && byte == *b"L",
            "invalid installer lifecycle handoff"
        );
        #[cfg(target_os = "macos")]
        for file in &files {
            // Darwin has no MSG_CMSG_CLOEXEC. This receiver must run before
            // any startup work that can spawn or exec another process.
            // SAFETY: file owns the descriptor, and F_SETFD takes integer flags.
            let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
            nix::errno::Errno::result(result)
                .context("cannot secure the received lifecycle descriptor")?;
        }
        Self::verify_handoff(files, Some(attempt))
    }

    pub(crate) fn manager_attempt(&self) -> Option<uuid::Uuid> {
        self.manager_attempt
    }

    #[cfg(not(unix))]
    fn inherit(_: &str) -> Result<Self> {
        anyhow::bail!("startup lock inheritance is unsupported")
    }

    #[cfg(unix)]
    pub fn handoff(&self, child: &mut std::process::Command) {
        use std::os::{fd::AsRawFd, unix::process::CommandExt};
        let descriptors: Vec<_> = self.files.iter().map(AsRawFd::as_raw_fd).collect();
        let marker = descriptors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        child.env(LOCK_HELD_BY_PARENT_ENV, marker);
        // SAFETY: the closure only changes descriptor flags in the forked child.
        unsafe {
            child.pre_exec(move || {
                for fd in &descriptors {
                    if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }

    #[cfg(not(unix))]
    pub fn handoff(&self, _: &mut std::process::Command) {}

    pub fn inherited(&self) -> bool {
        !self.unlock
    }

    /// Record serialization is independent of lifecycle exclusion so a
    /// terminating daemon can clean up while its stopper waits for exit.
    pub fn record(state: &std::path::Path) -> Result<Self> {
        let file = open_private_lock(&record_lock_path(state))?;
        lock_exclusive(&file)?;
        Ok(Self {
            files: vec![file],
            unlock: true,
            manager_attempt: None,
        })
    }

    /// Try to acquire without blocking.
    ///
    /// CLI startup uses this to recover an interrupted install only when no
    /// install is currently running; tests use it to prove exclusion.
    pub fn try_acquire() -> Result<Option<Self>> {
        Self::try_acquire_files(open_lock_files()?)
    }

    /// Acquire with a bounded wait for the upgrade path (#4592 §8.3).
    ///
    /// Nonblocking acquisition with capped exponential backoff against a
    /// monotonic deadline. A timeout returns a retryable diagnostic; it never
    /// breaks or removes another process's lock and never kills a daemon.
    /// `on_wait` observes the elapsed wait for throttled progress reporting.
    pub fn acquire_bounded(
        wait: std::time::Duration,
        mut on_wait: impl FnMut(std::time::Duration),
    ) -> std::result::Result<Self, crate::update::UpdateError> {
        use crate::update::UpdateError;
        let start = std::time::Instant::now();
        let deadline = start + wait;
        let mut delay = std::time::Duration::from_millis(25);
        let max_delay = std::time::Duration::from_millis(500);
        loop {
            match Self::try_acquire() {
                Ok(Some(lock)) => return Ok(lock),
                Ok(None) => {}
                Err(error) => {
                    return Err(UpdateError::Io(std::io::Error::other(error.to_string())));
                }
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return Err(UpdateError::LockTimeout {
                    waited: start.elapsed(),
                });
            }
            on_wait(start.elapsed());
            std::thread::sleep(delay.min(deadline - now));
            delay = (delay * 2).min(max_delay);
        }
    }

    fn try_acquire_files(files: Vec<File>) -> Result<Option<Self>> {
        let mut guard = Self {
            files: Vec::new(),
            unlock: true,
            manager_attempt: None,
        };
        for file in files {
            if !lock_exclusive_nonblocking(&file).context("failed to try the lifecycle lock")? {
                return Ok(None);
            }
            guard.files.push(file);
        }
        Ok(Some(guard))
    }

    /// Try to acquire a lock rooted at an explicit directory.
    ///
    /// Test-only: the exclusion test must not mutate the process-global
    /// runtime directory, because concurrent CLI tests also set it and a
    /// foreign test's spawn can hold the lock this assertion is about.
    #[cfg(test)]
    fn try_acquire_in(dir: &std::path::Path) -> Result<Option<Self>> {
        Self::try_acquire_files(vec![open_lock_file_in(dir)?])
    }
}

/// Release the advisory lock explicitly.
///
/// `flock` locks belong to the open file description, and `fork` shares that
/// description with every child spawned while the guard is held. Closing this
/// descriptor alone would leave the lock held by such a child until its own
/// `exec` closes the inherited copy — so "released by dropping it" would be
/// false for exactly the processes the lock serialises. `LOCK_UN` releases the
/// description's lock immediately (#3628).
#[cfg(unix)]
impl Drop for LifecycleLock {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        if !self.unlock {
            return;
        }
        for file in self.files.iter().rev() {
            // SAFETY: the guard owns the valid descriptor.
            let _ = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}

fn open_lock_files() -> Result<Vec<File>> {
    let dir = nession_common::paths::ensure_runtime_dir()?;
    let anchor_runtime = nession_common::paths::ensure_installation_runtime_dir()?;
    let mut files = vec![open_lock_file_in(&dir)?];
    if anchor_runtime != dir {
        files.push(open_lock_file_in(&anchor_runtime)?);
    }
    if let Some(legacy) = nession_common::paths::legacy_runtime_dir(true).context(
        "cannot coordinate with historical lifecycle commands; verify the old runtime directory",
    )? {
        files.push(open_lock_file_in(&legacy)?);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mut ordered = files
            .into_iter()
            .map(|file| {
                let metadata = file.metadata()?;
                Ok(((metadata.dev(), metadata.ino()), file))
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        ordered.sort_by_key(|(key, _)| *key);
        ordered.dedup_by_key(|(key, _)| *key);
        files = ordered.into_iter().map(|(_, file)| file).collect();
    }
    Ok(files)
}

pub(crate) const RECORD_LOCK_SUFFIX: &str = ".lifecycle-record.lock";

pub(crate) fn record_lock_path(state: &std::path::Path) -> std::path::PathBuf {
    let mut name = state.as_os_str().to_owned();
    name.push(RECORD_LOCK_SUFFIX);
    name.into()
}

fn open_lock_file_in(dir: &std::path::Path) -> Result<File> {
    open_private_lock(&dir.join(LOCK_FILE_NAME))
}

fn open_private_lock(path: &std::path::Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .with_context(|| format!("failed to open the lifecycle lock at {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        // SAFETY: geteuid reads the current effective user.
        let uid = unsafe { libc::geteuid() };
        anyhow::ensure!(
            metadata.is_file() && metadata.uid() == uid && metadata.mode() & 0o077 == 0,
            "lifecycle lock at {} must be an owner-private regular file",
            path.display()
        );
    }
    Ok(file)
}

#[cfg(unix)]
fn lock_exclusive(file: &File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: `file` owns a valid descriptor for the duration of the call.
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn lock_exclusive_nonblocking(file: &File) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    // SAFETY: `file` owns a valid descriptor for the duration of the call.
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    if error.kind() == std::io::ErrorKind::WouldBlock {
        Ok(false)
    } else {
        Err(error)
    }
}

#[cfg(not(unix))]
fn lock_exclusive(_file: &File) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
fn lock_exclusive_nonblocking(_file: &File) -> std::io::Result<bool> {
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_MUTEX: Mutex<()> = Mutex::new(());

    /// The lock path comes from `NESSION_RUNTIME_DIR`; keep every test on its
    /// own directory so parallel tests do not serialise each other by accident.
    struct IsolatedRuntime {
        _guard: std::sync::MutexGuard<'static, ()>,
        dir: tempfile::TempDir,
        previous: Option<std::ffi::OsString>,
    }

    impl IsolatedRuntime {
        fn new() -> Self {
            let guard = ENV_MUTEX
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let dir = tempfile::tempdir().unwrap();
            let previous = std::env::var_os(nession_common::paths::NESSION_RUNTIME_DIR_ENV);
            std::env::set_var(nession_common::paths::NESSION_RUNTIME_DIR_ENV, dir.path());
            Self {
                _guard: guard,
                dir,
                previous,
            }
        }
    }

    impl Drop for IsolatedRuntime {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => {
                    std::env::set_var(nession_common::paths::NESSION_RUNTIME_DIR_ENV, value)
                }
                None => std::env::remove_var(nession_common::paths::NESSION_RUNTIME_DIR_ENV),
            }
            let _ = &self.dir;
        }
    }

    #[test]
    fn a_second_lifecycle_lock_cannot_be_acquired() {
        // Path-scoped rather than env-scoped: another CLI test may set the
        // process-global runtime directory (or hold a lock in its own) while
        // this test runs. The exclusion property is about one directory.
        let runtime = tempfile::tempdir().unwrap();
        let dir = runtime.path();
        let held = LifecycleLock::try_acquire_in(dir)
            .unwrap()
            .expect("first lock");

        assert!(
            LifecycleLock::try_acquire_in(dir).unwrap().is_none(),
            "a concurrent lifecycle command must not share the lock"
        );

        drop(held);
        assert!(
            LifecycleLock::try_acquire_in(dir).unwrap().is_some(),
            "releasing the lock must let the next command proceed"
        );
    }

    /// Dropping the guard must release the advisory lock even when another
    /// descriptor still refers to the same open file description — the state a
    /// `fork` creates for every child spawned while the guard is held.
    ///
    /// `flock` locks belong to the open file description, not to a single
    /// descriptor, so closing only the guard's descriptor would leave the lock
    /// held by the shared description (until that child's own `exec` closes its
    /// inherited copy). `dup` reproduces that sharing deterministically
    /// without forking the test process (#3628).
    #[cfg(unix)]
    #[test]
    fn dropping_the_guard_releases_a_shared_open_file_description() {
        use std::os::fd::AsRawFd;

        let _runtime = IsolatedRuntime::new();
        let held = LifecycleLock::try_acquire().unwrap().expect("first lock");
        // SAFETY: `held._file` owns a valid descriptor for the duration of the call.
        let shared = unsafe { libc::dup(held.files[0].as_raw_fd()) };
        assert!(
            shared >= 0,
            "dup failed: {}",
            std::io::Error::last_os_error()
        );

        drop(held);
        let reacquired = LifecycleLock::try_acquire();
        // SAFETY: `shared` is a descriptor this test owns and has not closed.
        let _ = unsafe { libc::close(shared) };
        assert!(
            reacquired.unwrap().is_some(),
            "dropping the guard must release the lock while a shared descriptor is open"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn manager_handoff_borrows_exclusion_and_preserves_the_attempt() {
        use std::{os::fd::AsRawFd, os::unix::net::UnixStream};

        let _runtime = IsolatedRuntime::new();
        let owner = LifecycleLock::acquire().unwrap();
        let attempt = uuid::Uuid::new_v4();
        let (issuer, recipient) = UnixStream::pair().unwrap();
        owner.lend_to_manager_child(&issuer).unwrap();
        let borrower = LifecycleLock::receive_from_installer(&recipient, attempt).unwrap();
        assert_eq!(borrower.manager_attempt(), Some(attempt));
        for file in &borrower.files {
            // SAFETY: file owns the descriptor, and F_GETFD needs no argument.
            let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
            assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
        }
        assert!(LifecycleLock::try_acquire().unwrap().is_none());
        drop(borrower);
        assert!(LifecycleLock::try_acquire().unwrap().is_none());
        drop(owner);
        assert!(LifecycleLock::try_acquire().unwrap().is_some());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn closed_manager_handoff_socket_returns_an_error() {
        use std::os::unix::net::UnixStream;

        let _runtime = IsolatedRuntime::new();
        let owner = LifecycleLock::acquire().unwrap();
        let (issuer, recipient) = UnixStream::pair().unwrap();
        drop(recipient);
        assert!(owner.lend_to_manager_child(&issuer).is_err());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn manager_handoff_rejects_exclusion_from_another_runtime() {
        use std::os::unix::net::UnixStream;

        let _runtime = IsolatedRuntime::new();
        let owner = LifecycleLock::acquire().unwrap();
        let foreign = tempfile::tempdir().unwrap();
        let mut foreign_lock = LifecycleLock::try_acquire_in(foreign.path())
            .unwrap()
            .expect("foreign runtime lock");
        // Match the installed lock set's size so only the inode binding fails.
        let impostor = open_lock_file_in(foreign.path()).unwrap();
        while foreign_lock.files.len() < owner.files.len() {
            foreign_lock.files.push(impostor.try_clone().unwrap());
        }
        let (issuer, recipient) = UnixStream::pair().unwrap();
        foreign_lock.lend_to_manager_child(&issuer).unwrap();
        let error =
            LifecycleLock::receive_from_installer(&recipient, uuid::Uuid::new_v4()).unwrap_err();
        assert!(error.to_string().contains("different runtime"));
        assert!(LifecycleLock::try_acquire().unwrap().is_none());
        drop(owner);
    }

    #[test]
    fn the_lock_lives_in_the_runtime_directory() {
        let runtime = IsolatedRuntime::new();

        let lock = LifecycleLock::acquire().unwrap();
        let path = runtime.dir.path().join(LOCK_FILE_NAME);

        assert!(
            path.is_file(),
            "lock file must be in the shared runtime dir"
        );
        drop(lock);
    }
}
