//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{reply_json, warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::session::v1::{
    AgentSessionEventPublishPayload, SessionEventErrorCode, SessionEventPublishReceipt,
};

const WIRE: &str = "server.session.event.publish";

fn reply(id: &str, receipt: SessionEventPublishReceipt) -> HandlerAction {
    reply_json(
        id,
        WIRE,
        serde_json::to_value(&receipt).unwrap_or(serde_json::json!({
            "accepted": false,
            "event_id": receipt.event_id,
            "deduplicated": false,
            "error_code": "storage_unavailable",
            "error": "failed to serialize publish receipt",
        })),
    )
}

impl ConnectionHandler {
    /// Handle `server.session.event.publish` — durable Agent -> Server event
    /// ingestion (#5581, #5658).
    pub(super) async fn handle_agent_session_event_publish(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let Some(agent_id) = self.authorized_agent_id(&msg.payload, WIRE).await else {
            let claimed_event_id = msg
                .payload
                .get("event_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            return Ok(reply(
                &msg.id,
                SessionEventPublishReceipt {
                    accepted: false,
                    event_id: claimed_event_id,
                    offset: None,
                    recorded_at_ms: None,
                    deduplicated: false,
                    error_code: Some(SessionEventErrorCode::Unauthorized),
                    error: Some("Agent connection is not authorized".to_string()),
                },
            ));
        };

        if self.agent_registry.get(&agent_id).await.is_none() {
            warn!("{WIRE} from unregistered agent: {agent_id}");
            return Ok(reply(
                &msg.id,
                SessionEventPublishReceipt {
                    accepted: false,
                    event_id: String::new(),
                    offset: None,
                    recorded_at_ms: None,
                    deduplicated: false,
                    error_code: Some(SessionEventErrorCode::Unauthorized),
                    error: Some("Agent is not registered".to_string()),
                },
            ));
        }

        let payload: AgentSessionEventPublishPayload = match serde_json::from_value(msg.payload) {
            Ok(parsed) => parsed,
            Err(error) => {
                return Ok(reply(
                    &msg.id,
                    SessionEventPublishReceipt {
                        accepted: false,
                        event_id: String::new(),
                        offset: None,
                        recorded_at_ms: None,
                        deduplicated: false,
                        error_code: Some(SessionEventErrorCode::InvalidPayload),
                        error: Some(format!("invalid event publish payload: {error}")),
                    },
                ));
            }
        };

        let now_ms = chrono::Utc::now().timestamp_millis();
        match self
            .db
            .events()
            .publish_agent_event(&agent_id, payload, &self.session_registry, now_ms)
            .await
        {
            Ok(receipt) => Ok(reply(&msg.id, receipt)),
            Err(error) => {
                warn!("Failed to commit Session event from {agent_id}: {error:#}");
                Ok(reply(
                    &msg.id,
                    SessionEventPublishReceipt {
                        accepted: false,
                        event_id: String::new(),
                        offset: None,
                        recorded_at_ms: None,
                        deduplicated: false,
                        error_code: Some(SessionEventErrorCode::StorageUnavailable),
                        error: Some("event storage unavailable".to_string()),
                    },
                ))
            }
        }
    }
}
