//! Native process identity and bounded inspection for lifecycle commands.

use anyhow::{ensure, Context, Result};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instance {
    pub boot: String,
    pub start: u64,
}

pub struct Process {
    pub pid: u32,
    pub uid: u32,
    pub started_at: u64,
    pub instance: Instance,
    pub name: String,
    pub parent: u32,
}

pub struct Launch {
    pub executable: PathBuf,
    pub argv: Vec<String>,
    pub home: Option<PathBuf>,
    pub user_home: Option<PathBuf>,
    pub runtime: Option<PathBuf>,
    pub managed: bool,
    pub background: bool,
    pub runtime_base: Option<PathBuf>,
}

fn launch(executable: PathBuf, argv: Vec<String>, environment: &[u8]) -> Launch {
    let mut result = Launch {
        executable,
        argv,
        home: None,
        user_home: None,
        runtime: None,
        managed: false,
        background: false,
        runtime_base: None,
    };
    for field in environment.split(|byte| *byte == 0) {
        let Some((key, value)) = std::str::from_utf8(field)
            .ok()
            .and_then(|s| s.split_once('='))
        else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        match key {
            "NESSION_HOME" => result.home = Some(value.into()),
            "HOME" => result.user_home = Some(value.into()),
            "NESSION_RUNTIME_DIR" => result.runtime = Some(value.into()),
            crate::service::MANAGED_AGENT_ENV => result.managed = true,
            nession_common::readiness::NESSION_READY_FILE_ENV => result.background = true,
            "XDG_RUNTIME_DIR" if cfg!(target_os = "linux") => {
                result.runtime_base = Some(value.into())
            }
            "_CS_DARWIN_USER_TEMP_DIR" if cfg!(target_os = "macos") => {
                result.runtime_base = Some(value.into())
            }
            _ => {}
        }
    }
    result
}

pub fn uid() -> u32 {
    // SAFETY: geteuid reads the effective user.
    unsafe { libc::geteuid() }
}

const MAX_PROCESSES: usize = 262_144;
const MAX_ARGUMENT_BYTES: usize = 2 * 1024 * 1024;

