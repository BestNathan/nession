//! One versioned Server Protocol Unit (`server.agent.timer-observed` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::{warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::timer::v1::AgentTimerObservedReportPayload;

impl ConnectionHandler {
    /// One-way Agent → Server report of observed Timer realization state.
    ///
    /// Authorized strictly against this connection's registered `agent_id`
    /// and fenced by `(epoch, applied_revision)` + tombstone non-resurrection.
    pub(super) async fn handle_agent_timer_observed(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let Some(agent_id) = self
            .authorized_agent_id(&msg.payload, "server.agent.timer-observed")
            .await
        else {
            return Ok(HandlerAction::Reply(None));
        };
        let payload: AgentTimerObservedReportPayload = match serde_json::from_value(msg.payload) {
            Ok(p) => p,
            Err(e) => {
                warn!("Malformed server.agent.timer-observed from {agent_id}: {e}");
                return Ok(HandlerAction::Reply(None));
            }
        };
        let timer_svc = self.timer_service();
        for entry in &payload.entries {
            match timer_svc.record_observed(&agent_id, entry).await {
                Ok(true) => {
                    let status = timer_svc
                        .get(&entry.timer_id)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|(_, a)| a)
                        .map(|a| a.deployment_status)
                        .unwrap_or(entry.deployment_status);
                    self.web_client_registry.broadcast_timers_changed(
                        &entry.timer_id,
                        Some(&agent_id),
                        Some(entry.epoch),
                        Some(entry.applied_revision),
                        Some(status.as_str()),
                    );
                }
                Ok(false) => {}
                Err(e) => {
                    warn!("Failed to record timer observation from {agent_id}: {e}");
                }
            }
        }
        Ok(HandlerAction::Reply(None))
    }
}
