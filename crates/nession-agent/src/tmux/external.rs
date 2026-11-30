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

use anyhow::{Context, Result};
use nession_protocol::contracts::session::v1::{
    decode_session_id, encode_session_id, DecodedSessionId, ScopedSessionIdentity, SessionRoute,
};
use nession_tmux::discover::{self, CandidateOrigin, ProbeState, SocketCandidate};
use nession_tmux::{SessionIdentitySummary, TmuxCommand, TmuxOps};
use sha2::{Digest, Sha256};

use super::discovery::{ServerClass, ServerRecord, ServerState, TmuxServerRegistry};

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
    TmuxOps::new(TmuxCommand::new("tmux", socket.to_path_buf())).with_timeouts(
        std::time::Duration::from_secs(2),
        std::time::Duration::from_secs(5),
        std::time::Duration::from_secs(10),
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

    let bounds = registry.policy().bounds.clone();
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
    let (record, socket) = verified_record(registry, instance_id).await?;
    let sessions = ops(&socket)
        .list_sessions_with_ids_observing()
        .await
        .context("external server inventory")?;
    // A replacement bound to the same path between the probe and the listing
    // would answer with the new server's Sessions under the old instance id.
    // Require the same verified instance again before publishing anything.
    let (_, socket_after) = verified_record(registry, instance_id).await?;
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
}

/// List every admitted external server, isolating one server's failure.
///
/// The result is `(instance_id, Result)` per server so a caller can report a
/// per-server `Unavailable` without treating one failure as another server's
/// absence.
pub async fn list_all(
    registry: &TmuxServerRegistry,
    agent_id: &str,
) -> Vec<(String, Result<Vec<ExternalSession>>)> {
    let mut results = Vec::new();
    for record in registry.admitted_external_servers() {
        let instance_id = record.instance_id.as_str().to_string();
        let listed = list(registry, agent_id, &instance_id).await;
        results.push((instance_id, listed));
    }
    results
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
