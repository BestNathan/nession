//! One versioned Server Protocol Unit (`server.timer.run-timeline` v1).
//! Authenticated on-demand read relay to the executing Agent's local `0600`
//! Run Timeline (`agent.timer.run-timeline`). Server SQLite never persists
//! timeline events (#5773).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::{parse_timer_payload, timer_reply};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::registry::AgentStatus;
use nession_protocol::contracts::timer::v1::{
    redact_secret_patterns, validate_timer_run_timeline_payload, AgentTimerRunTimelinePayload,
    AgentTimerRunTimelineResponsePayload, TimerErrorKind, TimerRunObservabilityUnavailableReason,
    TimerRunTimelinePayload, TimerRunTimelineResponsePayload,
};

const WIRE: &str = "server.timer.run-timeline";

fn unavailable_reply(
    reason: TimerRunObservabilityUnavailableReason,
    message: String,
) -> TimerRunTimelineResponsePayload {
    TimerRunTimelineResponsePayload {
        success: true,
        available: false,
        unavailable_reason: Some(reason),
        events: Vec::new(),
        truncated: false,
        quiet_terminal_count: None,
        error: Some(message),
        error_kind: None,
    }
}

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_run_timeline(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerRunTimelineResponsePayload {
                    success: false,
                    available: false,
                    unavailable_reason: None,
                    events: Vec::new(),
                    truncated: false,
                    quiet_terminal_count: None,
                    error: Some("authentication required".into()),
                    error_kind: Some(TimerErrorKind::Unauthorized),
                },
            ));
        }

        let payload: TimerRunTimelinePayload = match parse_timer_payload(&msg.id, WIRE, msg.payload)
        {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        if let Err(err) = validate_timer_run_timeline_payload(&payload.timer_id, &payload.run_id) {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerRunTimelineResponsePayload {
                    success: false,
                    available: false,
                    unavailable_reason: None,
                    events: Vec::new(),
                    truncated: false,
                    quiet_terminal_count: None,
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
                &TimerRunTimelineResponsePayload {
                    success: false,
                    available: false,
                    unavailable_reason: Some(TimerRunObservabilityUnavailableReason::NotFound),
                    events: Vec::new(),
                    truncated: false,
                    quiet_terminal_count: None,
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
            if !manifest.carries("agent.timer.run-timeline") {
                return Ok(timer_reply(
                    &msg.id,
                    WIRE,
                    &unavailable_reply(
                        TimerRunObservabilityUnavailableReason::CapabilityUnavailable,
                        format!("Agent `{target_agent_id}` does not advertise `agent.timer.run-timeline`"),
                    ),
                ));
            }
        }

        let req = AgentTimerRunTimelinePayload {
            timer_id: payload.timer_id,
            run_id: payload.run_id,
        };
        let Ok(req_json) = serde_json::to_value(&req) else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerRunTimelineResponsePayload {
                    success: false,
                    available: false,
                    unavailable_reason: None,
                    events: Vec::new(),
                    truncated: false,
                    quiet_terminal_count: None,
                    error: Some("failed to serialize agent.timer.run-timeline".into()),
                    error_kind: Some(TimerErrorKind::Invalid),
                },
            ));
        };

        let resp = match self
            .agent_command(&target_agent_id, "agent.timer.run-timeline", req_json)
            .await
        {
            Ok(reply_json) => {
                match serde_json::from_value::<AgentTimerRunTimelineResponsePayload>(reply_json) {
                    Ok(mut agent_reply) => {
                        for ev in &mut agent_reply.events {
                            ev.summary = redact_secret_patterns(&ev.summary);
                            for m in &mut ev.metadata {
                                m.value = redact_secret_patterns(&m.value);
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
                        TimerRunTimelineResponsePayload {
                            success: true,
                            available: agent_reply.available,
                            unavailable_reason: reason,
                            events: agent_reply.events,
                            truncated: agent_reply.truncated,
                            quiet_terminal_count: agent_reply.quiet_terminal_count,
                            error: agent_reply.error.map(|e| redact_secret_patterns(&e)),
                            error_kind: None,
                        }
                    }
                    Err(e) => TimerRunTimelineResponsePayload {
                        success: false,
                        available: false,
                        unavailable_reason: None,
                        events: Vec::new(),
                        truncated: false,
                        quiet_terminal_count: None,
                        error: Some(format!("malformed agent.timer.run-timeline reply: {e}")),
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
