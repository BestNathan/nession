//! Read-only inventory and narrow operations on admitted external servers
//! (#4601 Slice C).
//!
//! An external server is one Nession did not create and does not own. This
//! module is the only place that turns such a server's native tmux state into
//! a Nession identity, and it deliberately has no path that can create,
//! restart, heal or reconfigure the server.
//!
//! Every address comes from the verified [`TmuxServerRegistry`]; a caller
//! never supplies a socket path. Each operation:
//!
//! 1. looks the record up by opaque instance id and requires `Admitted`,
//! 2. re-runs the mandatory test exclusion,
//! 3. re-probes the server read-only and requires the same instance identity,
//! 4. addresses Sessions by native `$N` only, never by display name.
//!
//! The incarnation is derived from verified inputs — server instance, native
//! Session id and tmux's creation time — so a rename keeps it and a
//! kill/recreate changes it. It is not a wall-clock value: re-observing the
//! same Session recomputes the same id.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use nession_protocol::contracts::session::v1::{
    decode_session_id, encode_session_id, DecodedSessionId, ScopedSessionIdentity, SessionRoute,
};
use nession_tmux::discover::{self, CandidateOrigin, ProbeState, SocketCandidate};
use nession_tmux::{SessionIdentitySummary, TmuxCommand, TmuxOps};
use sha2::{Digest, Sha256};

use super::discovery::{
    InventoryPassSummary, ServerClass, ServerRecord, ServerState, TmuxServerRegistry,
};

/// One Session observed on an admitted external server.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExternalSession {
    /// The verified server instance.
    pub server_instance_id: String,
    /// The verified socket address.
    pub socket: PathBuf,
    /// tmux's native Session id (`$N`), scoped to that server.
    pub native_session_id: String,
    /// The derived durable incarnation of this Session.
    pub session_instance_id: String,
    /// The stable opaque wire id for this Session (name-free).
    pub session_id: String,
    /// The tmux display name — a label, not identity.
    pub name: String,
    /// tmux Session creation time (epoch seconds).
    pub created_at: u64,
    /// Number of Windows.
    pub window_count: u32,
    /// Number of attached clients.
    pub attached_clients: u32,
    /// Pane width.
    pub width: u16,
    /// Pane height.
    pub height: u16,
    /// Active pane working directory, when tmux reports one.
    pub working_dir: Option<String>,
    /// Active pane foreground command, when tmux reports one.
    pub foreground_command: Option<String>,
}

/// A verified target resolved from an opaque scoped id.
#[derive(Debug, Clone)]
pub struct ExternalTarget {
    /// The verified server record the operation addresses.
    pub record: ServerRecord,
    /// The verified canonical socket the fresh probe answered on.
    pub socket: PathBuf,
    /// Native tmux Session id.
    pub native_session_id: String,
    /// Durable incarnation derived from the verified Session.
    pub session_instance_id: String,
    /// Display name (never used for addressing).
    pub name: String,
}

