//! One versioned Server Protocol Unit (`server.timer.trigger` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::{parse_timer_payload, timer_reply};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::timer::TimerService;
use crate::worker::work_resolver::{LiveWorkContextResolver, WorkContextResolver};
use nession_protocol::contracts::timer::v1::{
    validate_session_submit_execution_config, validate_worker_execution_config,
    AgentTimerRunNowPayload, AgentTimerRunNowResponsePayload, TimerErrorKind, TimerOwner,
    TimerTriggerNowPayload, TimerTriggerNowResponsePayload, SESSION_SUBMIT_EXECUTOR_TYPE,
    SESSION_SUBMIT_EXECUTOR_VERSION, WORKER_EXECUTOR_TYPE, WORKER_EXECUTOR_VERSION,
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
        // Resolve ephemeral live Work context before dispatching online manual
        // runs (#5771, #2541). External bodies are never persisted in SQLite.
        let work_ref = match (
            def.executor.executor_type.as_str(),
            def.executor.executor_version,
        ) {
            (WORKER_EXECUTOR_TYPE, WORKER_EXECUTOR_VERSION) => {
                validate_worker_execution_config(&def.executor.config)
                    .ok()
                    .and_then(|c| c.work_ref)
            }
            (SESSION_SUBMIT_EXECUTOR_TYPE, SESSION_SUBMIT_EXECUTOR_VERSION) => {
                validate_session_submit_execution_config(&def.executor.config)
                    .ok()
                    .and_then(|c| c.work_ref)
            }
            _ => None,
        };
        let resolved_work_context = match work_ref {
            Some(wr) => {
                let project_id = match &def.owner {
                    TimerOwner::Project { project_id } => Some(project_id.as_str()),
                    TimerOwner::User { .. } => None,
                };
                let source_session_id = match &def.placement_policy {
                    nession_protocol::contracts::timer::v1::TimerPlacementPolicy::SessionAffinity {
                        agent_id,
                        session_name,
                        ..
                    } => Some(format!("{agent_id}:{session_name}")),
                    _ => None,
                };
                let resolver = LiveWorkContextResolver::new(
                    self.db_arc(),
                    self.agent_registry_arc(),
                    self.session_registry_arc(),
                    self.command_broker_arc(),
                );
                match resolver
                    .resolve(
                        &wr,
                        &assignment.agent_id,
                        project_id,
                        source_session_id.as_deref(),
                    )
                    .await
                {
                    Ok(ctx) => Some(ctx),
                    Err(err) => {
                        return Ok(timer_reply(
                            &msg.id,
                            WIRE,
                            &TimerTriggerNowResponsePayload {
                                success: false,
                                run: None,
                                error: Some(err.message),
                                error_kind: Some(TimerErrorKind::Unavailable),
                            },
                        ));
                    }
                }
            }
            None => None,
        };

        // #5835: Pre-start Server-managed AGY account delivery for `session`
        // executor Timers selecting `provider_id == "agy"` + `account_ref`.
        if def.executor.executor_type == "session" {
            let provider = def
                .executor
                .config
                .get("provider_id")
                .and_then(serde_json::Value::as_str);
            let account_ref = def
                .executor
                .config
                .get("account_ref")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if provider == Some("agy") {
                if let Some(alias) = account_ref {
                    if let Err(refusal) = self
                        .ensure_server_agy_account_active_on_agent(&assignment.agent_id, alias)
                        .await
                    {
                        return Ok(timer_reply(
                            &msg.id,
                            WIRE,
                            &TimerTriggerNowResponsePayload {
                                success: false,
                                run: None,
                                error: Some(refusal.format_error()),
                                error_kind: Some(TimerErrorKind::Unavailable),
                            },
                        ));
                    }
                }
            }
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
            resolved_work_context,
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
                            self.record_timer_run_provenance_if_present(&assignment.agent_id, run)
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
