//! Session watcher that polls tmux for session changes and notifies the server.

use crate::connection::ServerClientHandle;
use crate::session::activity::{
    contexts_from_tmux, ActivityState, AttentionState, SessionActivityCoordinator,
    SessionActivitySnapshot,
};
use crate::session::events::SessionEventProducer;
#[cfg(unix)]
use crate::tmux::discovery::TmuxServerRegistry;
use crate::tmux::manager::{SessionInfo, SessionManager};
use anyhow::Result;
use nession_protocol::contracts::session::v1::AgentSessionActivityPayload;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::warn;

/// Status string sent with [`ServerClientHandle::send_session_update`].
fn session_status(session: &SessionInfo) -> &'static str {
    if session.attached_clients > 0 {
        "active"
    } else {
        "detached"
    }
}

/// Push one session's tmux snapshot to the server immediately.
///
/// After `server.session.create` the registry is seeded without a workload hint;
/// the periodic [`SessionWatcher`] may not run for several seconds. This closes
/// that gap and retries briefly while tmux populates `#{pane_current_command}`.
pub async fn publish_session_snapshot(
    handle: &ServerClientHandle,
    tmux: &SessionManager,
    session_name: &str,
) -> Result<()> {
    const ATTEMPTS: u32 = 15;
    const RETRY_DELAY: Duration = Duration::from_millis(200);

    let mut last: Option<SessionInfo> = None;
    for attempt in 0..ATTEMPTS {
        let sessions = tmux.list_sessions().await?;
        let Some(session) = sessions.into_iter().find(|s| s.name == session_name) else {
            if attempt + 1 < ATTEMPTS {
                tokio::time::sleep(RETRY_DELAY).await;
                continue;
            }
            anyhow::bail!("session {session_name} not found in tmux after create");
        };

        let has_command = session
            .foreground_command
            .as_ref()
            .is_some_and(|command| !command.is_empty());
        last = Some(session.clone());
        handle.send_session_update(
            &session.name,
            session_status(&session),
            session.window_count,
            session.attached_clients,
            session.foreground_command.as_deref(),
            crate::connection::SessionUpdateIdentity {
                instance_id: session.instance_id.as_deref(),
                // The primary watcher reports no server scope until the
                // per-server inventory slice lands (#4601).
                parent: session.parent.as_ref(),
                ..crate::connection::SessionUpdateIdentity::default()
            },
        )?;

        if has_command {
            return Ok(());
        }
        if attempt + 1 < ATTEMPTS {
            tokio::time::sleep(RETRY_DELAY).await;
        }
    }

    if last.is_some() {
        warn!(
            session = session_name,
            "foreground command still empty after create retries; server got last snapshot"
        );
        Ok(())
    } else {
        anyhow::bail!("session {session_name} not found in tmux after create")
    }
}
use tokio::sync::mpsc;
use tracing::{debug, error};

/// Handle to request shutdown of a [`SessionWatcher`].
#[derive(Clone)]
pub struct SessionWatcherShutdownHandle {
    tx: mpsc::Sender<()>,
}

impl SessionWatcherShutdownHandle {
    /// Signal the session watcher to stop.
    pub async fn shutdown(&self) -> Result<()> {
        self.tx.send(()).await?;
        Ok(())
    }
}

/// Background task that polls tmux for session changes and sends updates
/// to the central server.
///
/// The watcher:
/// - Polls tmux every `poll_interval_secs` (default 5 seconds)
/// - Detects new sessions, removed sessions, and status changes
/// - Sends `agent.session.update` messages for each change
/// - Tracks attached client counts per session
pub struct SessionWatcher {
    handle: ServerClientHandle,
    tmux: Arc<SessionManager>,
    poll_interval: Duration,
    /// Previous session state, keyed by session name.
    prev_sessions: HashMap<String, SessionInfo>,
    /// The Agent's Session Activity coordinator (#3800), when this runtime
    /// composed one. The watcher refreshes it from verified tmux facts and
    /// never derives activity itself.
    activity: Option<Arc<SessionActivityCoordinator>>,
    /// This Agent process's Activity epoch (#3804).
    ///
    /// The Server fences a level by `(epoch, Session, generation)`, so a
    /// restarted Agent's generation counter may start over at 1 without being
    /// rejected as stale while the Server still holds the previous process's
    /// higher generation.
    activity_epoch: String,
    /// The last Activity level the Server was told about, per Session. Only a
    /// successfully enqueued level is recorded, so a refused publish is retried
    /// on the next poll instead of being remembered as sent.
    published_activity: HashMap<String, PublishedActivity>,
    /// Monotonic per-Session Activity generation, never reused in this process.
    activity_generations: HashMap<String, u64>,
    /// Canonical durable Session Event producer (#5581, #5658).
    event_producer: SessionEventProducer,
    /// Read-only server registry for per-server inventory (#4601). Absent on a
    /// build without discovery or when discovery is disabled.
    #[cfg(unix)]
    discovery: Option<Arc<TmuxServerRegistry>>,
    /// Previously observed external Sessions, keyed by their opaque scoped id.
    ///
    /// Server rows are only removed after a **successful** enumeration of that
    /// exact server, or when the server is no longer admitted. A failed query
    /// keeps the previous rows and retries.
    #[cfg(unix)]
    prev_external: HashMap<String, ObservedExternal>,
    /// Durable last-published external rows. Survives an Agent restart so an
    /// unavailable server's rows are restated, and an unenrolled address's
    /// rows are removed even though the fresh registry has no record (#4601).
    #[cfg(unix)]
    external_state: Option<std::path::PathBuf>,
    /// Rotation cursor for bounded admitted-external inventory passes (#4832).
    #[cfg(unix)]
    external_cursor: usize,
    coding_agent_observer: Option<crate::coding_agent_observer::CodingAgentObserverHandle>,
    shutdown_tx: mpsc::Sender<()>,
    shutdown_rx: mpsc::Receiver<()>,
}

/// One observed external Session, with the fields the Server row needs.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct ObservedExternal {
    /// The opaque scoped id; also the outbox coalescing key.
    key: String,
    server_instance_id: String,
    session: crate::tmux::external::ExternalSession,
}

#[cfg(unix)]
impl ObservedExternal {
    fn status(&self) -> &'static str {
        if self.session.attached_clients > 0 {
            "active"
        } else {
            "detached"
        }
    }
}

#[cfg(unix)]
fn external_changed(previous: &ObservedExternal, current: &ObservedExternal) -> bool {
    previous.session.name != current.session.name
        || previous.session.window_count != current.session.window_count
        || previous.session.attached_clients != current.session.attached_clients
        || previous.session.width != current.session.width
        || previous.session.height != current.session.height
        || previous.session.foreground_command != current.session.foreground_command
}

/// The comparable identity of one Activity level.
///
/// `observed_at` is deliberately excluded: every probe produces a fresh
/// observation time, and treating that as a change would publish one frame per
/// Session per poll — the debounce the issue forbids.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PublishedActivity {
    instance_id: String,
    state: ActivityState,
    attention: Option<AttentionState>,
    capability_id: Option<String>,
}

impl From<&SessionActivitySnapshot> for PublishedActivity {
    fn from(snapshot: &SessionActivitySnapshot) -> Self {
        Self {
            instance_id: snapshot.session_instance_id.clone(),
            state: snapshot.state,
            attention: snapshot.attention,
            capability_id: snapshot.capability_id.clone(),
        }
    }
}

impl SessionWatcher {
    /// Create a new session watcher.
    ///
    /// # Arguments
    /// * `handle` - Server client handle for sending session updates
    /// * `tmux` - Tmux manager for querying sessions
    /// * `poll_interval_secs` - Poll interval in seconds (default 5)
    pub fn new(
        handle: ServerClientHandle,
        tmux: Arc<SessionManager>,
        poll_interval_secs: u64,
    ) -> Self {
        let (shutdown_tx, shutdown_rx) = mpsc::channel(1);
        let event_producer = SessionEventProducer::new(Arc::clone(handle.event_outbox()));
        Self {
            handle,
            tmux,
            poll_interval: Duration::from_secs(poll_interval_secs),
            prev_sessions: HashMap::new(),
            activity: None,
            activity_epoch: uuid::Uuid::new_v4().to_string(),
            published_activity: HashMap::new(),
            activity_generations: HashMap::new(),
            event_producer,
            #[cfg(unix)]
            discovery: None,
            #[cfg(unix)]
            prev_external: HashMap::new(),
            #[cfg(unix)]
            external_state: None,
            #[cfg(unix)]
            external_cursor: 0,
            coding_agent_observer: None,
            shutdown_tx,
            shutdown_rx,
        }
    }

    /// Attach the single continuous Coding Agent observer (#5707) so session
    /// create/change/removal/reconnect trigger coalesced reconciliation.
    pub fn with_coding_agent_observer(
        mut self,
        observer: crate::coding_agent_observer::CodingAgentObserverHandle,
    ) -> Self {
        self.coding_agent_observer = Some(observer);
        self
    }

    /// Attach the read-only server registry used for per-server inventory.
    #[cfg(unix)]
    pub fn with_discovery(mut self, discovery: Arc<TmuxServerRegistry>) -> Self {
        self.discovery = Some(discovery);
        self
    }