/// Derive the stable incarnation for an external Session.
///
/// Inputs are the verified server instance, the native tmux id and tmux's
/// creation time. A rename changes none of them; a kill/recreate of the same
/// native id changes `session_created`.
pub fn external_instance_id(
    server_instance_id: &str,
    native_session_id: &str,
    created_at: u64,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"nession-external-session-incarnation-v1\0");
    for field in [server_instance_id, native_session_id] {
        hasher.update(field.as_bytes());
        hasher.update([0]);
    }
    hasher.update(created_at.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    for (slot, byte) in bytes.iter_mut().zip(digest.iter()) {
        *slot = *byte;
    }
    // RFC 4122 shape, so the protocol's bounded UUID validator accepts it.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8],
        bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

/// Build the scoped route for one verified row.
fn scoped_route(
    agent_id: &str,
    session: &SessionIdentitySummary,
    server_instance_id: &str,
) -> Result<SessionRoute> {
    let instance = external_instance_id(server_instance_id, &session.native_id, session.created_at);
    let route = SessionRoute::scoped(
        agent_id,
        session.name.clone(),
        server_instance_id,
        session.native_id.clone(),
        Some(instance),
    );
    route.validate()?;
    Ok(route)
}

fn ops(socket: &std::path::Path) -> TmuxOps {
    ops_with_timeout(socket, Duration::from_secs(2))
}

fn ops_with_timeout(socket: &std::path::Path, query_timeout: Duration) -> TmuxOps {
    let clamped = query_timeout.max(Duration::from_millis(1));
    TmuxOps::new(TmuxCommand::new("tmux", socket.to_path_buf())).with_timeouts(
        clamped,
        clamped.max(Duration::from_secs(5)),
        clamped.max(Duration::from_secs(10)),
    )
}

fn exclusion_reason(
    registry: &TmuxServerRegistry,
    address: &std::path::Path,
) -> Option<crate::tmux::discovery::ExclusionReason> {
    // The rule that admitted the record owns whether it may still be used.
    // Re-running only the mandatory Test Runtime fence here would refuse a
    // fixture the discovery policy intentionally admitted through its
    // test-only fixture namespace (#4601).
    registry.policy().exclusion_reason(address)
}

/// Re-verify an admitted external server immediately before using it.
///
/// Returns the record together with the socket the fresh probe actually
/// answered on. A record that disappeared, is no longer admitted, was
/// reclassified, has an excluded address, or whose live process no longer
/// matches the recorded instance is refused.
async fn verified_record(
    registry: &TmuxServerRegistry,
    instance_id: &str,
) -> Result<(ServerRecord, PathBuf)> {
    verified_record_with_timeout(
        registry,
        instance_id,
        registry.policy().bounds.probe_timeout,
    )
    .await
}

async fn verified_record_with_timeout(
    registry: &TmuxServerRegistry,
    instance_id: &str,
    timeout: Duration,
) -> Result<(ServerRecord, PathBuf)> {
    let record = registry
        .record_by_instance_id(instance_id)
        .context("external server is no longer known")?;
    if record.class != ServerClass::DiscoveredExternal || record.state != ServerState::Admitted {
        anyhow::bail!("external server is not admitted");
    }
    for alias in std::iter::once(&record.preferred_socket).chain(record.socket_aliases.iter()) {
        if let Some(reason) = exclusion_reason(registry, alias) {
            anyhow::bail!("external server address is excluded: {reason:?}");
        }
    }

    let mut bounds = registry.policy().bounds.clone();
    bounds.probe_timeout = bounds
        .probe_timeout
        .min(timeout)
        .max(Duration::from_millis(1));
    let candidate = SocketCandidate::new(
        record.preferred_socket.clone(),
        CandidateOrigin::ConfiguredExtra,
    );
    let probe = discover::probe(&candidate, &bounds).await;
    if probe.state != ProbeState::Live {
        anyhow::bail!(
            "external server identity is not verified: {:?}",
            probe.state
        );
    }
    let server = probe
        .server
        .as_ref()
        .context("external server probe returned no identity")?;
    if server.instance_id != record.instance_id {
        anyhow::bail!("external server identity changed since admission");
    }
    if let Some(reason) = exclusion_reason(registry, &server.canonical_socket) {
        anyhow::bail!("external server answered on an excluded address: {reason:?}");
    }
    Ok((record, server.canonical_socket.clone()))
}

/// List one admitted external server's Sessions read-only.
///
/// The listing never starts the server and never heals its socket. A failed
/// query is an error; an empty result is a successful answer.
pub async fn list(
    registry: &TmuxServerRegistry,
    agent_id: &str,
    instance_id: &str,
) -> Result<Vec<ExternalSession>> {
    let deadline = Instant::now() + registry.policy().inventory_budget;
    list_with_deadline(registry, agent_id, instance_id, deadline).await
}

/// List one admitted external server's Sessions bounded by a shared `deadline`.
///
/// Spawns no background tasks: if `deadline` elapses, the active observing
/// command future is dropped, and `TmuxCommand::output_with_observing` kills
/// its child process on drop (#4832).
pub async fn list_with_deadline(
    registry: &TmuxServerRegistry,
    agent_id: &str,
    instance_id: &str,
    deadline: Instant,
) -> Result<Vec<ExternalSession>> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        anyhow::bail!("external inventory pass budget exhausted");
    }
    let step_timeout = registry.policy().bounds.probe_timeout.min(remaining);
    tokio::time::timeout(remaining, async move {
        let (record, socket) =
            verified_record_with_timeout(registry, instance_id, step_timeout).await?;
        let remaining_list = deadline.saturating_duration_since(Instant::now());
        if remaining_list.is_zero() {
            anyhow::bail!("external inventory pass budget exhausted");
        }
        let list_timeout = registry.policy().bounds.probe_timeout.min(remaining_list);
        let sessions = ops_with_timeout(&socket, list_timeout)
            .list_sessions_with_ids_observing()
            .await
            .context("external server inventory")?;
        // A replacement bound to the same path between the probe and the listing
        // would answer with the new server's Sessions under the old instance id.
        // Require the same verified instance again before publishing anything.
        let remaining_verify = deadline.saturating_duration_since(Instant::now());
        if remaining_verify.is_zero() {
            anyhow::bail!("external inventory pass budget exhausted");
        }
        let verify_timeout = registry.policy().bounds.probe_timeout.min(remaining_verify);
        let (_, socket_after) =
            verified_record_with_timeout(registry, instance_id, verify_timeout).await?;
        if socket_after != socket {
            anyhow::bail!("external server identity changed during inventory");
        }
        sessions
            .iter()
            .map(|session| {
                let instance = external_instance_id(
                    record.instance_id.as_str(),
                    &session.native_id,
                    session.created_at,
                );
                let route = scoped_route(agent_id, session, record.instance_id.as_str())?;
                let session_id = encode_session_id(&route)?;
                Ok(ExternalSession {
                    server_instance_id: record.instance_id.as_str().to_string(),
                    socket: socket.clone(),
                    native_session_id: session.native_id.clone(),
                    session_instance_id: instance,
                    session_id,
                    name: session.name.clone(),
                    created_at: session.created_at,
                    window_count: session.window_count,
                    attached_clients: session.attached_clients,
                    width: session.width,
                    height: session.height,
                    working_dir: session.working_dir.clone(),
                    foreground_command: session.foreground_command.clone(),
                })
            })
            .collect()
    })
    .await
    .map_err(|_| anyhow::anyhow!("external server inventory exceeded pass deadline"))?
}

