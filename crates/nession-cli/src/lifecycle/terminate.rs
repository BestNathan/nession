//! Exact-instance graceful termination for direct Agent and Server processes.
use crate::lifecycle::pid_file::{self, Component};
use anyhow::{bail, Context, Result};
use std::time::Duration;

/// Maximum time allowed for graceful shutdown.
pub const GRACE_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
fn label(component: Component) -> &'static str {
    match component {
        Component::Agent => "Agent",
        Component::Server => "Server",
    }
}

/// Gracefully stop a uniquely identified, directly managed instance, holding
/// the same lifecycle guard the caller will use for the next transition.
pub async fn stop_owned(
    lock: &super::lock::LifecycleLock,
    state: &pid_file::StateFiles,
    component: Component,
    replacement_listener: Option<&str>,
) -> Result<()> {
    use super::discovery::{observe, Observation};

    let Observation::Running(running) = observe(state, component)? else {
        if let Some(address) = replacement_listener {
            super::listener::check(address, None).await?;
        }
        pid_file::Inspection::of(state).clean_dead();
        println!("{} is not running", label(component));
        return Ok(());
    };
    let pid = running.identity.pid;
    if running.managed {
        bail!(
            "{} PID {pid} is supervisor-managed; stop it through the supervisor first",
            label(component)
        );
    }
    if let Some(address) = replacement_listener {
        super::listener::check(address, Some(&running)).await?;
    }
    stop_instance(lock, &running).await?;
    match observe(state, component)? {
        Observation::Stopped => {
            if let Some(address) = replacement_listener {
                super::listener::wait_released(address).await?;
            }
            pid_file::Inspection::of(state).clean_dead();
            println!("{} stopped successfully", label(component));
            Ok(())
        }
        Observation::Running(next) => bail!(
            "{} PID {} appeared while stopping PID {pid}; inspect supervision before retrying",
            label(component),
            next.identity.pid
        ),
    }
}

/// TERM and bounded wait for a previously observed direct process. Callers
/// must re-observe the installation and check the intended listener before
/// starting a replacement. Supervisor-managed processes require the manager.
pub async fn stop_instance(
    lock: &super::lock::LifecycleLock,
    running: &super::discovery::Running,
) -> Result<()> {
    anyhow::ensure!(
        !running.managed,
        "direct signal refused for a supervisor-managed daemon"
    );
    let pid = running.identity.pid;
    let instance = running
        .identity
        .instance
        .as_ref()
        .context("native process instance is missing")?;
    let handle = ProcessSignal::open(pid)?;
    let observed = super::discovery::observe_installation(lock, running.identity.kind)?;
    anyhow::ensure!(
        matches!(observed, super::discovery::Observation::Running(current)
        if !current.managed && current.identity.pid == pid && current.identity.instance.as_ref() == Some(instance)),
        "daemon scope or supervision changed before signalling PID {pid}"
    );
    let current = super::native::current_instance(pid)?;
    if current.as_ref() != Some(instance)
        || !super::native::executable(pid).is_ok_and(|path| {
            path == running.executable
                || path
                    .as_os_str()
                    .to_str()
                    .and_then(|path| path.strip_suffix(" (deleted)"))
                    .is_some_and(|path| std::path::Path::new(path) == running.executable)
        })
    {
        bail!("PID {pid} changed since observation; refusing to signal it");
    }
    println!("Stopping {} (PID {pid})...", running.identity.kind.as_str());
    handle.term()?;
    let deadline = std::time::Instant::now() + GRACE_TIMEOUT;
    loop {
        if super::native::current_instance(pid)?.as_ref() != Some(instance) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            bail!("PID {pid} did not stop within the graceful deadline; inspect the process before retrying");
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

struct ProcessSignal {
    pid: u32,
    #[cfg(target_os = "linux")]
    pidfd: Option<std::os::fd::OwnedFd>,
}

impl ProcessSignal {
    fn open(pid: u32) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::FromRawFd;
            // SAFETY: pidfd_open takes a checked PID and reserved zero flags.
            let native_pid = libc::pid_t::try_from(pid)?;
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, native_pid, 0u32) };
            let pidfd = if fd >= 0 {
                // SAFETY: the syscall returned an owned file descriptor.
                Some(unsafe { std::os::fd::OwnedFd::from_raw_fd(i32::try_from(fd)?) })
            } else {
                let error = std::io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(libc::ENOSYS) => None,
                    _ => return Err(error).context("cannot pin daemon process for signaling"),
                }
            };
            Ok(Self { pid, pidfd })
        }
        #[cfg(not(target_os = "linux"))]
        Ok(Self { pid })
    }

    fn term(&self) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(pidfd) = &self.pidfd {
            use std::os::fd::AsRawFd;
            // SAFETY: the descriptor pins one process; siginfo is optional.
            let rc = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    pidfd.as_raw_fd(),
                    libc::SIGTERM,
                    std::ptr::null::<libc::siginfo_t>(),
                    0u32,
                )
            };
            if rc < 0 {
                return Err(std::io::Error::last_os_error())
                    .context("cannot signal pinned process");
            }
            return Ok(());
        }
        signal(self.pid, nix::sys::signal::Signal::SIGTERM).context("cannot signal daemon")
    }
}

#[cfg(unix)]
fn signal(pid: u32, signal: nix::sys::signal::Signal) -> Result<()> {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), signal).map_err(Into::into)
}

#[cfg(not(unix))]
fn signal(_pid: u32, _signal: nix::sys::signal::Signal) -> Result<()> {
    bail!("process signalling is only supported on Unix hosts")
}