    /// Restore the external rows this Agent last published.
    ///
    /// The file is the Agent's own 0600 runtime state, not a Server cache. A
    /// row that cannot be parsed is dropped rather than guessed; a damaged
    /// file is logged and ignored. Without it a restart would forget an
    /// unavailable server's rows (and an unenrollment could never remove one).
    #[cfg(unix)]
    pub fn with_external_state(mut self, path: std::path::PathBuf) -> Self {
        self.external_state = Some(path.clone());
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Vec<ObservedExternal>>(&bytes) {
                Ok(rows) => {
                    for row in rows {
                        if row.session.session_id == row.key
                            && row.session.server_instance_id == row.server_instance_id
                        {
                            self.prev_external.insert(row.key.clone(), row);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        "ignoring an unreadable external Session state file {}: {error}",
                        path.display()
                    );
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(
                    "could not read external Session state {}: {error}",
                    path.display()
                );
            }
        }
        self
    }

    /// Persist the committed external rows (best effort; never fails a poll).
    #[cfg(unix)]
    fn persist_external(&self) {
        let Some(path) = &self.external_state else {
            return;
        };
        let rows: Vec<ObservedExternal> = self.prev_external.values().cloned().collect();
        let Ok(body) = serde_json::to_vec_pretty(&rows) else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        if let Err(error) = std::fs::create_dir_all(parent) {
            tracing::warn!("could not create {}: {error}", parent.display());
            return;
        }
        let temp = path.with_extension(format!("tmp.{}", std::process::id()));
        if let Err(error) = std::fs::write(&temp, &body) {
            tracing::warn!("could not write external Session state: {error}");
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600));
        }
        if let Err(error) = std::fs::rename(&temp, path) {
            tracing::warn!("could not publish external Session state: {error}");
        }
    }

    /// Attach the Agent's Session Activity coordinator (#3800).
    ///
    /// Without one the watcher publishes Session inventory only; with one it
    /// refreshes the Activity projection after every **successful** tmux
    /// enumeration. A failed enumeration is never passed on as an empty
    /// inventory — that would retire every Pane's activity.
    pub fn with_activity(mut self, activity: Arc<SessionActivityCoordinator>) -> Self {
        self.activity = Some(activity);
        self
    }

    /// Refresh the coordinator from the Session list this poll already read.
    ///
    /// The Pane listing is a second query rather than derived from
    /// `SessionInfo`: only the active Pane's command is in the Session row, and
    /// aggregating "every actual Session Pane" needs all of them. Its failure
    /// keeps the previous Activity snapshot instead of manufacturing an empty
    /// one.
    async fn reconcile_activity(
        &self,
        sessions: &[SessionInfo],
    ) -> Option<Vec<SessionActivitySnapshot>> {
        let activity = self.activity.as_ref()?;
        let panes = match self.tmux.list_panes().await {
            Ok(panes) => panes,
            Err(error) => {
                warn!(
                    "Session Activity Pane enumeration failed; keeping the previous snapshot: {error:#}"
                );
                return None;
            }
        };
        let contexts = contexts_from_tmux(sessions, &panes);
        Some(activity.reconcile(&contexts).await)
    }

    /// Publish Activity levels that changed since the last successful enqueue.
    ///
    /// `force` is the full-resync path: every observed Session's current level
    /// is restated even when it is unchanged, because the Server may have lost
    /// its ephemeral projection. A refuseful enqueue leaves both the remembered
    /// level and the generation untouched, so the next poll retries the same
    /// value rather than claiming it was sent.
    fn publish_activity(
        &mut self,
        snapshots: &[SessionActivitySnapshot],
        force: bool,
    ) -> Result<()> {
        // A Session absent from this verified inventory has no level to keep.
        // The Server removes its row through the inventory's own update/gone
        // message, and a later appearance is a new observation.
        self.published_activity.retain(|name, _| {
            snapshots
                .iter()
                .any(|snapshot| &snapshot.session_name == name)
        });

        for snapshot in snapshots {
            let level = PublishedActivity::from(snapshot);
            if !force && self.published_activity.get(&snapshot.session_name) == Some(&level) {
                continue;
            }
            let generation = self
                .activity_generations
                .get(&snapshot.session_name)
                .copied()
                .unwrap_or(0)
                + 1;
            let observed_at_ms = i64::try_from(
                snapshot
                    .observed_at
                    .unwrap_or_else(SystemTime::now)
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis(),
            )
            .unwrap_or(i64::MAX);
            let payload = AgentSessionActivityPayload {
                agent_id: self.handle.agent_id().to_string(),
                session_name: snapshot.session_name.clone(),
                instance_id: snapshot.session_instance_id.clone(),
                server_instance_id: None,
                epoch: self.activity_epoch.clone(),
                generation,
                state: snapshot.state.as_str().to_string(),
                attention: snapshot
                    .attention
                    .map(|attention| attention.as_str().to_string()),
                capability_id: snapshot.capability_id.clone(),
                observed_at_ms,
            };
            self.handle
                .send_session_activity(&snapshot.session_name, payload)?;
            debug!(
                session = %snapshot.session_name,
                state = snapshot.state.as_str(),
                generation,
                "published Session Activity level"
            );
            self.activity_generations
                .insert(snapshot.session_name.clone(), generation);
            self.published_activity
                .insert(snapshot.session_name.clone(), level);
        }
        Ok(())
    }

    /// Get a handle that can be used to shut down this watcher.
    pub fn shutdown_handle(&self) -> SessionWatcherShutdownHandle {
        SessionWatcherShutdownHandle {
            tx: self.shutdown_tx.clone(),
        }
    }

    /// Run the session watcher loop until shutdown is signalled.
    pub async fn run(mut self) -> Result<()> {
        let mut ticker = tokio::time::interval(self.poll_interval);
        // Skip the immediate first tick.
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if let Err(e) = self.poll_and_sync().await {
                        error!("Session watcher poll error: {:#}", e);
                    }
                }
                _ = self.shutdown_rx.recv() => {
                    debug!("Session watcher shutting down");
                    break;
                }
            }
        }

        Ok(())
    }

    /// Poll tmux for the current session list and send updates for any changes.
    async fn poll_and_sync(&mut self) -> Result<()> {
        // If the supervisor reconnected, the server-side session registry was
        // wiped.  Instead of the previous "gone-all + rebuild" approach (which
        // could leave the registry empty when a second disconnection happened
        // mid-sync), we send a full idempotent snapshot:
        //   1. Re-report every session that currently exists (server does an
        //      upsert, so duplicate updates are harmless).
        //   2. Mark any previously-known sessions that no longer exist as gone.
        // This guarantees eventual consistency even across rapid reconnect cycles.
        if let Some(sync_token) = self.handle.sync_needed_token() {
            debug!("Full session re-sync triggered after reconnection");

            // A failed enumeration is not an observed empty Session list. The
            // reconnect intent stays set and `prev_sessions` is untouched, so
            // the next poll retries the full re-sync instead of telling the
            // Server that every live Session disappeared (#2804).
            let current_sessions = match self.tmux.list_sessions().await {
                Ok(sessions) => sessions,
                Err(e) => {
                    warn!(
                        "Session enumeration failed during full re-sync; keeping the previous \
                         snapshot and retrying next poll: {:#}",
                        e
                    );
                    return Ok(());
                }
            };

            // Activity is Agent-local and does not depend on the current
            // reconnect intent; refresh it from this verified enumeration
            // before publication, which may still fail and retry.
            let activity = self.reconcile_activity(&current_sessions).await;

            // Successful enumeration is not a completed re-sync. Every frame
            // must be accepted by the outbound owner before the intent is
            // satisfied: a failed enqueue leaves `prev_sessions` untouched, and
            // a later poll re-derives the whole snapshot. An accepted frame is
            // enqueued, not proof of remote receipt (#2976).
            for session in &current_sessions {
                if let Err(e) = self.send_update(session).await {
                    warn!(
                        "Session publication failed during full re-sync; keeping the reconnect \
                         intent and retrying next poll: {:#}",
                        e
                    );
                    return Ok(());
                }
            }

            // Mark sessions that disappeared while we were disconnected. A
            // refused removal must be retried too; otherwise a Session known to
            // be gone could stay visible on the Server while the intent was
            // consumed (#2976).
            let mut gone_failure = None;
            for name in self.prev_sessions.keys() {
                if !current_sessions.iter().any(|s| s.name == *name) {
                    debug!("Reporting stale session as gone: {}", name);
                    if let Err(e) = self.send_gone(name) {
                        gone_failure = Some(e);
                        break;
                    }
                }
            }
            if let Some(e) = gone_failure {
                warn!(
                    "Removal publication failed during full re-sync; keeping the reconnect \
                     intent and retrying next poll: {:#}",
                    e
                );
                return Ok(());
            }

            // The Server's Activity projection is ephemeral, so a full re-sync
            // restates every level even when it is unchanged. Publish primary
            // Activity before the bounded external pass so primary state is
            // never delayed by an unresponsive external server (#4832).
            if let Some(activity) = activity {
                let now_ms = chrono::Utc::now().timestamp_millis();
                self.event_producer
                    .reconcile_activity_snapshots(&activity, now_ms);
                if let Err(e) = self.publish_activity(&activity, true) {
                    warn!(
                        "Session Activity publication failed during full re-sync; keeping the \
                         reconnect intent and retrying next poll: {:#}",
                        e
                    );
                    return Ok(());
                }
            }

            // External servers are re-stated from their own verified
            // enumerations within the single configured global budget (#4832).
            // A server that cannot be asked or is skipped keeps its previous
            // rows rather than being published as gone; that is not a
            // completed snapshot, so the reconnect intent stays owed and the
            // whole pass is retried next poll.
            #[cfg(unix)]
            let external_failed = match self.sync_external(true).await {
                Ok(()) => false,
                Err(e) => {
                    warn!(
                        "External inventory was incomplete during full re-sync; keeping the \
                         reconnect intent and retrying next poll: {:#}",
                        e
                    );
                    true
                }
            };

            // An incomplete external inventory still leaves the reconnect
            // intent owed, so the next poll retries the full pass.
            #[cfg(unix)]
            if external_failed {
                return Ok(());
            }

            // Only the exact request observed before enumeration may be
            // satisfied. A reconnect or refused publish that arrived while this
            // snapshot was being published is newer and keeps the intent owed.
            if !self.handle.clear_sync_needed_if(sync_token) {
                debug!(
                    "A newer full re-sync request arrived during this snapshot; keeping it \
                     pending for the next poll"
                );
            }

            // Rebuild the local cache from the current tmux state.
            self.prev_sessions.clear();
            for session in &current_sessions {
                self.prev_sessions
                    .insert(session.name.clone(), session.clone());
            }
            if let Some(ref obs) = self.coding_agent_observer {
                obs.notify_reconcile_all("reconnect");
            }
            return Ok(());
        }

        // Normal incremental poll: skip when not connected so we don't
        // accumulate stale messages in the outbox.  The full re-sync above
        // runs on the first poll after reconnection.
        if !self.handle.is_connected() {
            debug!("Skipping session poll — not connected to server");
            return Ok(());
        }

        // Same distinction as the full re-sync: `Err` says tmux could not be
        // asked, not that it answered with no Sessions. Retain the previous
        // snapshot and send nothing; a later successful poll converges.
        let current_sessions = match self.tmux.list_sessions().await {
            Ok(sessions) => sessions,
            Err(e) => {
                warn!(
                    "Session enumeration failed; keeping the previous snapshot: {:#}",
                    e
                );
                return Ok(());
            }
        };

        // Build a map of current sessions for easy lookup.
        let mut current_map: HashMap<String, SessionInfo> = HashMap::new();
        for session in &current_sessions {
            current_map.insert(session.name.clone(), session.clone());
        }

        // Detect new sessions and changed sessions.
        let now_ms = chrono::Utc::now().timestamp_millis();
        for (name, current) in &current_map {
            match self.prev_sessions.get(name) {
                None => {
                    // New session detected.
                    debug!("New session detected: {}", name);
                    if let Some(inst) = current.instance_id.as_deref() {
                        self.event_producer.observe_session_started(
                            name,
                            inst,
                            current.server_instance_id.as_deref(),
                            current.native_session_id.as_deref(),
                            now_ms,
                        );
                    }
                    self.send_update(current).await?;
                    if let Some(ref obs) = self.coding_agent_observer {
                        obs.notify_session_changed(name);
                    }
                }
                Some(prev) => {
                    if prev.instance_id != current.instance_id {
                        if let Some(old_inst) = prev.instance_id.as_deref() {
                            self.event_producer.observe_session_terminated(
                                name,
                                old_inst,
                                prev.server_instance_id.as_deref(),
                                prev.native_session_id.as_deref(),
                                now_ms,
                            );
                        }
                        if let Some(new_inst) = current.instance_id.as_deref() {
                            self.event_producer.observe_session_started(
                                name,
                                new_inst,
                                current.server_instance_id.as_deref(),
                                current.native_session_id.as_deref(),
                                now_ms,
                            );
                        }
                        if let Some(ref obs) = self.coding_agent_observer {
                            obs.notify_session_changed(name);
                        }
                    }
                    // Check if anything changed.
                    if session_changed(prev, current) {
                        debug!("Session changed: {}", name);
                        self.send_update(current).await?;
                        if let Some(ref obs) = self.coding_agent_observer {
                            obs.notify_session_changed(name);
                        }
                    }
                }
            }
        }

        // Detect removed sessions.
        for (name, prev) in &self.prev_sessions {
            if !current_map.contains_key(name) {
                debug!("Session removed: {}", name);
                if let Some(old_inst) = prev.instance_id.as_deref() {
                    self.event_producer.observe_session_terminated(
                        name,
                        old_inst,
                        prev.server_instance_id.as_deref(),
                        prev.native_session_id.as_deref(),
                        now_ms,
                    );
                }
                // Send a "removed" update with status "gone".
                self.handle.send_session_update(
                    name,
                    "gone",
                    0,
                    0,
                    None,
                    crate::connection::SessionUpdateIdentity::default(),
                )?;
                if let Some(ref obs) = self.coding_agent_observer {
                    obs.notify_reconcile_all("session_removed");
                }
            }
        }

        // Activity is published **after** primary inventory (#4291) and
        // **before** the bounded external pass (#4832), so primary state is
        // never delayed by an unresponsive external server.
        if let Some(activity) = self.reconcile_activity(&current_sessions).await {
            self.event_producer
                .reconcile_activity_snapshots(&activity, now_ms);
            if let Err(e) = self.publish_activity(&activity, false) {
                // Not recorded as sent, so the next poll retries this level.
                warn!(
                    "Session Activity publication failed; retrying next poll: {:#}",
                    e
                );
            }
        }

        // Per-server external inventory, bounded globally and isolated per
        // server (#4601, #4832). A failure or budget skip never removes
        // another server's rows; the next poll rotates and retries.
        #[cfg(unix)]
        if let Err(e) = self.sync_external(false).await {
            warn!("External inventory was incomplete; retrying next poll: {e:#}");
        }

        // Update the previous sessions map.
        self.prev_sessions = current_map;

        Ok(())
    }

    /// Send a session update to the server.
    async fn send_update(&self, session: &SessionInfo) -> Result<()> {
        self.handle.send_session_update(
            &session.name,
            session_status(session),
            session.window_count,
            session.attached_clients,
            session.foreground_command.as_deref(),
            crate::connection::SessionUpdateIdentity {
                instance_id: session.instance_id.as_deref(),
                // The primary watcher reports no server scope until the
                // per-server inventory slice lands (#4601).
                parent: session.parent.as_ref(),
                ..crate::connection::SessionUpdateIdentity::default()
            },
        )?;

        Ok(())
    }

    /// Report a Session that no longer exists in tmux as gone.
    fn send_gone(&self, name: &str) -> Result<()> {
        self.handle.send_session_update(
            name,
            "gone",
            0,
            0,
            None,
            crate::connection::SessionUpdateIdentity::default(),
        )
    }

    /// Publish per-server external inventory (#4601).
    ///
    /// Each admitted server is enumerated on its own and its result is
    /// authoritative for that server only. A failed query never removes a
    /// row: the previous observation stays and the next poll retries. A
    /// server that is no longer admitted loses visibility, which is not a
    /// Session kill.
    #[cfg(unix)]
    async fn sync_external(&mut self, full: bool) -> Result<()> {
        let Some(registry) = self.discovery.clone() else {
            return Ok(());
        };
        let agent_id = self.handle.agent_id().to_string();
        let admitted = registry.admitted_external_servers();
        let admitted_ids: std::collections::HashSet<String> = admitted
            .iter()
            .map(|record| record.instance_id.as_str().to_string())
            .collect();
        let known: std::collections::HashMap<String, crate::tmux::discovery::ServerRecord> =
            registry
                .known_external_servers()
                .into_iter()
                .map(|record| (record.instance_id.as_str().to_string(), record))
                .collect();
        let mut failure: Option<anyhow::Error> = None;
        let mut enumerated_ok: std::collections::HashSet<String> = std::collections::HashSet::new();

        // Only verified retirement or unenrollment removes rows from the
        // Server. A known-but-unavailable server keeps its previous rows: a
        // missing socket or failed query is not absence. A record the registry
        // no longer holds (evicted or from a previous process) keeps its rows
        // while its address is still enrolled; an address that left the
        // allowlist is unenrolled and its rows leave visibility.
        let removed: Vec<String> = self
            .prev_external
            .iter()
            .filter(|(_, row)| {
                if admitted_ids.contains(&row.server_instance_id) {
                    return false;
                }
                match known.get(&row.server_instance_id) {
                    // A verified retirement is removal. Any other known record
                    // keeps its rows only while its address is still enrolled;
                    // an address that left the allowlist is unenrolled.
                    Some(record) => {
                        record.state == crate::tmux::discovery::ServerState::Retired
                            || !registry.policy().is_enrolled_address(&row.session.socket)
                    }
                    None => !registry.policy().is_enrolled_address(&row.session.socket),
                }
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in removed {
            let Some(row) = self.prev_external.get(&key).cloned() else {
                continue;
            };
            match self.send_external_gone(&row) {
                Ok(()) => {
                    self.prev_external.remove(&key);
                }
                Err(error) => {
                    warn!(
                        server = %row.server_instance_id,
                        "external Session removal publication failed; retrying next poll: {error:#}"
                    );
                    failure = Some(error);
                }
            }
        }

        let pass = crate::tmux::external::list_all_bounded(
            &registry,
            &agent_id,
            &mut self.external_cursor,
        )
        .await;
        if !pass.skipped.is_empty() {
            warn!(
                skipped = pass.skipped.len(),
                budget_ms = pass.summary.budget_ms,
                duration_ms = pass.summary.duration_ms,
                "external inventory pass reached global budget; keeping previous rows for skipped servers"
            );
            failure = Some(anyhow::anyhow!(
                "external inventory pass budget exhausted with {} skipped server(s)",
                pass.skipped.len()
            ));
        }

        for (server_id, listed) in pass.results {
            let sessions = match listed {
                Ok(sessions) => sessions,
                Err(error) => {
                    // A query that did not answer is never "no Sessions".
                    warn!(
                        server = %server_id,
                        "external server inventory failed; keeping the previous rows: {error:#}"
                    );
                    failure = Some(error);
                    continue;
                }
            };

            let mut current: HashMap<String, ObservedExternal> = HashMap::new();
            let mut publish_failed = false;
            for session in sessions {
                let row = ObservedExternal {
                    key: session.session_id.clone(),
                    server_instance_id: server_id.clone(),
                    session,
                };
                let changed = full
                    || self
                        .prev_external
                        .get(&row.key)
                        .is_none_or(|previous| external_changed(previous, &row));
                if changed {
                    if let Err(error) = self.send_external_update(&row) {
                        warn!(
                            server = %server_id,
                            "external Session publication failed; keeping the previous rows: {error:#}"
                        );
                        publish_failed = true;
                        failure = Some(error);
                        break;
                    }
                }
                current.insert(row.key.clone(), row);
            }
            if publish_failed {
                continue;
            }

            // Only this server's complete answer proves its own rows absent.
            let gone: Vec<ObservedExternal> = self
                .prev_external
                .values()
                .filter(|row| {
                    row.server_instance_id == server_id && !current.contains_key(&row.key)
                })
                .cloned()
                .collect();
            let mut gone_failed = false;
            for row in gone {
                if let Err(error) = self.send_external_gone(&row) {
                    warn!(
                        server = %server_id,
                        "external Session removal publication failed; retrying next poll: {error:#}"
                    );
                    gone_failed = true;
                    failure = Some(error);
                    break;
                }
            }
            if gone_failed {
                continue;
            }

            self.prev_external
                .retain(|_, row| row.server_instance_id != server_id);
            self.prev_external.extend(current);
            enumerated_ok.insert(server_id);
        }

        // A full re-sync restates every row the Server may have lost —
        // including rows of an admitted server whose query failed above and
        // rows of a known-but-unavailable server. The caller keeps the sync
        // intent owed when this returns an error, so a failed restatement is
        // retried by the next full pass.
        if full {
            let kept: Vec<ObservedExternal> = self
                .prev_external
                .values()
                .filter(|row| !enumerated_ok.contains(&row.server_instance_id))
                .cloned()
                .collect();
            for row in kept {
                if let Err(error) = self.send_external_update(&row) {
                    warn!(
                        server = %row.server_instance_id,
                        "unavailable external row restatement failed; retrying next poll: {error:#}"
                    );
                    failure = Some(error);
                    break;
                }
            }
        }

        self.persist_external();
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    #[cfg(unix)]
    fn send_external_update(&self, row: &ObservedExternal) -> Result<()> {
        self.handle
            .send_session_inventory(crate::connection::SessionInventory {
                key: &row.key,
                session_name: &row.session.name,
                status: row.status(),
                window_count: row.session.window_count,
                attached_clients: row.session.attached_clients,
                foreground_command: row.session.foreground_command.as_deref(),
                identity: crate::connection::SessionUpdateIdentity {
                    instance_id: Some(&row.session.session_instance_id),
                    server_instance_id: Some(&row.session.server_instance_id),
                    native_session_id: Some(&row.session.native_session_id),
                    // An external Session is not created by Nession, so it
                    // never carries a declared parent (#4729/#4601).
                    parent: None,
                },
            })
    }

    #[cfg(unix)]
    fn send_external_gone(&self, row: &ObservedExternal) -> Result<()> {
        self.handle
            .send_session_inventory(crate::connection::SessionInventory {
                key: &row.key,
                session_name: &row.session.name,
                status: "gone",
                window_count: 0,
                attached_clients: 0,
                foreground_command: None,
                identity: crate::connection::SessionUpdateIdentity {
                    instance_id: Some(&row.session.session_instance_id),
                    server_instance_id: Some(&row.session.server_instance_id),
                    native_session_id: Some(&row.session.native_session_id),
                    // An external Session is not created by Nession, so it
                    // never carries a declared parent (#4729/#4601).
                    parent: None,
                },
            })
    }

    /// Get a snapshot of the currently tracked sessions (for testing).
    pub fn tracked_sessions(&self) -> &HashMap<String, SessionInfo> {
        &self.prev_sessions
    }
}

/// Check if a session has changed between polls by comparing key fields.
///
/// The instance identity is part of the comparison (#3399): a same-name tmux
/// Session can be killed and recreated between polls with every visible counter
/// unchanged, and the name then addresses another incarnation. Without the
/// identity, the incremental path never publishes the replacement and the
/// Server keeps serving the previous snapshot until an unrelated field moves or
/// a full reconnect resync happens.
///
/// `created_at` stays out on purpose: tmux can report a different creation
/// timestamp for an observation that is not a lifecycle change, and the
/// durable `instance_id` is the identity the Server binds Project membership
/// to (`#3082`).
fn session_changed(prev: &SessionInfo, current: &SessionInfo) -> bool {
    prev.window_count != current.window_count
        || prev.attached_clients != current.attached_clients
        || prev.width != current.width
        || prev.height != current.height
        || prev.foreground_command != current.foreground_command
        || instance_replaced(prev.instance_id.as_deref(), current.instance_id.as_deref())
}

/// Whether two observations prove the name now names another incarnation.
///
/// Only **two nonempty, different** identities do. A missing id is "not
/// stated", never "a different instance": a legacy Session, a provider that has
/// not been asked yet, or a partial enumeration must not be published as a
/// replacement (`#3399`). An id that appears or disappears is a change in what
/// the Agent can state, not proof that the tmux Session was recreated.
fn instance_replaced(prev: Option<&str>, current: Option<&str>) -> bool {
    match (prev, current) {
        (Some(prev), Some(current)) => prev != current,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn make_session(name: &str, attached: u32, windows: u32) -> SessionInfo {
        SessionInfo {
            name: name.to_string(),
            created_at: 1000,
            window_count: windows,
            attached_clients: attached,
            width: 80,
            height: 24,
            foreground_command: None,
            working_dir: None,
            instance_id: None,
            server_instance_id: None,
            native_session_id: None,
            metadata: None,
            parent: None,
        }
    }

    #[test]
    fn test_session_changed_detects_window_count_change() {
        let prev = make_session("test", 0, 1);
        let current = make_session("test", 0, 2);
        assert!(session_changed(&prev, &current));
    }

    #[test]
    fn test_session_changed_detects_attached_clients_change() {
        let prev = make_session("test", 0, 1);
        let current = make_session("test", 1, 1);
        assert!(session_changed(&prev, &current));
    }

    #[test]
    fn test_session_changed_detects_size_change() {
        let prev = make_session("test", 0, 1);
        let mut current = prev.clone();
        current.width = 120;
        current.height = 40;
        assert!(session_changed(&prev, &current));
    }

    #[test]
    fn test_session_changed_no_change() {
        let session = make_session("test", 1, 2);
        assert!(!session_changed(&session, &session));
    }

    #[test]
    fn test_session_changed_detects_foreground_command_change() {
        // A foreground command change is the whole point of carrying the field:
        // without it here, starting or leaving Claude Code never reaches the UI.
        let prev = make_session("test", 0, 1);
        let mut current = prev.clone();
        current.foreground_command = Some("claude".to_string());
        assert!(session_changed(&prev, &current));

        let mut back_to_shell = current.clone();
        back_to_shell.foreground_command = Some("bash".to_string());
        assert!(session_changed(&current, &back_to_shell));
    }

    #[test]
    fn test_session_changed_detects_instance_replacement() {
        // The defect (#3399): every visible counter can match while the name
        // now addresses a different tmux incarnation. The identity is the only
        // field that proves it.
        let mut prev = make_session("test", 1, 2);
        prev.instance_id = Some("instance-a".to_string());
        let current = {
            let mut s = prev.clone();
            s.instance_id = Some("instance-b".to_string());
            s
        };

        assert!(session_changed(&prev, &current));
    }

    #[test]
    fn test_session_changed_ignores_the_same_instance() {
        let mut prev = make_session("test", 1, 2);
        prev.instance_id = Some("instance-a".to_string());
        let current = prev.clone();

        assert!(!session_changed(&prev, &current));
    }

    #[test]
    fn test_session_changed_does_not_manufacture_identity_changes() {
        // A legacy Session has no identity, and an id that appears or
        // disappears is not proof of a replacement. Publishing one would
        // turn "the Agent cannot state it" into a fabricated lifecycle event.
        let legacy = make_session("test", 1, 2);
        let mut with_id = legacy.clone();
        with_id.instance_id = Some("instance-a".to_string());

        assert!(!session_changed(&legacy, &with_id));
        assert!(!session_changed(&with_id, &legacy));
        assert!(!session_changed(&legacy, &legacy));
    }

    #[test]
    fn test_session_changed_created_at_ignored() {
        // created_at differences should not trigger a change.
        let mut prev = make_session("test", 1, 2);
        let current = {
            let mut s = prev.clone();
            s.created_at = 9999;
            s
        };
        // created_at differs but nothing else.
        prev.created_at = 1000;
        assert!(!session_changed(&prev, &current));
    }
}

/// Enumeration-failure coverage (#2804).
///
/// These drive the real [`SessionWatcher`] against a manager whose injected
/// tmux binary the test owns, and read the ordered frames back from the
/// outbox the watcher publishes into — no mocked watcher and no mocked
/// `gone` semantics.
#[cfg(test)]
#[cfg(unix)]
mod enumeration_failure {
    use super::*;
    use crate::connection::outbox::OutboxFrames;
    use crate::session::activity::{
        ActivityLevel, ActivityState, SessionActivityContext, SessionActivityCoordinator,
        SessionActivityProvider, WorkloadClass,
    };
    use crate::test_support::{FakeTmux, FAKE_TIMEOUT};
    use crate::tmux::cmd::TmuxCmd;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
    use std::time::SystemTime;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    /// Point a manager at a binary that does not exist yet.
    ///
    /// The failure this models is an *error* from `list_sessions`, which is the
    /// only half a watcher can distinguish: a non-zero exit from tmux is
    /// already normalized by `TmuxOps::list_sessions` into an observed empty
    /// list (the idle-server policy), and that is the successful half. A
    /// missing binary makes the spawn itself fail, which the manager
    /// propagates as `Err`.
    fn manager_at(dir: &Path) -> SessionManager {
        let mut manager = SessionManager::new();
        manager.with_tmux_cmd(TmuxCmd::new(
            dir.join("tmux").to_string_lossy().into_owned(),
            dir.join("tmux.sock"),
        ));
        manager.with_timeouts(FAKE_TIMEOUT, FAKE_TIMEOUT, FAKE_TIMEOUT);
        manager
    }

    pub(super) fn watcher_at(dir: &Path) -> (SessionWatcher, ServerClientHandle, OutboxFrames) {
        let (handle, frames) = ServerClientHandle::test_handle(true);
        let watcher = SessionWatcher::new(handle.clone(), Arc::new(manager_at(dir)), 5);
        (watcher, handle, frames)
    }

    /// Make the next query fail (`Err`), the state a transient tmux failure
    /// reaches the watcher as.
    fn fail_listing(dir: &Path) {
        let bin = dir.join("tmux");
        if bin.exists() {
            if let Err(e) = std::fs::remove_file(&bin) {
                panic!("remove the injected tmux binary: {e}");
            }
        }
    }

    /// Install a fake tmux whose successful answer lists exactly `sessions`.
    pub(super) fn listing(dir: &Path, sessions: &[&str]) {
        let mut script = String::new();
        for name in sessions {
            script.push_str(&format!(
                "printf '%s\\n' '{name}||||1000|1|0|80|24|/tmp|bash'\n"
            ));
        }
        FakeTmux::new(dir, &script);
    }

    /// Install a fake tmux whose successful answer lists one Session with a
    /// nonempty durable instance identity (#3399).
    pub(super) fn listing_with_instance(dir: &Path, name: &str, instance_id: &str) {
        FakeTmux::new(
            dir,
            &format!("printf '%s\\n' '{name}|{instance_id}|||1000|1|0|80|24|/tmp|bash'\n"),
        );
    }

    /// Drain every pending frame as `(session_name, status)`.
    pub(super) fn updates(frames: &mut OutboxFrames) -> Vec<(String, String)> {
        updates_with_instance(frames)
            .into_iter()
            .map(|(name, status, _)| (name, status))
            .collect()
    }

    /// Drain every pending frame as `(session_name, status, instance_id)`.
    ///
    /// The identity is read from the same `instance_id` payload field the
    /// Server's `server.agent.session-update` handler consumes, so a watcher
    /// test can assert the Agent→Server seam itself rather than only that
    /// *some* update was published (#3399).
    pub(super) fn updates_with_instance(
        frames: &mut OutboxFrames,
    ) -> Vec<(String, String, Option<String>)> {
        let mut updates = Vec::new();
        while let Some(frame) = frames.try_next() {
            let WsMessage::Text(text) = frame else {
                panic!("expected a text frame, got {frame:?}");
            };
            let parsed: serde_json::Value = match serde_json::from_str(&text) {
                Ok(parsed) => parsed,
                Err(e) => panic!("a session update is JSON: {e}"),
            };
            let Some(payload) = parsed.get("payload") else {
                panic!("a session update carries a payload: {parsed}");
            };
            let Some(name) = payload
                .get("session_name")
                .and_then(serde_json::Value::as_str)
            else {
                panic!("a session update names its session: {parsed}");
            };
            let Some(status) = payload.get("status").and_then(serde_json::Value::as_str) else {
                panic!("a session update states its status: {parsed}");
            };
            let instance_id = payload
                .get("instance_id")
                .and_then(serde_json::Value::as_str)
                .map(std::string::ToString::to_string);
            updates.push((name.to_string(), status.to_string(), instance_id));
        }
        updates
    }

    /// A provider that records each probe and answers one static idle level.
    struct CountingProvider {
        probes: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl SessionActivityProvider for CountingProvider {
        fn id(&self) -> &'static str {
            "fixture-shell"
        }

        fn class(&self) -> WorkloadClass {
            WorkloadClass::GenericShell
        }

        async fn probe(
            &self,
            _context: &SessionActivityContext,
        ) -> anyhow::Result<Option<ActivityLevel>> {
            self.probes.fetch_add(1, Ordering::Relaxed);
            Ok(Some(ActivityLevel {
                state: ActivityState::Idle,
                attention: None,
                workload_ref: None,
                source_generation: 1,
                observed_at: SystemTime::now(),
            }))
        }
    }

    /// A fake tmux that answers both listings, so the activity refresh can be
    /// driven without a real server.
    const ACTIVITY_LISTING: &str = "\
case \"$1\" in\n\
list-sessions)\n\
  case \"$3\" in\n\
    '#{session_id}|#{session_name}') printf '%s\\n' '$0|dev' ;;\n\
    *) printf '%s\\n' 'dev|inc-1|||1000|1|0|80|24|/tmp|bash' ;;\n\
  esac ;;\n\
list-panes) printf '%s\\n' '$0|@1|1|%1|0|123|/dev/ttys001|0|1|1|bash|w' ;;\n\
esac\n";

    #[tokio::test]
    async fn the_watcher_refreshes_activity_only_from_a_successful_pane_enumeration() {
        let dir = tempfile::tempdir().expect("tempdir");
        FakeTmux::new(dir.path(), ACTIVITY_LISTING);
        let (handle, _frames) = ServerClientHandle::test_handle(true);
        let probes = Arc::new(AtomicUsize::new(0));
        let activity = SessionActivityCoordinator::new(
            "agent-a",
            vec![Arc::new(CountingProvider {
                probes: Arc::clone(&probes),
            })],
        )
        .expect("one provider composes");
        let mut watcher = SessionWatcher::new(handle, Arc::new(manager_at(dir.path())), 5)
            .with_activity(Arc::clone(&activity));

        watcher.poll_and_sync().await.expect("initial poll");
        let snapshot = activity.snapshot("dev").expect("the Session is observed");
        assert_eq!(snapshot.session_instance_id, "inc-1");
        assert_eq!(snapshot.state, ActivityState::Idle);
        assert_eq!(probes.load(Ordering::Relaxed), 1);

        // A failed Pane enumeration must keep the previous projection rather
        // than reading as an observed empty inventory.
        FakeTmux::new(
            dir.path(),
            "if [ \"$1\" = list-panes ]; then echo 'boom' >&2; exit 1; fi\n\
             printf '%s\\n' 'dev|inc-1|||1000|1|0|80|24|/tmp|bash'\n",
        );
        watcher
            .poll_and_sync()
            .await
            .expect("poll with failed panes");
        assert_eq!(
            activity.snapshot("dev").map(|snapshot| snapshot.state),
            Some(ActivityState::Idle),
            "the previous activity survives a failed Pane enumeration"
        );
        assert_eq!(
            probes.load(Ordering::Relaxed),
            1,
            "a failed enumeration does not probe providers with invented facts"
        );

        // An observed empty inventory retires the Session's activity.
        FakeTmux::new(dir.path(), "exit 0\n");
        watcher.poll_and_sync().await.expect("empty poll");
        assert!(
            activity.snapshot("dev").is_none(),
            "a Session absent from the verified inventory has no activity"
        );
    }

    /// A provider whose level a test can change between polls.
    struct SwitchableProvider {
        state: Arc<AtomicU8>,
        sequence: AtomicU64,
    }

    #[async_trait::async_trait]
    impl SessionActivityProvider for SwitchableProvider {
        fn id(&self) -> &'static str {
            "fixture-shell"
        }

        fn class(&self) -> WorkloadClass {
            WorkloadClass::GenericShell
        }

        async fn probe(
            &self,
            _context: &SessionActivityContext,
        ) -> anyhow::Result<Option<ActivityLevel>> {
            let state = if self.state.load(Ordering::Relaxed) == 0 {
                ActivityState::Idle
            } else {
                ActivityState::Working
            };
            Ok(Some(ActivityLevel {
                state,
                attention: None,
                workload_ref: Some("fixture".to_string()),
                source_generation: self.sequence.fetch_add(1, Ordering::Relaxed) + 1,
                observed_at: SystemTime::now(),
            }))
        }
    }

    /// Drain every pending frame as `(msg_type, payload)`.
    pub(super) fn drain_frames(frames: &mut OutboxFrames) -> Vec<(String, serde_json::Value)> {
        let mut drained = Vec::new();
        while let Some(frame) = frames.try_next() {
            let WsMessage::Text(text) = frame else {
                continue;
            };
            let parsed: serde_json::Value = serde_json::from_str(&text).expect("frame JSON");
            let msg_type = parsed
                .get("msg_type")
                .and_then(serde_json::Value::as_str)
                .expect("a frame states its message type")
                .to_string();
            let payload = parsed
                .get("payload")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            drained.push((msg_type, payload));
        }
        drained
    }

    pub(super) fn of_kind<'a>(
        drained: &'a [(String, serde_json::Value)],
        msg_type: &str,
    ) -> Vec<&'a serde_json::Value> {
        drained
            .iter()
            .filter(|(kind, _)| kind == msg_type)
            .map(|(_, payload)| payload)
            .collect()
    }

    #[tokio::test]
    async fn activity_is_published_on_change_and_restated_by_a_full_resync() {
        let dir = tempfile::tempdir().expect("tempdir");
        FakeTmux::new(dir.path(), ACTIVITY_LISTING);
        let (handle, mut frames) = ServerClientHandle::test_handle(true);
        let state = Arc::new(AtomicU8::new(1));
        let activity = SessionActivityCoordinator::new(
            "agent-a",
            vec![Arc::new(SwitchableProvider {
                state: Arc::clone(&state),
                sequence: AtomicU64::new(0),
            })],
        )
        .expect("one provider composes");
        let mut watcher = SessionWatcher::new(handle.clone(), Arc::new(manager_at(dir.path())), 5)
            .with_activity(activity);

        watcher.poll_and_sync().await.expect("initial poll");
        let drained = drain_frames(&mut frames);
        let published = of_kind(&drained, "server.agent.session-activity");
        assert_eq!(
            published.len(),
            1,
            "the first level is published: {published:?}"
        );
        assert_eq!(published[0]["state"], "working");
        assert_eq!(published[0]["instance_id"], "inc-1");
        assert_eq!(published[0]["capability_id"], "fixture-shell");
        assert_eq!(published[0]["generation"], 1);
        assert!(
            published[0]["epoch"]
                .as_str()
                .is_some_and(|epoch| !epoch.is_empty()),
            "the Agent epoch fences a restarted process: {published:?}"
        );
        assert_eq!(
            of_kind(&drained, "server.agent.session-update").len(),
            1,
            "the inventory is published on its own key beside the level"
        );

        // The same level is a level, not a change: no second frame.
        watcher.poll_and_sync().await.expect("unchanged poll");
        assert!(
            of_kind(&drain_frames(&mut frames), "server.agent.session-activity").is_empty(),
            "an unchanged level is not republished"
        );

        // A real change is published with the next generation.
        state.store(0, Ordering::Relaxed);
        watcher.poll_and_sync().await.expect("changed poll");
        let drained = drain_frames(&mut frames);
        let published = of_kind(&drained, "server.agent.session-activity");
        assert_eq!(published.len(), 1);
        assert_eq!(published[0]["state"], "idle");
        assert_eq!(published[0]["generation"], 2);

        // A full re-sync restates the current level even though it did not
        // change, because the Server's projection is ephemeral.
        handle.mark_sync_needed();
        watcher.poll_and_sync().await.expect("resync poll");
        let drained = drain_frames(&mut frames);
        let published = of_kind(&drained, "server.agent.session-activity");
        assert_eq!(published.len(), 1, "the resync restates every level");
        assert_eq!(published[0]["state"], "idle");
        assert_eq!(published[0]["generation"], 3);
    }

    // -----------------------------------------------------------------------
    // Initial inventory/Activity admission ordering (#4291).
    //
    // These are the isolated Server+Agent protocol Cases: the real watcher and
    // the real bounded outbox produce the frames, and the real Server
    // `SessionRegistry` (a dev-dependency, as in `peer_registry`'s tests)
    // consumes them in a controlled delivery order. No socket, no tmux server,
    // no timing — the adverse Activity-before-inventory order is forced, not
    // sampled from HashMap iteration.
    // -----------------------------------------------------------------------

    use nession_protocol::contracts::session::v1::SessionActivityView;
    use nession_server::registry::{
        SessionInfo as ServerSessionInfo, SessionRegistry, SessionStatus,
    };

    /// A fresh Server registry over its own in-memory database.
    async fn server_registry() -> SessionRegistry {
        let db = Arc::new(
            nession_server::db::Database::new(":memory:")
                .await
                .expect("in-memory Server database"),
        );
        SessionRegistry::new(db)
    }

    /// Consume one drained frame exactly as the Server's handlers do: an
    /// inventory update admits/replaces the row (or removes it on `gone`), and
    /// an Activity level goes through the fenced `update_activity` admission.
    async fn apply_frame(reg: &SessionRegistry, kind: &str, payload: &serde_json::Value) {
        let agent_id = payload["agent_id"].as_str().expect("frame names its agent");
        let session_name = payload["session_name"]
            .as_str()
            .expect("frame names its session");
        let session_id = format!("{agent_id}:{session_name}");
        match kind {
            "server.agent.session-update" => {
                let status = payload["status"]
                    .as_str()
                    .expect("update states its status");
                if status == "gone" {
                    reg.remove(&session_id).await;
                    return;
                }
                let status = match status {
                    "active" => SessionStatus::Active,
                    "detached" => SessionStatus::Detached,
                    other => panic!("unexpected inventory status {other}"),
                };
                reg.update_session(ServerSessionInfo {
                    session_id,
                    agent_id: agent_id.to_string(),
                    session_name: session_name.to_string(),
                    status,
                    window_count: u32::try_from(payload["window_count"].as_u64().unwrap_or(0))
                        .unwrap_or(0),
                    attached_clients: u32::try_from(
                        payload["attached_clients"].as_u64().unwrap_or(0),
                    )
                    .unwrap_or(0),
                    foreground_command: payload["foreground_command"].as_str().map(str::to_string),
                    working_dir: None,
                    instance_id: payload["instance_id"].as_str().map(str::to_string),
                    server_instance_id: None,
                    native_session_id: None,
                    // The state wire carries the parent when the Agent knows
                    // it; this fixture only needs a complete row.
                    parent: None,
                    metadata: None,
                    activity: None,
                    activity_epoch: None,
                    activity_generation: 0,
                    created_at: chrono::Utc::now(),
                    last_activity: chrono::Utc::now(),
                })
                .await;
            }
            "server.agent.session-activity" => {
                let view = SessionActivityView {
                    state: payload["state"]
                        .as_str()
                        .expect("level states its state")
                        .to_string(),
                    attention: payload["attention"].as_str().map(str::to_string),
                    capability_id: payload["capability_id"].as_str().map(str::to_string),
                    observed_at_ms: payload["observed_at_ms"].as_i64().unwrap_or(0),
                };
                reg.update_activity(
                    agent_id,
                    session_name,
                    nession_server::registry::session::ActivityFence {
                        instance_id: payload["instance_id"]
                            .as_str()
                            .expect("level names its incarnation"),
                        server_instance_id: None,
                    },
                    payload["epoch"].as_str().expect("level names its epoch"),
                    payload["generation"]
                        .as_u64()
                        .expect("level names its generation"),
                    view,
                )
                .await;
            }
            other => panic!("unexpected frame kind {other}"),
        }
    }

    /// Force the adverse delivery order deterministically: every Activity
    /// frame reaches the Server before any inventory frame — the ordering the
    /// unordered outbox selection permitted (#4291 reproduction step 3). The
    /// partition is stable, so frames of one kind keep their drain order.
    fn activity_first(
        drained: Vec<(String, serde_json::Value)>,
    ) -> Vec<(String, serde_json::Value)> {
        let (mut levels, mut inventory): (Vec<_>, Vec<_>) = drained
            .into_iter()
            .partition(|(kind, _)| kind == "server.agent.session-activity");
        levels.append(&mut inventory);
        levels
    }

    /// A watcher over the one-Session activity listing, with a stable
    /// `working` provider level.
    fn working_watcher(dir: &Path) -> (SessionWatcher, ServerClientHandle, OutboxFrames) {
        FakeTmux::new(dir, ACTIVITY_LISTING);
        let (handle, frames) = ServerClientHandle::test_handle(true);
        let activity = SessionActivityCoordinator::new(
            "agent-a",
            vec![Arc::new(SwitchableProvider {
                state: Arc::new(AtomicU8::new(1)),
                sequence: AtomicU64::new(0),
            })],
        )
        .expect("one provider composes");
        let watcher = SessionWatcher::new(handle.clone(), Arc::new(manager_at(dir)), 5)
            .with_activity(activity);
        (watcher, handle, frames)
    }

    /// The producer half of the ordering invariant: a newly discovered
    /// Session's inventory frame is enqueued — and therefore drains — before
    /// its Activity level, even though the level is observed in the same poll.
    #[tokio::test]
    async fn a_new_sessions_inventory_is_enqueued_before_its_activity_level() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut watcher, _handle, mut frames) = working_watcher(dir.path());

        watcher.poll_and_sync().await.expect("initial poll");
        let drained = drain_frames(&mut frames);
        let inventory = drained
            .iter()
            .position(|(kind, _)| kind == "server.agent.session-update")
            .expect("the inventory is published");
        let level = drained
            .iter()
            .position(|(kind, _)| kind == "server.agent.session-activity")
            .expect("the level is published");
        assert!(
            inventory < level,
            "the admission frame must precede the level in delivery order: {drained:?}"
        );
    }

    /// #4291 SC-01: force Activity-before-inventory delivery for a newly
    /// discovered Session and prove the final Server Activity equals the
    /// Agent's stable level — no further poll, no workload change, no
    /// reconnect. Stale incarnation and generation updates remain rejected.
    ///
    /// Fails on the original defect: the Server refused the early level, the
    /// inventory admitted the row without it, and the watcher remembered the
    /// level as published, so the Session stayed `unknown` indefinitely.
    #[tokio::test]
    async fn sc01_activity_forced_before_inventory_converges_to_the_agents_stable_level() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut watcher, _handle, mut frames) = working_watcher(dir.path());

        // The first successful poll discovers the Session; the Server does not
        // have its inventory row yet.
        watcher.poll_and_sync().await.expect("initial poll");
        let drained = drain_frames(&mut frames);
        assert_eq!(of_kind(&drained, "server.agent.session-update").len(), 1);
        let levels = of_kind(&drained, "server.agent.session-activity");
        assert_eq!(levels.len(), 1);
        assert_eq!(levels[0]["state"], "working");
        let published_level = levels[0].clone();

        // Force the adverse delivery order: Activity reaches the real Server
        // registry before the inventory frame.
        let reg = server_registry().await;
        for (kind, payload) in activity_first(drained) {
            apply_frame(&reg, &kind, &payload).await;
        }

        // The final projection equals the Agent's stable level, converged at
        // the inventory admission itself.
        let stored = reg
            .get("test-agent:dev")
            .await
            .expect("the row is admitted");
        let level = stored.activity.expect("the level converged at admission");
        assert_eq!(level.state, "working");
        assert_eq!(level.capability_id.as_deref(), Some("fixture-shell"));
        assert_eq!(stored.activity_generation, 1);
        assert_eq!(stored.instance_id.as_deref(), Some("inc-1"));
        let recency = stored.last_activity;

        // A stale incarnation is still refused, however new its generation.
        let mut stale_incarnation = published_level.clone();
        stale_incarnation["instance_id"] = serde_json::json!("inc-2");
        stale_incarnation["generation"] = serde_json::json!(9);
        apply_frame(&reg, "server.agent.session-activity", &stale_incarnation).await;
        // A duplicate/older generation in the same epoch is still refused.
        let mut stale_generation = published_level.clone();
        stale_generation["state"] = serde_json::json!("idle");
        apply_frame(&reg, "server.agent.session-activity", &stale_generation).await;

        let stored = reg.get("test-agent:dev").await.unwrap();
        assert_eq!(stored.activity.unwrap().state, "working");
        assert_eq!(stored.activity_generation, 1);
        assert_eq!(
            stored.last_activity, recency,
            "activity is not Session interaction recency"
        );
    }

    /// #4291 SC-02: unchanged Activity is not repeatedly broadcast during
    /// normal polling, and a full reconnect re-sync restores both inventory
    /// and Activity under reordered/coalesced pending frames — even when the
    /// delivery order is again forced Activity-first.
    #[tokio::test]
    async fn sc02_unchanged_activity_is_silent_and_a_reconnect_resync_restores_both_projections() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut watcher, handle, mut frames) = working_watcher(dir.path());

        watcher.poll_and_sync().await.expect("initial poll");
        let reg = server_registry().await;
        for (kind, payload) in activity_first(drain_frames(&mut frames)) {
            apply_frame(&reg, &kind, &payload).await;
        }
        assert_eq!(
            reg.get("test-agent:dev")
                .await
                .unwrap()
                .activity
                .unwrap()
                .state,
            "working"
        );

        // Unchanged polls broadcast neither inventory nor Activity.
        for _ in 0..3 {
            watcher.poll_and_sync().await.expect("unchanged poll");
            assert!(
                drain_frames(&mut frames).is_empty(),
                "an unchanged Session is silent on both keys"
            );
        }

        // Reconnect: the Server wipes the Agent's rows (offline grace /
        // re-registration) and the supervisor marks the full re-sync intent.
        reg.remove_by_agent("test-agent").await;
        assert!(reg.get("test-agent:dev").await.is_none());
        handle.mark_sync_needed();

        // Two re-sync passes coalesce into one pending frame per key before
        // the writer drains — the reordered/coalesced pending frames the
        // criterion names.
        watcher.poll_and_sync().await.expect("first resync poll");
        handle.mark_sync_needed();
        watcher.poll_and_sync().await.expect("second resync poll");
        assert!(!handle.is_sync_needed());
        let drained = drain_frames(&mut frames);
        assert_eq!(
            of_kind(&drained, "server.agent.session-update").len(),
            1,
            "the inventory coalesced to one frame"
        );
        let levels = of_kind(&drained, "server.agent.session-activity");
        assert_eq!(levels.len(), 1, "the Activity coalesced to one frame");
        assert_eq!(levels[0]["state"], "working");
        assert_eq!(
            levels[0]["generation"], 3,
            "the newest restatement survived the supersession"
        );

        // Deliver in the adverse order again: both projections are restored.
        for (kind, payload) in activity_first(drained) {
            apply_frame(&reg, &kind, &payload).await;
        }
        let stored = reg.get("test-agent:dev").await.expect("inventory restored");
        assert_eq!(stored.instance_id.as_deref(), Some("inc-1"));
        assert_eq!(stored.activity.expect("Activity restored").state, "working");
        assert_eq!(stored.activity_generation, 3);

        // Settled: the next incremental poll is silent again.
        watcher.poll_and_sync().await.expect("settled poll");
        assert!(drain_frames(&mut frames).is_empty());
    }

    #[tokio::test]
    async fn a_failed_enumeration_in_an_incremental_poll_sends_no_gone_and_keeps_tracking() {
        let dir = tempfile::tempdir().expect("tempdir");
        listing(dir.path(), &["dev"]);
        let (mut watcher, _handle, mut frames) = watcher_at(dir.path());

        watcher.poll_and_sync().await.expect("initial poll");
        assert_eq!(
            updates(&mut frames),
            vec![("dev".to_string(), "detached".to_string())],
            "the first successful poll reports the known session"
        );
        assert!(watcher.tracked_sessions().contains_key("dev"));

        fail_listing(dir.path());
        watcher
            .poll_and_sync()
            .await
            .expect("a failed enumeration is not a watcher failure");
        assert!(
            updates(&mut frames).is_empty(),
            "a failed enumeration must not be published as a deletion"
        );
        assert!(
            watcher.tracked_sessions().contains_key("dev"),
            "the previous snapshot survives a failed query"
        );

        listing(dir.path(), &[]);
        watcher.poll_and_sync().await.expect("recovery poll");
        assert_eq!(
            updates(&mut frames),
            vec![("dev".to_string(), "gone".to_string())],
            "an observed empty list still converges to deletion"
        );
        assert!(watcher.tracked_sessions().is_empty());
    }

    #[tokio::test]
    async fn a_failed_reconnect_resync_stays_pending_and_converges_after_recovery() {
        let dir = tempfile::tempdir().expect("tempdir");
        listing(dir.path(), &["dev"]);
        let (mut watcher, handle, mut frames) = watcher_at(dir.path());
        watcher.poll_and_sync().await.expect("initial poll");
        assert_eq!(updates(&mut frames).len(), 1);

        handle.mark_sync_needed();
        fail_listing(dir.path());
        watcher.poll_and_sync().await.expect("failed resync poll");
        assert!(
            updates(&mut frames).is_empty(),
            "a failed resync publishes neither a snapshot nor a deletion"
        );
        assert!(
            handle.is_sync_needed(),
            "the reconnect intent must survive a failed query"
        );
        assert!(watcher.tracked_sessions().contains_key("dev"));

        listing(dir.path(), &["dev", "api"]);
        watcher
            .poll_and_sync()
            .await
            .expect("recovered resync poll");
        assert!(
            !handle.is_sync_needed(),
            "a successful query satisfies the reconnect intent"
        );
        let recovered = updates(&mut frames);
        assert_eq!(
            recovered.len(),
            2,
            "the recovered full snapshot reports every live session: {recovered:?}"
        );
        assert!(recovered.contains(&("dev".to_string(), "detached".to_string())));
        assert!(recovered.contains(&("api".to_string(), "detached".to_string())));
        assert!(watcher.tracked_sessions().contains_key("dev"));
        assert!(watcher.tracked_sessions().contains_key("api"));

        // A genuine deletion still converges while a resync is pending: the
        // recovered snapshot is authoritative once it was actually observed.
        handle.mark_sync_needed();
        listing(dir.path(), &["api"]);
        watcher.poll_and_sync().await.expect("deletion poll");
        assert!(!handle.is_sync_needed());
        let after_deletion = updates(&mut frames);
        assert_eq!(
            after_deletion.len(),
            2,
            "one upsert for the survivor and one deletion: {after_deletion:?}"
        );
        assert!(after_deletion.contains(&("api".to_string(), "detached".to_string())));
        assert!(after_deletion.contains(&("dev".to_string(), "gone".to_string())));
        assert!(!watcher.tracked_sessions().contains_key("dev"));
        assert!(watcher.tracked_sessions().contains_key("api"));
    }

    #[tokio::test]
    async fn a_failed_enumeration_does_not_hide_selective_session_removal() {
        let dir = tempfile::tempdir().expect("tempdir");
        listing(dir.path(), &["dev", "api"]);
        let (mut watcher, _handle, mut frames) = watcher_at(dir.path());
        watcher.poll_and_sync().await.expect("initial poll");
        assert_eq!(updates(&mut frames).len(), 2);
        assert!(watcher.tracked_sessions().contains_key("dev"));
        assert!(watcher.tracked_sessions().contains_key("api"));

        fail_listing(dir.path());
        watcher.poll_and_sync().await.expect("failed poll");
        assert!(updates(&mut frames).is_empty());
        assert!(watcher.tracked_sessions().contains_key("dev"));
        assert!(watcher.tracked_sessions().contains_key("api"));

        listing(dir.path(), &["api"]);
        watcher.poll_and_sync().await.expect("removal poll");
        let frames = updates(&mut frames);
        let gone: Vec<(String, String)> = frames
            .iter()
            .filter(|(_, status)| status == "gone")
            .cloned()
            .collect();
        assert_eq!(
            gone,
            vec![("dev".to_string(), "gone".to_string())],
            "only the Session that really disappeared is deleted: {frames:?}"
        );
        assert!(
            !frames.iter().any(|(name, _)| name == "api"),
            "the surviving session was not re-reported because nothing changed: {frames:?}"
        );
        assert!(!watcher.tracked_sessions().contains_key("dev"));
        assert!(
            watcher.tracked_sessions().contains_key("api"),
            "the unaffected Session stays tracked and visible"
        );
    }
}