#[cfg(target_os = "macos")]
fn vanished(pid: u32) -> bool {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    matches!(kill(Pid::from_raw(pid as i32), None), Err(Errno::ESRCH))
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{
        ensure, Context, Instance, Launch, PathBuf, Process, Result, MAX_ARGUMENT_BYTES,
        MAX_PROCESSES,
    };
    use std::fs;
    use std::io::Read;

    pub fn pids() -> Result<Vec<u32>> {
        let mut result = Vec::new();
        for entry in fs::read_dir("/proc")? {
            if let Some(pid) = entry?
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            {
                result.push(pid);
                ensure!(
                    result.len() < MAX_PROCESSES,
                    "process inspection exceeded its process limit"
                );
            }
        }
        Ok(result)
    }

    pub fn boot() -> Result<String> {
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        Ok(uuid::Uuid::parse_str(boot.trim())?.to_string())
    }

    pub fn process(pid: u32, boot: &str) -> Result<Option<Process>> {
        let Some(stat) = super::read_procfs_entry(fs::read_to_string(format!("/proc/{pid}/stat")))?
        else {
            return Ok(None);
        };
        let (_, fields) = stat.rsplit_once(") ").context("invalid process stat")?;
        if matches!(fields.as_bytes().first(), Some(b'Z' | b'X')) {
            return Ok(None);
        }
        let parent = fields
            .split_whitespace()
            .nth(1)
            .context("missing process parent")?
            .parse()?;
        let start = fields
            .split_whitespace()
            .nth(19)
            .context("missing process start")?
            .parse()?;
        let Some(status) =
            super::read_procfs_entry(fs::read_to_string(format!("/proc/{pid}/status")))?
        else {
            return Ok(None);
        };
        let uid = status
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .and_then(|line| line.split_whitespace().nth(1))
            .context("missing effective uid")?
            .parse()?;
        let name = stat
            .split_once('(')
            .and_then(|(_, fields)| fields.rsplit_once(") "))
            .map(|(name, _)| name)
            .unwrap_or_default()
            .to_string();
        Ok(Some(Process {
            pid,
            uid,
            started_at: 0,
            instance: Instance {
                boot: boot.into(),
                start,
            },
            name,
            parent,
        }))
    }

    pub fn executable(pid: u32) -> Result<PathBuf> {
        Ok(fs::read_link(format!("/proc/{pid}/exe"))?)
    }

    fn bounded_read(path: String) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(MAX_ARGUMENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= MAX_ARGUMENT_BYTES,
            "process arguments exceeded the inspection limit"
        );
        Ok(bytes)
    }

    pub fn argv(pid: u32) -> Result<Vec<String>> {
        let arguments = bounded_read(format!("/proc/{pid}/cmdline"))?;
        Ok(arguments
            .strip_suffix(&[0])
            .unwrap_or(&arguments)
            .split(|byte| *byte == 0)
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect())
    }

    pub fn inspect(process: &Process, executable: PathBuf) -> Result<Launch> {
        let pid = process.pid;
        let argv = argv(pid)?;
        let environment = bounded_read(format!("/proc/{pid}/environ"))?;
        let mut result = super::launch(executable, argv, &environment);
        let cgroup = fs::read_to_string(format!("/proc/{pid}/cgroup"))?;
        // Jobs such as Actions run an entire developer session inside a
        // runner service cgroup. Membership there identifies the host of the
        // session, not the supervisor of each daemon started by the session.
        result.managed |= super::nession_service_cgroup(&cgroup)
            || (!result.background
                && self::executable(process.parent)
                    .ok()
                    .is_some_and(|parent| parent.ends_with("systemd")));
        Ok(result)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{
        ensure, uid, vanished, Context, Instance, Launch, PathBuf, Process, Result,
        MAX_ARGUMENT_BYTES, MAX_PROCESSES,
    };
    use std::ffi::CStr;
    use std::mem::{size_of, MaybeUninit};

    pub fn pids() -> Result<Vec<u32>> {
        // Darwin's PROC_UID_ONLY selects by effective UID (sys/proc_info.h).
        const PROC_UID_ONLY: u32 = 4;
        let mut pids = vec![0u32; MAX_PROCESSES];
        let capacity = pids.len() * size_of::<u32>();
        let capacity_int = i32::try_from(capacity)?;
        // SAFETY: libproc writes at most the supplied buffer size.
        let bytes = unsafe {
            libc::proc_listpids(PROC_UID_ONLY, uid(), pids.as_mut_ptr().cast(), capacity_int)
        };
        let bytes = usize::try_from(bytes).context("native process enumeration failed")?;
        ensure!(
            bytes > 0 && bytes < capacity && bytes.is_multiple_of(size_of::<u32>()),
            "native process enumeration failed or exceeded its limit"
        );
        pids.truncate(bytes / size_of::<u32>());
        pids.retain(|pid| *pid > 0);
        Ok(pids)
    }

    pub fn boot() -> Result<String> {
        let mut buffer = [0u8; 64];
        let mut size = buffer.len();
        // SAFETY: the name is NUL-terminated and the output buffer has the supplied size.
        let rc = unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        ensure!(
            rc == 0 && size <= buffer.len(),
            "cannot read native boot session identity"
        );
        let text =
            CStr::from_bytes_until_nul(buffer.get(..size).context("invalid boot identity size")?)?
                .to_str()?;
        Ok(uuid::Uuid::parse_str(text)?.to_string())
    }

    pub fn process(pid: u32, boot: &str) -> Result<Option<Process>> {
        let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let info_size = i32::try_from(size_of::<libc::proc_bsdinfo>())?;
        let native_pid = i32::try_from(pid)?;
        // SAFETY: libproc writes at most one proc_bsdinfo into the output buffer.
        let size = unsafe {
            libc::proc_pidinfo(
                native_pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                info_size,
            )
        };
        if size != info_size {
            let error = std::io::Error::last_os_error();
            // libproc reports ESRCH for zombies even while kill(pid, 0)
            // still reports a PID waiting to be reaped.
            if error.raw_os_error() == Some(libc::ESRCH) || vanished(pid) {
                return Ok(None);
            }
            return Err(error).context("cannot read native process identity");
        }
        // SAFETY: libproc returned a complete proc_bsdinfo.
        let info = unsafe { info.assume_init() };
        // Darwin's SZOMB is 5 (sys/proc.h).
        if info.pbi_status == 5 {
            return Ok(None);
        }
        let name = info.pbi_comm.map(i8::cast_unsigned);
        let name = CStr::from_bytes_until_nul(&name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let start = info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec;
        Ok(Some(Process {
            pid,
            uid: info.pbi_uid,
            started_at: info.pbi_start_tvsec,
            instance: Instance {
                boot: boot.into(),
                start,
            },
            name,
            parent: info.pbi_ppid,
        }))
    }

    pub fn executable(pid: u32) -> Result<PathBuf> {
        use std::os::unix::ffi::OsStrExt;
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: libproc writes at most the supplied buffer size.
        let count = unsafe {
            libc::proc_pidpath(
                i32::try_from(pid)?,
                path.as_mut_ptr().cast(),
                u32::try_from(path.len())?,
            )
        };
        if count > 0 {
            let path = CStr::from_bytes_until_nul(&path)?;
            return Ok(std::ffi::OsStr::from_bytes(path.to_bytes()).into());
        }
        // A removed or replaced vnode can make proc_pidpath unavailable.
        // KERN_PROCARGS2 starts with the kernel's saved exec path, before argv.
        let buffer = arguments(pid)?;
        let saved =
            CStr::from_bytes_until_nul(buffer.get(4..).context("missing saved exec path")?)?;
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(saved.to_bytes()));
        ensure!(path.is_absolute(), "native saved exec path is not absolute");
        Ok(path)
    }

    fn arguments(pid: u32) -> Result<Vec<u8>> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, i32::try_from(pid)?];
        let mut size = 0;
        // SAFETY: the null output buffer requests the kernel's bounded result size.
        let probe = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if probe != 0 {
            return Err(std::io::Error::last_os_error())
                .context("cannot size native launch context");
        }
        ensure!(
            (4..=MAX_ARGUMENT_BYTES).contains(&size),
            "native launch context exceeded the inspection limit"
        );
        let mut buffer = vec![0u8; size];
        // SAFETY: the MIB and kernel-sized buffer are valid.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error())
                .context("cannot read native launch context");
        }
        ensure!(
            (4..=buffer.len()).contains(&size),
            "invalid native launch context size"
        );
        buffer.truncate(size);
        Ok(buffer)
    }

    pub fn inspect(process: &Process, executable: PathBuf) -> Result<Launch> {
        let buffer = arguments(process.pid)?;
        let bytes = buffer.as_slice();
        let count = i32::from_ne_bytes(
            bytes
                .get(..4)
                .context("missing argument count")?
                .try_into()?,
        );
        ensure!((1..=32_768).contains(&count), "invalid argument count");
        let count = usize::try_from(count)?;
        let end = bytes
            .get(4..)
            .context("missing executable path")?
            .iter()
            .position(|byte| *byte == 0)
            .context("missing executable terminator")?
            + 4;
        let start = bytes
            .get(end..)
            .context("missing argument boundary")?
            .iter()
            .position(|byte| *byte != 0)
            .context("missing argv")?
            + end;
        let mut fields = bytes
            .get(start..)
            .context("missing argument data")?
            .splitn(count + 1, |byte| *byte == 0);
        let argv = fields
            .by_ref()
            .take(count)
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect();
        let environment = fields
            .next()
            .context("missing process environment boundary")?;
        Ok(super::launch(executable, argv, environment))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    use super::{Launch, PathBuf, Process, Result};
    pub fn pids() -> Result<Vec<u32>> {
        anyhow::bail!("native process discovery is unsupported")
    }
    pub fn boot() -> Result<String> {
        anyhow::bail!("native process identity is unsupported")
    }
    pub fn process(_: u32, _: &str) -> Result<Option<Process>> {
        anyhow::bail!("native process identity is unsupported")
    }
    pub fn executable(_: u32) -> Result<PathBuf> {
        anyhow::bail!("native process discovery is unsupported")
    }
    pub fn inspect(_: &Process, _: PathBuf) -> Result<Launch> {
        anyhow::bail!("native process discovery is unsupported")
    }
}

