//! Linux process and listener evidence from `/proc`.
//!
//! The readers are deliberately narrow: one process's status/stat/exe, its
//! descriptor table bounded by [`MAX_FD_ENTRIES`], `/proc/net/unix` for the
//! socket path→inode mapping, the kernel boot id and the process's PID
//! namespace. No environment is read and no other process's files are
//! enumerated.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{ProcessFacts, VerifiedFacts, VerifyError};
use crate::discover::ListenerEvidence;

pub(crate) const NAME: &str = "linux";

/// Bound on one process's descriptor table scan.
const MAX_FD_ENTRIES: usize = 4096;

pub(crate) fn inspect_process(pid: u32) -> Result<ProcessFacts, VerifyError> {
    let uid = process_uid(pid)?;
    let current_uid = unsafe { libc::geteuid() };
    if uid != current_uid {
        return Err(VerifyError::Denied(format!(
            "server process {pid} is owned by uid {uid}, not the current user (uid {current_uid})"
        )));
    }
    let stat = read_proc_string(&format!("/proc/{pid}/stat"))?;
    let (state, start_ticks) = parse_stat(&stat)
        .ok_or_else(|| VerifyError::Unavailable(format!("process {pid} stat has no start time")))?;
    if state == 'Z' {
        return Err(VerifyError::Gone(format!(
            "server process {pid} is a zombie"
        )));
    }
    let executable = read_proc_link(&format!("/proc/{pid}/exe"))?;
    let _ = executable.metadata().map_err(|error| {
        VerifyError::Unavailable(format!("server executable is unreadable: {error}"))
    })?;
    let boot_token = read_boot_token()?;
    let pid_namespace = read_proc_link(&format!("/proc/{pid}/ns/pid"))
        .ok()
        .map(|path| path.to_string_lossy().into_owned());
    Ok(ProcessFacts {
        pid,
        uid,
        start_token: format!("linux-start-ticks:{start_ticks}"),
        boot_token,
        pid_namespace,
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

    // `/proc/net/unix`'s inode is the kernel socket inode (sockfs), not the
    // filesystem inode of the socket file; `stat(2).st_ino` is a different
    // number on Linux. The path row supplies the socket inode, and the
    // process's descriptor table must then hold that exact inode.
    //
    // The path can map to more than one kernel inode: a bound socket keeps its
    // `sun_path` after an unlink and a re-bind, and both rows then carry the
    // same spelling. The listener association is proven by the *answering*
    // process holding one of them, so require exactly one held inode rather
    // than treating a stale unheld row as ambiguity. A process holding two is
    // genuinely ambiguous and stays refused.
    let inodes = socket_inodes_for_path(socket)?;
    if inodes.is_empty() {
        return Err(VerifyError::NoListenerAssociation(format!(
            "{} is not a registered unix socket path in /proc/net/unix",
            socket.display()
        )));
    }
    let mut held: Option<u64> = None;
    for inode in inodes {
        if process_holds_socket_inode(pid, inode)? {
            if held.is_some() {
                return Err(VerifyError::NoListenerAssociation(format!(
                    "process {pid} holds more than one socket inode bound to {}",
                    socket.display()
                )));
            }
            held = Some(inode);
        }
    }
    if held.is_none() {
        return Err(VerifyError::NoListenerAssociation(format!(
            "process {pid} holds no socket inode bound to {}",
            socket.display()
        )));
    }

    Ok(VerifiedFacts {
        listener_evidence: ListenerEvidence::ProcFdInode,
        ..VerifiedFacts::from(facts)
    })
}

fn process_uid(pid: u32) -> Result<u32, VerifyError> {
    let status = read_proc_string(&format!("/proc/{pid}/status"))?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let real = rest
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .ok_or_else(|| {
                    VerifyError::Unavailable(format!("process {pid} Uid line is unparsable"))
                })?;
            return Ok(real);
        }
    }
    Err(VerifyError::Unavailable(format!(
        "process {pid} status has no Uid line"
    )))
}

/// Parse `(state, starttime)` from `/proc/<pid>/stat`.
///
/// Field 2 (`comm`) is parenthesised and may itself contain spaces or
/// parentheses, so parsing starts after the last `)`.
fn parse_stat(stat: &str) -> Option<(char, u64)> {
    let close = stat.rfind(')')?;
    let mut fields = stat.get(close + 1..)?.split_whitespace();
    let state = fields.next()?.chars().next()?;
    // Fields after `comm` begin at overall field 3; starttime is field 22.
    let start_ticks = fields.nth(22 - 3 - 1)?.parse::<u64>().ok()?;
    Some((state, start_ticks))
}

fn read_boot_token() -> Result<String, VerifyError> {
    if let Ok(boot_id) = fs::read_to_string("/proc/sys/kernel/random/boot_id") {
        let boot_id = boot_id.trim();
        if !boot_id.is_empty() {
            return Ok(format!("linux-boot-id:{boot_id}"));
        }
    }
    if let Ok(stat) = fs::read_to_string("/proc/stat") {
        for line in stat.lines() {
            if let Some(rest) = line.strip_prefix("btime ") {
                if let Ok(seconds) = rest.trim().parse::<u64>() {
                    return Ok(format!("linux-btime:{seconds}"));
                }
            }
        }
    }
    Err(VerifyError::Unsupported(
        "this Linux host exposes neither a boot id nor a boot time".to_string(),
    ))
}