/// Incarnation-replacement coverage (#3399).
///
/// These drive the real [`SessionWatcher`] over a fake tmux whose enumeration
/// changes only the durable instance identity between polls. The frames are
/// read from the outbox the watcher publishes into, so the assertion is the
/// Agent→Server seam: a replacement must reach the payload field the Server's
/// update handler consumes.
#[cfg(all(test, unix))]
mod incarnation_replacement {
    use super::enumeration_failure::{
        listing, listing_with_instance, updates_with_instance, watcher_at,
    };

    #[tokio::test]
    async fn a_same_name_replacement_with_an_unchanged_shape_is_published() {
        let dir = tempfile::tempdir().expect("tempdir");
        listing_with_instance(dir.path(), "dev", "instance-a");
        let (mut watcher, _handle, mut frames) = watcher_at(dir.path());

        watcher.poll_and_sync().await.expect("initial poll");
        assert_eq!(
            updates_with_instance(&mut frames),
            vec![(
                "dev".to_string(),
                "detached".to_string(),
                Some("instance-a".to_string())
            )],
            "the first poll states the identity it observed"
        );

        // Same windows, clients, size, working directory and foreground
        // command; only the incarnation changed. Before #3399 the predicate
        // ignored this field and the Server kept serving A indefinitely.
        listing_with_instance(dir.path(), "dev", "instance-b");
        watcher.poll_and_sync().await.expect("replacement poll");
        let replaced = updates_with_instance(&mut frames);
        assert_eq!(
            replaced.len(),
            1,
            "the replacement must be published exactly once: {replaced:?}"
        );
        assert_eq!(replaced[0].0, "dev");
        assert_eq!(replaced[0].1, "detached");
        assert_eq!(
            replaced[0].2.as_deref(),
            Some("instance-b"),
            "the frame must carry the current authoritative identity"
        );

        // B is the new baseline: an unchanged poll is silent.
        watcher.poll_and_sync().await.expect("idle poll");
        assert!(
            updates_with_instance(&mut frames).is_empty(),
            "an unchanged incarnation must not be re-published"
        );
    }

