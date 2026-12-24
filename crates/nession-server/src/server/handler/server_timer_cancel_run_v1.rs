//! One versioned Server Protocol Unit (`server.timer.cancel-run` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::{parse_timer_payload, timer_reply};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::timer::v1::{
    AgentTimerCancelRunPayload, AgentTimerCancelRunResponsePayload, TimerCancelRunPayload,
    TimerCancelRunResponsePayload, TimerErrorKind,
};

const WIRE: &str = "server.timer.cancel-run";

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_cancel_run(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerCancelRunResponsePayload {
                    success: false,
                    run: None,
                    error: Some("authentication required".into()),
                    error_kind: Some(TimerErrorKind::Unauthorized),
                },
            ));
        }
        let payload: TimerCancelRunPayload = match parse_timer_payload(&msg.id, WIRE, msg.payload) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        let timer_svc = self.timer_service();
        let Some((_, Some(assignment))) = timer_svc.get(&payload.timer_id).await.ok().flatten()
        else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerCancelRunResponsePayload {
                    success: false,
                    run: None,
                    error: Some(format!("timer `{}` not found", payload.timer_id)),
                    error_kind: Some(TimerErrorKind::NotFound),
                },
            ));
        };
        let req = AgentTimerCancelRunPayload {
            timer_id: payload.timer_id,
            run_id: payload.run_id,
        };
        let Ok(req_json) = serde_json::to_value(&req) else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerCancelRunResponsePayload {
                    success: false,
                    run: None,
                    error: Some("failed to serialize agent.timer.cancel-run".into()),
                    error_kind: Some(TimerErrorKind::Invalid),
                },
            ));
        };
        let resp = match self
            .agent_command(&assignment.agent_id, "agent.timer.cancel-run", req_json)
            .await
        {
            Ok(reply_json) => {
                match serde_json::from_value::<AgentTimerCancelRunResponsePayload>(reply_json) {
                    Ok(agent_reply) => {
                        if let Some(run) = &agent_reply.run {
                            let _ = timer_svc
                                .record_agent_runs(&assignment.agent_id, std::slice::from_ref(run))
                                .await;
                        }
                        TimerCancelRunResponsePayload {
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
                    Err(e) => TimerCancelRunResponsePayload {
                        success: false,
                        run: None,
                        error: Some(format!("malformed agent.timer.cancel-run reply: {e}")),
                        error_kind: Some(TimerErrorKind::Unavailable),
                    },
                }
            }
            Err(err) => TimerCancelRunResponsePayload {
                success: false,
                run: None,
                error: Some(err),
                error_kind: Some(TimerErrorKind::Unavailable),
            },
        };
        Ok(timer_reply(&msg.id, WIRE, &resp))
    }
}
