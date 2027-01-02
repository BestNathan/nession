//! First-class multi-execution Timer handlers registered inside `#3809`'s
//! single canonical [`super::executor::ExecutorRegistry`] (#5771):
//!
//! - [`WorkerExecutionHandler`] (`worker_execution` v1,
//!   `timer.executor.worker.run`): launches a real managed Session from Server
//!   pre-materialized [`MaterializedWorkerExecution`] using canonical
//!   [`PromptComposer`], real directory / `#170` ENV snapshots / Sandbox
//!   launch barrier / provenance, `#5581` observation, and 9-condition
//!   auto-reclaim fenced by atomic `keep_session`.
//! - [`SessionSubmitExecutionHandler`] (`session_submit_execution` v1,
//!   `timer.executor.session_submit.run`): borrows an existing Session under
//!   strict `SessionAffinity`, verifies live `instance_id`, real Coding Agent
//!   `runtime_instance_id` (NEVER tmux `instance_id`), `!busy`, and
//!   `!manually_controlled`, augments optional `work_ref` via
//!   [`PromptComposer`], submits prompt, and never auto-reclaims
//!   (`cleanup_status = not_applicable`, `keep_session = true`).
//!
//! Neither Execution accepts `model` or `account_ref` — both are owned solely
//! by `#170` ENV profiles.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nession_coding_agent::RuntimeControlTransport;
use nession_protocol::contracts::sandbox::v1::SandboxPolicy;
use nession_protocol::contracts::timer::v1::{
    validate_session_submit_execution_config, validate_worker_execution_config,
    MaterializedExecution, MaterializedWorkerExecution, SessionCleanupPolicy, SessionOrigin,
    SessionPermissionScope, TimerExecutorAvailability, TimerExecutorDescriptor,
    TimerExecutorSideEffect, TimerSessionCleanupStatus, TimerSessionProvenance, WorkerVersionMode,
    SESSION_SUBMIT_EXECUTOR_PERMISSION, SESSION_SUBMIT_EXECUTOR_TYPE,
    SESSION_SUBMIT_EXECUTOR_VERSION, WORKER_EXECUTOR_PERMISSION, WORKER_EXECUTOR_TYPE,
    WORKER_EXECUTOR_VERSION,
};
use nession_protocol::contracts::worker::prompt_composer::PromptComposer;
use nession_protocol::contracts::worker::v1::{
    WorkerCleanupPolicy, WorkerLaunchMode, WorkerPermissionScope, WorkerProviderId,
};
use serde_json::{json, Value};

use super::executor::{
    ExecutorCancelContext, ExecutorCancelOutcome, ExecutorError, ExecutorFinalizeContext,
    ExecutorFinalizeReceipt, ExecutorInvocationContext, ExecutorObservation,
    ExecutorObserveContext, ExecutorPrepareReceipt, ExecutorSessionMeta, ExecutorStartReceipt,
    ExecutorValidationContext, TimerExecutorHandler,
};
use super::session_executor::{
    AdapterSubmitResult, ManagedSessionCreateRequest, ObservedSessionEvent, SessionEventPollResult,
    SessionRuntimeAdapter, SessionSnapshotState,
};

/// Canonical mapping from Worker `(provider_id, launch_mode)` to
/// `RuntimeControlTransport` (matches `#5770` `WorkerLauncher`).
pub fn runtime_control_transport_for(
    provider_id: WorkerProviderId,
    launch_mode: WorkerLaunchMode,
) -> RuntimeControlTransport {
    use nession_protocol::contracts::coding_agent::CodingAgentProviderId;
    match launch_mode {
        WorkerLaunchMode::InteractiveTui => RuntimeControlTransport::ManagedPty,
        WorkerLaunchMode::ManagedAcp => match provider_id.canonical() {
            CodingAgentProviderId::Claude => RuntimeControlTransport::NativeStreamJson,
            CodingAgentProviderId::Codex => RuntimeControlTransport::NativeAppServer,
            CodingAgentProviderId::Agy => RuntimeControlTransport::NativeAcp,
        },
    }
}

/// Shared `#5581` cursor-based observation with honest snapshot fallback
/// (`QuietTerminal` never counts as completion).
async fn observe_via_adapter(
    adapter: &dyn SessionRuntimeAdapter,
    agent_id_hint: &str,
    ctx: &ExecutorObserveContext,
) -> Result<ExecutorObservation, ExecutorError> {
    let (Some(session_name), Some(instance_id)) = (
        ctx.session_name.as_deref(),
        ctx.session_instance_id.as_deref(),
    ) else {
        return Ok(ExecutorObservation::Unknown {
            reason: "missing session identity for observation".into(),
            session_meta: None,
        });
    };

    let poll = adapter
        .poll_session_events(session_name, instance_id, ctx.event_cursor.as_deref())
        .await
        .map_err(ExecutorError::unknown)?;

    match poll {
        SessionEventPollResult::Events {
            events,
            next_cursor,
        } => {
            let mut outcome: Option<ExecutorObservation> = None;
            let mut quiet_ticks: u32 = 0;
            for ev in events {
                match ev {
                    ObservedSessionEvent::QuietTerminal => {
                        quiet_ticks = quiet_ticks.saturating_add(1);
                    }
                    ObservedSessionEvent::ExecutionRunning { .. } => {
                        outcome = Some(ExecutorObservation::Running {
                            session_meta: Some(ExecutorSessionMeta {
                                event_cursor: Some(next_cursor.clone()),
                                ..Default::default()
                            }),
                        });
                    }
                    ObservedSessionEvent::AttentionRequired { reason } => {
                        outcome = Some(ExecutorObservation::WaitingAttention {
                            reason: reason.clone(),
                            session_meta: Some(ExecutorSessionMeta {
                                event_cursor: Some(next_cursor.clone()),
                                attention_reason: Some(reason),
                                ..Default::default()
                            }),
                        });
                    }
                    ObservedSessionEvent::AttentionResolved => {
                        outcome = Some(ExecutorObservation::Running {
                            session_meta: Some(ExecutorSessionMeta {
                                event_cursor: Some(next_cursor.clone()),
                                attention_reason: None,
                                ..Default::default()
                            }),
                        });
                    }
                    ObservedSessionEvent::ExecutionCompleted {
                        result_ref,
                        business_outcome,
                    } => {
                        outcome = Some(ExecutorObservation::Completed {
                            result_ref,
                            result_summary: business_outcome.clone(),
                            raw_log: None,
                            session_meta: Some(ExecutorSessionMeta {
                                event_cursor: Some(next_cursor.clone()),
                                business_outcome,
                                attention_reason: None,
                                ..Default::default()
                            }),
                        });
                    }
                    ObservedSessionEvent::ExecutionFailed { reason } => {
                        outcome = Some(ExecutorObservation::Failed {
                            reason: reason.clone(),
                            raw_log: None,
                            session_meta: Some(ExecutorSessionMeta {
                                event_cursor: Some(next_cursor.clone()),
                                business_outcome: Some(reason),
                                ..Default::default()
                            }),
                        });
                    }
                    ObservedSessionEvent::SessionTerminated { reason } => {
                        outcome = Some(ExecutorObservation::Unknown {
                            reason: format!(
                                "session terminated before authoritative completion: {reason}"
                            ),
                            session_meta: Some(ExecutorSessionMeta {
                                event_cursor: Some(next_cursor.clone()),
                                ..Default::default()
                            }),
                        });
                    }
                }
            }
            let mut obs = outcome.unwrap_or_else(|| ExecutorObservation::Running {
                session_meta: Some(ExecutorSessionMeta {
                    event_cursor: Some(next_cursor),
                    ..Default::default()
                }),
            });
            if quiet_ticks > 0 {
                match &mut obs {
                    ExecutorObservation::Running { session_meta }
                    | ExecutorObservation::WaitingAttention { session_meta, .. }
                    | ExecutorObservation::Completed { session_meta, .. }
                    | ExecutorObservation::Failed { session_meta, .. }
                    | ExecutorObservation::Unknown { session_meta, .. } => {
                        let meta = session_meta.get_or_insert_with(ExecutorSessionMeta::default);
                        meta.quiet_terminal_ticks =
                            meta.quiet_terminal_ticks.saturating_add(quiet_ticks);
                    }
                }
            }
            Ok(obs)
        }
        SessionEventPollResult::CursorExpired => {
            match adapter
                .snapshot_session_state(
                    agent_id_hint,
                    session_name,
                    instance_id,
                    ctx.native_turn_ref.as_deref(),
                )
                .await
                .map_err(ExecutorError::unknown)?
            {
                SessionSnapshotState::Running => {
                    Ok(ExecutorObservation::Running { session_meta: None })
                }
                SessionSnapshotState::WaitingAttention { reason } => {
                    Ok(ExecutorObservation::WaitingAttention {
                        reason: reason.clone(),
                        session_meta: Some(ExecutorSessionMeta {
                            attention_reason: Some(reason),
                            ..Default::default()
                        }),
                    })
                }
                SessionSnapshotState::Completed {
                    result_ref,
                    business_outcome,
                } => Ok(ExecutorObservation::Completed {
                    result_ref,
                    result_summary: business_outcome.clone(),
                    raw_log: None,
                    session_meta: Some(ExecutorSessionMeta {
                        business_outcome,
                        ..Default::default()
                    }),
                }),
                SessionSnapshotState::Failed { reason } => Ok(ExecutorObservation::Failed {
                    reason,
                    raw_log: None,
                    session_meta: None,
                }),
                SessionSnapshotState::Unknown { reason } => Ok(ExecutorObservation::Unknown {
                    reason,
                    session_meta: None,
                }),
            }
        }
    }
}

