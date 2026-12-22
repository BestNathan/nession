//! Sanitized per-execution DNS and transient apt configuration (#4247).
//!
//! Image-root Sandboxes must never bind-mount the host's `/etc` directory
//! wholesale. When network egress is permitted (`allow`), this module extracts
//! only valid resolver directives from the host's `/etc/resolv.conf` and pairs
//! them with a minimal `/etc/hosts` inside the execution-owned directory so
//! Bubblewrap can read-only bind strictly those two files.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use crate::error::{Result, SandboxError};

const MAX_RESOLV_BYTES: usize = 4096;
const MAX_RESOLV_LINES: usize = 64;
const MAX_TOKEN_LEN: usize = 253;

/// Execution-owned read-only files bound into an image-root Sandbox when
/// network egress or transient writable RootFS package installation is active.
#[derive(Debug, Clone)]
pub struct ExecutionDns {
    pub resolv_conf: PathBuf,
    pub hosts: PathBuf,
}

/// Sanitize raw `/etc/resolv.conf` contents, retaining only syntactically valid
/// `nameserver`, `search`, `domain`, and `options` directives.
pub fn sanitize_resolv_conf(raw: &str) -> String {
    let mut out = String::new();
    let mut lines_kept = 0usize;
    for raw_line in raw.lines() {
        if lines_kept >= MAX_RESOLV_LINES || out.len() >= MAX_RESOLV_BYTES {
            break;
        }
        let line = raw_line.split(['#', ';']).next().unwrap_or("").trim();
        if line.is_empty() || line.chars().any(char::is_control) {
            continue;
        }
        let mut tokens = line.split_whitespace();
        let Some(directive) = tokens.next() else {
            continue;
        };
        let sanitized = match directive {
            "nameserver" => {
                let Some(addr) = tokens.next() else {
                    continue;
                };
                if tokens.next().is_some() {
                    continue;
                }
                let Ok(ip) = addr.parse::<IpAddr>() else {
                    continue;
                };
                format!("nameserver {ip}\n")
            }
            "domain" => {
                let Some(dom) = tokens.next() else {
                    continue;
                };
                if tokens.next().is_some() || !is_safe_dns_token(dom) {
                    continue;
                }
                format!("domain {dom}\n")
            }
            "search" => {
                let domains: Vec<&str> = tokens
                    .take(6)
                    .filter(|tok| is_safe_dns_token(tok))
                    .collect();
                if domains.is_empty() {
                    continue;
                }
                format!("search {}\n", domains.join(" "))
            }
            "options" => {
                let opts: Vec<&str> = tokens
                    .take(8)
                    .filter(|tok| is_safe_option_token(tok))
                    .collect();
                if opts.is_empty() {
                    continue;
                }
                format!("options {}\n", opts.join(" "))
            }
            _ => continue,
        };
        if out.len().saturating_add(sanitized.len()) > MAX_RESOLV_BYTES {
            break;
        }
        out.push_str(&sanitized);
        lines_kept += 1;
    }
    out
}

/// Minimal `/etc/hosts` for an isolated image-root Sandbox (no host entries).
pub fn minimal_hosts() -> &'static str {
    "127.0.0.1 localhost\n::1 localhost\n"
}

/// Bounded APT configuration for a single-UID user namespace with a transient
/// writable RootFS (#4247). Inside `--unshare-user --uid 0 --gid 0`, `_apt`
/// cannot be mapped via `setuid`/`setgroups`, so APT runs its download worker
/// as the namespace-local UID 0 (mapped to the unprivileged Agent host UID).
pub fn apt_sandbox_conf() -> &'static str {
    "APT::Sandbox::User \"root\";\n"
}

/// Materialize sanitized DNS files inside `execution_dir/dns/`.
pub fn prepare_execution_dns(execution_dir: &Path) -> Result<ExecutionDns> {
    let raw_resolv = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let sanitized = sanitize_resolv_conf(&raw_resolv);
    let dns_dir = execution_dir.join("dns");
    std::fs::create_dir_all(&dns_dir).map_err(|error| {
        SandboxError::Prepare(format!(
            "cannot create execution DNS directory {}: {error}",
            dns_dir.display()
        ))
    })?;
    let resolv_conf = dns_dir.join("resolv.conf");
    let hosts = dns_dir.join("hosts");
    std::fs::write(&resolv_conf, sanitized).map_err(|error| {
        SandboxError::Prepare(format!(
            "cannot write sanitized resolv.conf {}: {error}",
            resolv_conf.display()
        ))
    })?;
    std::fs::write(&hosts, minimal_hosts()).map_err(|error| {
        SandboxError::Prepare(format!(
            "cannot write minimal hosts {}: {error}",
            hosts.display()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&resolv_conf, std::fs::Permissions::from_mode(0o644));
        let _ = std::fs::set_permissions(&hosts, std::fs::Permissions::from_mode(0o644));
    }
    Ok(ExecutionDns { resolv_conf, hosts })
}

/// Materialize the read-only APT single-UID userns config inside
/// `execution_dir/apt-sandbox.conf`.
pub fn prepare_apt_sandbox_conf(execution_dir: &Path) -> Result<PathBuf> {
    let path = execution_dir.join("apt-sandbox.conf");
    std::fs::write(&path, apt_sandbox_conf()).map_err(|error| {
        SandboxError::Prepare(format!(
            "cannot write transient APT config {}: {error}",
            path.display()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644));
    }
    Ok(path)
}

fn is_safe_dns_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn is_safe_option_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 64
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b':' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_resolv_conf_keeps_valid_directives_and_drops_unsafe_lines() {
        let raw = "\
# host comment
nameserver 1.1.1.1
nameserver 2606:4700:4700::1111
nameserver not-an-ip
nameserver 8.8.8.8 extra-token
search cluster.local svc.cluster.local ../bad
domain example.org
options ndots:5 timeout:2 ; inline comment
sortlist 10.0.0.0/8
unknown-directive foo
";
        let sanitized = sanitize_resolv_conf(raw);
        assert_eq!(
            sanitized,
            "nameserver 1.1.1.1\n\
             nameserver 2606:4700:4700::1111\n\
             search cluster.local svc.cluster.local\n\
             domain example.org\n\
             options ndots:5 timeout:2\n"
        );
    }

    #[test]
    fn minimal_hosts_excludes_host_entries() {
        assert_eq!(minimal_hosts(), "127.0.0.1 localhost\n::1 localhost\n");
    }
}
