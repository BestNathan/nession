//! One versioned Server Protocol Unit (`server.timer.run-log` v1).
//! Authenticated on-demand paginated/tail read relay to the executing Agent's
//! local `0600` `<run_id>.log` (`agent.timer.run-log`). Server SQLite never
//! persists raw execution logs (#5773).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::{parse_timer_payload, timer_reply};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::registry::AgentStatus;
use nession_protocol::contracts::timer::v1::{
    redact_secret_patterns, validate_timer_run_log_payload, AgentTimerRunLogPayload,
    AgentTimerRunLogResponsePayload, TimerErrorKind, TimerRunLogPayload,
    TimerRunLogResponsePayload, TimerRunObservabilityUnavailableReason,
};

const WIRE: &str = "server.timer.run-log";

fn unavailable_reply(
    reason: TimerRunObservabilityUnavailableReason,
    message: String,
) -> TimerRunLogResponsePayload {
    TimerRunLogResponsePayload {
        success: true,
        available: false,
        unavailable_reason: Some(reason),
        chunks: Vec::new(),
        next_offset: 0,
        has_more: false,
        truncated: false,
        error: Some(message),
        error_kind: None,
    }
}

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_run_log(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerRunLogResponsePayload {
                    success: false,
                    available: false,
                    unavailable_reason: None,
                    chunks: Vec::new(),
                    next_offset: 0,
                    has_more: false,
                    truncated: false,
                    error: Some("authentication required".into()),
                    error_kind: Some(TimerErrorKind::Unauthorized),
                },
            ));
        }

        let payload: TimerRunLogPayload = match parse_timer_payload(&msg.id, WIRE, msg.payload) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        if let Err(err) = validate_timer_run_log_payload(
            &payload.timer_id,
            &payload.run_id,
            payload.limit_bytes,
            payload.tail_lines,
        ) {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerRunLogResponsePayload {
                    success: false,
                    available: false,
                    unavailable_reason: None,
                    chunks: Vec::new(),
                    next_offset: 0,
                    has_more: false,
                    truncated: false,
                    error: Some(err.message),
                    error_kind: Some(err.kind),
                },
            ));
        }

        let timer_svc = self.timer_service();
        let Some((_, assignment_opt)) = timer_svc.get(&payload.timer_id).await.ok().flatten()
        else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerRunLogResponsePayload {
                    success: false,
                    available: false,
                    unavailable_reason: Some(TimerRunObservabilityUnavailableReason::NotFound),
                    chunks: Vec::new(),
                    next_offset: 0,
                    has_more: false,
                    truncated: false,
                    error: Some(format!("timer `{}` not found", payload.timer_id)),
                    error_kind: Some(TimerErrorKind::NotFound),
                },
            ));
        };

        let server_run = timer_svc
            .get_run(&payload.timer_id, &payload.run_id)
            .await
            .ok()
            .flatten();
        let Some(target_agent_id) = server_run
            .as_ref()
            .map(|r| r.agent_id.clone())
            .or_else(|| assignment_opt.map(|a| a.agent_id))
        else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &unavailable_reply(
                    TimerRunObservabilityUnavailableReason::NotFound,
                    format!("no assigned Agent for timer `{}`", payload.timer_id),
                ),
            ));
        };

        let Some(agent_info) = self.agent_registry.get(&target_agent_id).await else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &unavailable_reply(
                    TimerRunObservabilityUnavailableReason::AgentOffline,
                    format!("Agent `{target_agent_id}` is offline"),
                ),
            ));
        };
        if agent_info.status != AgentStatus::Online {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &unavailable_reply(
                    TimerRunObservabilityUnavailableReason::AgentOffline,
                    format!("Agent `{target_agent_id}` is offline"),
                ),
            ));
        }
        if let Some(manifest) = &agent_info.protocol_manifest {
            if !manifest.carries("agent.timer.run-log") {
                return Ok(timer_reply(
                    &msg.id,
                    WIRE,
                    &unavailable_reply(
                        TimerRunObservabilityUnavailableReason::CapabilityUnavailable,
                        format!(
                            "Agent `{target_agent_id}` does not advertise `agent.timer.run-log`"
                        ),
                    ),
                ));
            }
        }

        let req = AgentTimerRunLogPayload {
            timer_id: payload.timer_id,
            run_id: payload.run_id,
            cursor_offset: payload.cursor_offset,
            limit_bytes: payload.limit_bytes,
            tail_lines: payload.tail_lines,
        };
        let Ok(req_json) = serde_json::to_value(&req) else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerRunLogResponsePayload {
                    success: false,
                    available: false,
                    unavailable_reason: None,
                    chunks: Vec::new(),
                    next_offset: 0,
                    has_more: false,
                    truncated: false,
                    error: Some("failed to serialize agent.timer.run-log".into()),
                    error_kind: Some(TimerErrorKind::Invalid),
                },
            ));
        };

        let resp = match self
            .agent_command(&target_agent_id, "agent.timer.run-log", req_json)
            .await
        {
            Ok(reply_json) => {
                match serde_json::from_value::<AgentTimerRunLogResponsePayload>(reply_json) {
                    Ok(mut agent_reply) => {
                        for chunk in &mut agent_reply.chunks {
                            chunk.text = redact_secret_patterns(&chunk.text);
                            if let Some(msg_text) = chunk.message.as_mut() {
                                *msg_text = redact_secret_patterns(msg_text);
                            }
                        }
                        let reason = match (agent_reply.available, agent_reply.unavailable_reason) {
                            (false, Some(TimerRunObservabilityUnavailableReason::NotFound))
                                if server_run.is_some() =>
                            {
                                Some(TimerRunObservabilityUnavailableReason::PrunedLocally)
                            }
                            (_, r) => r,
                        };
                        TimerRunLogResponsePayload {
                            success: true,
                            available: agent_reply.available,
                            unavailable_reason: reason,
                            chunks: agent_reply.chunks,
                            next_offset: agent_reply.next_offset,
                            has_more: agent_reply.has_more,
                            truncated: agent_reply.truncated,
                            error: agent_reply.error.map(|e| redact_secret_patterns(&e)),
                            error_kind: None,
                        }
                    }
                    Err(e) => TimerRunLogResponsePayload {
                        success: false,
                        available: false,
                        unavailable_reason: None,
                        chunks: Vec::new(),
                        next_offset: 0,
                        has_more: false,
                        truncated: false,
                        error: Some(format!("malformed agent.timer.run-log reply: {e}")),
                        error_kind: Some(TimerErrorKind::Unavailable),
                    },
                }
            }
            Err(err) => unavailable_reply(
                TimerRunObservabilityUnavailableReason::AgentOffline,
                format!("Agent `{target_agent_id}` unreachable: {err}"),
            ),
        };
        Ok(timer_reply(&msg.id, WIRE, &resp))
    }
}
