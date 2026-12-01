//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{ConnectionHandler, HandlerAction, ProtocolMessage};

impl ConnectionHandler {
    /// Consume the retired `server.agent.git-invalidated` legacy input (#4455).
    ///
    /// Current Agents never send this: Git Capability V2 package A removed the
    /// Agent-side repository watcher, its outbox lane and the Web invalidation
    /// push. An Agent binary from before that change may still be running, so
    /// the route stays registered for one compatibility window. The frame is
    /// authenticated the same way as every other agent-originated state — the
    /// connection must be the Agent's current generation, and a claimed
    /// `agent_id` must match — and is then discarded. It never reaches the Web
    /// client registry and produces no fanout.
    ///
    /// Remove the route, this handler, the catalog entry and the payload type
    /// once the supported Agent matrix can no longer contain a producer. No
    /// software-version comparison is involved: the protocol model resolves
    /// capability per advertised manifest unit, while this one-way route stays
    /// registered only because an older Agent may still send it — no current
    /// consumer calls it.
    pub(super) async fn handle_agent_git_invalidated(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let _ = self
            .authorized_agent_id(&msg.payload, "server.agent.git-invalidated")
            .await;
        Ok(HandlerAction::Reply(None))
    }
}