    #[tokio::test]
    async fn a_legacy_missing_instance_is_not_a_replacement() {
        let dir = tempfile::tempdir().expect("tempdir");
        listing(dir.path(), &["dev"]); // no @nession_instance_id
        let (mut watcher, _handle, mut frames) = watcher_at(dir.path());

        watcher.poll_and_sync().await.expect("initial poll");
        let first = updates_with_instance(&mut frames);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].2, None);

        // Unknown → known is a change in what the Agent can state, not proof
        // that the tmux Session was recreated. It must not be manufactured into
        // an incarnation transition.
        listing_with_instance(dir.path(), "dev", "instance-b");
        watcher.poll_and_sync().await.expect("identity appears");
        assert!(
            updates_with_instance(&mut frames).is_empty(),
            "a legacy missing identity must not be published as a replacement"
        );
    }
}

/// Publication-failure coverage (#2976).
///
/// These drive the real [`SessionWatcher`] against a manager whose injected tmux
/// the test owns, publish into the real bounded outbox, and arm only the publish
/// outcome through the handle's test-only fault seam. The frames are read back
/// in publication order, so the assertions are about what the Server would
/// actually receive — an accepted enqueue, not a claimed remote receipt.
#[cfg(all(test, unix))]
mod publication_failure {
    use super::enumeration_failure::{listing, updates, watcher_at};

