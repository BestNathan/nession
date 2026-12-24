//! Shared helpers for the Server Timer Protocol Units (#3807).
//!
//! Owns payload parsing, `TimerService` construction, deterministic refusal
//! formatting, and asynchronous commit-before-deliver Agent apply/reconcile.
//! Owns no route and no `handle_*` method.

use serde_json::{json, Value};
use std::sync::Arc;
use tracing::warn;

use super::{ConnectionHandler, HandlerAction};
use crate::timer::TimerService;
use nession_protocol::contracts::timer::v1::{
    AgentTimerApplyPayload, AgentTimerApplyResponsePayload, AgentTimerReconcileResponsePayload,
    AgentTimerStatusPayload, AgentTimerStatusResponsePayload, TimerAssignment, TimerDefinition,
    TimerDesiredItem, TimerErrorKind, TimerTombstone,
};

impl ConnectionHandler {
    pub(super) fn timer_service(&self) -> TimerService {
        TimerService::new(
            Arc::clone(&self.db),
            Arc::clone(&self.agent_registry),
            Arc::clone(&self.session_registry),
        )
    }

    /// Push a single desired Timer revision (or tombstone) to its assigned
    /// Agent after the Server transaction has already committed.
    ///
    /// Failure or offline Agent leaves the assignment visibly `degraded` or
    /// `pending` — never falsely `ready`.
    pub(super) async fn deliver_timer_apply(
        &self,
        agent_id: &str,
        timer_id: &str,
        epoch: u64,
        desired: Option<TimerDesiredItem>,
        tombstone: Option<TimerTombstone>,
    ) -> Option<TimerAssignment> {
        let timer_svc = self.timer_service();
        let desired = desired.map(|mut item| {
            if item.lease.is_none()
                && item.definition.enabled
                && item.definition.deleted_at_ms.is_none()
            {
                let now_ms = chrono::Utc::now().timestamp_millis();
                item.lease = Some(TimerService::build_lease(
                    &item.definition,
                    &item.agent_id,
                    item.epoch,
                    TimerService::authorized_permissions_for(&item.definition),
                    now_ms,
                ));
            }
            item
        });
        let req = AgentTimerApplyPayload { desired, tombstone };
        let req_json = match serde_json::to_value(&req) {
            Ok(v) => v,
            Err(e) => {
                warn!("Failed to serialize agent.timer.apply for {timer_id}: {e}");
                let _ = timer_svc
                    .mark_delivery_failed(timer_id, epoch, "serialization failed")
                    .await;
                return timer_svc
                    .get(timer_id)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|(_, a)| a);
            }
        };

        match self
            .agent_command(agent_id, "agent.timer.apply", req_json)
            .await
        {
            Ok(reply_json) => {
                if let Ok(reply) =
                    serde_json::from_value::<AgentTimerApplyResponsePayload>(reply_json)
                {
                    if let Some(observed) = &reply.observed {
                        let _ = timer_svc.record_observed(agent_id, observed).await;
                    } else if !reply.accepted {
                        let reason = reply
                            .error
                            .as_deref()
                            .unwrap_or("Agent rejected timer apply");
                        let _ = timer_svc
                            .mark_delivery_failed(timer_id, epoch, reason)
                            .await;
                    }
                }
            }
            Err(err) => {
                let _ = timer_svc.mark_delivery_failed(timer_id, epoch, &err).await;
            }
        }

