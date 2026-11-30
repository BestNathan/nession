//! Read-only discovery of tmux servers.
//!
//! This module supplies the generic mechanism, not a Nession policy: enumerate
//! socket-shaped candidates from directories the caller names, probe one
//! candidate without starting or healing a server, and verify the answering
//! server's OS process identity and listener association before returning an
//! opaque instance id. Candidate exclusion, admission, enrollment and
//! publication are the caller's decisions (#4601).
//!
//! ## Observation is non-mutating
//!
//! A discovery probe never:
//!
//! - creates the socket directory or a server configuration file;
//! - starts a tmux server (only read-only query commands are used);
//! - heals or unlinks a stale socket, even one that provably has no listener.
//!
//! The ordinary one-shot operations keep their #1225 self-heal; discovery uses
//! [`TmuxCommand::output_observing`], which runs exactly one command and
//! leaves the filesystem alone.
//!
//! ## Identity is evidence, not a path or a PID
//!
//! A socket path is an address, and a PID alone is reusable. A
//! [`VerifiedServer::instance_id`] is derived from the verified boot token,
//! PID namespace, UID, PID and process start token. The socket's path, alias
//! set and inode are **not** part of it: a socket file recreated for the same
//! still-running server keeps its identity, while a new server process gets a
//! new one. An answered query whose process or listener cannot be verified is
//! [`ProbeState::Unverified`] and is never routable.

use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::process::TmuxCommand;

mod platform;

/// Version tag mixed into every derived server instance id.
pub const SERVER_INSTANCE_ID_VERSION: u32 = 1;

/// Bounds for one discovery pass.
///
/// These are engineering defaults, not benchmark claims. A caller may tighten
/// or widen them; [`Self::validate`] rejects values that would make a pass
/// unbounded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryBounds {
    /// Maximum candidates one pass may consider.
    pub max_candidates: usize,
    /// Maximum probes that may run concurrently.
    pub max_concurrent_probes: usize,
    /// Deadline for one candidate's tmux query.
    pub probe_timeout: Duration,
    /// Deadline for the whole pass.
    pub scan_budget: Duration,
}

impl Default for DiscoveryBounds {
    fn default() -> Self {
        Self {
            max_candidates: 128,
            max_concurrent_probes: 4,
            probe_timeout: Duration::from_secs(2),
            scan_budget: Duration::from_secs(10),
        }
    }
}

impl DiscoveryBounds {
    /// Reject a bounds set that would let a pass run without a finite ceiling.
    pub fn validate(&self) -> Result<(), String> {
        if self.max_candidates == 0 {
            return Err("max_candidates must be at least 1".to_string());
        }
        if self.max_concurrent_probes == 0 {
            return Err("max_concurrent_probes must be at least 1".to_string());
        }
        if self.max_concurrent_probes > self.max_candidates {
            return Err("max_concurrent_probes must not exceed max_candidates".to_string());
        }
        if self.probe_timeout.is_zero() {
            return Err("probe_timeout must be greater than zero".to_string());
        }
        if self.scan_budget.is_zero() {
            return Err("scan_budget must be greater than zero".to_string());
        }
        if self.probe_timeout > self.scan_budget {
            return Err("probe_timeout must not exceed scan_budget".to_string());
        }
        Ok(())
    }
}

/// Where a candidate address came from.
///
/// The origin is diagnostic and never authority: a path is not trusted more
/// because a caller listed it explicitly. It is the caller's policy that
/// decides whether an origin is eligible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CandidateOrigin {
    /// The caller's configured primary creation target.
    ConfiguredPrimary,
    /// An additional absolute path the operator configured.
    ConfiguredExtra,
    /// A socket found in a standard tmux socket directory.
    StandardSocketDirectory,
    /// An explicit candidate supplied by a test fixture or diagnostic.
    Explicit,
}