    #[tokio::test]
    async fn an_enqueue_failure_after_enumeration_keeps_resync_pending_and_republishes_after_recovery(
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        listing(dir.path(), &["dev"]);
        let (mut watcher, handle, mut frames) = watcher_at(dir.path());
        watcher.poll_and_sync().await.expect("initial poll");
        assert_eq!(
            updates(&mut frames),
            vec![("dev".to_string(), "detached".to_string())]
        );

        // Reconnect marks the intent; enumeration succeeds, the enqueue fails.
        handle.mark_sync_needed();
        handle.inject_session_update_fault(Some("dev"), true, false);
        watcher.poll_and_sync().await.expect("failed resync poll");
        assert!(
            updates(&mut frames).is_empty(),
            "a failed enqueue publishes no snapshot"
        );
        assert!(
            handle.is_sync_needed(),
            "the reconnect intent survives an enqueue failure"
        );
        assert!(
            watcher.tracked_sessions().contains_key("dev"),
            "the previous snapshot survives an enqueue failure"
        );

        // The outbound owner recovers; no new reconnect event is delivered.
        watcher.poll_and_sync().await.expect("recovery poll");
        assert_eq!(
            updates(&mut frames),
            vec![("dev".to_string(), "detached".to_string())],
            "the later poll republishes the still-live Session"
        );
        assert!(
            !handle.is_sync_needed(),
            "the accepted snapshot satisfies the observed intent"
        );
        assert!(
            watcher.tracked_sessions().contains_key("dev"),
            "the recovered snapshot remains tracked"
        );
    }

