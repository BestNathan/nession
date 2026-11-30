//! macOS process and listener evidence through libproc, `sysctl` and a
//! bounded `lsof` fallback.
//!
//! libproc supplies the process identity (UID, absolute start time, executable
//! path) without reading another process's environment. It does not expose a
//! process's Unix socket paths, so the listener association is read from
//! `lsof`, which is a bounded, argv-safe invocation over this process's own
//! descriptors. When `lsof` is unavailable the candidate is `Unsupported`, not
//! `Live`: an answered tmux query whose listener association cannot be checked
//! is a claim, and discovery must fail closed.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{ProcessFacts, VerifiedFacts, VerifyError};
use crate::discover::ListenerEvidence;

pub(crate) const NAME: &str = "macos";

/// Bound on the executable path buffer (`PROC_PIDPATHINFO_MAXSIZE`).
const PATH_MAX: usize = 4096;
/// Bound on the `lsof` fallback.
const LSOF_TIMEOUT: Duration = Duration::from_secs(2);
/// Bound on the bytes read from `lsof`.
const LSOF_MAX_BYTES: usize = 256 * 1024;

pub(crate) fn inspect_process(pid: u32) -> Result<ProcessFacts, VerifyError> {
    let info = bsd_info(pid)?;
    if info.pbi_status == libc::SZOMB {
        return Err(VerifyError::Gone(format!(
            "server process {pid} is a zombie"
        )));
    }
    let current_uid = unsafe { libc::geteuid() };
    if info.pbi_uid != current_uid {
        return Err(VerifyError::Denied(format!(
            "server process {pid} is owned by uid {}, not the current user (uid {current_uid})",
            info.pbi_uid
        )));
    }
    let executable = executable_path(pid).ok_or_else(|| {
        VerifyError::Denied(format!(
            "server process {pid} executable path is unreadable"
        ))
    })?;
    let boot_token = boot_token()?;
    Ok(ProcessFacts {
        pid,
        uid: info.pbi_uid,
        start_token: format!(
            "darwin-start:{}.{:06}",
            info.pbi_start_tvsec, info.pbi_start_tvusec
        ),
        boot_token,
        pid_namespace: None,
        executable,
    })
}

pub(crate) fn verify_listener(pid: u32, socket: &Path) -> Result<VerifiedFacts, VerifyError> {
    let facts = inspect_process(pid)?;
    if !is_tmux_executable(&facts.executable) {
        return Err(VerifyError::NotTmux(format!(
            "process {pid} executable {} is not tmux",
            facts.executable.display()
        )));
    }
    if !lsof_holds_socket(pid, socket)? {
        return Err(VerifyError::NoListenerAssociation(format!(
            "process {pid} does not hold the listener at {}",
            socket.display()
        )));
    }
    Ok(VerifiedFacts {
        listener_evidence: ListenerEvidence::Lsof,
        ..VerifiedFacts::from(facts)
    })
}

fn bsd_info(pid: u32) -> Result<libc::proc_bsdinfo, VerifyError> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>())
        .unwrap_or(libc::c_int::MAX);
    // SAFETY: the flavor matches the struct and the size is that struct's;
    // libproc writes at most `size` bytes.
    let read = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    if read == size {
        return Ok(info);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ESRCH) => Err(VerifyError::Gone(format!("process {pid} does not exist"))),
        Some(libc::EPERM) => Err(VerifyError::Denied(format!(
            "process {pid} is not observable: {error}"
        ))),
        _ => Err(VerifyError::Unavailable(format!(
            "process {pid} identity is unreadable: {error}"
        ))),
    }
}

fn executable_path(pid: u32) -> Option<PathBuf> {
    let mut buffer = [0u8; PATH_MAX];
    let buffer_size = u32::try_from(PATH_MAX).unwrap_or(u32::MAX);
    // SAFETY: the buffer is PATH_MAX bytes, the documented maximum; libproc
    // writes at most that many and returns the byte count.
    let written =
        unsafe { libc::proc_pidpath(pid as libc::c_int, buffer.as_mut_ptr().cast(), buffer_size) };
    if written <= 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(PATH_MAX);
    let path = buffer.get(..end)?;
    Some(PathBuf::from(String::from_utf8_lossy(path).into_owned()))
}