/// One absolute socket path offered for discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketCandidate {
    /// The address to probe. Must be absolute; a relative path is rejected
    /// before any filesystem work.
    pub path: PathBuf,
    /// Where the caller found it.
    pub origin: CandidateOrigin,
}

impl SocketCandidate {
    /// A candidate with its origin stated.
    pub fn new(path: impl Into<PathBuf>, origin: CandidateOrigin) -> Self {
        Self {
            path: path.into(),
            origin,
        }
    }
}

/// The outcome state of one probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeState {
    /// The server answered and its process and listener association verified.
    Live,
    /// Nothing is listening: the path is missing, is a dead socket file, or
    /// tmux reports that no server is running on it.
    NotListening,
    /// The query exceeded [`DiscoveryBounds::probe_timeout`].
    Timeout,
    /// The OS refused access to the candidate or its process.
    Denied,
    /// The host cannot answer (missing tooling, unreadable process table), so
    /// the candidate is unknown — never absent.
    Unavailable,
    /// Something answered but identity could not be proven. Never routable.
    Unverified,
    /// The platform cannot provide the evidence this probe requires.
    Unsupported,
    /// The candidate is not an acceptable address (relative, symlink, not a
    /// socket, foreign UID).
    Rejected,
}

/// One candidate's probe result.
#[derive(Debug, Clone)]
pub struct ProbeResult {
    /// The candidate exactly as the caller supplied it.
    pub candidate: SocketCandidate,
    /// The canonical address that was actually probed, when it could be
    /// resolved.
    pub canonical_path: Option<PathBuf>,
    /// What the probe established.
    pub state: ProbeState,
    /// Verified server identity, only for [`ProbeState::Live`].
    pub server: Option<VerifiedServer>,
    /// A bounded, sanitized diagnostic. Callers may log it; it is not routed.
    pub reason: Option<String>,
    /// Time the probe spent.
    pub elapsed: Duration,
}

impl ProbeResult {
    /// Whether the probe verified a live server.
    pub fn is_live(&self) -> bool {
        self.state == ProbeState::Live
    }

    /// Whether the probe positively established that no server listens.
    ///
    /// This is the only evidence on which a previously known instance may be
    /// retired, and only together with process-exit evidence.
    pub fn is_confirmed_absent(&self) -> bool {
        self.state == ProbeState::NotListening
    }
}

/// The opaque identity of one verified tmux server process.
///
/// Derived from verified host/boot and process evidence. It is stable across
/// an Agent restart for the same live process and changes when the server
/// process does.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerInstanceId(String);

impl ServerInstanceId {
    /// Derive the opaque identity from verified evidence.
    ///
    /// This is public so a consumer can re-derive a persisted identity and
    /// compare it with a fresh probe, or project the same evidence in another
    /// process. It is **not** authority by itself: a caller must only treat a
    /// value as verified when [`probe`] returned it for a live server.
    pub fn derive(
        platform: &str,
        boot_token: &str,
        pid_namespace: Option<&str>,
        uid: u32,
        pid: u32,
        start_token: &str,
    ) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"nession-tmux-server-instance\0");
        hasher.update(SERVER_INSTANCE_ID_VERSION.to_le_bytes());
        hasher.update([0]);
        for field in [
            platform,
            boot_token,
            pid_namespace.unwrap_or("-"),
            &uid.to_string(),
            &pid.to_string(),
            start_token,
        ] {
            hasher.update(field.as_bytes());
            hasher.update([0]);
        }
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(32);
        for byte in digest.iter().take(16) {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
        }
        Self(format!("srv_{hex}"))
    }

    /// The identifier as a string, for wire/DB projection.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Owned form.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Display for ServerInstanceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// How the probe proved that the answered socket belongs to the server
/// process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenerEvidence {
    /// Linux: the socket file's inode appears in `/proc/net/unix` with this
    /// path and in the server process's descriptor table.
    ProcFdInode,
    /// macOS: `lsof` reports the canonical socket path held by the server
    /// process.
    Lsof,
}