/// Outcome of one bounded sequential admitted-external inventory pass (#4832).
pub struct BoundedInventoryPass {
    /// Attempted servers and their per-server outcomes.
    pub results: Vec<(String, Result<Vec<ExternalSession>>)>,
    /// Admitted server ids skipped because the global pass budget expired.
    pub skipped: Vec<String>,
    /// Bounded diagnostic summary recorded into the registry snapshot.
    pub summary: InventoryPassSummary,
}

fn now_epoch_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

/// Enumerate admitted external servers sequentially within one global ceiling.
///
/// The list is sorted by instance id and rotated by `cursor` across passes so
/// a hung server cannot starve later servers. Zero per-server tasks are
/// spawned; timed-out commands are dropped and killed inline.
pub async fn list_all_bounded(
    registry: &TmuxServerRegistry,
    agent_id: &str,
    cursor: &mut usize,
) -> BoundedInventoryPass {
    let started = Instant::now();
    let started_at_ms = now_epoch_ms();
    let budget = registry.policy().inventory_budget;
    let deadline = started + budget;

    let mut admitted = registry.admitted_external_servers();
    admitted.sort_by(|a, b| a.instance_id.as_str().cmp(b.instance_id.as_str()));
    let admitted_count = admitted.len();
    if !admitted.is_empty() {
        let shift = *cursor % admitted.len();
        admitted.rotate_left(shift);
        *cursor = cursor.wrapping_add(1);
    }

    let mut results = Vec::new();
    let mut skipped = Vec::new();
    let mut enumerated_ok = 0usize;
    let mut failed = 0usize;
    let mut budget_exhausted = false;

    for (idx, record) in admitted.iter().enumerate() {
        if Instant::now() >= deadline {
            budget_exhausted = true;
            for remaining in admitted.iter().skip(idx) {
                skipped.push(remaining.instance_id.as_str().to_string());
            }
            break;
        }
        let instance_id = record.instance_id.as_str().to_string();
        let listed = list_with_deadline(registry, agent_id, &instance_id, deadline).await;
        match &listed {
            Ok(_) => enumerated_ok += 1,
            Err(_) => {
                failed += 1;
                if Instant::now() >= deadline {
                    budget_exhausted = true;
                }
            }
        }
        results.push((instance_id, listed));
    }

    let summary = InventoryPassSummary {
        started_at_ms,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        budget_ms: u64::try_from(budget.as_millis()).unwrap_or(u64::MAX),
        admitted_count,
        enumerated_ok,
        failed,
        skipped: skipped.len(),
        budget_exhausted,
    };
    if admitted_count > 0 {
        registry.record_inventory_pass(summary.clone());
    }
    BoundedInventoryPass {
        results,
        skipped,
        summary,
    }
}

