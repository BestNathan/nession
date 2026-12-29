//! Broadcast channel for pushing agent state changes to web clients.
//!
//! Uses a `tokio::sync::broadcast` channel so every authenticated web
//! client connection subscribes once and receives `server.agents.changed`
//! pushes without the server needing to track individual senders.
//!
//! Every wire sent from here is a **notification**:
//! `<emitter>.<subject>.<event>`, where the first segment names the runtime
//! that sends it — this one — and not, as an operation's first segment does,
//! the runtime that answers. Nothing answers a notification; see
//! `docs/architecture/protocol.md` § *Notification*.

use nession_runtime::frame::WsFrame;
use std::sync::Arc;
use tokio::sync::broadcast;
use tracing::{debug, error, info};

use super::outbound::{OutboundError, WsMessageSender};

/// The wires this module pushes, declared where they are sent.
///
/// A notification is carried by no contract, so `just codegen` emits nothing
/// for it and there is no binding to import — the declaration beside the
/// sender is the only statement of the name, and `scripts/protocol-gate.mjs`
/// reads it as one (rule 1: a call site may name these; rule 4: the first
/// segment says which runtime emits them, and that is what these constants
/// make checkable rather than a matter of reading the code).
///
/// They are used at the two ends of every push below — the `msg_type` and the
/// `error!` beside it — so a rename cannot leave half of it behind.
pub const AGENTS_CHANGED: &str = "server.agents.changed";
pub const SESSIONS_CHANGED: &str = "server.sessions.changed";
pub const COMMANDS_CHANGED: &str = "server.commands.changed";
/// A durable image build changed state (#3334). The payload carries the
/// authoritative descriptor read from the build directory at that transition;
/// a client that missed a push re-reads `server.image.build.get|list`.
pub const IMAGE_BUILD_UPDATED: &str = "server.image.build.updated";
/// An Environment Profile changed. The payload names the file identity only —
/// never its content — so clients invalidate previews and binding freshness
/// without duplicating a second content channel.
pub const ENV_CHANGED: &str = "server.env.changed";
/// A Session Environment Binding revision or observed state moved. The payload
/// carries identity and revisions/status only; clients re-read
/// `server.session.env.binding.get` and `server.session.env.effective.get`.
pub const SESSION_ENV_CHANGED: &str = "server.session.env.changed";
/// A Server-owned Timer definition or observed realization changed (#3807).
/// Carries identity, epoch, revision and coarse status only — never secrets or
/// executor config payloads.
pub const TIMERS_CHANGED: &str = "server.timers.changed";
/// A Server-owned Worker template changed (#5770). Carries identity,
/// revision, and deletion flag only — never prompts or secrets.
pub const WORKERS_CHANGED: &str = "server.workers.changed";

/// The connection's ownership of one broadcast forwarder task.
///
/// Dropping it aborts the task, so an ordinary teardown settles the subscriber
/// immediately even when no further broadcast ever arrives.
pub struct WebClientSubscription {
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl WebClientSubscription {
    /// Stop forwarding now (idempotent; `Drop` does the same).
    pub fn stop(&self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }

    /// Stop and wait until the forwarder is actually gone.
    ///
    /// The async teardown path and the regression test use this when the
    /// *absence* of the task is the assertion; the sync `stop`/`Drop` is
    /// enough for an ordinary connection teardown.
    pub async fn stop_and_wait(mut self) {
        self.stop();
        if let Some(handle) = self.handle.take() {
            let _ = handle.await;
        }
    }
}

impl Drop for WebClientSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Internal broadcast envelope so `server.sessions.changed` can project
/// scoped external rows only to subscribers that negotiated
/// `session.scoped_id.v1` (#4832).
#[derive(Clone, Debug)]
enum BroadcastEvent {
    Raw(String),
    SessionsChanged { full: String, legacy_only: String },
}

/// Shared broadcast channel for agent state pushes. A single sender is held
/// by the server; every web-client connection spawns a relay task that
/// forwards each broadcast to its own `WsMessageSender`.
pub struct WebClientRegistry {
    tx: broadcast::Sender<BroadcastEvent>,
}

impl Default for WebClientRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl WebClientRegistry {
    /// Create a new registry with room for 16 unread messages per subscriber.
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(16);
        Self { tx }
    }