    #[tokio::test]
    async fn a_failed_gone_enqueue_during_resync_retries_and_removes_only_the_absent_session() {
        let dir = tempfile::tempdir().expect("tempdir");
        listing(dir.path(), &["dev", "api"]);
        let (mut watcher, handle, mut frames) = watcher_at(dir.path());
        watcher.poll_and_sync().await.expect("initial poll");
        assert_eq!(updates(&mut frames).len(), 2);

        // `dev` disappears while disconnected. The surviving `api` is
        // re-reported first; publishing the removal of `dev` is refused.
        handle.mark_sync_needed();
        listing(dir.path(), &["api"]);
        handle.inject_session_update_fault(Some("dev"), true, false);
        watcher.poll_and_sync().await.expect("failed resync poll");
        let failed = updates(&mut frames);
        assert_eq!(
            failed,
            vec![("api".to_string(), "detached".to_string())],
            "no removal was accepted: {failed:?}"
        );
        assert!(handle.is_sync_needed());
        assert!(
            watcher.tracked_sessions().contains_key("dev"),
            "an absent Session is forgotten only after its removal is accepted"
        );
        assert!(watcher.tracked_sessions().contains_key("api"));

        // Recovery retries the full snapshot and the pending removal.
        watcher.poll_and_sync().await.expect("recovery poll");
        let recovered = updates(&mut frames);
        assert!(
            recovered.contains(&("api".to_string(), "detached".to_string())),
            "the surviving Session is preserved: {recovered:?}"
        );
        assert!(
            recovered.contains(&("dev".to_string(), "gone".to_string())),
            "the truly absent Session is removed on retry: {recovered:?}"
        );
        assert!(
            !recovered
                .iter()
                .any(|(name, status)| name == "api" && status == "gone"),
            "the live Session is never reported gone: {recovered:?}"
        );
        assert!(!handle.is_sync_needed());
        assert!(!watcher.tracked_sessions().contains_key("dev"));
        assert!(watcher.tracked_sessions().contains_key("api"));

        // An all-success snapshot clears the intent; the next poll is
        // incremental and publishes no redundant full snapshot.
        watcher.poll_and_sync().await.expect("idle poll");
        assert!(updates(&mut frames).is_empty());
    }

