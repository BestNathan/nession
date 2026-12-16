//! Kernel identity for an installer activation connection. The caller still
//! has to match the PID to the journal or the supervisor's exact instance.

use anyhow::{ensure, Result};
use nix::sys::socket::{getsockopt, sockopt};
use std::os::unix::net::UnixStream;

pub(super) fn peer_pid(channel: &UnixStream) -> Result<u32> {
    #[cfg(target_os = "linux")]
    let (uid, pid) = {
        let peer = getsockopt(channel, sockopt::PeerCredentials)?;
        (peer.uid(), peer.pid())
    };
    #[cfg(target_os = "macos")]
    let (uid, pid) = (
        getsockopt(channel, sockopt::LocalPeerCred)?.uid(),
        getsockopt(channel, sockopt::LocalPeerPid)?,
    );
    // SAFETY: geteuid does not take arguments.
    ensure!(
        uid == unsafe { libc::geteuid() },
        "managed activation peer belongs to another user"
    );
    ensure!(pid > 0, "missing managed activation peer PID");
    Ok(u32::try_from(pid)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_peer_identity_comes_from_the_socket() {
        let (installer, child) = UnixStream::pair().unwrap();
        assert_eq!(peer_pid(&installer).unwrap(), std::process::id());
        assert_eq!(peer_pid(&child).unwrap(), std::process::id());
    }
}