        let updated = timer_svc
            .get(timer_id)
            .await
            .ok()
            .flatten()
            .and_then(|(_, a)| a);
        if let Some(a) = &updated {
            self.web_client_registry.broadcast_timers_changed(
                timer_id,
                Some(&a.agent_id),
                Some(a.epoch),
                Some(a.desired_revision),
                Some(a.deployment_status.as_str()),
            );
        }
        updated
    }

    /// Push a bounded full desired snapshot + tombstones to a newly registered
    /// Agent so reconnects converge deterministically.
    pub(crate) async fn reconcile_agent_timers(&self, agent_id: &str) {
        let timer_svc = self.timer_service();
        let payload = match timer_svc.build_reconcile_payload(agent_id).await {
            Ok(p) => p,
            Err(e) => {
                warn!("Failed to build timer reconcile snapshot for {agent_id}: {e}");
                return;
            }
        };
        if payload.desired.is_empty() && payload.tombstones.is_empty() {
            return;
        }
        let Ok(req_json) = serde_json::to_value(&payload) else {
            return;
        };
        match self
            .agent_command(agent_id, "agent.timer.reconcile", req_json)
            .await
        {
            Ok(reply_json) => {
                if let Ok(reply) =
                    serde_json::from_value::<AgentTimerReconcileResponsePayload>(reply_json)
                {
                    for entry in &reply.observed {
                        let _ = timer_svc.record_observed(agent_id, entry).await;
                    }
                }
            }
            Err(err) => {
                warn!("Timer reconcile push to {agent_id} failed: {err}");
            }
        }
    }

    /// Opportunistically refresh observed Timer realization state from an
    /// assigned Agent using `agent.timer.status`.
    pub(super) async fn query_agent_timer_status(&self, agent_id: &str, timer_id: Option<&str>) {
        let req = AgentTimerStatusPayload {
            timer_id: timer_id.map(str::to_string),
        };
        let Ok(req_json) = serde_json::to_value(&req) else {
            return;
        };
        let Ok(reply_json) = self
            .agent_command_with_timeout(
                agent_id,
                "agent.timer.status",
                req_json,
                std::time::Duration::from_secs(3),
            )
            .await
        else {
            return;
        };
        if let Ok(reply) = serde_json::from_value::<AgentTimerStatusResponsePayload>(reply_json) {
            let timer_svc = self.timer_service();
            for entry in &reply.entries {
                let _ = timer_svc.record_observed(agent_id, entry).await;
            }
        }
    }

    /// Query the versioned Executor descriptors registered on an Agent (#3809).
    #[allow(dead_code)]
    pub(super) async fn query_agent_timer_executors(
        &self,
        agent_id: &str,
    ) -> Vec<nession_protocol::contracts::timer::v1::TimerExecutorDescriptor> {
        let Ok(reply_json) = self
            .agent_command_with_timeout(
                agent_id,
                "agent.timer.executors",
                json!({}),
                std::time::Duration::from_secs(3),
            )
            .await
        else {
            return Vec::new();
        };
        serde_json::from_value::<
            nession_protocol::contracts::timer::v1::AgentTimerExecutorsResponsePayload,
        >(reply_json)
        .map(|reply| reply.executors)
        .unwrap_or_default()
    }
}

pub(super) fn parse_timer_payload<T: serde::de::DeserializeOwned>(
    id: &str,
    wire: &str,
    payload: Value,
) -> Result<T, HandlerAction> {
    serde_json::from_value(payload).map_err(|_| {
        timer_error_reply(
            id,
            wire,
            TimerErrorKind::Invalid,
            "Malformed timer payload: required fields are missing or have the wrong type",
        )
    })
}

pub(super) fn timer_error_reply(
    id: &str,
    wire: &str,
    kind: TimerErrorKind,
    error: &str,
) -> HandlerAction {
    super::reply_json(
        id,
        wire,
        json!({
            "success": false,
            "error": error,
            "error_kind": kind.as_str(),
        }),
    )
}

pub(super) fn timer_unauthenticated_reply(id: &str, wire: &str) -> HandlerAction {
    timer_error_reply(id, wire, TimerErrorKind::Unauthorized, "Not authenticated")
}

pub(super) fn timer_reply<T: serde::Serialize>(id: &str, wire: &str, body: &T) -> HandlerAction {
    super::reply_json(
        id,
        wire,
        serde_json::to_value(body).unwrap_or_else(|_| json!({ "success": false })),
    )
}

pub(super) fn timer_mutation_ok(
    id: &str,
    wire: &str,
    timer: &TimerDefinition,
    assignment: &TimerAssignment,
) -> HandlerAction {
    super::reply_json(
        id,
        wire,
        json!({
            "success": true,
            "timer": timer,
            "assignment": assignment,
        }),
    )
}