    #[tokio::test]
    async fn a_reconnect_request_during_resync_is_not_cleared_by_the_older_attempt() {
        let dir = tempfile::tempdir().expect("tempdir");
        listing(dir.path(), &["dev"]);
        let (mut watcher, handle, mut frames) = watcher_at(dir.path());
        watcher.poll_and_sync().await.expect("initial poll");
        assert_eq!(updates(&mut frames).len(), 1);

        // The snapshot publish succeeds, but a new reconnect request arrives
        // while it is being published.
        handle.mark_sync_needed();
        handle.inject_session_update_fault(Some("dev"), false, true);
        watcher
            .poll_and_sync()
            .await
            .expect("overlapping resync poll");
        assert_eq!(
            updates(&mut frames),
            vec![("dev".to_string(), "detached".to_string())]
        );
        assert!(
            handle.is_sync_needed(),
            "the newer reconnect request survives the older attempt's success"
        );

        // The next poll serves the latest request and then settles.
        watcher.poll_and_sync().await.expect("latest request poll");
        assert_eq!(
            updates(&mut frames),
            vec![("dev".to_string(), "detached".to_string())]
        );
        assert!(!handle.is_sync_needed());

        watcher.poll_and_sync().await.expect("idle poll");
        assert!(updates(&mut frames).is_empty());
    }
}