#[derive(Debug, Clone)]
struct ManagedWorkerRun {
    agent_id: String,
    session_name: String,
    session_instance_id: String,
    runtime_instance_id: String,
    provider_id: String,
    cleanup_policy: WorkerCleanupPolicy,
    keep_session: bool,
    cleaned_up: bool,
}

/// First-class `worker_execution` v1 Executor (#5771).
pub struct WorkerExecutionHandler {
    adapter: Arc<dyn SessionRuntimeAdapter>,
    managed: Mutex<BTreeMap<String, ManagedWorkerRun>>,
}

impl WorkerExecutionHandler {
    pub fn new(adapter: Arc<dyn SessionRuntimeAdapter>) -> Self {
        Self {
            adapter,
            managed: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn input_schema() -> Value {
        json!({
            "type": "object",
            "required": ["worker_id"],
            "additionalProperties": false,
            "properties": {
                "worker_id": { "type": "string" },
                "version_mode": { "type": "string", "enum": ["follow_latest", "pinned"] },
                "pinned_revision": { "type": ["integer", "null"] },
                "work_ref": {
                    "type": ["object", "null"],
                    "required": ["kind", "ref_key"],
                    "additionalProperties": false,
                    "properties": {
                        "kind": { "type": "string", "enum": ["native", "github_issue"] },
                        "ref_key": { "type": "string" }
                    }
                },
                "extra_prompt": { "type": ["string", "null"] },
                "cleanup_policy_override": {
                    "type": ["string", "null"],
                    "enum": ["reclaim_on_success", "retain_always", null]
                }
            }
        })
    }

    fn require_materialized(
        ctx: &ExecutorInvocationContext,
    ) -> Result<&MaterializedWorkerExecution, ExecutorError> {
        let cfg = validate_worker_execution_config(&ctx.config)
            .map_err(|e| ExecutorError::blocked(e.message))?;
        let Some(MaterializedExecution::Worker(mat)) = ctx.materialized.as_ref() else {
            return Err(ExecutorError::blocked(
                "worker_execution requires Server pre-materialized snapshot in TimerDesiredItem",
            ));
        };
        if mat.worker_id != cfg.worker_id {
            return Err(ExecutorError::blocked(format!(
                "materialized worker_id `{}` does not match config `{}`",
                mat.worker_id, cfg.worker_id
            )));
        }
        if cfg.version_mode == WorkerVersionMode::Pinned {
            if let Some(pinned_rev) = cfg.pinned_revision {
                if mat.worker_revision != pinned_rev {
                    return Err(ExecutorError::blocked(format!(
                        "materialized revision r{} does not match pinned r{pinned_rev}",
                        mat.worker_revision
                    )));
                }
            }
        }
        Ok(mat)
    }

    /// Race-safe 9-condition auto-reclaim fenced by atomic `keep_session`.
    async fn try_reclaim(&self, ctx: &ExecutorFinalizeContext) -> ExecutorFinalizeReceipt {
        let entry = match self.managed.lock() {
            Ok(guard) => guard.get(&ctx.run_id).cloned(),
            Err(_) => {
                return ExecutorFinalizeReceipt {
                    cleanup_status: Some(TimerSessionCleanupStatus::Failed),
                    cleanup_note: Some("managed worker run lock poisoned".into()),
                };
            }
        };
        let Some(entry) = entry else {
            return ExecutorFinalizeReceipt::default();
        };
        if entry.keep_session || ctx.keep_session {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::DetachedKeepSession),
                cleanup_note: Some("management detached via keep_session".into()),
            };
        }
        if entry.cleanup_policy == WorkerCleanupPolicy::RetainAlways {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("cleanup_policy=retain_always".into()),
            };
        }
        if entry.cleaned_up {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Reclaimed),
                cleanup_note: None,
            };
        }
        if !ctx.succeeded {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("run did not succeed; session retained".into()),
            };
        }
        if ctx.result_ref.is_none() {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("no durable result_ref recorded; session retained".into()),
            };
        }

        let insp = match self
            .adapter
            .inspect_session(&entry.agent_id, &entry.session_name)
            .await
        {
            Ok(i) => i,
            Err(err) => {
                return ExecutorFinalizeReceipt {
                    cleanup_status: Some(TimerSessionCleanupStatus::Failed),
                    cleanup_note: Some(format!("inspect failed during cleanup: {err}")),
                };
            }
        };
        if insp.instance_id != entry.session_instance_id {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("replacement fenced: live instance_id changed".into()),
            };
        }
        if insp.open_attention_reason.is_some() {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("pending attention request prevents reclaim".into()),
            };
        }
        if insp.manually_controlled {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("human takeover detected; session retained".into()),
            };
        }
        if insp.active_dependent_work {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("active dependent/background work prevents reclaim".into()),
            };
        }
        if !insp.history_persisted {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("conversation history not durably persisted".into()),
            };
        }

        // Atomic final fence against concurrent keep_session.
        if let Ok(guard) = self.managed.lock() {
            if let Some(latest) = guard.get(&ctx.run_id) {
                if latest.keep_session {
                    return ExecutorFinalizeReceipt {
                        cleanup_status: Some(TimerSessionCleanupStatus::DetachedKeepSession),
                        cleanup_note: Some("keep_session won race before terminate".into()),
                    };
                }
            }
        }

        match self
            .adapter
            .terminate_managed_session(&entry.session_name, &entry.session_instance_id)
            .await
        {
            Ok(()) => {
                if let Ok(mut guard) = self.managed.lock() {
                    if let Some(e) = guard.get_mut(&ctx.run_id) {
                        e.cleaned_up = true;
                    }
                }
                ExecutorFinalizeReceipt {
                    cleanup_status: Some(TimerSessionCleanupStatus::Reclaimed),
                    cleanup_note: None,
                }
            }
            Err(err) => ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Failed),
                cleanup_note: Some(format!("managed session terminate failed: {err}")),
            },
        }
    }
}

