//! One versioned Server Protocol Unit (`server.agent.timer-runs` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::{warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::timer::v1::AgentTimerRunsReportPayload;

impl ConnectionHandler {
    /// One-way Agent → Server report of sanitized durable Timer run facts (#3809).
    ///
    /// Authorized strictly against this connection's registered `agent_id`
    /// and fenced by assignment `epoch`. Raw logs never travel here.
    pub(super) async fn handle_agent_timer_runs(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let Some(agent_id) = self
            .authorized_agent_id(&msg.payload, "server.agent.timer-runs")
            .await
        else {
            return Ok(HandlerAction::Reply(None));
        };
        let payload: AgentTimerRunsReportPayload = match serde_json::from_value(msg.payload) {
            Ok(p) => p,
            Err(e) => {
                warn!("Malformed server.agent.timer-runs from {agent_id}: {e}");
                return Ok(HandlerAction::Reply(None));
            }
        };
        let timer_svc = self.timer_service();
        match timer_svc.record_agent_runs(&agent_id, &payload.runs).await {
            Ok(accepted) => {
                for run in &accepted {
                    self.record_timer_run_provenance_if_present(&agent_id, run)
                        .await;
                    self.web_client_registry.broadcast_timers_changed(
                        &run.timer_id,
                        Some(&agent_id),
                        Some(run.epoch),
                        Some(run.desired_revision),
                        Some(run.status.as_str()),
                    );
                }
            }
            Err(e) => {
                warn!("Rejected server.agent.timer-runs from {agent_id}: {e}");
            }
        }
        Ok(HandlerAction::Reply(None))
    }
}