/// A tmux server whose identity and listener association were verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedServer {
    /// Opaque, stable server instance identity.
    pub instance_id: ServerInstanceId,
    /// The server process id at observation time.
    pub pid: u32,
    /// The verified process UID.
    pub uid: u32,
    /// Process start token (platform-specific, opaque).
    pub process_start: String,
    /// Boot token the process start is interpreted against.
    pub boot_token: String,
    /// PID namespace identity, when the platform exposes one.
    pub pid_namespace: Option<String>,
    /// The version tmux reported, bounded.
    pub tmux_version: Option<String>,
    /// The verified server executable path.
    pub executable: PathBuf,
    /// The canonical candidate path that answered.
    pub canonical_socket: PathBuf,
    /// The socket path tmux itself reported.
    pub reported_socket: PathBuf,
    /// The form of listener-association proof.
    pub listener_evidence: ListenerEvidence,
}

impl VerifiedServer {
    /// A sanitized one-line diagnostic without environment or credentials.
    pub fn diagnostic(&self) -> String {
        format!(
            "server {} pid={} uid={} socket={} version={} listener={:?}",
            self.instance_id,
            self.pid,
            self.uid,
            self.canonical_socket.display(),
            self.tmux_version.as_deref().unwrap_or("unknown"),
            self.listener_evidence
        )
    }
}

/// Read the process identity of `pid`, when the platform can prove one.
///
/// Used by callers to re-verify a previously recorded server (retirement) and
/// never to invent one. `None` means the process is gone or unreadable; use
/// [`process_state`] where "gone" must be distinguished from "unreadable".
pub fn process_identity(pid: u32) -> Option<ProcessIdentity> {
    match process_state(pid) {
        ProcessState::Alive(identity) => Some(identity),
        ProcessState::Gone | ProcessState::Unknown => None,
    }
}

/// What the platform can say about a process at observation time.
///
/// Retirement requires [`ProcessState::Gone`]. `Unknown` (permission, PID
/// namespace, unsupported platform) is *not* evidence of exit and must never
/// retire a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessState {
    /// The process is observable and alive.
    Alive(ProcessIdentity),
    /// The platform positively says the process does not exist.
    Gone,
    /// The process could not be observed (denied, unavailable, unsupported).
    Unknown,
}

impl ProcessState {
    /// The identity when the process is positively alive.
    pub fn process_identity(&self) -> Option<&ProcessIdentity> {
        match self {
            Self::Alive(identity) => Some(identity),
            Self::Gone | Self::Unknown => None,
        }
    }
}

/// Observe one process without inventing identity.
pub fn process_state(pid: u32) -> ProcessState {
    match platform::inspect_process(pid) {
        Ok(facts) => ProcessState::Alive(ProcessIdentity {
            pid: facts.pid,
            uid: facts.uid,
            start_token: facts.start_token,
            boot_token: facts.boot_token,
            pid_namespace: facts.pid_namespace,
            executable: facts.executable,
        }),
        Err(error) => error.process_state(),
    }
}

/// A verified process identity without a socket association.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessIdentity {
    /// Process id at observation time.
    pub pid: u32,
    /// Verified process UID.
    pub uid: u32,
    /// Platform-specific start token.
    pub start_token: String,
    /// The boot token the start is interpreted against.
    pub boot_token: String,
    /// PID namespace identity, when exposed.
    pub pid_namespace: Option<String>,
    /// Verified executable path.
    pub executable: PathBuf,
}

/// The platform this build observes.
pub fn platform_name() -> &'static str {
    platform::NAME
}

/// Canonical form of an existing socket path.
///
/// Resolves symlinks in the parent directories (macOS `/tmp` is
/// `/private/tmp`) but never follows a symlink at `path` itself: a symlinked
/// socket is rejected by [`probe`] rather than silently addressed through its
/// target.
pub fn canonical_socket_path(path: &Path) -> std::io::Result<PathBuf> {
    inspect_candidate(path)
        .map(|inspection| inspection.canonical)
        .map_err(|rejection| std::io::Error::other(rejection.reason))
}