#[async_trait]
impl TimerExecutorHandler for WorkerExecutionHandler {
    fn descriptor(&self) -> TimerExecutorDescriptor {
        TimerExecutorDescriptor {
            executor_type: WORKER_EXECUTOR_TYPE.into(),
            executor_version: WORKER_EXECUTOR_VERSION,
            owner: "core.worker".into(),
            description: "Launch a managed Session from a Server-materialized Worker template"
                .into(),
            input_schema: Self::input_schema(),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "worker_id": { "type": "string" },
                    "worker_revision": { "type": "integer" },
                    "session_name": { "type": "string" },
                    "session_instance_id": { "type": "string" },
                    "runtime_instance_id": { "type": "string" },
                    "provider_id": { "type": "string" },
                    "conversation_id": { "type": "string" },
                    "work_ref": { "type": "string" },
                    "cleanup_status": { "type": "string" }
                }
            }),
            portability: vec!["linux".into(), "macos".into()],
            availability: TimerExecutorAvailability::Available,
            availability_reason: None,
            required_permissions: vec![WORKER_EXECUTOR_PERMISSION.into()],
            side_effect: TimerExecutorSideEffect::Mutating,
            supports_idempotent_replay: false,
            supports_cancellation: true,
        }
    }

    fn validate_config(
        &self,
        config: &Value,
        _ctx: &ExecutorValidationContext,
    ) -> Result<(), ExecutorError> {
        let _ = validate_worker_execution_config(config)
            .map_err(|e| ExecutorError::blocked(e.message))?;
        Ok(())
    }

    async fn prepare(
        &self,
        ctx: &ExecutorInvocationContext,
    ) -> Result<ExecutorPrepareReceipt, ExecutorError> {
        let mat = Self::require_materialized(ctx)?;
        if mat.permission_scope == WorkerPermissionScope::ReadOnly {
            self.adapter
                .check_read_only_enforcement(
                    mat.provider_id.as_str(),
                    mat.sandbox_profile.as_deref(),
                )
                .await
                .map_err(ExecutorError::blocked)?;
        }
        if let Some(raw_policy) = &mat.sandbox_policy {
            let _: SandboxPolicy = serde_json::from_value(raw_policy.clone()).map_err(|e| {
                ExecutorError::blocked(format!("invalid materialized sandbox_policy: {e}"))
            })?;
        }
        let mut env_keys: Vec<String> = mat
            .env_snapshots
            .iter()
            .flat_map(|snap| snap.vars.iter().map(|(k, _)| k.clone()))
            .collect();
        env_keys.sort();
        env_keys.dedup();
        let cfg = validate_worker_execution_config(&ctx.config)
            .map_err(|e| ExecutorError::blocked(e.message))?;
        let work_ref = cfg.work_ref.as_ref().or(mat.work_ref.as_ref());
        let work_ref_status = Some(match work_ref {
            Some(wr) => format!("present:{}", wr.canonical_string()),
            None => "none".into(),
        });
        Ok(ExecutorPrepareReceipt {
            prepared_ref: Some(format!("worker-{}@r{}", mat.worker_id, mat.worker_revision)),
            env_keys,
            work_ref_status,
            detail: Some(format!(
                "materialized {}@r{} ({})",
                mat.worker_id,
                mat.worker_revision,
                mat.provider_id.as_str()
            )),
        })
    }

    async fn start(
        &self,
        ctx: &ExecutorInvocationContext,
    ) -> Result<ExecutorStartReceipt, ExecutorError> {
        let cfg = validate_worker_execution_config(&ctx.config)
            .map_err(|e| ExecutorError::blocked(e.message))?;
        let mat = Self::require_materialized(ctx)?.clone();
        let work_ref = cfg.work_ref.or(mat.work_ref);
        let extra_prompt = cfg.extra_prompt.or(mat.extra_prompt);
        let cleanup_policy = cfg.cleanup_policy_override.unwrap_or(mat.cleanup_policy);

        let resolved_work = match &work_ref {
            Some(wr) => match &ctx.resolved_work_context {
                Some(pre) if pre.work_ref == *wr => Some(pre.clone()),
                _ => Some(
                    self.adapter
                        .resolve_work_context(wr, &mat.working_dir)
                        .await
                        .map_err(ExecutorError::blocked)?,
                ),
            },
            None => None,
        };
        let composed_prompt = PromptComposer::compose(
            &mat.base_prompt,
            resolved_work.as_ref(),
            extra_prompt.as_deref(),
        );

        let sandbox_policy = match mat.sandbox_policy {
            Some(v) => Some(serde_json::from_value::<SandboxPolicy>(v).map_err(|e| {
                ExecutorError::blocked(format!("invalid materialized sandbox_policy: {e}"))
            })?),
            None => None,
        };

        let session_name = format!("timer-{}", ctx.run_id);
        let managed_policy = match cleanup_policy {
            WorkerCleanupPolicy::ReclaimOnSuccess => SessionCleanupPolicy::ReclaimOnSuccess,
            WorkerCleanupPolicy::RetainAlways => SessionCleanupPolicy::RetainAlways,
        };
        let permission_scope = match mat.permission_scope {
            WorkerPermissionScope::ReadOnly => SessionPermissionScope::ReadOnly,
            WorkerPermissionScope::WorkspaceWrite => SessionPermissionScope::WorkspaceWrite,
        };
        let provenance = TimerSessionProvenance {
            origin: SessionOrigin::Timer,
            owner_ref: ctx.timer_id.clone(),
            timer_id: ctx.timer_id.clone(),
            run_id: ctx.run_id.clone(),
            managed_policy,
            managed_revision: ctx.config_revision,
            keep_session: false,
        };
        let initial_cursor = self.adapter.current_event_cursor();

        let canonical_provider_id = mat.provider_id.coding_agent_provider_id();
        let instance_id = self
            .adapter
            .create_managed_session(&ManagedSessionCreateRequest {
                session_name: session_name.clone(),
                project_id: mat.project_id.clone().unwrap_or_default(),
                location_id: mat.location_id.clone(),
                checkout_mode: mat.checkout_mode,
                working_dir: mat.working_dir.clone(),
                env_snapshots: mat.env_snapshots.clone(),
                sandbox_policy,
                workspace_template: None,
                provider_id: canonical_provider_id.to_string(),
                launch_mode: mat.launch_mode,
                model: None,
                account_ref: None,
                env_profile: mat.env_files.first().cloned(),
                sandbox_profile: mat.sandbox_profile.clone(),
                permission_scope,
                provenance,
                worker_id: Some(mat.worker_id.clone()),
                worker_revision: Some(mat.worker_revision),
                worker_name: Some(mat.worker_name.clone()),
                work_ref: work_ref.clone(),
            })
            .await
            .map_err(ExecutorError::failed)?;

        let transport = runtime_control_transport_for(mat.provider_id, mat.launch_mode);
        let (runtime_instance_id, entered_conv_ref) = self
            .adapter
            .enter_provider(
                &ctx.agent_id,
                &session_name,
                &instance_id,
                canonical_provider_id,
                &format!("enter-{}", ctx.run_id),
                Some(transport),
            )
            .await
            .map_err(ExecutorError::failed)?;
        let entered_conv_id = entered_conv_ref
            .as_ref()
            .map(|c| c.provider_conversation_id.clone());

        let submit = self
            .adapter
            .submit_prompt(
                &ctx.agent_id,
                &session_name,
                &instance_id,
                &runtime_instance_id,
                canonical_provider_id,
                entered_conv_ref.as_ref(),
                &composed_prompt,
                &ctx.idempotency_key,
            )
            .await
            .map_err(ExecutorError::unknown)?;

        let canonical_work_ref = work_ref
            .as_ref()
            .map(nession_protocol::contracts::worker::v1::WorkerWorkRef::canonical_string);
        match submit {
            AdapterSubmitResult::Accepted {
                submission_receipt,
                native_turn_ref,
                conversation_id,
            } => {
                if let Ok(mut guard) = self.managed.lock() {
                    guard.insert(
                        ctx.run_id.clone(),
                        ManagedWorkerRun {
                            agent_id: ctx.agent_id.clone(),
                            session_name: session_name.clone(),
                            session_instance_id: instance_id.clone(),
                            runtime_instance_id: runtime_instance_id.clone(),
                            provider_id: canonical_provider_id.to_string(),
                            cleanup_policy,
                            keep_session: false,
                            cleaned_up: false,
                        },
                    );
                }
                Ok(ExecutorStartReceipt::InFlight {
                    submission_receipt,
                    external_ref: native_turn_ref.clone(),
                    session_meta: Some(ExecutorSessionMeta {
                        session_name: Some(session_name),
                        session_instance_id: Some(instance_id),
                        runtime_instance_id: Some(runtime_instance_id),
                        provider_id: Some(canonical_provider_id.to_string()),
                        conversation_id: conversation_id.or(entered_conv_id),
                        native_turn_ref,
                        event_cursor: initial_cursor,
                        cleanup_status: Some(TimerSessionCleanupStatus::Pending),
                        keep_session: Some(false),
                        worker_id: Some(mat.worker_id),
                        worker_revision: Some(mat.worker_revision),
                        work_ref: canonical_work_ref.clone(),
                        working_dir: Some(mat.working_dir.clone()),
                        sandbox_profile: mat.sandbox_profile.clone(),
                        work_binding_status: Some(if canonical_work_ref.is_some() {
                            "bound".into()
                        } else {
                            "none".into()
                        }),
                        ..Default::default()
                    }),
                })
            }
            AdapterSubmitResult::InputDispatched { submission_receipt } => {
                if let Ok(mut guard) = self.managed.lock() {
                    guard.insert(
                        ctx.run_id.clone(),
                        ManagedWorkerRun {
                            agent_id: ctx.agent_id.clone(),
                            session_name: session_name.clone(),
                            session_instance_id: instance_id.clone(),
                            runtime_instance_id: runtime_instance_id.clone(),
                            provider_id: canonical_provider_id.to_string(),
                            cleanup_policy,
                            keep_session: false,
                            cleaned_up: false,
                        },
                    );
                }
                Ok(ExecutorStartReceipt::InFlight {
                    submission_receipt,
                    external_ref: None,
                    session_meta: Some(ExecutorSessionMeta {
                        session_name: Some(session_name),
                        session_instance_id: Some(instance_id),
                        runtime_instance_id: Some(runtime_instance_id),
                        provider_id: Some(canonical_provider_id.to_string()),
                        conversation_id: entered_conv_id,
                        event_cursor: initial_cursor,
                        cleanup_status: Some(TimerSessionCleanupStatus::Pending),
                        keep_session: Some(false),
                        worker_id: Some(mat.worker_id),
                        worker_revision: Some(mat.worker_revision),
                        work_ref: canonical_work_ref.clone(),
                        working_dir: Some(mat.working_dir),
                        sandbox_profile: mat.sandbox_profile,
                        work_binding_status: Some(if canonical_work_ref.is_some() {
                            "bound".into()
                        } else {
                            "none".into()
                        }),
                        ..Default::default()
                    }),
                })
            }
            AdapterSubmitResult::RefusedBeforeSend { reason } => Err(ExecutorError::failed(reason)),
            AdapterSubmitResult::Indeterminate { reason } => Err(ExecutorError::unknown(reason)),
        }
    }

    async fn observe(
        &self,
        ctx: &ExecutorObserveContext,
    ) -> Result<ExecutorObservation, ExecutorError> {
        let agent_id = self
            .managed
            .lock()
            .ok()
            .and_then(|g| g.get(&ctx.run_id).map(|e| e.agent_id.clone()))
            .unwrap_or_default();
        observe_via_adapter(self.adapter.as_ref(), &agent_id, ctx).await
    }

    async fn cancel(
        &self,
        ctx: &ExecutorCancelContext,
    ) -> Result<ExecutorCancelOutcome, ExecutorError> {
        let entry = self
            .managed
            .lock()
            .ok()
            .and_then(|g| g.get(&ctx.run_id).cloned());
        let (Some(entry), Some(native_turn_ref)) = (entry, ctx.native_turn_ref.as_deref()) else {
            return Ok(ExecutorCancelOutcome::Ambiguous {
                reason: "missing active runtime binding to confirm cancellation".into(),
            });
        };
        let rt_id = ctx
            .runtime_instance_id
            .as_deref()
            .unwrap_or(&entry.runtime_instance_id);
        self.adapter
            .cancel_turn(
                &entry.agent_id,
                &entry.session_name,
                &entry.session_instance_id,
                rt_id,
                &entry.provider_id,
                Some(native_turn_ref),
                &format!("cancel-{}", ctx.run_id),
            )
            .await
            .map_err(ExecutorError::unknown)
    }

    async fn finalize(
        &self,
        ctx: &ExecutorFinalizeContext,
    ) -> Result<ExecutorFinalizeReceipt, ExecutorError> {
        Ok(self.try_reclaim(ctx).await)
    }

    async fn on_keep_session(&self, run_id: &str) -> Result<(), ExecutorError> {
        if let Ok(mut guard) = self.managed.lock() {
            if let Some(entry) = guard.get_mut(run_id) {
                entry.keep_session = true;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct BorrowedSessionRun {
    agent_id: String,
    session_name: String,
    session_instance_id: String,
    runtime_instance_id: String,
    provider_id: String,
}

/// First-class `session_submit_execution` v1 Executor (#5771).
/// Borrows an existing Session under strict `SessionAffinity`, requires real
/// `runtime_instance_id`, refuses busy/manual targets, and never auto-reclaims.
pub struct SessionSubmitExecutionHandler {
    adapter: Arc<dyn SessionRuntimeAdapter>,
    borrowed: Mutex<BTreeMap<String, BorrowedSessionRun>>,
}

impl SessionSubmitExecutionHandler {
    pub fn new(adapter: Arc<dyn SessionRuntimeAdapter>) -> Self {
        Self {
            adapter,
            borrowed: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn input_schema() -> Value {
        json!({
            "type": "object",
            "required": ["target_session", "target_instance_id", "prompt"],
            "additionalProperties": false,
            "properties": {
                "target_session": { "type": "string" },
                "target_instance_id": { "type": "string" },
                "provider_id": {
                    "type": ["string", "null"],
                    "enum": nession_protocol::contracts::coding_agent::CodingAgentProviderId::legacy_compat_input_values()
                        .iter()
                        .map(|v| json!(*v))
                        .chain(std::iter::once(Value::Null))
                        .collect::<Vec<_>>()
                },
                "expected_conversation_id": { "type": ["string", "null"] },
                "prompt": { "type": "string" },
                "work_ref": {
                    "type": ["object", "null"],
                    "required": ["kind", "ref_key"],
                    "additionalProperties": false,
                    "properties": {
                        "kind": { "type": "string", "enum": ["native", "github_issue"] },
                        "ref_key": { "type": "string" }
                    }
                }
            }
        })
    }
}

#[async_trait]
impl TimerExecutorHandler for SessionSubmitExecutionHandler {
    fn descriptor(&self) -> TimerExecutorDescriptor {
        TimerExecutorDescriptor {
            executor_type: SESSION_SUBMIT_EXECUTOR_TYPE.into(),
            executor_version: SESSION_SUBMIT_EXECUTOR_VERSION,
            owner: "core.session_submit".into(),
            description: "Submit a prompt into an existing Session (never auto-reclaimed)".into(),
            input_schema: Self::input_schema(),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "session_name": { "type": "string" },
                    "session_instance_id": { "type": "string" },
                    "runtime_instance_id": { "type": "string" },
                    "provider_id": { "type": "string" },
                    "conversation_id": { "type": "string" },
                    "work_ref": { "type": "string" },
                    "cleanup_status": { "type": "string" }
                }
            }),
            portability: vec!["linux".into(), "macos".into()],
            availability: TimerExecutorAvailability::Available,
            availability_reason: None,
            required_permissions: vec![SESSION_SUBMIT_EXECUTOR_PERMISSION.into()],
            side_effect: TimerExecutorSideEffect::Mutating,
            supports_idempotent_replay: false,
            supports_cancellation: true,
        }
    }

    fn validate_config(
        &self,
        config: &Value,
        _ctx: &ExecutorValidationContext,
    ) -> Result<(), ExecutorError> {
        let _ = validate_session_submit_execution_config(config)
            .map_err(|e| ExecutorError::blocked(e.message))?;
        Ok(())
    }

    async fn start(
        &self,
        ctx: &ExecutorInvocationContext,
    ) -> Result<ExecutorStartReceipt, ExecutorError> {
        let cfg = validate_session_submit_execution_config(&ctx.config)
            .map_err(|e| ExecutorError::blocked(e.message))?;
        let insp = self
            .adapter
            .inspect_session(&ctx.agent_id, &cfg.target_session)
            .await
            .map_err(ExecutorError::blocked)?;

        if insp.instance_id != cfg.target_instance_id {
            return Err(ExecutorError::blocked(format!(
                "stale Session instance for `{}`: expected `{}`, live is `{}`",
                cfg.target_session, cfg.target_instance_id, insp.instance_id
            )));
        }
        if let Some(expected_conv) = cfg.expected_conversation_id.as_deref() {
            if insp.conversation_id() != Some(expected_conv) {
                return Err(ExecutorError::blocked(format!(
                    "conversation identity mismatch for `{}`: expected `{expected_conv}`",
                    cfg.target_session
                )));
            }
        }
        if insp.busy {
            return Err(ExecutorError::blocked(format!(
                "target Session `{}` is busy; refusing concurrent prompt injection",
                cfg.target_session
            )));
        }
        if insp.manually_controlled {
            return Err(ExecutorError::blocked(format!(
                "target Session `{}` is manually controlled; refusing automated prompt injection",
                cfg.target_session
            )));
        }
        let inspected_conv_id = insp.conversation_id().map(str::to_string);
        let runtime_instance_id = insp.runtime_instance_id.ok_or_else(|| {
            ExecutorError::blocked(format!(
                "target Session `{}` has no active Coding Agent runtime_instance_id (refusing tmux instance_id fallback)",
                cfg.target_session
            ))
        })?;
        let provider_id = cfg
            .provider_id
            .map(|p| p.coding_agent_provider_id().to_string())
            .or_else(|| {
                insp.provider_id.as_deref().map(|raw| {
                    nession_protocol::contracts::coding_agent::CodingAgentProviderId::normalize_or_passthrough(raw).to_string()
                })
            })
            .ok_or_else(|| {
                ExecutorError::blocked(format!(
                    "unable to resolve provider_id for existing Session `{}`",
                    cfg.target_session
                ))
            })?;

        let resolved_work = match &cfg.work_ref {
            Some(wr) => match &ctx.resolved_work_context {
                Some(pre) if pre.work_ref == *wr => Some(pre.clone()),
                _ => Some(
                    self.adapter
                        .resolve_work_context(wr, "")
                        .await
                        .map_err(ExecutorError::blocked)?,
                ),
            },
            None => None,
        };
        let composed_prompt = PromptComposer::compose(&cfg.prompt, resolved_work.as_ref(), None);
        let initial_cursor = self.adapter.current_event_cursor();

        let submit = self
            .adapter
            .submit_prompt(
                &ctx.agent_id,
                &cfg.target_session,
                &insp.instance_id,
                &runtime_instance_id,
                &provider_id,
                insp.conversation_ref.as_ref(),
                &composed_prompt,
                &ctx.idempotency_key,
            )
            .await
            .map_err(ExecutorError::unknown)?;

        let canonical_work_ref = cfg
            .work_ref
            .as_ref()
            .map(nession_protocol::contracts::worker::v1::WorkerWorkRef::canonical_string);
        match submit {
            AdapterSubmitResult::Accepted {
                submission_receipt,
                native_turn_ref,
                conversation_id,
            } => {
                if let Ok(mut guard) = self.borrowed.lock() {
                    guard.insert(
                        ctx.run_id.clone(),
                        BorrowedSessionRun {
                            agent_id: ctx.agent_id.clone(),
                            session_name: cfg.target_session.clone(),
                            session_instance_id: insp.instance_id.clone(),
                            runtime_instance_id: runtime_instance_id.clone(),
                            provider_id: provider_id.clone(),
                        },
                    );
                }
                Ok(ExecutorStartReceipt::InFlight {
                    submission_receipt,
                    external_ref: native_turn_ref.clone(),
                    session_meta: Some(ExecutorSessionMeta {
                        session_name: Some(cfg.target_session),
                        session_instance_id: Some(insp.instance_id),
                        runtime_instance_id: Some(runtime_instance_id),
                        provider_id: Some(provider_id),
                        conversation_id: conversation_id.or(inspected_conv_id),
                        native_turn_ref,
                        event_cursor: initial_cursor,
                        cleanup_status: Some(TimerSessionCleanupStatus::NotApplicable),
                        keep_session: Some(true),
                        work_ref: canonical_work_ref.clone(),
                        work_binding_status: Some(if canonical_work_ref.is_some() {
                            "bound".into()
                        } else {
                            "none".into()
                        }),
                        ..Default::default()
                    }),
                })
            }
            AdapterSubmitResult::InputDispatched { submission_receipt } => {
                if let Ok(mut guard) = self.borrowed.lock() {
                    guard.insert(
                        ctx.run_id.clone(),
                        BorrowedSessionRun {
                            agent_id: ctx.agent_id.clone(),
                            session_name: cfg.target_session.clone(),
                            session_instance_id: insp.instance_id.clone(),
                            runtime_instance_id: runtime_instance_id.clone(),
                            provider_id: provider_id.clone(),
                        },
                    );
                }
                Ok(ExecutorStartReceipt::InFlight {
                    submission_receipt,
                    external_ref: None,
                    session_meta: Some(ExecutorSessionMeta {
                        session_name: Some(cfg.target_session),
                        session_instance_id: Some(insp.instance_id),
                        runtime_instance_id: Some(runtime_instance_id),
                        provider_id: Some(provider_id),
                        conversation_id: inspected_conv_id,
                        event_cursor: initial_cursor,
                        cleanup_status: Some(TimerSessionCleanupStatus::NotApplicable),
                        keep_session: Some(true),
                        work_ref: canonical_work_ref.clone(),
                        work_binding_status: Some(if canonical_work_ref.is_some() {
                            "bound".into()
                        } else {
                            "none".into()
                        }),
                        ..Default::default()
                    }),
                })
            }
            AdapterSubmitResult::RefusedBeforeSend { reason } => Err(ExecutorError::failed(reason)),
            AdapterSubmitResult::Indeterminate { reason } => Err(ExecutorError::unknown(reason)),
        }
    }

    async fn observe(
        &self,
        ctx: &ExecutorObserveContext,
    ) -> Result<ExecutorObservation, ExecutorError> {
        let agent_id = self
            .borrowed
            .lock()
            .ok()
            .and_then(|g| g.get(&ctx.run_id).map(|e| e.agent_id.clone()))
            .unwrap_or_default();
        observe_via_adapter(self.adapter.as_ref(), &agent_id, ctx).await
    }

    async fn cancel(
        &self,
        ctx: &ExecutorCancelContext,
    ) -> Result<ExecutorCancelOutcome, ExecutorError> {
        let entry = self
            .borrowed
            .lock()
            .ok()
            .and_then(|g| g.get(&ctx.run_id).cloned());
        let (Some(entry), Some(native_turn_ref)) = (entry, ctx.native_turn_ref.as_deref()) else {
            return Ok(ExecutorCancelOutcome::Ambiguous {
                reason: "missing active runtime binding to confirm cancellation".into(),
            });
        };
        let rt_id = ctx
            .runtime_instance_id
            .as_deref()
            .unwrap_or(&entry.runtime_instance_id);
        self.adapter
            .cancel_turn(
                &entry.agent_id,
                &entry.session_name,
                &entry.session_instance_id,
                rt_id,
                &entry.provider_id,
                Some(native_turn_ref),
                &format!("cancel-{}", ctx.run_id),
            )
            .await
            .map_err(ExecutorError::unknown)
    }

    async fn finalize(
        &self,
        _ctx: &ExecutorFinalizeContext,
    ) -> Result<ExecutorFinalizeReceipt, ExecutorError> {
        // Borrowed Sessions are NEVER auto-reclaimed.
        Ok(ExecutorFinalizeReceipt {
            cleanup_status: Some(TimerSessionCleanupStatus::NotApplicable),
            cleanup_note: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::session_executor::SessionInspection;
    use nession_protocol::contracts::worker::prompt_composer::ResolvedWorkContext;
    use nession_protocol::contracts::worker::v1::{WorkerWorkRef, WorkerWorkRefKind};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestAdapter {
        sessions: Mutex<BTreeMap<String, SessionInspection>>,
        last_create_dir: Mutex<Option<String>>,
        last_create_location_id: Mutex<Option<String>>,
        last_create_checkout_mode:
            Mutex<Option<nession_protocol::contracts::project::v1::LocationCheckoutMode>>,
        last_create_provider: Mutex<Option<String>>,
        last_enter_provider: Mutex<Option<String>>,
        last_submit_provider: Mutex<Option<String>>,
        last_submit_rt_id: Mutex<Option<String>>,
        last_submit_conv_ref: Mutex<Option<nession_coding_agent::ConversationRef>>,
        last_cancel_provider: Mutex<Option<String>>,
        last_prompt: Mutex<Option<String>>,
        last_transport: Mutex<Option<RuntimeControlTransport>>,
        submit_result: Mutex<AdapterSubmitResult>,
        terminate_calls: AtomicUsize,
        poll_events: Mutex<SessionEventPollResult>,
    }

    impl TestAdapter {
        fn new() -> Self {
            Self {
                sessions: Mutex::new(BTreeMap::new()),
                last_create_dir: Mutex::new(None),
                last_create_location_id: Mutex::new(None),
                last_create_checkout_mode: Mutex::new(None),
                last_create_provider: Mutex::new(None),
                last_enter_provider: Mutex::new(None),
                last_submit_provider: Mutex::new(None),
                last_submit_rt_id: Mutex::new(None),
                last_submit_conv_ref: Mutex::new(None),
                last_cancel_provider: Mutex::new(None),
                last_prompt: Mutex::new(None),
                last_transport: Mutex::new(None),
                submit_result: Mutex::new(AdapterSubmitResult::Accepted {
                    submission_receipt: "rcpt-1".into(),
                    native_turn_ref: Some("turn-1".into()),
                    conversation_id: Some("conv-w1".into()),
                }),
                terminate_calls: AtomicUsize::new(0),
                poll_events: Mutex::new(SessionEventPollResult::Events {
                    events: vec![ObservedSessionEvent::QuietTerminal],
                    next_cursor: "1".into(),
                }),
            }
        }
    }

    #[async_trait]
    impl SessionRuntimeAdapter for TestAdapter {
        async fn inspect_session(
            &self,
            _agent_id: &str,
            session_name: &str,
        ) -> Result<SessionInspection, String> {
            self.sessions
                .lock()
                .unwrap()
                .get(session_name)
                .cloned()
                .ok_or_else(|| format!("missing `{session_name}`"))
        }

        async fn check_read_only_enforcement(
            &self,
            _provider_id: &str,
            _sandbox_profile: Option<&str>,
        ) -> Result<(), String> {
            Ok(())
        }

        async fn create_managed_session(
            &self,
            req: &ManagedSessionCreateRequest,
        ) -> Result<String, String> {
            *self.last_create_dir.lock().unwrap() = Some(req.working_dir.clone());
            *self.last_create_location_id.lock().unwrap() = req.location_id.clone();
            *self.last_create_checkout_mode.lock().unwrap() = req.checkout_mode;
            *self.last_create_provider.lock().unwrap() = Some(req.provider_id.clone());
            let inst = format!("inst-{}", req.provenance.run_id);
            self.sessions.lock().unwrap().insert(
                req.session_name.clone(),
                SessionInspection {
                    instance_id: inst.clone(),
                    runtime_instance_id: Some(format!("rt-{inst}")),
                    provider_id: Some(req.provider_id.clone()),
                    conversation_ref: Some(nession_coding_agent::ConversationRef {
                        scope: nession_coding_agent::HistoryScope {
                            agent_id: "agent-a".into(),
                            provider_id: req.provider_id.clone(),
                            storage_scope_id: "sealed-scope-w1".into(),
                        },
                        provider_conversation_id: "conv-w1".into(),
                    }),
                    busy: false,
                    manually_controlled: false,
                    open_attention_reason: None,
                    active_dependent_work: false,
                    history_persisted: true,
                },
            );
            Ok(inst)
        }

        async fn enter_provider(
            &self,
            agent_id: &str,
            _session_name: &str,
            instance_id: &str,
            provider_id: &str,
            _operation_request_id: &str,
            control_transport: Option<RuntimeControlTransport>,
        ) -> Result<(String, Option<nession_coding_agent::ConversationRef>), String> {
            *self.last_enter_provider.lock().unwrap() = Some(provider_id.to_string());
            *self.last_transport.lock().unwrap() = control_transport;
            Ok((
                format!("rt-{instance_id}"),
                Some(nession_coding_agent::ConversationRef {
                    scope: nession_coding_agent::HistoryScope {
                        agent_id: agent_id.into(),
                        provider_id: provider_id.into(),
                        storage_scope_id: "sealed-scope-w1".into(),
                    },
                    provider_conversation_id: "conv-w1".into(),
                }),
            ))
        }

        #[allow(clippy::too_many_arguments)]
        async fn submit_prompt(
            &self,
            _agent_id: &str,
            _session_name: &str,
            _instance_id: &str,
            runtime_instance_id: &str,
            provider_id: &str,
            expected_conversation_ref: Option<&nession_coding_agent::ConversationRef>,
            prompt: &str,
            _operation_request_id: &str,
        ) -> Result<AdapterSubmitResult, String> {
            *self.last_submit_provider.lock().unwrap() = Some(provider_id.to_string());
            *self.last_submit_rt_id.lock().unwrap() = Some(runtime_instance_id.to_string());
            *self.last_submit_conv_ref.lock().unwrap() = expected_conversation_ref.cloned();
            *self.last_prompt.lock().unwrap() = Some(prompt.to_string());
            Ok(self.submit_result.lock().unwrap().clone())
        }

        async fn poll_session_events(
            &self,
            _session_name: &str,
            _instance_id: &str,
            _cursor: Option<&str>,
        ) -> Result<SessionEventPollResult, String> {
            Ok(self.poll_events.lock().unwrap().clone())
        }

        async fn snapshot_session_state(
            &self,
            _agent_id: &str,
            _session_name: &str,
            _instance_id: &str,
            _native_turn_ref: Option<&str>,
        ) -> Result<SessionSnapshotState, String> {
            Ok(SessionSnapshotState::Unknown {
                reason: "no event".into(),
            })
        }

        #[allow(clippy::too_many_arguments)]
        async fn cancel_turn(
            &self,
            _agent_id: &str,
            _session_name: &str,
            _instance_id: &str,
            _runtime_instance_id: &str,
            provider_id: &str,
            _native_turn_ref: Option<&str>,
            _operation_request_id: &str,
        ) -> Result<ExecutorCancelOutcome, String> {
            *self.last_cancel_provider.lock().unwrap() = Some(provider_id.to_string());
            Ok(ExecutorCancelOutcome::Stopped {
                reason: Some("stopped".into()),
            })
        }

        async fn terminate_managed_session(
            &self,
            _session_name: &str,
            _expected_instance_id: &str,
        ) -> Result<(), String> {
            self.terminate_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn worker_execution_launches_real_dir_composes_prompt_and_respects_keep_fence() {
        let adapter = Arc::new(TestAdapter::new());
        let handler = WorkerExecutionHandler::new(adapter.clone());
        let work_ref = WorkerWorkRef {
            kind: WorkerWorkRefKind::Native,
            ref_key: "work-5771".into(),
        };
        let mat = MaterializedWorkerExecution {
            worker_id: "worker-audit".into(),
            worker_name: "Audit".into(),
            worker_revision: 2,
            project_id: None,
            location_id: None,
            checkout_mode: None,
            agent_id: "agent-a".into(),
            working_dir: "/real/repo/path".into(),
            env_files: vec!["audit.env".into()],
            env_snapshots: vec![],
            sandbox_profile: None,
            sandbox_policy: None,
            permission_scope: WorkerPermissionScope::ReadOnly,
            provider_id: WorkerProviderId::ClaudeCode,
            launch_mode: WorkerLaunchMode::InteractiveTui,
            base_prompt: "Audit:\n{{work}}".into(),
            extra_prompt: Some("Check timers.".into()),
            work_ref: Some(work_ref.clone()),
            cleanup_policy: WorkerCleanupPolicy::ReclaimOnSuccess,
            default_timeout_seconds: 300,
            materialized_at_ms: 100,
        };
        let ctx = ExecutorInvocationContext {
            run_id: "run-w1".into(),
            timer_id: "timer-w1".into(),
            agent_id: "agent-a".into(),
            epoch: 1,
            desired_revision: 1,
            config_revision: 1,
            planned_slot_ms: 1000,
            attempt: 1,
            idempotency_key: "idem-w1".into(),
            config: json!({
                "worker_id": "worker-audit",
                "version_mode": "pinned",
                "pinned_revision": 2
            }),
            granted_permissions: vec![WORKER_EXECUTOR_PERMISSION.into()],
            fencing_token: "agent-a:1:1".into(),
            materialized: Some(MaterializedExecution::Worker(mat)),
            resolved_work_context: Some(ResolvedWorkContext {
                work_ref,
                title: "Multi-exec".into(),
                status: Some("open".into()),
                url: None,
                labels: vec![],
                summary: None,
                body: Some("Finish SC-03".into()),
            }),
        };

        assert!(handler.prepare(&ctx).await.is_ok());
        let ExecutorStartReceipt::InFlight { session_meta, .. } =
            handler.start(&ctx).await.unwrap()
        else {
            panic!("expected InFlight");
        };
        assert_eq!(
            adapter.last_create_dir.lock().unwrap().as_deref(),
            Some("/real/repo/path")
        );
        assert_eq!(
            adapter.last_create_provider.lock().unwrap().as_deref(),
            Some("claude")
        );
        assert_eq!(
            adapter.last_enter_provider.lock().unwrap().as_deref(),
            Some("claude")
        );
        assert_eq!(
            adapter.last_submit_provider.lock().unwrap().as_deref(),
            Some("claude")
        );
        assert_eq!(
            *adapter.last_transport.lock().unwrap(),
            Some(RuntimeControlTransport::ManagedPty)
        );
        let prompt = adapter.last_prompt.lock().unwrap().clone().unwrap();
        assert!(prompt.contains("Multi-exec"));
        assert!(prompt.contains("## Additional Instructions\nCheck timers."));
        let meta = session_meta.unwrap();
        assert_eq!(meta.provider_id.as_deref(), Some("claude"));
        assert_eq!(meta.worker_id.as_deref(), Some("worker-audit"));
        assert_eq!(meta.worker_revision, Some(2));
        assert_eq!(meta.runtime_instance_id.as_deref(), Some("rt-inst-run-w1"));

        // QuietTerminal never completes!
        let obs = handler
            .observe(&ExecutorObserveContext {
                run_id: "run-w1".into(),
                timer_id: "timer-w1".into(),
                submission_receipt: Some("rcpt-1".into()),
                external_ref: Some("turn-1".into()),
                event_cursor: None,
                session_name: Some("timer-run-w1".into()),
                session_instance_id: Some("inst-run-w1".into()),
                runtime_instance_id: Some("rt-inst-run-w1".into()),
                provider_id: Some("claude-code".into()),
                native_turn_ref: Some("turn-1".into()),
            })
            .await
            .unwrap();
        assert!(matches!(obs, ExecutorObservation::Running { .. }));

        // keep_session blocks auto-reclaim atomically.
        handler.on_keep_session("run-w1").await.unwrap();
        let fin = handler
            .finalize(&ExecutorFinalizeContext {
                run_id: "run-w1".into(),
                timer_id: "timer-w1".into(),
                submission_receipt: Some("rcpt-1".into()),
                succeeded: true,
                result_ref: Some("res-1".into()),
                keep_session: false,
            })
            .await
            .unwrap();
        assert_eq!(
            fin.cleanup_status,
            Some(TimerSessionCleanupStatus::DetachedKeepSession)
        );
        assert_eq!(adapter.terminate_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn session_submit_uses_real_runtime_instance_id_and_never_reclaims() {
        let adapter = Arc::new(TestAdapter::new());
        adapter.sessions.lock().unwrap().insert(
            "review".into(),
            SessionInspection {
                instance_id: "tmux-inst-1".into(),
                runtime_instance_id: Some("coding-agent-rt-99".into()),
                provider_id: Some("codex".into()),
                conversation_ref: Some(nession_coding_agent::ConversationRef {
                    scope: nession_coding_agent::HistoryScope {
                        agent_id: "agent-a".into(),
                        provider_id: "codex".into(),
                        storage_scope_id: "sealed-scope-42".into(),
                    },
                    provider_conversation_id: "conv-42".into(),
                }),
                busy: false,
                manually_controlled: false,
                open_attention_reason: None,
                active_dependent_work: false,
                history_persisted: true,
            },
        );
        let handler = SessionSubmitExecutionHandler::new(adapter.clone());
        let ctx = ExecutorInvocationContext {
            run_id: "run-s1".into(),
            timer_id: "timer-s1".into(),
            agent_id: "agent-a".into(),
            epoch: 1,
            desired_revision: 1,
            config_revision: 1,
            planned_slot_ms: 1000,
            attempt: 1,
            idempotency_key: "idem-s1".into(),
            config: json!({
                "target_session": "review",
                "target_instance_id": "tmux-inst-1",
                "prompt": "Status?"
            }),
            granted_permissions: vec![SESSION_SUBMIT_EXECUTOR_PERMISSION.into()],
            fencing_token: "agent-a:1:1".into(),
            materialized: None,
            resolved_work_context: None,
        };
        let ExecutorStartReceipt::InFlight { session_meta, .. } =
            handler.start(&ctx).await.unwrap()
        else {
            panic!("expected InFlight");
        };
        // Must pass real runtime_instance_id, NOT tmux instance_id!
        assert_eq!(
            adapter.last_submit_rt_id.lock().unwrap().as_deref(),
            Some("coding-agent-rt-99")
        );
        let meta = session_meta.unwrap();
        assert_eq!(meta.keep_session, Some(true));
        assert_eq!(
            meta.cleanup_status,
            Some(TimerSessionCleanupStatus::NotApplicable)
        );
        let fin = handler
            .finalize(&ExecutorFinalizeContext {
                run_id: "run-s1".into(),
                timer_id: "timer-s1".into(),
                submission_receipt: Some("rcpt-1".into()),
                succeeded: true,
                result_ref: Some("res-1".into()),
                keep_session: false,
            })
            .await
            .unwrap();
        assert_eq!(
            fin.cleanup_status,
            Some(TimerSessionCleanupStatus::NotApplicable)
        );
        assert_eq!(adapter.terminate_calls.load(Ordering::SeqCst), 0);

        // Missing runtime_instance_id fails closed!
        adapter
            .sessions
            .lock()
            .unwrap()
            .get_mut("review")
            .unwrap()
            .runtime_instance_id = None;
        assert!(handler.start(&ctx).await.is_err());
    }

    #[tokio::test]
    async fn session_submit_normalizes_legacy_claude_code_config_to_canonical_claude() {
        let adapter = Arc::new(TestAdapter::new());
        adapter.sessions.lock().unwrap().insert(
            "legacy-sess".into(),
            SessionInspection {
                instance_id: "tmux-inst-2".into(),
                runtime_instance_id: Some("coding-agent-rt-100".into()),
                provider_id: Some("claude-code".into()),
                conversation_ref: Some(nession_coding_agent::ConversationRef {
                    scope: nession_coding_agent::HistoryScope {
                        agent_id: "agent-a".into(),
                        provider_id: "claude".into(),
                        storage_scope_id: "sealed-scope-99".into(),
                    },
                    provider_conversation_id: "conv-99".into(),
                }),
                busy: false,
                manually_controlled: false,
                open_attention_reason: None,
                active_dependent_work: false,
                history_persisted: true,
            },
        );
        let handler = SessionSubmitExecutionHandler::new(adapter.clone());
        let ctx = ExecutorInvocationContext {
            run_id: "run-s-legacy".into(),
            timer_id: "timer-s-legacy".into(),
            agent_id: "agent-a".into(),
            epoch: 1,
            desired_revision: 1,
            config_revision: 1,
            planned_slot_ms: 1000,
            attempt: 1,
            idempotency_key: "idem-s-legacy".into(),
            config: json!({
                "target_session": "legacy-sess",
                "target_instance_id": "tmux-inst-2",
                "provider_id": "claude-code",
                "prompt": "Ping"
            }),
            granted_permissions: vec![SESSION_SUBMIT_EXECUTOR_PERMISSION.into()],
            fencing_token: "agent-a:1:1".into(),
            materialized: None,
            resolved_work_context: None,
        };
        let ExecutorStartReceipt::InFlight { session_meta, .. } =
            handler.start(&ctx).await.unwrap()
        else {
            panic!("expected InFlight");
        };
        assert_eq!(
            adapter.last_submit_provider.lock().unwrap().as_deref(),
            Some("claude")
        );
        assert_eq!(session_meta.unwrap().provider_id.as_deref(), Some("claude"));
    }

    #[tokio::test]
    async fn worker_input_dispatched_uses_canonical_provider_id_and_threads_conv_ref_and_worktree()
    {
        let adapter = Arc::new(TestAdapter::new());
        *adapter.submit_result.lock().unwrap() = AdapterSubmitResult::InputDispatched {
            submission_receipt: "disp-5909".into(),
        };
        let handler = WorkerExecutionHandler::new(adapter.clone());
        let loc_id = "loc-59095909-5909-4909-8909-590959095909".to_string();
        let mat = MaterializedWorkerExecution {
            worker_id: "worker-disp-5909".into(),
            worker_name: "Disp".into(),
            worker_revision: 1,
            project_id: Some("proj-1".into()),
            location_id: Some(loc_id.clone()),
            checkout_mode: Some(
                nession_protocol::contracts::project::v1::LocationCheckoutMode::Worktree,
            ),
            agent_id: "agent-a".into(),
            working_dir: "/real/repo".into(),
            env_files: vec![],
            env_snapshots: vec![],
            sandbox_profile: None,
            sandbox_policy: None,
            permission_scope: WorkerPermissionScope::ReadOnly,
            provider_id: WorkerProviderId::ClaudeCode,
            launch_mode: WorkerLaunchMode::InteractiveTui,
            base_prompt: "Ping".into(),
            extra_prompt: None,
            work_ref: None,
            cleanup_policy: WorkerCleanupPolicy::ReclaimOnSuccess,
            default_timeout_seconds: 120,
            materialized_at_ms: 100,
        };
        let ctx = ExecutorInvocationContext {
            run_id: "run-disp-5909".into(),
            timer_id: "timer-disp-5909".into(),
            agent_id: "agent-a".into(),
            epoch: 1,
            desired_revision: 1,
            config_revision: 1,
            planned_slot_ms: 100,
            attempt: 1,
            idempotency_key: "idem-disp-5909".into(),
            config: json!({
                "worker_id": "worker-disp-5909",
                "version_mode": "follow_latest"
            }),
            granted_permissions: vec![WORKER_EXECUTOR_PERMISSION.into()],
            fencing_token: "agent-a:1:1".into(),
            materialized: Some(MaterializedExecution::Worker(mat)),
            resolved_work_context: None,
        };
        let ExecutorStartReceipt::InFlight { session_meta, .. } =
            handler.start(&ctx).await.unwrap()
        else {
            panic!("expected InFlight");
        };
        let meta = session_meta.unwrap();
        assert_eq!(meta.provider_id.as_deref(), Some("claude"));
        assert_eq!(
            adapter.last_create_location_id.lock().unwrap().as_deref(),
            Some(loc_id.as_str())
        );
        assert_eq!(
            *adapter.last_create_checkout_mode.lock().unwrap(),
            Some(nession_protocol::contracts::project::v1::LocationCheckoutMode::Worktree)
        );
        let sent_conv = adapter
            .last_submit_conv_ref
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(sent_conv.scope.storage_scope_id, "sealed-scope-w1");
        assert_eq!(sent_conv.scope.provider_id, "claude");
        assert_eq!(sent_conv.provider_conversation_id, "conv-w1");

        // Cancel also proves ManagedWorkerRun stored canonical "claude", not "claude-code".
        let _ = handler
            .cancel(&ExecutorCancelContext {
                run_id: "run-disp-5909".into(),
                timer_id: "timer-disp-5909".into(),
                submission_receipt: Some("disp-5909".into()),
                reason: "test cancel".into(),
                session_name: Some("timer-run-disp-5909".into()),
                session_instance_id: Some("inst-run-disp-5909".into()),
                runtime_instance_id: Some("rt-inst-run-disp-5909".into()),
                provider_id: Some("claude".into()),
                native_turn_ref: Some("turn-1".into()),
            })
            .await
            .unwrap();
        assert_eq!(
            adapter.last_cancel_provider.lock().unwrap().as_deref(),
            Some("claude")
        );
    }

    #[tokio::test]
    async fn session_submit_threads_inspected_sealed_conversation_ref_when_config_omits_it() {
        let adapter = Arc::new(TestAdapter::new());
        let expected_conv = nession_coding_agent::ConversationRef {
            scope: nession_coding_agent::HistoryScope {
                agent_id: "agent-a".into(),
                provider_id: "claude".into(),
                storage_scope_id: "sealed-scope-session-5909".into(),
            },
            provider_conversation_id: "conv-session-5909".into(),
        };
        adapter.sessions.lock().unwrap().insert(
            "bound-sess".into(),
            SessionInspection {
                instance_id: "tmux-inst-b".into(),
                runtime_instance_id: Some("rt-b".into()),
                provider_id: Some("claude".into()),
                conversation_ref: Some(expected_conv.clone()),
                busy: false,
                manually_controlled: false,
                open_attention_reason: None,
                active_dependent_work: false,
                history_persisted: true,
            },
        );
        let handler = SessionSubmitExecutionHandler::new(adapter.clone());
        let ctx = ExecutorInvocationContext {
            run_id: "run-s-5909".into(),
            timer_id: "timer-s-5909".into(),
            agent_id: "agent-a".into(),
            epoch: 1,
            desired_revision: 1,
            config_revision: 1,
            planned_slot_ms: 100,
            attempt: 1,
            idempotency_key: "idem-s-5909".into(),
            config: json!({
                "target_session": "bound-sess",
                "target_instance_id": "tmux-inst-b",
                "prompt": "Continue"
            }),
            granted_permissions: vec![SESSION_SUBMIT_EXECUTOR_PERMISSION.into()],
            fencing_token: "agent-a:1:1".into(),
            materialized: None,
            resolved_work_context: None,
        };
        let _ = handler.start(&ctx).await.unwrap();
        assert_eq!(
            adapter.last_submit_conv_ref.lock().unwrap().as_ref(),
            Some(&expected_conv)
        );
    }
}