/// Linux procfs returns `ENOENT` when `/proc/<pid>` is already gone and `ESRCH`
/// when the task exits between `open()` and `read()` on `/proc/<pid>/stat` or
/// `/proc/<pid>/status`. Both mean the process vanished; permission (`EACCES`,
/// `EPERM`) and other I/O errors remain fail-closed.
#[cfg(any(test, target_os = "linux"))]
fn read_procfs_entry(result: std::io::Result<String>) -> Result<Option<String>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(any(test, target_os = "linux"))]
fn nession_service_cgroup(cgroups: &str) -> bool {
    cgroups.lines().any(|line| {
        line.split('/').any(|part| {
            matches!(
                part,
                "nession-agent.service" | "nession-server.service" | "nession.service"
            )
        })
    })
}

#[cfg(target_os = "linux")]
pub use platform::argv;

pub use platform::{boot, executable, inspect, pids, process};

pub fn current_instance(pid: u32) -> Result<Option<Instance>> {
    ensure!((1..=i32::MAX as u32).contains(&pid), "invalid process id");
    Ok(process(pid, &boot()?)?.map(|process| process.instance))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_runner_service_cgroup_is_not_daemon_supervision() {
        assert!(!super::nession_service_cgroup(
            "0::/system.slice/actions.runner.example.service"
        ));
        assert!(!super::nession_service_cgroup(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/run.scope"
        ));
        assert!(super::nession_service_cgroup(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/nession-agent.service"
        ));
    }

    #[test]
    fn procfs_read_treats_enoent_and_esrch_as_vanished() {
        assert_eq!(
            super::read_procfs_entry(Ok("123 (nession) S 1".to_owned())).unwrap(),
            Some("123 (nession) S 1".to_owned())
        );
        assert_eq!(
            super::read_procfs_entry(Err(std::io::Error::from_raw_os_error(libc::ENOENT))).unwrap(),
            None
        );
        assert_eq!(
            super::read_procfs_entry(Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "gone"
            )))
            .unwrap(),
            None
        );
        assert_eq!(
            super::read_procfs_entry(Err(std::io::Error::from_raw_os_error(libc::ESRCH))).unwrap(),
            None
        );
    }

    #[test]
    fn procfs_read_keeps_permission_and_io_errors_fail_closed() {
        for raw in [libc::EACCES, libc::EPERM, libc::EIO] {
            let err = super::read_procfs_entry(Err(std::io::Error::from_raw_os_error(raw)))
                .expect_err("permission and I/O errors must remain fail-closed");
            let io_err = err
                .downcast_ref::<std::io::Error>()
                .expect("preserve underlying io::Error");
            assert_eq!(io_err.raw_os_error(), Some(raw));
        }
        let err = super::read_procfs_entry(Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        )))
        .expect_err("PermissionDenied must remain fail-closed");
        let io_err = err
            .downcast_ref::<std::io::Error>()
            .expect("preserve underlying io::Error");
        assert_eq!(io_err.kind(), std::io::ErrorKind::PermissionDenied);
    }
}