/// List direct children of `dir` that are Unix sockets.
///
/// Bounded by `limit` and never recursive. Symlinks are not followed, so a
/// link to a socket elsewhere is not a candidate. A missing or unreadable
/// directory is an error; an empty one yields an empty list.
pub fn enumerate_socket_directory(dir: &Path, limit: usize) -> std::io::Result<Vec<PathBuf>> {
    let mut sockets = Vec::new();
    if limit == 0 {
        return Ok(sockets);
    }
    for entry in std::fs::read_dir(dir)?.take(limit.saturating_mul(8)) {
        let entry = entry?;
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_socket() {
            sockets.push(path);
            if sockets.len() >= limit {
                break;
            }
        }
    }
    sockets.sort();
    Ok(sockets)
}

/// Probe one candidate without starting, healing or mutating anything.
///
/// The returned state distinguishes "nothing is listening" (proof of absence)
/// from timeout, denial, unavailable tooling and unverifiable identity. Only
/// [`ProbeState::Live`] carries a [`VerifiedServer`].
pub async fn probe(candidate: &SocketCandidate, bounds: &DiscoveryBounds) -> ProbeResult {
    let started = Instant::now();
    let make = |state, canonical_path, server, reason| ProbeResult {
        candidate: candidate.clone(),
        canonical_path,
        state,
        server,
        reason,
        elapsed: started.elapsed(),
    };

    if !candidate.path.is_absolute() {
        return make(
            ProbeState::Rejected,
            None,
            None,
            Some("candidate is not an absolute path".to_string()),
        );
    }
    let inspection = match inspect_candidate(&candidate.path) {
        Ok(inspection) => inspection,
        Err(rejection) => {
            return make(rejection.state, None, None, Some(rejection.reason));
        }
    };
    let canonical = inspection.canonical;

    let command = TmuxCommand::new("tmux", canonical.clone());
    let output = tokio::time::timeout(
        bounds.probe_timeout,
        command.output_observing(&[
            "display-message",
            "-p",
            "-F",
            // A printable delimiter, split from both ends: tmux 3.3a rewrites
            // a tab in a format to `_`, and socket paths may themselves
            // contain `|`. The first `|` separates the pid; the last one
            // separates the version (which never contains `|`).
            "#{pid}|#{socket_path}|#{version}",
        ]),
    )
    .await;

    let output = match output {
        Err(_) => {
            return make(
                ProbeState::Timeout,
                Some(canonical),
                None,
                Some(format!(
                    "tmux did not answer within {:?}",
                    bounds.probe_timeout
                )),
            );
        }
        Ok(Err(error)) => {
            return make(
                ProbeState::Unavailable,
                Some(canonical),
                None,
                Some(format!("tmux could not be launched: {error}")),
            );
        }
        Ok(Ok(output)) => output,
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        let state = classify_failure(stderr);
        return make(state, Some(canonical), None, Some(bounded(stderr)));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some((pid, reported_socket, version)) = parse_probe_line(stdout.trim()) else {
        return make(
            ProbeState::Unverified,
            Some(canonical),
            None,
            Some("tmux answered with an unparseable identity line".to_string()),
        );
    };

    if !tmux_report_matches_path(&reported_socket, &canonical) {
        return make(
            ProbeState::Unverified,
            Some(canonical.clone()),
            None,
            Some(format!(
                "tmux reported socket {} for candidate {}",
                reported_socket.display(),
                canonical.display()
            )),
        );
    }

    let verified = platform::verify_listener(pid, &canonical);
    match verified {
        Err(error) => make(error.state(), Some(canonical), None, Some(error.reason())),
        Ok(facts) => {
            let instance_id = ServerInstanceId::derive(
                platform::NAME,
                &facts.boot_token,
                facts.pid_namespace.as_deref(),
                facts.uid,
                facts.pid,
                &facts.start_token,
            );
            make(
                ProbeState::Live,
                Some(canonical.clone()),
                Some(VerifiedServer {
                    instance_id,
                    pid: facts.pid,
                    uid: facts.uid,
                    process_start: facts.start_token,
                    boot_token: facts.boot_token,
                    pid_namespace: facts.pid_namespace,
                    tmux_version: version.filter(|value| value.len() <= 64),
                    executable: facts.executable,
                    canonical_socket: canonical,
                    reported_socket,
                    listener_evidence: facts.listener_evidence,
                }),
                None,
            )
        }
    }
}

fn bounded(text: &str) -> String {
    const MAX: usize = 240;
    if text.len() <= MAX {
        return text.to_string();
    }
    let mut end = MAX;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn classify_failure(stderr: &str) -> ProbeState {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("permission denied") || lower.contains("operation not permitted") {
        return ProbeState::Denied;
    }
    if lower.contains("no server running")
        || lower.contains("connection refused")
        || lower.contains("no such file or directory")
        || lower.contains("error connecting to")
    {
        return ProbeState::NotListening;
    }
    if lower.contains("no such session")
        || lower.contains("can't find session")
        || lower.contains("no current session")
    {
        // The socket answered but the server has no target for the query. It
        // is live but not verifiable through this probe; never absent.
        return ProbeState::Unverified;
    }
    ProbeState::Unverified
}

fn parse_probe_line(line: &str) -> Option<(u32, PathBuf, Option<String>)> {
    // First `|` separates the pid; the last separates the version. Everything
    // between is the socket path, which may contain `|` itself.
    let (pid, rest) = line.split_once('|')?;
    let pid = pid.trim().parse::<u32>().ok()?;
    let (socket, version) = rest.rsplit_once('|')?;
    let socket = socket.trim();
    if socket.is_empty() {
        return None;
    }
    let version = Some(version.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    Some((pid, PathBuf::from(socket), version))
}

/// Whether tmux's reported socket names the candidate we addressed.
///
/// Comparison is canonical: amending the candidate's parent symlinks (macOS
/// `/tmp` → `/private/tmp`) is the same address. A report that canonicalizes
/// anywhere else is not this candidate's server, however plausible its name.
fn tmux_report_matches_path(reported: &Path, canonical: &Path) -> bool {
    if reported == canonical {
        return true;
    }
    canonical_socket_path(reported).is_ok_and(|value| value == canonical)
}

#[derive(Debug)]
struct CandidateInspection {
    canonical: PathBuf,
}

/// Whether a candidate/socket owner is the current user.
///
/// Pure so the cross-UID refusal can be proven without creating a foreign-owned
/// socket (which would require privileges this repository never uses).
fn uid_is_current(owner_uid: u32, current_uid: u32) -> bool {
    owner_uid == current_uid
}

struct CandidateRejection {
    state: ProbeState,
    reason: String,
}

fn inspect_candidate(path: &Path) -> Result<CandidateInspection, CandidateRejection> {
    use std::os::unix::fs::MetadataExt;

    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(CandidateRejection {
                state: ProbeState::NotListening,
                reason: "candidate path does not exist".to_string(),
            });
        }
        Err(error) => {
            return Err(CandidateRejection {
                state: ProbeState::Denied,
                reason: format!("candidate metadata is unreadable: {error}"),
            });
        }
    };
    if metadata.file_type().is_symlink() {
        return Err(CandidateRejection {
            state: ProbeState::Rejected,
            reason: "candidate is a symlink; a socket alias is addressed by its real path"
                .to_string(),
        });
    }
    if !metadata.file_type().is_socket() {
        return Err(CandidateRejection {
            state: ProbeState::Rejected,
            reason: "candidate is not a Unix socket".to_string(),
        });
    }
    let current_uid = unsafe { libc::geteuid() };
    if !uid_is_current(metadata.uid(), current_uid) {
        return Err(CandidateRejection {
            state: ProbeState::Denied,
            reason: format!(
                "candidate is owned by uid {}, not the current user (uid {current_uid})",
                metadata.uid()
            ),
        });
    }
    let parent = path.parent().ok_or_else(|| CandidateRejection {
        state: ProbeState::Rejected,
        reason: "candidate has no parent directory".to_string(),
    })?;
    let canonical_parent = std::fs::canonicalize(parent).map_err(|error| CandidateRejection {
        state: ProbeState::Denied,
        reason: format!("candidate directory is unresolved: {error}"),
    })?;
    let name = path.file_name().ok_or_else(|| CandidateRejection {
        state: ProbeState::Rejected,
        reason: "candidate has no file name".to_string(),
    })?;
    Ok(CandidateInspection {
        canonical: canonical_parent.join(name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_reject_unbounded_values() {
        assert!(DiscoveryBounds::default().validate().is_ok());
        for invalid in [
            DiscoveryBounds {
                max_candidates: 0,
                ..DiscoveryBounds::default()
            },
            DiscoveryBounds {
                max_concurrent_probes: 0,
                ..DiscoveryBounds::default()
            },
            DiscoveryBounds {
                probe_timeout: Duration::ZERO,
                ..DiscoveryBounds::default()
            },
            DiscoveryBounds {
                probe_timeout: Duration::from_secs(2),
                scan_budget: Duration::from_millis(1),
                ..DiscoveryBounds::default()
            },
        ] {
            assert!(invalid.validate().is_err());
        }
    }

    #[test]
    fn instance_id_is_opaque_and_deterministic() {
        let first = ServerInstanceId::derive("linux", "boot", Some("pid:[1]"), 501, 42, "start-1");
        let second = ServerInstanceId::derive("linux", "boot", Some("pid:[1]"), 501, 42, "start-1");
        assert_eq!(first, second);
        assert!(first.as_str().starts_with("srv_"));
        assert_eq!(first.as_str().len(), "srv_".len() + 32);
        assert!(!first.as_str().contains("boot"));
        assert!(!first.as_str().contains("42"));
    }

    #[test]
    fn a_replacement_process_gets_a_new_instance_id() {
        let original =
            ServerInstanceId::derive("linux", "boot", Some("pid:[1]"), 501, 42, "start-1");
        let restarted =
            ServerInstanceId::derive("linux", "boot", Some("pid:[1]"), 501, 42, "start-2");
        let reused_pid_other_boot =
            ServerInstanceId::derive("linux", "boot-2", Some("pid:[1]"), 501, 42, "start-1");
        assert_ne!(original, restarted);
        assert_ne!(original, reused_pid_other_boot);
    }

    #[test]
    fn a_missing_candidate_is_absent_not_unverified() {
        let dir = tempfile::tempdir().expect("tempdir");
        let candidate =
            SocketCandidate::new(dir.path().join("tmux.sock"), CandidateOrigin::Explicit);
        let result = inspect_candidate(&candidate.path).expect_err("missing path");
        assert_eq!(result.state, ProbeState::NotListening);
    }

    #[test]
    fn a_relative_candidate_is_rejected_before_the_filesystem() {
        let candidate = SocketCandidate::new("relative/tmux.sock", CandidateOrigin::Explicit);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let result = runtime.block_on(probe(&candidate, &DiscoveryBounds::default()));
        assert_eq!(result.state, ProbeState::Rejected);
        assert!(result.canonical_path.is_none());
    }

    #[test]
    fn a_non_socket_candidate_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("not-a-socket");
        std::fs::write(&file, b"x").expect("write");
        let result = inspect_candidate(&file).expect_err("regular file");
        assert_eq!(result.state, ProbeState::Rejected);
    }

    #[test]
    fn a_foreign_uid_candidate_is_refused_without_creating_one() {
        // The socket cannot be created for another uid without privilege, so
        // the refusal predicate is proven directly. The default and the
        // cross-UID half are both stated.
        let current = unsafe { libc::geteuid() };
        assert!(uid_is_current(current, current));
        assert!(!uid_is_current(current.wrapping_add(1), current));
        assert!(!uid_is_current(0, current.max(1)));
    }

    #[test]
    fn a_symlinked_candidate_is_rejected() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("real.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&target).expect("bind");
        let link = dir.path().join("alias.sock");
        symlink(&target, &link).expect("symlink");
        let result = inspect_candidate(&link).expect_err("symlink");
        assert_eq!(result.state, ProbeState::Rejected);
    }

    #[test]
    fn enumerate_lists_only_sockets_without_following_links() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().expect("tempdir");
        let first = dir.path().join("a.sock");
        let second = dir.path().join("b.sock");
        let _a = std::os::unix::net::UnixListener::bind(&first).expect("bind a");
        let _b = std::os::unix::net::UnixListener::bind(&second).expect("bind b");
        std::fs::write(dir.path().join("regular"), b"x").expect("regular file");
        symlink(&first, dir.path().join("linked.sock")).expect("symlink");

        let sockets = enumerate_socket_directory(dir.path(), 10).expect("enumerate");
        assert_eq!(sockets, vec![first, second]);
    }

    #[test]
    fn enumeration_is_bounded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut listeners = Vec::new();
        for index in 0..5 {
            let path = dir.path().join(format!("s{index}.sock"));
            listeners.push(std::os::unix::net::UnixListener::bind(&path).expect("bind"));
        }
        assert_eq!(
            enumerate_socket_directory(dir.path(), 3)
                .expect("enum")
                .len(),
            3
        );
        assert_eq!(
            enumerate_socket_directory(dir.path(), 0)
                .expect("enum")
                .len(),
            0
        );
    }

    #[test]
    fn a_failed_query_names_the_reason_kind() {
        assert_eq!(
            classify_failure("no server running on /tmp/x"),
            ProbeState::NotListening
        );
        assert_eq!(
            classify_failure("error connecting to /tmp/x (Connection refused)"),
            ProbeState::NotListening
        );
        assert_eq!(
            classify_failure("error connecting to /tmp/x (Permission denied)"),
            ProbeState::Denied
        );
        assert_eq!(
            classify_failure("no such session: nope"),
            ProbeState::Unverified
        );
        assert_eq!(classify_failure("something else"), ProbeState::Unverified);
    }

    #[test]
    fn the_probe_line_parser_is_strict() {
        let (pid, socket, version) = parse_probe_line("42|/tmp/x/tmux.sock|3.6b").expect("parse");
        assert_eq!(pid, 42);
        assert_eq!(socket, PathBuf::from("/tmp/x/tmux.sock"));
        assert_eq!(version.as_deref(), Some("3.6b"));
        let (_, pipe_path, _) =
            parse_probe_line("42|/tmp/a|b/tmux.sock|3.3a").expect("a path may contain |");
        assert_eq!(pipe_path, PathBuf::from("/tmp/a|b/tmux.sock"));
        assert!(parse_probe_line("not-a-pid|/tmp/x|3.6b").is_none());
        assert!(parse_probe_line("42||3.6b").is_none());
    }

    #[test]
    fn a_reported_socket_must_match_the_candidate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let candidate = dir.path().join("tmux.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&candidate).expect("bind");
        let canonical = canonical_socket_path(&candidate).expect("canonical");
        assert!(tmux_report_matches_path(&candidate, &canonical));
        assert!(!tmux_report_matches_path(
            &dir.path().join("other.sock"),
            &canonical
        ));
    }

    #[test]
    fn diagnostic_bounds_long_text_on_a_char_boundary() {
        let text = "é".repeat(300);
        let bounded = bounded(&text);
        assert!(bounded.len() <= 240 + '…'.len_utf8());
        assert!(bounded.ends_with('…'));
    }
}
