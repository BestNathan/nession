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
use crate::worker::launcher::WorkerLauncher;
use nession_protocol::contracts::timer::v1::{
    validate_worker_execution_config, AgentTimerApplyPayload, AgentTimerApplyResponsePayload,
    AgentTimerReconcileResponsePayload, AgentTimerStatusPayload, AgentTimerStatusResponsePayload,
    MaterializedExecution, MaterializedWorkerExecution, TimerAssignment, TimerDefinition,
    TimerDesiredItem, TimerErrorKind, TimerRunRecord, TimerTombstone, WorkerVersionMode,
    WORKER_EXECUTOR_TYPE, WORKER_EXECUTOR_VERSION,
};
use nession_protocol::contracts::worker::v1::{WorkerWorkRef, WorkerWorkRefKind};

impl ConnectionHandler {
    pub(super) fn timer_service(&self) -> TimerService {
        TimerService::new(
            Arc::clone(&self.db),
            Arc::clone(&self.agent_registry),
            Arc::clone(&self.session_registry),
        )
        .with_sandbox_policies(Arc::clone(&self.sandbox_policies))
    }

    /// Build a self-contained [`TimerDesiredItem`] with Server-side
    /// pre-materialization (`MaterializedExecution`) and authorized lease
    /// (#5771). Raw `#170` `env_snapshots` stay strictly on the Server → Agent
    /// wire and Agent `0600` disk.
    pub(super) async fn materialize_timer_item(
        &self,
        def: &TimerDefinition,
        agent_id: &str,
        epoch: u64,
    ) -> Result<TimerDesiredItem, String> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let lease = if def.enabled && def.deleted_at_ms.is_none() {
            Some(TimerService::build_lease(
                def,
                agent_id,
                epoch,
                TimerService::authorized_permissions_for(def),
                now_ms,
            ))
        } else {
            None
        };

        let materialized = if def.executor.executor_type == WORKER_EXECUTOR_TYPE
            && def.executor.executor_version == WORKER_EXECUTOR_VERSION
        {
            let cfg = validate_worker_execution_config(&def.executor.config)
                .map_err(|e| format!("invalid worker_execution config: {}", e.message))?;
            let worker = match cfg.version_mode {
                WorkerVersionMode::FollowLatest => self
                    .db
                    .get_worker(&cfg.worker_id)
                    .await
                    .map_err(|e| format!("failed to load Worker `{}`: {e}", cfg.worker_id))?
                    .ok_or_else(|| format!("Worker `{}` not found", cfg.worker_id))?,
                WorkerVersionMode::Pinned => {
                    let rev = cfg.pinned_revision.ok_or_else(|| {
                        "pinned worker_execution missing pinned_revision".to_string()
                    })?;
                    self.db
                        .get_worker_revision(&cfg.worker_id, rev)
                        .await
                        .map_err(|e| {
                            format!("failed to load Worker `{}@r{rev}`: {e}", cfg.worker_id)
                        })?
                        .ok_or_else(|| format!("Worker `{}@r{rev}` not found", cfg.worker_id))?
                }
            };
            let target = WorkerLauncher::resolve_target(&self.db, &self.sandbox_policies, &worker)
                .await
                .map_err(|e| format!("Worker target resolution failed: {}", e.message))?;
            let env_refs = WorkerLauncher::effective_env_files(&target);
            let env_files: Vec<String> = env_refs.iter().map(|r| r.name.clone()).collect();
            let env_snapshots = if env_refs.is_empty() {
                Vec::new()
            } else {
                self.resolve_snapshots(&target.agent_id, &env_refs).await?
            };
            // #5835: Pre-start Server-managed AGY account delivery for Worker Timers.
            if let Some(agy_alias) =
                crate::agy_accounts::activation::extract_agy_account_alias_from_snapshots(
                    &env_snapshots,
                )
            {
                if let Err(refusal) = self
                    .ensure_server_agy_account_active_on_agent(&target.agent_id, &agy_alias)
                    .await
                {
                    return Err(refusal.format_error());
                }
            }
            let sandbox_policy =
                WorkerLauncher::resolve_effective_sandbox_policy(&self.sandbox_policies, &target)
                    .map_err(|e| format!("Sandbox policy resolution failed: {}", e.message))?
                    .map(serde_json::to_value)
                    .transpose()
                    .map_err(|e| format!("failed to encode Sandbox policy: {e}"))?;
            let cleanup_policy = cfg.cleanup_policy_override.unwrap_or(worker.cleanup_policy);
            Some(MaterializedExecution::Worker(MaterializedWorkerExecution {
                worker_id: worker.worker_id,
                worker_name: worker.name,
                worker_revision: worker.revision,
                project_id: target.project_id,
                location_id: target.location_id,
                checkout_mode: target.checkout_mode,
                agent_id: target.agent_id,
                working_dir: target.working_dir.unwrap_or_default(),
                env_files,
                env_snapshots,
                sandbox_profile: worker.sandbox_profile,
                sandbox_policy,
                permission_scope: worker.permission_scope,
                provider_id: worker.provider_id,
                launch_mode: worker.launch_mode,
                base_prompt: worker.base_prompt,
                extra_prompt: cfg.extra_prompt,
                work_ref: cfg.work_ref,
                cleanup_policy,
                default_timeout_seconds: worker.default_timeout_seconds,
                materialized_at_ms: now_ms,
            }))
        } else {
            None
        };