/// The kernel's boot time as a stable token.
fn boot_token() -> Result<String, VerifyError> {
    let mut mib = [libc::CTL_KERN, libc::KERN_BOOTTIME];
    let mut boot_time: libc::timeval = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of::<libc::timeval>();
    // SAFETY: the MIB is valid for its length and the output buffer is a
    // `timeval` whose size is passed.
    let result = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            (&mut boot_time as *mut libc::timeval).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 || size != std::mem::size_of::<libc::timeval>() {
        return Err(VerifyError::Unsupported(
            "this macOS host did not report its boot time".to_string(),
        ));
    }
    Ok(format!(
        "darwin-boottime:{}.{:06}",
        boot_time.tv_sec, boot_time.tv_usec
    ))
}

/// Whether `lsof` reports `socket` among `pid`'s Unix sockets.
///
/// Outcomes are three-valued: `Ok(true)`/`Ok(false)` are established by lsof,
/// an error means the association was not established. Exit status 1 with no
/// output is lsof's "no matching open files" and means `false`; any other
/// failure is an unavailable observation, never "not a listener".
fn lsof_holds_socket(pid: u32, socket: &Path) -> Result<bool, VerifyError> {
    let expected = socket.to_string_lossy().into_owned();
    let mut child = Command::new("lsof")
        .args(["-nP", "-a", "-p", &pid.to_string(), "-U", "-F", "n"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => VerifyError::Unsupported(
                "lsof is not available, so listener association cannot be proven".to_string(),
            ),
            _ => VerifyError::Unavailable(format!("lsof could not be launched: {error}")),
        })?;

    let deadline = Instant::now() + LSOF_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(VerifyError::Unavailable(format!(
                    "lsof did not answer within {LSOF_TIMEOUT:?}"
                )));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(VerifyError::Unavailable(format!(
                    "lsof observation failed: {error}"
                )));
            }
        }
    }

    let output = child
        .wait_with_output()
        .map_err(|error| VerifyError::Unavailable(format!("lsof output is unreadable: {error}")))?;
    let mut stdout = String::new();
    output
        .stdout
        .take(u64::try_from(LSOF_MAX_BYTES).unwrap_or(u64::MAX))
        .read_to_string(&mut stdout)
        .map_err(|error| VerifyError::Unavailable(format!("lsof output is unreadable: {error}")))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    // `-F n` prints one `n<path>` line per open Unix socket. lsof reports the
    // path as it was bound, which may be an alias of the canonical candidate
    // (macOS `/tmp` vs `/private/tmp`, `/var` vs `/private/var`), so each
    // reported path is canonicalized before comparison.
    let found = stdout.lines().any(|line| {
        let Some(reported) = line.strip_prefix('n') else {
            return false;
        };
        if reported == expected {
            return true;
        }
        crate::discover::canonical_socket_path(Path::new(reported))
            .is_ok_and(|path| path.as_os_str() == socket.as_os_str())
    });
    if found {
        return Ok(true);
    }
    if output.status.success() || output.status.code() == Some(1) {
        return Ok(false);
    }
    Err(VerifyError::Unavailable(format!(
        "lsof exited {}: {}",
        output.status,
        stderr.trim()
    )))
}

fn is_tmux_executable(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "tmux" || name.starts_with("tmux-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tmux_executables_are_accepted() {
        assert!(is_tmux_executable(Path::new("/opt/homebrew/bin/tmux")));
        assert!(is_tmux_executable(Path::new("/opt/homebrew/bin/tmux-3.6b")));
        assert!(!is_tmux_executable(Path::new("/bin/zsh")));
        assert!(!is_tmux_executable(Path::new("/usr/bin/tmuxinator")));
    }

    #[test]
    fn this_process_has_a_boot_token_and_identity() {
        // A real native observation of this test process: UID, start time and
        // boot time must be readable through the same libproc surface the
        // probe uses.
        let pid = std::process::id();
        let facts = inspect_process(pid).expect("this process must be observable");
        assert_eq!(facts.pid, pid);
        assert!(facts.start_token.starts_with("darwin-start:"));
        assert!(facts.boot_token.starts_with("darwin-boottime:"));
    }

    #[test]
    fn this_process_is_not_tmux() {
        let pid = std::process::id();
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("tmux.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
        let result = verify_listener(pid, &socket);
        assert!(matches!(result, Err(VerifyError::NotTmux(_))));
    }
}
