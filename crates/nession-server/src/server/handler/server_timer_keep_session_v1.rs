//! One versioned Server Protocol Unit (`server.timer.keep-session` v1).
//! Atomically detaches managed Session lifecycle and fences auto-reclaim (#5675).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::{parse_timer_payload, timer_reply};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::timer::v1::{
    AgentTimerKeepSessionPayload, AgentTimerKeepSessionResponsePayload, TimerErrorKind,
    TimerKeepSessionPayload, TimerKeepSessionResponsePayload,
};

const WIRE: &str = "server.timer.keep-session";

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_keep_session(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerKeepSessionResponsePayload {
                    success: false,
                    run: None,
                    error: Some("authentication required".into()),
                    error_kind: Some(TimerErrorKind::Unauthorized),
                },
            ));
        }
        let payload: TimerKeepSessionPayload = match parse_timer_payload(&msg.id, WIRE, msg.payload)
        {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        let timer_svc = self.timer_service();
        let Some((_, Some(assignment))) = timer_svc.get(&payload.timer_id).await.ok().flatten()
        else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerKeepSessionResponsePayload {
                    success: false,
                    run: None,
                    error: Some(format!("timer `{}` not found", payload.timer_id)),
                    error_kind: Some(TimerErrorKind::NotFound),
                },
            ));
        };
        let req = AgentTimerKeepSessionPayload {
            timer_id: payload.timer_id,
            run_id: payload.run_id,
        };
        let Ok(req_json) = serde_json::to_value(&req) else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerKeepSessionResponsePayload {
                    success: false,
                    run: None,
                    error: Some("failed to serialize agent.timer.keep-session".into()),
                    error_kind: Some(TimerErrorKind::Invalid),
                },
            ));
        };
        let resp = match self
            .agent_command(&assignment.agent_id, "agent.timer.keep-session", req_json)
            .await
        {
            Ok(reply_json) => {
                match serde_json::from_value::<AgentTimerKeepSessionResponsePayload>(reply_json) {
                    Ok(agent_reply) => {
                        if let Some(run) = &agent_reply.run {
                            let _ = timer_svc
                                .record_agent_runs(&assignment.agent_id, std::slice::from_ref(run))
                                .await;
                        }
                        TimerKeepSessionResponsePayload {
                            success: agent_reply.accepted,
                            run: agent_reply.run,
                            error: agent_reply.error,
                            error_kind: if agent_reply.accepted {
                                None
                            } else {
                                Some(TimerErrorKind::Unavailable)
                            },
                        }
                    }
                    Err(e) => TimerKeepSessionResponsePayload {
                        success: false,
                        run: None,
                        error: Some(format!("malformed agent.timer.keep-session reply: {e}")),
                        error_kind: Some(TimerErrorKind::Unavailable),
                    },
                }
            }
            Err(err) => TimerKeepSessionResponsePayload {
                success: false,
                run: None,
                error: Some(err),
                error_kind: Some(TimerErrorKind::Unavailable),
            },
        };
        Ok(timer_reply(&msg.id, WIRE, &resp))
    }
}