        Ok(TimerDesiredItem {
            definition: def.clone(),
            agent_id: agent_id.to_string(),
            epoch,
            lease,
            materialized,
        })
    }

    /// Persist durable `worker_session_provenance` (`origin = "timer"`) and
    /// `#2541` `Work <-> Session` binding when a reported Timer Run launched a
    /// Worker Session (#5771).
    pub(super) async fn record_timer_run_provenance_if_present(
        &self,
        agent_id: &str,
        run: &TimerRunRecord,
    ) {
        let (Some(worker_id), Some(worker_revision), Some(session_name), Some(instance_id)) = (
            run.worker_id.as_deref(),
            run.worker_revision,
            run.session_name.as_deref(),
            run.session_instance_id.as_deref(),
        ) else {
            return;
        };
        let work_ref = run.work_ref.as_deref().and_then(parse_canonical_work_ref);
        let session_id = format!("{agent_id}:{session_name}");
        let now_ms = chrono::Utc::now().timestamp_millis();
        match WorkerLauncher::record_session_provenance_and_work_binding(
            &self.db,
            &session_id,
            agent_id,
            instance_id,
            "timer",
            worker_id,
            worker_revision,
            work_ref.as_ref(),
            now_ms,
        )
        .await
        {
            Ok(_) => {
                self.broadcast_sessions_snapshot().await;
            }
            Err(err) => {
                warn!("Failed to persist Timer Worker provenance for {session_id}: {err}");
            }
        }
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
        let desired = match desired {
            Some(mut item) => {
                if item.materialized.is_none()
                    && item.definition.executor.executor_type == WORKER_EXECUTOR_TYPE
                    && item.definition.executor.executor_version == WORKER_EXECUTOR_VERSION
                {
                    match self
                        .materialize_timer_item(&item.definition, &item.agent_id, item.epoch)
                        .await
                    {
                        Ok(mat) => item = mat,
                        Err(reason) => {
                            warn!("Failed to materialize timer {timer_id}: {reason}");
                            let _ = timer_svc
                                .mark_delivery_failed(timer_id, epoch, &reason)
                                .await;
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
                            return updated;
                        }
                    }
                }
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
                Some(item)
            }
            None => None,
        };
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
        let mut payload = match timer_svc.build_reconcile_payload(agent_id).await {
            Ok(p) => p,
            Err(e) => {
                warn!("Failed to build timer reconcile snapshot for {agent_id}: {e}");
                return;
            }
        };
        if payload.desired.is_empty() && payload.tombstones.is_empty() {
            return;
        }
        // Materialize `worker_execution` snapshots before reconnect delivery
        // (preserving exact `pinned_revision` snapshots!).
        let mut materialized_desired = Vec::with_capacity(payload.desired.len());
        for item in payload.desired {
            match self
                .materialize_timer_item(&item.definition, &item.agent_id, item.epoch)
                .await
            {
                Ok(mat) => materialized_desired.push(mat),
                Err(reason) => {
                    warn!(
                        "Failed to materialize timer {} during reconcile for {agent_id}: {reason}",
                        item.definition.timer_id
                    );
                    let _ = timer_svc
                        .mark_delivery_failed(&item.definition.timer_id, item.epoch, &reason)
                        .await;
                }
            }
        }
        payload.desired = materialized_desired;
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

fn parse_canonical_work_ref(raw: &str) -> Option<WorkerWorkRef> {
    let (kind_str, ref_key) = raw.split_once(':')?;
    let kind = WorkerWorkRefKind::parse_str(kind_str)?;
    if ref_key.trim().is_empty() {
        return None;
    }
    Some(WorkerWorkRef {
        kind,
        ref_key: ref_key.to_string(),
    })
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
