//! One versioned Server Protocol Unit (`server.timer.trigger` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::{parse_timer_payload, timer_reply};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::timer::TimerService;
use nession_protocol::contracts::timer::v1::{
    AgentTimerRunNowPayload, AgentTimerRunNowResponsePayload, TimerErrorKind,
    TimerTriggerNowPayload, TimerTriggerNowResponsePayload,
};

const WIRE: &str = "server.timer.trigger";

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_trigger(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerTriggerNowResponsePayload {
                    success: false,
                    run: None,
                    error: Some("authentication required".into()),
                    error_kind: Some(TimerErrorKind::Unauthorized),
                },
            ));
        }
        let payload: TimerTriggerNowPayload = match parse_timer_payload(&msg.id, WIRE, msg.payload)
        {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        let timer_svc = self.timer_service();
        let Some((def, Some(assignment))) = timer_svc.get(&payload.timer_id).await.ok().flatten()
        else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerTriggerNowResponsePayload {
                    success: false,
                    run: None,
                    error: Some(format!("timer `{}` not found", payload.timer_id)),
                    error_kind: Some(TimerErrorKind::NotFound),
                },
            ));
        };
        if def.deleted_at_ms.is_some() {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerTriggerNowResponsePayload {
                    success: false,
                    run: None,
                    error: Some(format!("timer `{}` has been deleted", payload.timer_id)),
                    error_kind: Some(TimerErrorKind::Tombstoned),
                },
            ));
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let lease = TimerService::build_lease(
            &def,
            &assignment.agent_id,
            assignment.epoch,
            TimerService::authorized_permissions_for(&def),
            now_ms,
        );
        let req = AgentTimerRunNowPayload {
            timer_id: def.timer_id.clone(),
            epoch: assignment.epoch,
            desired_revision: def.revision,
            idempotency_key: payload.idempotency_key,
            lease,
        };
        let Ok(req_json) = serde_json::to_value(&req) else {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerTriggerNowResponsePayload {
                    success: false,
                    run: None,
                    error: Some("failed to serialize agent.timer.run-now".into()),
                    error_kind: Some(TimerErrorKind::Invalid),
                },
            ));
        };
        let resp = match self
            .agent_command(&assignment.agent_id, "agent.timer.run-now", req_json)
            .await
        {
            Ok(reply_json) => {
                match serde_json::from_value::<AgentTimerRunNowResponsePayload>(reply_json) {
                    Ok(agent_reply) => {
                        if let Some(run) = &agent_reply.run {
                            let _ = timer_svc
                                .record_agent_runs(&assignment.agent_id, std::slice::from_ref(run))
                                .await;
                        }
                        TimerTriggerNowResponsePayload {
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
                    Err(e) => TimerTriggerNowResponsePayload {
                        success: false,
                        run: None,
                        error: Some(format!("malformed agent.timer.run-now reply: {e}")),
                        error_kind: Some(TimerErrorKind::Unavailable),
                    },
                }
            }
            Err(err) => TimerTriggerNowResponsePayload {
                success: false,
                run: None,
                error: Some(err),
                error_kind: Some(TimerErrorKind::Unavailable),
            },
        };
        Ok(timer_reply(&msg.id, WIRE, &resp))
    }
}