/// Per-server inventory test seams (#4601).
#[cfg(all(test, unix))]
mod external_inventory {
    use super::enumeration_failure::{drain_frames, of_kind};
    use super::{external_changed, ObservedExternal};
    use crate::connection::ServerClientHandle;

    #[cfg(unix)]
    fn external_row(key: &str, server: &str, name: &str, attached: u32) -> ObservedExternal {
        ObservedExternal {
            key: key.to_string(),
            server_instance_id: server.to_string(),
            session: crate::tmux::external::ExternalSession {
                server_instance_id: server.to_string(),
                socket: std::path::PathBuf::from("/tmp/fixture.sock"),
                native_session_id: "$1".to_string(),
                session_instance_id: "11111111-1111-4111-8111-111111111111".to_string(),
                session_id: key.to_string(),
                name: name.to_string(),
                created_at: 1_000,
                window_count: 1,
                attached_clients: attached,
                width: 80,
                height: 24,
                working_dir: None,
                foreground_command: None,
            },
        }
    }

    #[cfg(unix)]
    #[test]
    fn external_rows_with_equal_names_are_distinct_and_only_real_changes_republish() {
        let first = external_row("s1_first", "srv_a", "work", 0);
        let same = first.clone();
        let other_server = external_row("s1_second", "srv_b", "work", 0);
        assert_ne!(first.key, other_server.key);
        assert_eq!(first.session.name, other_server.session.name);
        assert!(!external_changed(&first, &same));
        assert!(external_changed(
            &first,
            &external_row("s1_first", "srv_a", "renamed", 0)
        ));
        assert!(external_changed(
            &first,
            &external_row("s1_first", "srv_a", "work", 1)
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn scoped_inventory_frames_are_coalesced_per_opaque_id_not_display_name() {
        let (handle, mut frames) = ServerClientHandle::test_handle(true);
        for (key, server) in [("s1_first", "srv_a"), ("s1_second", "srv_b")] {
            handle
                .send_session_inventory(crate::connection::SessionInventory {
                    key,
                    session_name: "work",
                    status: "detached",
                    window_count: 1,
                    attached_clients: 0,
                    foreground_command: None,
                    identity: crate::connection::SessionUpdateIdentity {
                        instance_id: Some("11111111-1111-4111-8111-111111111111"),
                        server_instance_id: Some(server),
                        native_session_id: Some("$1"),
                        parent: None,
                    },
                })
                .expect("enqueue");
        }
        let drained = drain_frames(&mut frames);
        let published = of_kind(&drained, "server.agent.session-update");
        assert_eq!(
            published.len(),
            2,
            "two same-name scopes must both survive: {published:?}"
        );
        let mut scopes: Vec<&str> = published
            .iter()
            .filter_map(|payload| payload["server_instance_id"].as_str())
            .collect();
        scopes.sort_unstable();
        assert_eq!(scopes, vec!["srv_a", "srv_b"]);
    }
}