/// The kernel socket inode `/proc/net/unix` associates with `socket`.
///
/// More than one listening row for the same path is ambiguous evidence and is
/// refused rather than resolved by taking one of them.
/// Inodes of *listening* sockets bound to `socket` in a `/proc/net/unix`
/// table.
///
/// A connected (accepted) socket carries the bound path in its own row once a
/// client connects (state `03`), and the answering server process holds that
/// socket too. Treating every path row as a listening candidate would make
/// every server with an attached client look like it holds two bound inodes
/// and refuse verification. Only the listening state (`01`) is association
/// evidence. Stale bound sockets after an unlink/re-bind also stay in state
/// `01`, so the held-inode cardinality rule still refuses genuine ambiguity
/// (#4810).
fn listening_socket_inodes(table: &str, socket: &Path) -> Vec<u64> {
    let mut matched = Vec::new();
    for line in table.lines().skip(1) {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        // Num RefCount Protocol Flags Type St Inode Path...
        let Some(state) = fields.get(5) else {
            continue;
        };
        if *state != "01" {
            continue;
        }
        let Some(entry_inode) = fields.get(6).and_then(|value| value.parse::<u64>().ok()) else {
            continue;
        };
        let path = fields.get(7..).unwrap_or_default().join(" ");
        if path.is_empty() {
            continue;
        }
        let Ok(entry_path) = crate::discover::canonical_socket_path(Path::new(&path)) else {
            continue;
        };
        if entry_path != socket {
            continue;
        }
        if !matched.contains(&entry_inode) {
            matched.push(entry_inode);
        }
    }
    matched
}

fn socket_inodes_for_path(socket: &Path) -> Result<Vec<u64>, VerifyError> {
    let table = read_proc_string("/proc/net/unix")?;
    Ok(listening_socket_inodes(&table, socket))
}

fn process_holds_socket_inode(pid: u32, inode: u64) -> Result<bool, VerifyError> {
    let dir = format!("/proc/{pid}/fd");
    let entries = fs::read_dir(&dir).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => {
            VerifyError::Denied(format!("process {pid} descriptors are denied: {error}"))
        }
        _ => VerifyError::Unavailable(format!("process {pid} descriptors are unreadable: {error}")),
    })?;
    let expected = format!("socket:[{inode}]");
    for entry in entries.take(MAX_FD_ENTRIES) {
        let Ok(entry) = entry else { continue };
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        if target.to_string_lossy() == expected {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_proc_string(path: &str) -> Result<String, VerifyError> {
    fs::read_to_string(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => VerifyError::Gone(format!("{path} does not exist")),
        io::ErrorKind::PermissionDenied => {
            VerifyError::Denied(format!("{path} is denied: {error}"))
        }
        _ => VerifyError::Unavailable(format!("{path} is unreadable: {error}")),
    })
}

fn read_proc_link(path: &str) -> Result<PathBuf, VerifyError> {
    fs::read_link(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => VerifyError::Gone(format!("{path} does not exist")),
        io::ErrorKind::PermissionDenied => {
            VerifyError::Denied(format!("{path} is denied: {error}"))
        }
        _ => VerifyError::Unavailable(format!("{path} is unreadable: {error}")),
    })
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
    fn stat_parsing_survives_parentheses_in_the_comm() {
        let stat = "42 (tmux: weird) S 1 42 42 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 12345 0 0";
        let (state, ticks) = parse_stat(stat).expect("parse");
        assert_eq!(state, 'S');
        assert_eq!(ticks, 12345);
    }

    #[test]
    fn a_zombie_is_gone() {
        let stat = "42 (tmux) Z 1 42 42 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0";
        let (state, _) = parse_stat(stat).expect("parse");
        assert_eq!(state, 'Z');
    }

    #[test]
    fn only_tmux_executables_are_accepted() {
        assert!(is_tmux_executable(Path::new("/usr/bin/tmux")));
        assert!(is_tmux_executable(Path::new("/opt/tmux-3.6b")));
        assert!(!is_tmux_executable(Path::new("/usr/bin/bash")));
        assert!(!is_tmux_executable(Path::new("/usr/bin/not-tmux")));
    }

    #[test]
    fn connected_socket_rows_are_not_listener_candidates() {
        // Real Linux rows: a listening stream socket is state 01, while the
        // accepted connection from an attached client is state 03 and carries
        // the same bound path. The server holds both inodes, so counting the
        // connected row would make every attached server look ambiguous.
        // Two state-01 rows (an unlinked re-bind, #4810) both stay candidates;
        // the held-inode cardinality rule still refuses genuine ambiguity.
        // The row parser canonicalizes the path it reads, so the fixture must
        // be a real socket file that canonicalization accepts.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("probe.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&path).expect("bind");
        let socket = crate::discover::canonical_socket_path(&path).expect("canonical socket");
        let socket_text = socket.display();
        let table = format!(
            "Num       RefCount Protocol Flags    Type St Inode Path\n\
             0000000000000000: 00000002 00000000 00010000 0001 01 393729 {socket_text}\n\
             0000000000000000: 00000003 00000000 00000000 0001 03 393731 {socket_text}\n\
             0000000000000000: 00000002 00000000 00010000 0001 01 393740 {socket_text}\n"
        );
        assert_eq!(
            listening_socket_inodes(&table, &socket),
            vec![393729, 393740],
            "the connected row must not be treated as a bound listener"
        );
    }
}