/// List every admitted external server, isolating one server's failure.
///
/// Delegates to [`list_all_bounded`] so there is one canonical inventory owner.
pub async fn list_all(
    registry: &TmuxServerRegistry,
    agent_id: &str,
) -> Vec<(String, Result<Vec<ExternalSession>>)> {
    let mut cursor = 0usize;
    list_all_bounded(registry, agent_id, &mut cursor)
        .await
        .results
}

/// Resolve an opaque scoped id to one verified target.
///
/// The encoded identity is checked against a fresh inventory: same server
/// process, same native Session id and same derived incarnation. A stale id
/// (killed/recreated Session, replaced socket) is refused rather than rebound
/// to whatever currently answers.
pub async fn resolve(
    registry: &TmuxServerRegistry,
    agent_id: &str,
    scoped_id: &str,
) -> Result<ExternalTarget> {
    let DecodedSessionId::Scoped(identity) = decode_session_id(scoped_id)? else {
        anyhow::bail!("not a scoped Session id");
    };
    if identity.agent_id != agent_id {
        anyhow::bail!("scoped Session id belongs to another Agent");
    }
    resolve_identity(registry, &identity).await
}

async fn resolve_identity(
    registry: &TmuxServerRegistry,
    identity: &ScopedSessionIdentity,
) -> Result<ExternalTarget> {
    identity.validate()?;
    let (record, socket) = verified_record(registry, &identity.server_instance_id).await?;
    let sessions = ops(&socket)
        .list_sessions_with_ids_observing()
        .await
        .context("external server inventory")?;
    // Fence the read: the same server instance must still answer after the
    // listing, or the row may describe a replacement that reused the path.
    let (_, socket_after) = verified_record(registry, &identity.server_instance_id).await?;
    if socket_after != socket {
        anyhow::bail!("external server identity changed during resolution");
    }
    let session = sessions
        .iter()
        .find(|session| session.native_id == identity.native_session_id)
        .context("the scoped Session no longer exists")?;
    let instance = external_instance_id(
        record.instance_id.as_str(),
        &session.native_id,
        session.created_at,
    );
    if instance != identity.session_instance_id {
        anyhow::bail!("the scoped Session incarnation changed");
    }
    Ok(ExternalTarget {
        record,
        socket,
        native_session_id: session.native_id.clone(),
        session_instance_id: instance,
        name: session.name.clone(),
    })
}

/// Kill exactly the Session an opaque scoped id names.
///
/// The target is re-resolved (server identity + incarnation) immediately
/// before the kill. Only the Session is killed: the server, other Sessions
/// and any configuration are untouched.
pub async fn kill(
    registry: &TmuxServerRegistry,
    agent_id: &str,
    scoped_id: &str,
) -> Result<ExternalTarget> {
    let target = resolve(registry, agent_id, scoped_id).await?;
    ops(&target.socket)
        .kill_session_id_observing(&target.native_session_id)
        .await?;

    // A kill of the last Session may end the server, so "no answer" is an
    // expected success shape. If a server still answers, it must be the exact
    // resolved instance and the Session must be gone; a different instance
    // means the socket was replaced between resolution and the command, and
    // the outcome is not ours to claim.
    match verified_record(registry, target.record.instance_id.as_str()).await {
        Ok((_, socket_after)) => {
            if socket_after != target.socket {
                anyhow::bail!(
                    "the external server changed during the kill; the outcome is indeterminate"
                );
            }
            let sessions = ops(&socket_after)
                .list_sessions_with_ids_observing()
                .await
                .context("post-kill external inventory")?;
            if sessions
                .iter()
                .any(|session| session.native_id == target.native_session_id)
            {
                anyhow::bail!("the external Session survived the kill");
            }
        }
        Err(error) => {
            // The recorded instance no longer verifies. Only a confirmed
            // non-listening socket proves the target server ended with its
            // last Session; a live-but-unverifiable or replaced server is an
            // outcome this operation must not claim.
            let bounds = registry.policy().bounds.clone();
            let candidate =
                SocketCandidate::new(target.socket.clone(), CandidateOrigin::ConfiguredExtra);
            match discover::probe(&candidate, &bounds).await.state {
                ProbeState::NotListening => {}
                state => {
                    anyhow::bail!(
                        "the external server could not be re-verified after the kill ({state:?}): \
                         {error:#}; the outcome is indeterminate"
                    );
                }
            }
        }
    }
    Ok(target)
}