    /// Subscribe a newly-authenticated web client. Spawns a background task
    /// that forwards every broadcast to `sender` until the client disconnects
    /// (the receiver is dropped / lagged).
    ///
    /// The last hop is a broadcast too — a dropped push is this registry's
    /// existing semantic one hop earlier, so a client that has stopped draining
    /// is skipped rather than waited for. See
    /// `outbound::WsMessageSender::try_send_broadcast`.
    ///
    /// The returned [`WebClientSubscription`] **owns** the forwarder: the
    /// connection keeps it for its lifetime and dropping it aborts the task,
    /// releasing the sender clone. Without that owner the task outlived an
    /// idle teardown (it only exits on a later broadcast or a closed queue),
    /// leaking one task and one retained queue per disconnected browser
    /// (#4434).
    #[must_use]
    pub fn subscribe(
        &self,
        sender: WsMessageSender,
        scoped_session_id_capable: bool,
    ) -> WebClientSubscription {
        let mut rx = self.tx.subscribe();
        let handle = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        let json = match event {
                            BroadcastEvent::Raw(json) => json,
                            BroadcastEvent::SessionsChanged { full, legacy_only } => {
                                if scoped_session_id_capable {
                                    full
                                } else {
                                    legacy_only
                                }
                            }
                        };
                        // A closed queue is this subscriber's connection being
                        // gone: end the task rather than forwarding into a queue
                        // nobody will ever drain. A full queue is only this
                        // subscriber being behind, and the next push restates
                        // the state it missed.
                        if let Err(e) = sender.try_send_broadcast(WsFrame::Text(json)) {
                            if e == OutboundError::Closed {
                                debug!("WebClientRegistry: subscriber sender closed");
                                break;
                            }
                            debug!("WebClientRegistry: subscriber skipped a push: {e}");
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        info!(
                            "WebClientRegistry: subscriber lagged by {} messages, skipping",
                            n
                        );
                        // Continue — the next recv will get the latest.
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        info!(
            "WebClientRegistry: new subscriber (total capacity: {})",
            self.tx.len()
        );
        WebClientSubscription {
            handle: Some(handle),
        }
    }

    /// Push a `server.agents.changed` JSON payload to all connected web clients.
    /// This is a non-blocking send — slow clients may miss messages (lagged).
    pub fn broadcast(&self, json: String) {
        self.send_event(BroadcastEvent::Raw(json));
    }

    fn send_event(&self, event: BroadcastEvent) {
        match self.tx.send(event) {
            Ok(n) => debug!("WebClientRegistry: broadcast to {} subscribers", n),
            Err(broadcast::error::SendError(_)) => {
                // No subscribers — perfectly normal, just skip.
                debug!("WebClientRegistry: broadcast skipped — no subscribers");
            }
        }
    }

    /// Build a `server.agents.changed` payload from the agent registry and push it.
    pub async fn broadcast_agents_changed(
        &self,
        agent_registry: Arc<crate::registry::AgentRegistry>,
    ) {
        let agents = agent_registry.list().await;
        let payload = serde_json::json!({
            "msg_type": AGENTS_CHANGED,
            "id": "",
            "timestamp": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            "payload": {
                // Not hand-built, and that is a fix rather than a tidy-up: this
                // block used to be a second `json!` with its own field list, and
                // it had already lost `protocols` and `metadata.image_tag`
                // relative to `server.agent.list`. A client that had resolved a
                // contract version from the list lost it on the next push. See
                // `agent_view`.
                "agents": agents.iter().map(super::agent_view::agent_json).collect::<Vec<_>>(),
            }
        });
        match serde_json::to_string(&payload) {
            Ok(json) => self.broadcast(json),
            Err(e) => error!(
                "WebClientRegistry: failed to serialize {AGENTS_CHANGED}: {}",
                e
            ),
        }
    }

    /// Build a `server.sessions.changed` payload from the session registry and push
    /// it to every connected web client.
    ///
    /// Web clients only fetch the session list on mount, so without this push
    /// any change made elsewhere (another browser, an agent reconnecting, a
    /// session dying) would stay invisible until a manual refresh. The session
    /// JSON is produced by the same helper as `server.session.list`,
    /// so both paths always carry an identical field set.
    pub async fn broadcast_sessions_changed(
        &self,
        session_registry: Arc<crate::registry::SessionRegistry>,
        project_memberships: &std::collections::HashMap<
            String,
            crate::registry::SessionProjectMembership,
        >,
    ) {
        self.broadcast_sessions_changed_with_bindings(
            session_registry,
            project_memberships,
            &std::collections::HashMap::new(),
        )
        .await;
    }

    /// Same as [`Self::broadcast_sessions_changed`], attaching authoritative
    /// batch-queried Coding Agent binding projections (#5707).
    pub async fn broadcast_sessions_changed_with_bindings(
        &self,
        session_registry: Arc<crate::registry::SessionRegistry>,
        project_memberships: &std::collections::HashMap<
            String,
            crate::registry::SessionProjectMembership,
        >,
        coding_agent_bindings: &std::collections::HashMap<
            String,
            nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection,
        >,
    ) {
        let empty_provenance = std::collections::HashMap::new();
        self.broadcast_sessions_changed_with_projections(
            session_registry,
            project_memberships,
            coding_agent_bindings,
            &empty_provenance,
        )
        .await;
    }

    /// Same as [`Self::broadcast_sessions_changed_with_bindings`], also
    /// attaching batch-queried durable Worker provenance (#5770).
    pub async fn broadcast_sessions_changed_with_projections(
        &self,
        session_registry: Arc<crate::registry::SessionRegistry>,
        project_memberships: &std::collections::HashMap<
            String,
            crate::registry::SessionProjectMembership,
        >,
        coding_agent_bindings: &std::collections::HashMap<
            String,
            nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection,
        >,
        worker_provenances: &std::collections::HashMap<
            (String, String),
            nession_protocol::contracts::worker::v1::SessionWorkerProvenance,
        >,
    ) {
        let sessions = session_registry.list().await;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let project_row = |session: &crate::registry::SessionInfo| {
            let binding = session
                .instance_id
                .as_deref()
                .and_then(|id| coding_agent_bindings.get(id));
            let provenance = session.instance_id.as_deref().and_then(|iid| {
                worker_provenances.get(&(session.session_id.clone(), iid.to_string()))
            });
            crate::server::handler::session_to_json_with_projections(
                session,
                project_memberships.get(&session.session_id),
                binding,
                provenance,
            )
        };
        let full_sessions: Vec<_> = sessions.iter().map(project_row).collect();
        let legacy_sessions: Vec<_> = sessions
            .iter()
            .filter(|session| {
                session.server_instance_id.is_none()
                    && !nession_protocol::contracts::session::v1::is_scoped_session_id(
                        &session.session_id,
                    )
            })
            .map(project_row)
            .collect();
        let full_payload = serde_json::json!({
            "msg_type": SESSIONS_CHANGED,
            "id": "",
            "timestamp": timestamp,
            "payload": { "sessions": full_sessions },
        });
        let legacy_payload = serde_json::json!({
            "msg_type": SESSIONS_CHANGED,
            "id": "",
            "timestamp": timestamp,
            "payload": { "sessions": legacy_sessions },
        });
        match (
            serde_json::to_string(&full_payload),
            serde_json::to_string(&legacy_payload),
        ) {
            (Ok(full), Ok(legacy_only)) => {
                self.send_event(BroadcastEvent::SessionsChanged { full, legacy_only });
            }
            (Err(e), _) | (_, Err(e)) => error!(
                "WebClientRegistry: failed to serialize {SESSIONS_CHANGED}: {}",
                e
            ),
        }
    }

    /// Push one durable image build transition to every connected web client.
    pub fn broadcast_image_build_changed(
        &self,
        build: &nession_protocol::contracts::image::v1::ImageBuildDescriptor,
    ) {
        let payload = serde_json::json!({
            "msg_type": IMAGE_BUILD_UPDATED,
            "id": "",
            "timestamp": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            "payload": { "build": build },
        });
        match serde_json::to_string(&payload) {
            Ok(json) => self.broadcast(json),
            Err(e) => error!(
                "WebClientRegistry: failed to serialize {IMAGE_BUILD_UPDATED}: {}",
                e
            ),
        }
    }

    /// Push the identity of one changed Environment Profile (#4711).
    ///
    /// The file's content is deliberately absent: this is an invalidation, not
    /// a secret-bearing channel. A client re-reads what it needs through the
    /// authorized file/profile APIs.
    pub fn broadcast_env_changed(
        &self,
        name: &str,
        source: nession_protocol::contracts::env::v1::EnvSource,
        agent_id: Option<&str>,
    ) {
        let payload = serde_json::json!({
            "msg_type": ENV_CHANGED,
            "id": "",
            "timestamp": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            "payload": {
                "name": name,
                "source": source.as_str(),
                "agent_id": agent_id,
            }
        });
        match serde_json::to_string(&payload) {
            Ok(json) => self.broadcast(json),
            Err(e) => error!(
                "WebClientRegistry: failed to serialize {ENV_CHANGED}: {}",
                e
            ),
        }
    }

    /// Push one Session Environment Binding convergence change (#4711).
    ///
    /// Identity, revisions and the coarse observed status only. Key names,
    /// values and profile content never travel here; a client that needs them
    /// asks the Session-scoped units.
    pub fn broadcast_timers_changed(
        &self,
        timer_id: &str,
        agent_id: Option<&str>,
        epoch: Option<u64>,
        revision: Option<u64>,
        status: Option<&str>,
    ) {
        let payload = serde_json::json!({
            "msg_type": TIMERS_CHANGED,
            "id": "",
            "timestamp": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            "payload": {
                "timer_id": timer_id,
                "agent_id": agent_id,
                "epoch": epoch,
                "revision": revision,
                "status": status,
            }
        });
        match serde_json::to_string(&payload) {
            Ok(json) => {
                self.send_event(BroadcastEvent::Raw(json));
            }
            Err(e) => error!("Failed to serialize {TIMERS_CHANGED}: {e}"),
        }
    }

    pub fn broadcast_workers_changed(&self, worker_id: &str, revision: Option<u64>, deleted: bool) {
        let payload = serde_json::json!({
            "msg_type": WORKERS_CHANGED,
            "id": "",
            "timestamp": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            "payload": {
                "worker_id": worker_id,
                "revision": revision,
                "deleted": deleted,
            },
        });
        match serde_json::to_string(&payload) {
            Ok(json) => self.broadcast(json),
            Err(e) => error!("Failed to serialize {WORKERS_CHANGED}: {e}"),
        }
    }

    pub fn broadcast_session_env_changed(
        &self,
        session_id: &str,
        desired_revision: Option<u64>,
        observed_revision: Option<u64>,
        status: Option<&str>,
    ) {
        let payload = serde_json::json!({
            "msg_type": SESSION_ENV_CHANGED,
            "id": "",
            "timestamp": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            "payload": {
                "session_id": session_id,
                "desired_revision": desired_revision,
                "observed_revision": observed_revision,
                "status": status,
            }
        });
        match serde_json::to_string(&payload) {
            Ok(json) => self.broadcast(json),
            Err(e) => error!(
                "WebClientRegistry: failed to serialize {SESSION_ENV_CHANGED}: {}",
                e
            ),
        }
    }

    pub async fn broadcast_commands_changed(&self) {
        let payload = serde_json::json!({
            "msg_type": COMMANDS_CHANGED,
            "id": "",
            "timestamp": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            "payload": {},
        });
        match serde_json::to_string(&payload) {
            Ok(json) => self.broadcast(json),
            Err(e) => error!(
                "WebClientRegistry: failed to serialize {COMMANDS_CHANGED}: {}",
                e
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::registry::{SessionInfo, SessionRegistry, SessionStatus};

    async fn new_session_registry() -> Arc<SessionRegistry> {
        let db = Arc::new(Database::new(":memory:").await.unwrap());
        Arc::new(SessionRegistry::new(db))
    }

    fn make_session(agent_id: &str, name: &str, attached: u32) -> SessionInfo {
        SessionInfo {
            session_id: format!("{agent_id}:{name}"),
            agent_id: agent_id.to_string(),
            session_name: name.to_string(),
            status: if attached > 0 {
                SessionStatus::Active
            } else {
                SessionStatus::Detached
            },
            window_count: 2,
            attached_clients: attached,
            foreground_command: None,
            working_dir: None,
            instance_id: None,
            server_instance_id: None,
            native_session_id: None,
            metadata: None,
            activity: None,
            activity_epoch: None,
            activity_generation: 0,
            created_at: chrono::Utc::now(),
            last_activity: chrono::Utc::now(),
            parent: None,
        }
    }

    /// A subscribed web client receives the pushed session list with the same
    /// field set `server.session.list` uses — the browser feeds both
    /// into one state setter, so a mismatch would silently yield `undefined`.
    #[tokio::test]
    async fn broadcast_sessions_changed_reaches_subscriber() {
        let registry = WebClientRegistry::new();
        let (sender, mut rx) = WsMessageSender::new();
        let _subscription = registry.subscribe(sender, true);

        let sessions = new_session_registry().await;
        sessions.update_session(make_session("a1", "s1", 1)).await;

        registry
            .broadcast_sessions_changed(Arc::clone(&sessions), &std::collections::HashMap::new())
            .await;

        let msg = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("timeout waiting for broadcast")
            .expect("channel closed");
        let parsed: serde_json::Value =
            serde_json::from_str(msg.message.to_text().unwrap()).unwrap();

        assert_eq!(parsed["msg_type"], SESSIONS_CHANGED);
        let list = parsed["payload"]["sessions"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["session_id"], "a1:s1");
        assert_eq!(list[0]["agent_id"], "a1");
        assert_eq!(list[0]["session_name"], "s1");
        assert_eq!(list[0]["status"], "active");
        assert_eq!(list[0]["window_count"], 2);
        assert_eq!(list[0]["attached_clients"], 1);
        assert!(list[0]["last_activity"].is_string());
    }

    /// An empty registry still pushes a well-formed empty list — that is how a
    /// client learns its last session disappeared.
    #[tokio::test]
    async fn broadcast_sessions_changed_pushes_empty_list() {
        let registry = WebClientRegistry::new();
        let (sender, mut rx) = WsMessageSender::new();
        let _subscription = registry.subscribe(sender, true);

        registry
            .broadcast_sessions_changed(
                new_session_registry().await,
                &std::collections::HashMap::new(),
            )
            .await;

        let msg = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("timeout waiting for broadcast")
            .expect("channel closed");
        let parsed: serde_json::Value =
            serde_json::from_str(msg.message.to_text().unwrap()).unwrap();

        assert_eq!(parsed["msg_type"], SESSIONS_CHANGED);
        assert!(parsed["payload"]["sessions"].as_array().unwrap().is_empty());
    }

    /// #4434: the connection owns its forwarder. Dropping the subscription
    /// ends the task even when no further broadcast arrives — the leak was an
    /// idle teardown with nothing left to wake the parked `recv`.
    #[tokio::test]
    async fn dropping_the_subscription_stops_the_forwarder_without_a_broadcast() {
        let registry = WebClientRegistry::new();
        let (sender, mut rx) = WsMessageSender::new();
        let subscription = registry.subscribe(sender, true);

        registry.broadcast("first".to_string());
        tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("the subscriber never forwarded the first broadcast")
            .expect("the sender closed before the broadcast");

        subscription.stop_and_wait().await;
        // No broadcast follows. A forwarder that only exits on the next push
        // (or a closed queue) would stay parked here forever.
        registry.broadcast("second".to_string());
        match tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await {
            // Still open, but nothing routed: the task is gone.
            Err(_) => {}
            // The dropped task released the queue.
            Ok(None) => {}
            Ok(Some(_)) => panic!("the forwarder outlived its subscription"),
        }
    }

    async fn next_push(rx: &mut crate::server::outbound::OutboundReceiver) -> serde_json::Value {
        let msg = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("timeout waiting for broadcast")
            .expect("channel closed");
        serde_json::from_str(msg.message.to_text().unwrap()).unwrap()
    }

    /// #4711: a profile invalidation names the file identity and nothing else.
    #[tokio::test]
    async fn env_changed_carries_only_the_profile_identity() {
        let registry = WebClientRegistry::new();
        let (sender, mut rx) = WsMessageSender::new();
        let _subscription = registry.subscribe(sender, false);

        registry.broadcast_env_changed(
            "staging.env",
            nession_protocol::contracts::env::v1::EnvSource::Server,
            None,
        );
        let parsed = next_push(&mut rx).await;
        assert_eq!(parsed["msg_type"], ENV_CHANGED);
        assert_eq!(parsed["payload"]["name"], "staging.env");
        assert_eq!(parsed["payload"]["source"], "server");
        assert!(parsed["payload"]["agent_id"].is_null());
        assert!(
            parsed["payload"].get("content").is_none(),
            "an invalidation never carries the file body"
        );
    }

    /// #4711: convergence invalidation carries identity, revisions and status
    /// only — never key names or values.
    #[tokio::test]
    async fn session_env_changed_carries_versions_not_environment_content() {
        let registry = WebClientRegistry::new();
        let (sender, mut rx) = WsMessageSender::new();
        let _subscription = registry.subscribe(sender, false);

        registry.broadcast_session_env_changed("a1:s1", Some(12), Some(12), Some("in_sync"));
        let parsed = next_push(&mut rx).await;
        assert_eq!(parsed["msg_type"], SESSION_ENV_CHANGED);
        assert_eq!(parsed["payload"]["session_id"], "a1:s1");
        assert_eq!(parsed["payload"]["desired_revision"], 12);
        assert_eq!(parsed["payload"]["observed_revision"], 12);
        assert_eq!(parsed["payload"]["status"], "in_sync");
        assert!(parsed["payload"].get("keys").is_none());
        assert!(parsed["payload"].get("managed_keys").is_none());
    }

    /// Broadcasting with nobody listening must not panic or error — the server
    /// pushes on every mutation regardless of whether a browser is open.
    #[tokio::test]
    async fn broadcast_with_no_subscribers_is_harmless() {
        let registry = WebClientRegistry::new();
        registry
            .broadcast_sessions_changed(
                new_session_registry().await,
                &std::collections::HashMap::new(),
            )
            .await;
    }

    #[tokio::test]
    async fn broadcast_sessions_changed_hides_scoped_rows_from_undeclared_subscribers() {
        let registry = WebClientRegistry::new();
        let (declared_tx, mut declared_rx) = WsMessageSender::new();
        let (legacy_tx, mut legacy_rx) = WsMessageSender::new();
        let _declared_sub = registry.subscribe(declared_tx, true);
        let _legacy_sub = registry.subscribe(legacy_tx, false);

        let sessions = new_session_registry().await;
        sessions
            .update_session(make_session("a1", "s1_lookalike_primary", 0))
            .await;
        let scoped_id = nession_protocol::contracts::session::v1::encode_session_id(
            &nession_protocol::contracts::session::v1::SessionRoute::scoped(
                "a1",
                "work",
                "srv_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "$1",
                Some("11111111-1111-4111-8111-111111111111".to_string()),
            ),
        )
        .expect("scoped id");
        let mut scoped = make_session("a1", "work", 0);
        scoped.session_id = scoped_id.clone();
        scoped.server_instance_id = Some("srv_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string());
        scoped.native_session_id = Some("$1".to_string());
        scoped.instance_id = Some("11111111-1111-4111-8111-111111111111".to_string());
        sessions.update_session(scoped).await;

        registry
            .broadcast_sessions_changed(Arc::clone(&sessions), &std::collections::HashMap::new())
            .await;

        let declared = next_push(&mut declared_rx).await;
        let declared_ids: Vec<&str> = declared["payload"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["session_id"].as_str())
            .collect();
        assert!(declared_ids.contains(&scoped_id.as_str()));
        assert!(declared_ids.contains(&"a1:s1_lookalike_primary"));

        let legacy = next_push(&mut legacy_rx).await;
        let legacy_ids: Vec<&str> = legacy["payload"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["session_id"].as_str())
            .collect();
        assert!(!legacy_ids.contains(&scoped_id.as_str()));
        assert!(legacy_ids.contains(&"a1:s1_lookalike_primary"));
    }
}
