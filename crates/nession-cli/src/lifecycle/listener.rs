//! Listener conflict checks for a validated replacement configuration.

use super::discovery::Running;
use anyhow::{Context, Result};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
#[cfg(target_os = "linux")]
use std::net::{Ipv4Addr, Ipv6Addr};

#[derive(Debug, thiserror::Error)]
#[error("foreign or unproven listener occupies {0}; inspect the listener before retrying")]
struct Occupied(SocketAddr);

fn available(address: SocketAddr) -> std::io::Result<bool> {
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(address),
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    socket.set_reuse_address(true)?;
    match socket.bind(&address.into()).and_then(|()| socket.listen(1)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => Ok(false),
        Err(error) => Err(error),
    }
}

/// A conflict is only acceptable before stopping if the proven instance
/// actually holds the conflicting listener. Call again with no owner once it
/// has exited to require that the socket has been released.
pub async fn check(address: &str, owner: Option<&Running>) -> Result<()> {
    let addresses = address
        .to_socket_addrs()
        .context("invalid daemon listen address")?;
    let mut conflict = None;
    for address in addresses {
        match available(address) {
            Ok(true) => return Ok(()),
            Ok(false) => {
                if let Some(owner) = owner {
                    if owns_listener(owner, address).await? {
                        return Ok(());
                    }
                }
                conflict = Some(Occupied(address).into());
            }
            Err(error) => {
                conflict = Some(
                    anyhow::Error::new(error)
                        .context(format!("cannot test daemon listener {address}")),
                )
            }
        }
    }
    Err(conflict
        .unwrap_or_else(|| anyhow::anyhow!("daemon listen address resolved to no endpoints")))
}

/// Verify a serving endpoint belongs to the exact lifecycle observation.
pub(crate) async fn require_owned(address: &str, owner: &Running) -> Result<()> {
    let address: SocketAddr = address
        .parse()
        .context("invalid verified listener address")?;
    anyhow::ensure!(
        owns_listener(owner, address).await?,
        "expected instance does not own listener {address}"
    );
    Ok(())
}

/// Wait briefly for the OS to release a stopped instance's listener.
pub async fn wait_released(address: &str) -> Result<()> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        match check(address, None).await {
            Err(error) if error.is::<Occupied>() && tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            result => return result,
        }
    }
}

fn overlaps(bound: IpAddr, requested: IpAddr) -> bool {
    match (bound, requested) {
        (IpAddr::V4(a), IpAddr::V4(b)) => a == b || a.is_unspecified() || b.is_unspecified(),
        (IpAddr::V6(a), IpAddr::V6(b)) => a == b || a.is_unspecified() || b.is_unspecified(),
        (IpAddr::V6(a), IpAddr::V4(b)) | (IpAddr::V4(b), IpAddr::V6(a)) => {
            a.is_unspecified()
                || a.to_ipv4_mapped()
                    .is_some_and(|a| a == b || b.is_unspecified())
        }
    }
}

#[cfg(target_os = "linux")]
async fn owns_listener(owner: &Running, address: SocketAddr) -> Result<bool> {
    use std::collections::HashSet;
    use std::fs;
    let pid = owner.identity.pid;
    let mut sockets = HashSet::new();
    for entry in fs::read_dir(format!("/proc/{pid}/fd"))? {
        if let Ok(target) = fs::read_link(entry?.path()) {
            if let Some(inode) = target
                .to_str()
                .and_then(|name| name.strip_prefix("socket:[")?.strip_suffix(']'))
            {
                sockets.insert(inode.to_owned());
            }
        }
    }

    let mut found = false;
    for table in ["tcp", "tcp6"] {
        let content = match fs::read_to_string(format!("/proc/{pid}/net/{table}")) {
            Ok(content) => content,
            Err(error) if table == "tcp6" && error.kind() == std::io::ErrorKind::NotFound => {
                continue
            }
            Err(error) => return Err(error.into()),
        };
        for record in content.lines().skip(1) {
            let fields: Vec<_> = record.split_whitespace().collect();
            if fields.get(3) != Some(&"0A") {
                continue;
            }
            let (ip, port) = fields
                .get(1)
                .and_then(|address| address.split_once(':'))
                .context("invalid native TCP address")?;
            if u16::from_str_radix(port, 16)? != address.port() {
                continue;
            }
            let ip = if table == "tcp" {
                IpAddr::V4(Ipv4Addr::from(u32::from_str_radix(ip, 16)?.to_ne_bytes()))
            } else {
                let mut bytes = [0; 16];
                for (i, bytes) in bytes.chunks_exact_mut(4).enumerate() {
                    let word = ip
                        .get(i * 8..i * 8 + 8)
                        .context("invalid native IPv6 address")?;
                    bytes.copy_from_slice(&u32::from_str_radix(word, 16)?.to_ne_bytes());
                }
                IpAddr::V6(Ipv6Addr::from(bytes))
            };
            if overlaps(ip, address.ip()) {
                if !fields.get(9).is_some_and(|inode| sockets.contains(*inode)) {
                    return Ok(false);
                }
                found = true;
            }
        }
    }
    Ok(found)
}

#[cfg(target_os = "macos")]
async fn owns_listener(owner: &Running, address: SocketAddr) -> Result<bool> {
    let selector = format!("-iTCP:{}", address.port());
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::process::Command::new("/usr/sbin/lsof")
            .args([
                "-nP",
                "-a",
                "-p",
                &owner.identity.pid.to_string(),
                &selector,
                "-sTCP:LISTEN",
                "-Fn",
            ])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("native listener inspection timed out")??;
    if !result.status.success() {
        return Ok(false);
    }
    let output = std::str::from_utf8(&result.stdout)?;
    Ok(output
        .lines()
        .filter_map(|line| line.strip_prefix('n'))
        .any(|endpoint| {
            if endpoint.starts_with("*:") {
                return true;
            }
            endpoint
                .parse::<SocketAddr>()
                .is_ok_and(|bound| overlaps(bound.ip(), address.ip()))
        }))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
async fn owns_listener(_: &Running, _: SocketAddr) -> Result<bool> {
    Ok(false)
}
