//! Durable Agent-side Timer Run Manager & Journal (#3809).
//!
//! Responsibilities:
//! - Consume opaque triggers from [`DurableTriggerQueue`] and manual run
//!   requests through one fenced, idempotent execution pipeline.
//! - Persist durable journal state (`0600` atomic write) covering runs,
//!   persisted authorization leases, and pending Server report IDs.
//! - Keep raw execution logs strictly local on the Agent (`0600`, bounded
//!   retention); only sanitized [`TimerRunRecord`] facts cross the wire to
//!   the Server.
//! - Enforce epoch fencing, `online_required` vs time-bounded
//!   `offline_allowed` leases, overlap policies (`skip | queue | bounded_catch_up`),
//!   missed-slot policies, stale Session instance refusal, timeouts, and
//!   cancellation.
//! - Never falsely promise exactly-once external effects: any crash, restart,
//!   or timeout after a `submission_receipt` exists transitions the Run to
//!   `unknown` with `possible_external_side_effect = true` and refuses blind
//!   re-execution.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{
    redact_secret_patterns, AgentTimerCancelRunResponsePayload,
    AgentTimerKeepSessionResponsePayload, AgentTimerRunLogPayload, AgentTimerRunLogResponsePayload,
    AgentTimerRunNowPayload, AgentTimerRunNowResponsePayload, AgentTimerRunTimelineResponsePayload,
    TimerConnectivityMode, TimerDesiredItem, TimerExecutionLease, TimerMissedSlotPolicy,
    TimerMissingTargetPolicy, TimerOverlapPolicy, TimerPlacementPolicy, TimerRunEventLevel,
    TimerRunEventStage, TimerRunRecord, TimerRunStatus, TimerSessionCleanupStatus,
    TimerTriggerSource, TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES, TIMER_RUN_ID_PREFIX,
    TIMER_SUMMARY_MAX_CHARS,
};
use nession_protocol::contracts::worker::prompt_composer::ResolvedWorkContext;
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::executor::{
    ExecutorCancelContext, ExecutorCancelOutcome, ExecutorFinalizeContext,
    ExecutorInvocationContext, ExecutorObservation, ExecutorObserveContext, ExecutorRegistry,
    ExecutorSessionMeta, ExecutorStartReceipt, ExecutorValidationContext,
};
use super::observability::{build_failure_summary, format_env_keys, TimerRunObservabilityStore};
use super::trigger::{DurableTriggerQueue, TimerTriggerRecord};
use super::AgentTimerStore;

/// Checks whether a pinned `(agent_id, session_name, instance_id)` incarnation
/// is still live on this Agent (#3809).
///
/// Stage 4 (`#5675`) wires the canonical Session runtime here; tests inject a
/// deterministic fixture.
#[async_trait]
pub trait SessionInstanceChecker: Send + Sync {
    async fn verify_session_instance(
        &self,
        agent_id: &str,
        session_name: &str,
        expected_instance_id: &str,
    ) -> std::result::Result<(), String>;
}

/// Default checker when no Session runtime is composed: refuses pinned
/// Session targets fail-closed rather than assuming they exist.
pub struct UnwiredSessionInstanceChecker;

#[async_trait]
impl SessionInstanceChecker for UnwiredSessionInstanceChecker {
    async fn verify_session_instance(
        &self,
        _agent_id: &str,
        session_name: &str,
        expected_instance_id: &str,
    ) -> std::result::Result<(), String> {
        Err(format!(
            "cannot verify Session `{session_name}` instance `{expected_instance_id}`: no Session registry attached"
        ))
    }
}

/// Adapter verifying a live tmux Session's `@nession_instance_id` via the
/// canonical `SessionManager` owner.
pub struct LiveSessionInstanceChecker {
    tmux: Arc<crate::tmux::manager::SessionManager>,
}

impl LiveSessionInstanceChecker {
    pub fn new(tmux: Arc<crate::tmux::manager::SessionManager>) -> Self {
        Self { tmux }
    }
}

#[async_trait]
impl SessionInstanceChecker for LiveSessionInstanceChecker {
    async fn verify_session_instance(
        &self,
        _agent_id: &str,
        session_name: &str,
        expected_instance_id: &str,
    ) -> std::result::Result<(), String> {
        match self.tmux.session_instance_id(session_name).await {
            Ok(actual) if actual == expected_instance_id => Ok(()),
            Ok(actual) => Err(format!(
                "stale Session instance for `{session_name}`: expected `{expected_instance_id}`, live is `{actual}`"
            )),
            Err(err) => Err(format!(
                "target Session `{session_name}` instance `{expected_instance_id}` is missing or unreachable: {err}"
            )),
        }
    }
}

const MAX_JOURNAL_RUNS: usize = 2048;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedJournal {
    /// Logical runs keyed by `run_id`.
    runs: BTreeMap<String, TimerRunRecord>,
    /// Deduplication index: `idempotency_key` -> `run_id`.
    idempotency_index: BTreeMap<String, String>,
    /// Persisted authorization leases keyed by `timer_id`.
    leases: BTreeMap<String, TimerExecutionLease>,
    /// Run IDs whose latest sanitized state has not yet been sent to Server.
    pending_reports: BTreeSet<String>,
}

/// Durable Agent-side Run Manager consuming triggers and executing registered
/// versioned Executors (#3809).
pub struct TimerRunManager {
    agent_id: String,
    timer_store: Arc<AgentTimerStore>,
    executors: Arc<ExecutorRegistry>,
    session_checker: Arc<dyn SessionInstanceChecker>,
    trigger_queue: Option<DurableTriggerQueue>,
    journal_path: Option<PathBuf>,
    observability: TimerRunObservabilityStore,
    server_connected: AtomicBool,
    inner: Mutex<PersistedJournal>,
}

impl TimerRunManager {
    /// Open or initialize a durable Run Manager backed by `0600` journal and
    /// local raw log directory.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        agent_id: String,
        timer_store: Arc<AgentTimerStore>,
        executors: Arc<ExecutorRegistry>,
        session_checker: Arc<dyn SessionInstanceChecker>,
        trigger_queue: Option<DurableTriggerQueue>,
        journal_path: Option<PathBuf>,
        log_dir: Option<PathBuf>,
    ) -> Self {
        let state = match &journal_path {
            Some(path) => match load_journal(path) {
                Ok(j) => j,
                Err(err) => {
                    warn!(
                        "Failed to read Timer run journal at {}: {err:#}; starting empty",
                        path.display()
                    );
                    PersistedJournal::default()
                }
            },
            None => PersistedJournal::default(),
        };
        if let Some(dir) = &log_dir {
            let _ = fs::create_dir_all(dir);
        }
        let observability = TimerRunObservabilityStore::new(log_dir);
        Self {
            agent_id,
            timer_store,
            executors,
            session_checker,
            trigger_queue,
            journal_path,
            observability,
            server_connected: AtomicBool::new(false),
            inner: Mutex::new(state),
        }
    }

    /// Create an in-memory Run Manager (default for `ServerClient::new` and unit tests).
    pub fn in_memory(
        agent_id: String,
        timer_store: Arc<AgentTimerStore>,
        executors: Arc<ExecutorRegistry>,
    ) -> Self {
        Self::open(
            agent_id,
            timer_store,
            executors,
            Arc::new(UnwiredSessionInstanceChecker),
            None,
            None,
            None,
        )
    }

    pub fn executors(&self) -> &Arc<ExecutorRegistry> {
        &self.executors
    }

    pub fn set_server_connected(&self, connected: bool) {
        self.server_connected.store(connected, Ordering::SeqCst);
    }

    pub fn is_server_connected(&self) -> bool {
        self.server_connected.load(Ordering::SeqCst)
    }

    /// Persist or update a Server-issued authorization lease for one Timer.
    pub fn update_lease(&self, lease: TimerExecutionLease) {
        if lease.agent_id != self.agent_id {
            return;
        }
        if let Ok(mut guard) = self.inner.lock() {
            let replace = match guard.leases.get(&lease.timer_id) {
                Some(existing) => {
                    lease.epoch > existing.epoch
                        || (lease.epoch == existing.epoch
                            && lease.desired_revision >= existing.desired_revision)
                }
                None => true,
            };
            if replace {
                guard.leases.insert(lease.timer_id.clone(), lease);
                self.persist_locked(&guard);
            }
        }
    }

    /// Revoke any persisted authorization lease for `timer_id` (e.g. on tombstone
    /// or explicit revoke).
    pub fn revoke_lease(&self, timer_id: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(lease) = guard.leases.get_mut(timer_id) {
                lease.revoked = true;
                self.persist_locked(&guard);
            }
        }
    }

    /// Synchronize leases and tombstones from an `AgentTimerStore` apply/reconcile.
    pub fn sync_desired_and_tombstone(
        &self,
        desired: Option<&TimerDesiredItem>,
        tombstone_timer_id: Option<&str>,
    ) {
        if let Some(tid) = tombstone_timer_id {
            self.revoke_lease(tid);
        }
        if let Some(item) = desired {
            if item.definition.deleted_at_ms.is_some() || !item.definition.enabled {
                self.revoke_lease(&item.definition.timer_id);
            } else if let Some(lease) = &item.lease {
                self.update_lease(lease.clone());
            }
        }
    }

    /// Crash recovery on Agent startup:
    /// - Runs interrupted in `Preparing` (no `submission_receipt`) become `Failed`.
    /// - Runs interrupted after a `submission_receipt` exists become **`Unknown`**
    ///   with `possible_external_side_effect = true` and are **never** re-executed.
    pub fn recover_after_restart(&self, now_ms: i64) -> Vec<TimerRunRecord> {
        let mut recovered = Vec::new();
        if let Ok(mut guard) = self.inner.lock() {
            let ids: Vec<String> = guard
                .runs
                .iter()
                .filter(|(_, r)| r.status.is_active())
                .map(|(id, _)| id.clone())
                .collect();
            for run_id in ids {
                if let Some(run) = guard.runs.get_mut(&run_id) {
                    if run.submission_receipt.is_some() {
                        run.status = TimerRunStatus::Unknown;
                        run.possible_external_side_effect = true;
                        run.exactly_once_guaranteed = false;
                        run.error_reason = Some(
                            "agent restarted after submission receipt; external effect unknown (not blindly re-executed)".into(),
                        );
                    } else {
                        run.status = TimerRunStatus::Failed;
                        run.error_reason =
                            Some("agent restarted before submission receipt was recorded".into());
                    }
                    run.finished_at_ms = Some(now_ms);
                    run.updated_at_ms = now_ms;
                    recovered.push(run.clone());
                    guard.pending_reports.insert(run_id);
                }
            }
            if !recovered.is_empty() {
                self.persist_locked(&guard);
            }
        }
        recovered
    }

    /// Drain all currently pending durable trigger records, executing each
    /// idempotently and acknowledging removal only after journal commit.
    pub async fn drain_trigger_queue(&self, now_ms: i64) -> Vec<TimerRunRecord> {
        let Some(queue) = &self.trigger_queue else {
            return Vec::new();
        };
        let pending = match queue.list_pending() {
            Ok(list) => list,
            Err(err) => {
                warn!("Failed to list pending Timer triggers: {err}");
                return Vec::new();
            }
        };
        let mut out = Vec::with_capacity(pending.len());
        for trig in pending {
            let run = self.dispatch_trigger(&trig, now_ms).await;
            let _ =
                self.timer_store
                    .cleanup_consumed_once(&trig.timer_id, trig.epoch, trig.revision);
            if let Err(err) = queue.ack_remove(&trig.trigger_id) {
                warn!("Failed to ack Timer trigger `{}`: {err}", trig.trigger_id);
            }
            out.push(run);
        }
        out
    }

    /// Evaluate missed slots according to the Timer's declared
    /// `TimerMissedSlotPolicy` (`skip` | `run_once` | `bounded_catch_up`).
    pub async fn apply_missed_slots(
        &self,
        timer_id: &str,
        missed_slots_ms: &[i64],
        now_ms: i64,
    ) -> Vec<TimerRunRecord> {
        if missed_slots_ms.is_empty() {
            return Vec::new();
        }
        let Some(desired) = self.timer_store.get_desired(timer_id) else {
            return Vec::new();
        };
        let policy = desired.definition.execution_policy.missed_slot;
        let selected: Vec<i64> = match policy {
            TimerMissedSlotPolicy::Skip => Vec::new(),
            TimerMissedSlotPolicy::RunOnce => missed_slots_ms.last().copied().into_iter().collect(),
            TimerMissedSlotPolicy::BoundedCatchUp => {
                let cap = match desired.definition.execution_policy.overlap {
                    TimerOverlapPolicy::BoundedCatchUp { max_catch_up } => max_catch_up as usize,
                    _ => 1,
                };
                missed_slots_ms
                    .iter()
                    .rev()
                    .take(cap)
                    .copied()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect()
            }
        };
        let mut out = Vec::with_capacity(selected.len());
        for slot_ms in selected {
            let trig = TimerTriggerRecord {
                trigger_id: format!("catchup-{timer_id}-{slot_ms}"),
                agent_id: self.agent_id.clone(),
                timer_id: timer_id.to_string(),
                epoch: desired.epoch,
                revision: desired.definition.revision,
                planned_slot_ms: slot_ms,
                enqueued_at_ms: now_ms,
                provider_kind: "catch_up".into(),
            };
            out.push(
                self.dispatch_with_source(&trig, TimerTriggerSource::CatchUp, None, None, now_ms)
                    .await,
            );
        }
        out
    }

    /// Execute one opaque native scheduler trigger through the full fenced,
    /// idempotent pipeline.
    pub async fn dispatch_trigger(
        &self,
        trigger: &TimerTriggerRecord,
        now_ms: i64,
    ) -> TimerRunRecord {
        self.dispatch_with_source(
            trigger,
            TimerTriggerSource::NativeScheduler,
            None,
            None,
            now_ms,
        )
        .await
    }

    /// Execute one manual run request with an independent caller-supplied
    /// idempotency key and optional ephemeral live Work context (#5771).
    pub async fn dispatch_manual(
        &self,
        payload: AgentTimerRunNowPayload,
        now_ms: i64,
    ) -> AgentTimerRunNowResponsePayload {
        self.update_lease(payload.lease.clone());
        let trig = TimerTriggerRecord {
            trigger_id: format!("manual-{}", payload.idempotency_key),
            agent_id: self.agent_id.clone(),
            timer_id: payload.timer_id.clone(),
            epoch: payload.epoch,
            revision: payload.desired_revision,
            planned_slot_ms: now_ms,
            enqueued_at_ms: now_ms,
            provider_kind: "manual".into(),
        };
        let key = format!(
            "manual:{}:{}:{}",
            payload.timer_id, payload.epoch, payload.idempotency_key
        );
        let run = self
            .dispatch_with_source(
                &trig,
                TimerTriggerSource::Manual,
                Some(key),
                payload.resolved_work_context,
                now_ms,
            )
            .await;
        AgentTimerRunNowResponsePayload {
            accepted: !matches!(run.status, TimerRunStatus::Blocked),
            error: run.error_reason.clone(),
            run: Some(run),
        }
    }

    /// Cancel an active run and record confirmed `cancelled` vs ambiguous `unknown`.
    pub async fn cancel_run(
        &self,
        timer_id: &str,
        run_id: &str,
        now_ms: i64,
    ) -> AgentTimerCancelRunResponsePayload {
        let existing = {
            let Ok(guard) = self.inner.lock() else {
                return AgentTimerCancelRunResponsePayload {
                    accepted: false,
                    run: None,
                    error: Some("timer run journal mutex poisoned".into()),
                };
            };
            match guard.runs.get(run_id) {
                Some(r) if r.timer_id == timer_id => r.clone(),
                _ => {
                    return AgentTimerCancelRunResponsePayload {
                        accepted: false,
                        run: None,
                        error: Some(format!("run `{run_id}` not found for timer `{timer_id}`")),
                    };
                }
            }
        };

        if existing.status.is_terminal() {
            return AgentTimerCancelRunResponsePayload {
                accepted: true,
                run: Some(existing),
                error: None,
            };
        }

        let handler = self
            .executors
            .get(&existing.executor_type, existing.executor_version);
        let (next_status, reason, possible_effect) = match handler {
            Some(h) => match h
                .cancel(&ExecutorCancelContext {
                    run_id: existing.run_id.clone(),
                    timer_id: existing.timer_id.clone(),
                    submission_receipt: existing.submission_receipt.clone(),
                    reason: "cancelled by user/server".into(),
                    session_name: existing.session_name.clone(),
                    session_instance_id: existing.session_instance_id.clone(),
                    runtime_instance_id: existing.runtime_instance_id.clone(),
                    provider_id: existing.provider_id.clone(),
                    native_turn_ref: existing.native_turn_ref.clone(),
                })
                .await
            {
                Ok(ExecutorCancelOutcome::Stopped { reason }) => {
                    (TimerRunStatus::Cancelled, reason, false)
                }
                Ok(ExecutorCancelOutcome::Ambiguous { reason }) => (
                    TimerRunStatus::Unknown,
                    Some(reason),
                    existing.submission_receipt.is_some(),
                ),
                Err(err) => (
                    TimerRunStatus::Unknown,
                    Some(err.message),
                    err.possible_external_side_effect || existing.submission_receipt.is_some(),
                ),
            },
            None => (
                TimerRunStatus::Unknown,
                Some("executor unavailable during cancel".into()),
                existing.submission_receipt.is_some(),
            ),
        };

        let updated = self.update_run(run_id, |r| {
            r.status = next_status;
            r.error_reason = if matches!(
                next_status,
                TimerRunStatus::Failed | TimerRunStatus::Blocked
            ) {
                let ctx_lines = self
                    .observability
                    .recent_context_lines(run_id, TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES);
                build_failure_summary(reason.as_deref().unwrap_or("cancelled"), &ctx_lines)
            } else {
                sanitize_text(reason.as_deref())
            };
            r.possible_external_side_effect = possible_effect;
            r.finished_at_ms = Some(now_ms);
            r.updated_at_ms = now_ms;
        });
        let level = if next_status == TimerRunStatus::Cancelled {
            TimerRunEventLevel::Info
        } else {
            TimerRunEventLevel::Warn
        };
        let outcome_str = if next_status == TimerRunStatus::Cancelled {
            "stopped"
        } else {
            "ambiguous"
        };
        let msg = format!(
            "User cancel outcome={outcome_str}: {}",
            reason.as_deref().unwrap_or("none")
        );
        self.observability.record_event(
            run_id,
            now_ms,
            TimerRunEventStage::UserAction,
            level,
            &msg,
            vec![
                ("action", "cancel".into()),
                ("outcome", outcome_str.into()),
                ("status", next_status.as_str().into()),
            ],
        );
        let _ = self.observability.append_log(
            run_id,
            now_ms,
            TimerRunEventStage::UserAction,
            level,
            &msg,
        );

        AgentTimerCancelRunResponsePayload {
            accepted: updated.is_some(),
            error: updated.as_ref().and_then(|r| r.error_reason.clone()),
            run: updated,
        }
    }

    /// Reconcile an active in-flight run via its Executor's `observe` hook
    /// (#5675: `#5581` session event cursor + expired-cursor snapshot fallback)
    /// and trigger `finalize` on confirmed terminal outcomes.
    pub async fn observe_run(
        &self,
        timer_id: &str,
        run_id: &str,
        now_ms: i64,
    ) -> Option<TimerRunRecord> {
        let existing = {
            let guard = self.inner.lock().ok()?;
            guard
                .runs
                .get(run_id)
                .filter(|r| r.timer_id == timer_id)
                .cloned()?
        };
        if existing.status.is_terminal() {
            return Some(existing);
        }
        let handler = self
            .executors
            .get(&existing.executor_type, existing.executor_version)?;
        let obs = handler
            .observe(&ExecutorObserveContext {
                run_id: existing.run_id.clone(),
                timer_id: existing.timer_id.clone(),
                submission_receipt: existing.submission_receipt.clone(),
                external_ref: existing.result_ref.clone(),
                event_cursor: existing.event_cursor.clone(),
                session_name: existing.session_name.clone(),
                session_instance_id: existing.session_instance_id.clone(),
                runtime_instance_id: existing.runtime_instance_id.clone(),
                provider_id: existing.provider_id.clone(),
                native_turn_ref: existing.native_turn_ref.clone(),
            })
            .await;

        match obs {
            Ok(ExecutorObservation::Running { session_meta }) => {
                if let Some(ticks) = session_meta
                    .as_ref()
                    .map(|m| m.quiet_terminal_ticks)
                    .filter(|t| *t > 0)
                {
                    self.observability
                        .record_quiet_terminal(run_id, now_ms, ticks);
                    let _ = self.observability.append_log(
                        run_id,
                        now_ms,
                        TimerRunEventStage::EventObserved,
                        TimerRunEventLevel::Warn,
                        &format!("Quiet terminal observed (ticks={ticks}); keeping status=running"),
                    );
                }
                self.update_run(run_id, |r| {
                    r.status = TimerRunStatus::Running;
                    apply_session_meta(r, session_meta.as_ref());
                    r.attention_reason = None;
                    r.updated_at_ms = now_ms;
                })
            }
            Ok(ExecutorObservation::WaitingAttention {
                reason,
                session_meta,
            }) => {
                if let Some(ticks) = session_meta
                    .as_ref()
                    .map(|m| m.quiet_terminal_ticks)
                    .filter(|t| *t > 0)
                {
                    self.observability
                        .record_quiet_terminal(run_id, now_ms, ticks);
                }
                let msg = format!("Waiting attention (#5581): {reason}");
                self.observability.record_event(
                    run_id,
                    now_ms,
                    TimerRunEventStage::EventObserved,
                    TimerRunEventLevel::Warn,
                    &msg,
                    vec![("transition", "waiting_attention".into())],
                );
                let _ = self.observability.append_log(
                    run_id,
                    now_ms,
                    TimerRunEventStage::EventObserved,
                    TimerRunEventLevel::Warn,
                    &msg,
                );
                self.update_run(run_id, |r| {
                    r.status = TimerRunStatus::WaitingAttention;
                    apply_session_meta(r, session_meta.as_ref());
                    r.attention_reason = sanitize_text(Some(&reason));
                    r.updated_at_ms = now_ms;
                })
            }
            Ok(ExecutorObservation::Completed {
                result_ref,
                result_summary,
                raw_log,
                session_meta,
            }) => {
                if let Some(ticks) = session_meta
                    .as_ref()
                    .map(|m| m.quiet_terminal_ticks)
                    .filter(|t| *t > 0)
                {
                    self.observability
                        .record_quiet_terminal(run_id, now_ms, ticks);
                }
                let retained = self.write_local_log(run_id, raw_log.as_deref());
                let comp_msg = format!(
                    "Execution completed (#5581){}",
                    result_summary
                        .as_deref()
                        .map(|s| format!(": {s}"))
                        .unwrap_or_default()
                );
                self.observability.record_event(
                    run_id,
                    now_ms,
                    TimerRunEventStage::EventObserved,
                    TimerRunEventLevel::Info,
                    &comp_msg,
                    vec![
                        ("transition", "completed".into()),
                        (
                            "result_ref",
                            result_ref.clone().unwrap_or_else(|| "none".into()),
                        ),
                    ],
                );
                let _ = self.observability.append_log(
                    run_id,
                    now_ms,
                    TimerRunEventStage::EventObserved,
                    TimerRunEventLevel::Info,
                    &comp_msg,
                );
                // Re-read keep_session right before finalize to avoid racing an
                // atomic keep_session call that landed during observe() (#5771).
                let keep_flag = self
                    .inner
                    .lock()
                    .ok()
                    .and_then(|g| g.runs.get(run_id).and_then(|r| r.keep_session))
                    .unwrap_or(false);
                let final_ref = result_ref.clone().or(existing.result_ref.clone());
                let fin = handler
                    .finalize(&ExecutorFinalizeContext {
                        run_id: existing.run_id.clone(),
                        timer_id: existing.timer_id.clone(),
                        submission_receipt: existing.submission_receipt.clone(),
                        succeeded: true,
                        result_ref: final_ref.clone(),
                        keep_session: keep_flag,
                    })
                    .await
                    .unwrap_or_default();
                let fin_label =
                    format_cleanup_decision(fin.cleanup_status, fin.cleanup_note.as_deref());
                self.observability.record_event(
                    run_id,
                    now_ms,
                    TimerRunEventStage::Finalized,
                    TimerRunEventLevel::Info,
                    &format!("Finalized (completed) · cleanup: {fin_label}"),
                    vec![
                        ("status", "completed".into()),
                        ("cleanup", fin_label.clone()),
                    ],
                );
                let _ = self.observability.append_log(
                    run_id,
                    now_ms,
                    TimerRunEventStage::Finalized,
                    TimerRunEventLevel::Info,
                    &format!("Finalized completed cleanup={fin_label}"),
                );
                self.update_run(run_id, |r| {
                    r.status = TimerRunStatus::Completed;
                    r.result_ref = sanitize_text(final_ref.as_deref());
                    r.result_summary = sanitize_text(result_summary.as_deref());
                    r.local_log_retained = r.local_log_retained || retained;
                    apply_session_meta(r, session_meta.as_ref());
                    if let Some(cs) = fin.cleanup_status {
                        r.cleanup_status = Some(cs);
                    }
                    r.attention_reason = None;
                    r.finished_at_ms = Some(now_ms);
                    r.updated_at_ms = now_ms;
                })
            }
            Ok(ExecutorObservation::Failed {
                reason,
                raw_log,
                session_meta,
            }) => {
                if let Some(ticks) = session_meta
                    .as_ref()
                    .map(|m| m.quiet_terminal_ticks)
                    .filter(|t| *t > 0)
                {
                    self.observability
                        .record_quiet_terminal(run_id, now_ms, ticks);
                }
                let retained = self.write_local_log(run_id, raw_log.as_deref());
                let fail_msg = format!("Execution failed (#5581): {reason}");
                self.observability.record_event(
                    run_id,
                    now_ms,
                    TimerRunEventStage::EventObserved,
                    TimerRunEventLevel::Error,
                    &fail_msg,
                    vec![("transition", "failed".into())],
                );
                let _ = self.observability.append_log(
                    run_id,
                    now_ms,
                    TimerRunEventStage::EventObserved,
                    TimerRunEventLevel::Error,
                    &fail_msg,
                );
                let fin = handler
                    .finalize(&ExecutorFinalizeContext {
                        run_id: existing.run_id.clone(),
                        timer_id: existing.timer_id.clone(),
                        submission_receipt: existing.submission_receipt.clone(),
                        succeeded: false,
                        result_ref: existing.result_ref.clone(),
                        keep_session: existing.keep_session.unwrap_or(false),
                    })
                    .await
                    .unwrap_or_default();
                let fin_label =
                    format_cleanup_decision(fin.cleanup_status, fin.cleanup_note.as_deref());
                self.observability.record_event(
                    run_id,
                    now_ms,
                    TimerRunEventStage::Finalized,
                    TimerRunEventLevel::Warn,
                    &format!("Finalized (failed) · cleanup: {fin_label}"),
                    vec![("status", "failed".into()), ("cleanup", fin_label.clone())],
                );
                let _ = self.observability.append_log(
                    run_id,
                    now_ms,
                    TimerRunEventStage::Finalized,
                    TimerRunEventLevel::Warn,
                    &format!("Finalized failed cleanup={fin_label}"),
                );
                let ctx_lines = self
                    .observability
                    .recent_context_lines(run_id, TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES);
                let summary = build_failure_summary(&reason, &ctx_lines);
                self.update_run(run_id, |r| {
                    r.status = TimerRunStatus::Failed;
                    r.error_reason = summary;
                    r.local_log_retained = r.local_log_retained || retained;
                    apply_session_meta(r, session_meta.as_ref());
                    if let Some(cs) = fin.cleanup_status {
                        r.cleanup_status = Some(cs);
                    }
                    r.finished_at_ms = Some(now_ms);
                    r.updated_at_ms = now_ms;
                })
            }
            Ok(ExecutorObservation::Unknown {
                reason,
                session_meta,
            }) => {
                let msg = format!("Observation returned unknown state: {reason}");
                self.observability.record_event(
                    run_id,
                    now_ms,
                    TimerRunEventStage::EventObserved,
                    TimerRunEventLevel::Warn,
                    &msg,
                    vec![("transition", "unknown".into())],
                );
                let _ = self.observability.append_log(
                    run_id,
                    now_ms,
                    TimerRunEventStage::EventObserved,
                    TimerRunEventLevel::Warn,
                    &msg,
                );
                self.update_run(run_id, |r| {
                    r.status = TimerRunStatus::Unknown;
                    r.error_reason = sanitize_text(Some(&reason));
                    r.possible_external_side_effect = true;
                    apply_session_meta(r, session_meta.as_ref());
                    r.finished_at_ms = Some(now_ms);
                    r.updated_at_ms = now_ms;
                })
            }
            Err(err) => {
                let msg = format!("Observation error: {}", err.message);
                self.observability.record_event(
                    run_id,
                    now_ms,
                    TimerRunEventStage::EventObserved,
                    TimerRunEventLevel::Error,
                    &msg,
                    vec![("transition", "error".into())],
                );
                let _ = self.observability.append_log(
                    run_id,
                    now_ms,
                    TimerRunEventStage::EventObserved,
                    TimerRunEventLevel::Error,
                    &msg,
                );
                self.update_run(run_id, |r| {
                    r.status = TimerRunStatus::Unknown;
                    r.error_reason = sanitize_text(Some(&err.message));
                    r.possible_external_side_effect = true;
                    r.finished_at_ms = Some(now_ms);
                    r.updated_at_ms = now_ms;
                })
            }
        }
    }

    /// Atomically detach a Timer-managed Session (`keep_session = true`) and
    /// fence any concurrent or future auto-reclaim (#5675).
    pub async fn keep_session(
        &self,
        timer_id: &str,
        run_id: &str,
        now_ms: i64,
    ) -> AgentTimerKeepSessionResponsePayload {
        let existing = {
            let Ok(guard) = self.inner.lock() else {
                return AgentTimerKeepSessionResponsePayload {
                    accepted: false,
                    run: None,
                    error: Some("timer run journal mutex poisoned".into()),
                };
            };
            match guard.runs.get(run_id) {
                Some(r) if r.timer_id == timer_id => r.clone(),
                _ => {
                    return AgentTimerKeepSessionResponsePayload {
                        accepted: false,
                        run: None,
                        error: Some(format!("run `{run_id}` not found for timer `{timer_id}`")),
                    };
                }
            }
        };

        // Atomically set keep_session in durable journal BEFORE notifying handler
        // so any racing finalize sees the durable fence.
        let updated = self.update_run(run_id, |r| {
            r.keep_session = Some(true);
            if r.cleanup_status != Some(TimerSessionCleanupStatus::Reclaimed)
                && r.cleanup_status != Some(TimerSessionCleanupStatus::NotApplicable)
            {
                r.cleanup_status = Some(TimerSessionCleanupStatus::DetachedKeepSession);
            }
            r.attention_reason = None;
            r.updated_at_ms = now_ms;
        });

        if let Some(handler) = self
            .executors
            .get(&existing.executor_type, existing.executor_version)
        {
            let _ = handler.on_keep_session(run_id).await;
        }
        self.observability.record_event(
            run_id,
            now_ms,
            TimerRunEventStage::UserAction,
            TimerRunEventLevel::Info,
            "User invoked keep_session; detached managed Session and fenced reclaim",
            vec![
                ("action", "keep_session".into()),
                ("cleanup", "detached_keep_session".into()),
            ],
        );
        let _ = self.observability.append_log(
            run_id,
            now_ms,
            TimerRunEventStage::UserAction,
            TimerRunEventLevel::Info,
            "keep_session set atomically; auto-reclaim fenced",
        );

        AgentTimerKeepSessionResponsePayload {
            accepted: updated.is_some(),
            error: None,
            run: updated,
        }
    }

    /// Snapshot pending unsent sanitized run reports for Agent → Server flush.
    pub fn pending_reports(&self) -> Vec<TimerRunRecord> {
        let Ok(guard) = self.inner.lock() else {
            return Vec::new();
        };
        guard
            .pending_reports
            .iter()
            .filter_map(|id| guard.runs.get(id).cloned())
            .collect()
    }

    /// Mark run IDs as delivered to Server (only call after successful send/ack).
    pub fn ack_reported(&self, run_ids: &[String]) {
        if let Ok(mut guard) = self.inner.lock() {
            let mut changed = false;
            for id in run_ids {
                if guard.pending_reports.remove(id) {
                    changed = true;
                }
            }
            if changed {
                self.persist_locked(&guard);
            }
        }
    }

    /// Local-only diagnostic raw log path for a run (never sent raw to Server).
    pub fn local_log_path(&self, run_id: &str) -> Option<PathBuf> {
        self.observability.log_path(run_id)
    }

    /// Read Agent-local Execution Timeline (`0600`, read-time redacted, #5773).
    pub fn run_timeline(
        &self,
        timer_id: &str,
        run_id: &str,
    ) -> AgentTimerRunTimelineResponsePayload {
        let known = self
            .inner
            .lock()
            .ok()
            .is_some_and(|g| g.runs.get(run_id).is_some_and(|r| r.timer_id == timer_id));
        self.observability.read_timeline(run_id, known)
    }

    /// Read Agent-local Execution Log (`0600`, read-time redacted, paginated/tail, #5773).
    pub fn run_log(&self, payload: &AgentTimerRunLogPayload) -> AgentTimerRunLogResponsePayload {
        let known = self.inner.lock().ok().is_some_and(|g| {
            g.runs
                .get(&payload.run_id)
                .is_some_and(|r| r.timer_id == payload.timer_id)
        });
        self.observability.read_log(payload, known)
    }

    /// Inspect a single durable run record from the Agent journal.
    pub fn get_run(&self, run_id: &str) -> Option<TimerRunRecord> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.runs.get(run_id).cloned())
    }

    /// Enforce full-lifecycle `timeout_seconds` across active runs
    /// (`started_at_ms + timeout_seconds * 1000`), invoking `cancel()` and
    /// recording `Failed` (confirmed stopped) vs `Unknown` (ambiguous,
    /// `possible_external_side_effect = true`) (#5771 SC-06).
    pub async fn enforce_timeouts(&self, now_ms: i64) -> Vec<TimerRunRecord> {
        let candidates: Vec<(TimerRunRecord, u64)> = {
            let Ok(guard) = self.inner.lock() else {
                return Vec::new();
            };
            guard
                .runs
                .values()
                .filter(|r| {
                    matches!(
                        r.status,
                        TimerRunStatus::Preparing
                            | TimerRunStatus::Starting
                            | TimerRunStatus::Running
                            | TimerRunStatus::WaitingAttention
                    )
                })
                .filter_map(|r| {
                    let timeout_secs = self
                        .timer_store
                        .get_desired(&r.timer_id)
                        .map(|d| d.definition.execution_policy.timeout_seconds)
                        .unwrap_or(300)
                        .max(1);
                    let start_ms = r.started_at_ms.unwrap_or(r.created_at_ms);
                    let deadline =
                        start_ms.saturating_add((timeout_secs as i64).saturating_mul(1000));
                    if now_ms >= deadline {
                        Some((r.clone(), timeout_secs))
                    } else {
                        None
                    }
                })
                .collect()
        };

        let mut updated = Vec::with_capacity(candidates.len());
        for (existing, timeout_secs) in candidates {
            let handler = self
                .executors
                .get(&existing.executor_type, existing.executor_version);
            let (next_status, reason, possible_effect) = match handler {
                Some(ref h) => match h
                    .cancel(&ExecutorCancelContext {
                        run_id: existing.run_id.clone(),
                        timer_id: existing.timer_id.clone(),
                        submission_receipt: existing.submission_receipt.clone(),
                        reason: format!("execution timed out after {timeout_secs}s"),
                        session_name: existing.session_name.clone(),
                        session_instance_id: existing.session_instance_id.clone(),
                        runtime_instance_id: existing.runtime_instance_id.clone(),
                        provider_id: existing.provider_id.clone(),
                        native_turn_ref: existing.native_turn_ref.clone(),
                    })
                    .await
                {
                    Ok(ExecutorCancelOutcome::Stopped { reason }) => {
                        let _ = h
                            .finalize(&ExecutorFinalizeContext {
                                run_id: existing.run_id.clone(),
                                timer_id: existing.timer_id.clone(),
                                submission_receipt: existing.submission_receipt.clone(),
                                succeeded: false,
                                result_ref: existing.result_ref.clone(),
                                keep_session: existing.keep_session.unwrap_or(false),
                            })
                            .await;
                        (
                            TimerRunStatus::Failed,
                            reason.unwrap_or_else(|| {
                                format!("timed out after {timeout_secs}s and cancelled")
                            }),
                            false,
                        )
                    }
                    Ok(ExecutorCancelOutcome::Ambiguous { reason }) => (
                        TimerRunStatus::Unknown,
                        format!("timed out after {timeout_secs}s; cancel ambiguous: {reason}"),
                        true,
                    ),
                    Err(err) => (
                        TimerRunStatus::Unknown,
                        format!(
                            "timed out after {timeout_secs}s; cancel error: {}",
                            err.message
                        ),
                        true,
                    ),
                },
                None => (
                    TimerRunStatus::Unknown,
                    format!("timed out after {timeout_secs}s; executor unavailable"),
                    existing.submission_receipt.is_some(),
                ),
            };
            let outcome_label = if next_status == TimerRunStatus::Failed {
                "stopped"
            } else {
                "ambiguous"
            };
            let timeout_msg =
                format!("Timeout triggered after {timeout_secs}s ({outcome_label}): {reason}");
            self.observability.record_event(
                &existing.run_id,
                now_ms,
                TimerRunEventStage::TimeoutTriggered,
                if next_status == TimerRunStatus::Failed {
                    TimerRunEventLevel::Error
                } else {
                    TimerRunEventLevel::Warn
                },
                &timeout_msg,
                vec![
                    ("timeout_seconds", timeout_secs.to_string()),
                    ("outcome", outcome_label.into()),
                ],
            );
            let _ = self.observability.append_log(
                &existing.run_id,
                now_ms,
                TimerRunEventStage::TimeoutTriggered,
                TimerRunEventLevel::Error,
                &timeout_msg,
            );
            let ctx_lines = self
                .observability
                .recent_context_lines(&existing.run_id, TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES);
            let summary = if next_status == TimerRunStatus::Failed {
                build_failure_summary(&reason, &ctx_lines)
            } else {
                sanitize_text(Some(&reason))
            };
            if let Some(rec) = self.update_run(&existing.run_id, |r| {
                if r.status.is_terminal() {
                    return;
                }
                r.status = next_status;
                r.error_reason = summary;
                r.possible_external_side_effect = possible_effect;
                r.exactly_once_guaranteed = false;
                r.finished_at_ms = Some(now_ms);
                r.updated_at_ms = now_ms;
            }) {
                updated.push(rec);
            }
        }
        updated
    }

    /// Reconcile every currently `Running` / `WaitingAttention` run via
    /// [`Self::observe_run`] (#5771 SC-05).
    pub async fn observe_active_runs(&self, now_ms: i64) -> Vec<TimerRunRecord> {
        let active: Vec<(String, String)> = {
            let Ok(guard) = self.inner.lock() else {
                return Vec::new();
            };
            guard
                .runs
                .values()
                .filter(|r| {
                    matches!(
                        r.status,
                        TimerRunStatus::Running | TimerRunStatus::WaitingAttention
                    )
                })
                .map(|r| (r.timer_id.clone(), r.run_id.clone()))
                .collect()
        };
        let mut out = Vec::with_capacity(active.len());
        for (timer_id, run_id) in active {
            if let Some(rec) = self.observe_run(&timer_id, &run_id, now_ms).await {
                out.push(rec);
            }
        }
        out
    }

    /// FIFO dequeue runner for `TimerOverlapPolicy::Queue` (#5771 SC-07):
    /// promotes the oldest `Scheduled` run for each idle `timer_id` and
    /// executes it in-place preserving its `run_id` and `idempotency_key`.
    pub async fn dequeue_scheduled_runs(&self, now_ms: i64) -> Vec<TimerRunRecord> {
        let next_queued: Vec<TimerRunRecord> = {
            let Ok(guard) = self.inner.lock() else {
                return Vec::new();
            };
            let active_timers: BTreeSet<String> = guard
                .runs
                .values()
                .filter(|r| r.status.is_active())
                .map(|r| r.timer_id.clone())
                .collect();
            let mut by_timer: BTreeMap<String, TimerRunRecord> = BTreeMap::new();
            for run in guard.runs.values() {
                if run.status != TimerRunStatus::Scheduled || active_timers.contains(&run.timer_id)
                {
                    continue;
                }
                let replace = match by_timer.get(&run.timer_id) {
                    Some(prev) => {
                        (run.created_at_ms, &run.run_id) < (prev.created_at_ms, &prev.run_id)
                    }
                    None => true,
                };
                if replace {
                    by_timer.insert(run.timer_id.clone(), run.clone());
                }
            }
            by_timer.into_values().collect()
        };

        let mut results = Vec::with_capacity(next_queued.len());
        for queued in next_queued {
            let trig = TimerTriggerRecord {
                trigger_id: format!("dequeue-{}", queued.run_id),
                agent_id: self.agent_id.clone(),
                timer_id: queued.timer_id.clone(),
                epoch: queued.epoch,
                revision: queued.desired_revision,
                planned_slot_ms: queued.planned_slot_ms,
                enqueued_at_ms: now_ms,
                provider_kind: "queue".into(),
            };
            let run_id = queued.run_id.clone();
            let idempotency_key = queued.idempotency_key.clone();
            let rec = self
                .execute_run_record(&run_id, queued, &trig, idempotency_key, None, now_ms)
                .await;
            results.push(rec);
        }
        results
    }

    /// Unified production background lifecycle tick (#5771 SC-05, SC-06, SC-07):
    /// enforce full-lifecycle timeouts, observe active `#5581` runs, then drain
    /// eligible queued `Scheduled` runs.
    pub async fn tick_lifecycle(&self, now_ms: i64) {
        let _ = self.enforce_timeouts(now_ms).await;
        let _ = self.observe_active_runs(now_ms).await;
        let _ = self.dequeue_scheduled_runs(now_ms).await;
    }

    /// List durable runs for `timer_id` (newest first).
    pub fn list_runs(&self, timer_id: &str) -> Vec<TimerRunRecord> {
        let Ok(guard) = self.inner.lock() else {
            return Vec::new();
        };
        let mut items: Vec<TimerRunRecord> = guard
            .runs
            .values()
            .filter(|r| r.timer_id == timer_id)
            .cloned()
            .collect();
        items.sort_by_key(|b| std::cmp::Reverse(b.created_at_ms));
        items
    }

    async fn dispatch_with_source(
        &self,
        trigger: &TimerTriggerRecord,
        source: TimerTriggerSource,
        custom_idempotency_key: Option<String>,
        resolved_work_context: Option<ResolvedWorkContext>,
        now_ms: i64,
    ) -> TimerRunRecord {
        let idempotency_key = custom_idempotency_key.unwrap_or_else(|| {
            format!(
                "slot:{}:{}:{}",
                trigger.timer_id, trigger.epoch, trigger.planned_slot_ms
            )
        });

        // 1. Unique slot / manual idempotency dedupe.
        if let Ok(guard) = self.inner.lock() {
            if let Some(existing_id) = guard.idempotency_index.get(&idempotency_key) {
                if let Some(existing) = guard.runs.get(existing_id) {
                    return existing.clone();
                }
            }
        }

        // 2. Load desired definition from AgentTimerStore.
        let desired_opt = self.timer_store.get_desired(&trigger.timer_id);
        let Some(desired) = desired_opt else {
            return self.record_terminal_short_circuit(
                trigger,
                source,
                idempotency_key,
                "unknown".into(),
                1,
                1,
                TimerRunStatus::Blocked,
                "timer definition not present on Agent (missing or tombstoned)",
                now_ms,
            );
        };
        let def = &desired.definition;
        if def.deleted_at_ms.is_some() {
            return self.record_terminal_short_circuit(
                trigger,
                source,
                idempotency_key,
                def.executor.executor_type.clone(),
                def.executor.executor_version,
                def.executor.config_revision,
                TimerRunStatus::Blocked,
                "timer is tombstoned",
                now_ms,
            );
        }
        if !def.enabled {
            return self.record_terminal_short_circuit(
                trigger,
                source,
                idempotency_key,
                def.executor.executor_type.clone(),
                def.executor.executor_version,
                def.executor.config_revision,
                TimerRunStatus::Skipped,
                "timer is paused/disabled",
                now_ms,
            );
        }

        // 3. Epoch fence (stale assignment epoch refuses dispatch).
        if trigger.agent_id != self.agent_id || trigger.epoch != desired.epoch {
            return self.record_terminal_short_circuit(
                trigger,
                source,
                idempotency_key,
                def.executor.executor_type.clone(),
                def.executor.executor_version,
                def.executor.config_revision,
                TimerRunStatus::Blocked,
                "stale assignment epoch or mismatched agent_id",
                now_ms,
            );
        }

        // 4. Connectivity mode & persisted lease check.
        let lease_opt = self
            .inner
            .lock()
            .ok()
            .and_then(|g| g.leases.get(&trigger.timer_id).cloned())
            .or_else(|| desired.lease.clone());
        let online = self.is_server_connected();
        let granted_permissions = match check_connectivity_and_lease(
            &def.execution_policy.connectivity_mode,
            lease_opt.as_ref(),
            desired.epoch,
            &self.agent_id,
            online,
            now_ms,
        ) {
            Ok(perms) => perms,
            Err(reason) => {
                return self.record_terminal_short_circuit(
                    trigger,
                    source,
                    idempotency_key,
                    def.executor.executor_type.clone(),
                    def.executor.executor_version,
                    def.executor.config_revision,
                    TimerRunStatus::Blocked,
                    &reason,
                    now_ms,
                );
            }
        };

        // 5. Stale Session instance check (never silently recreate or retarget).
        if let TimerPlacementPolicy::SessionAffinity {
            agent_id,
            session_name,
            instance_id,
        } = &def.placement_policy
        {
            if let Err(err) = self
                .session_checker
                .verify_session_instance(agent_id, session_name, instance_id)
                .await
            {
                let status = match def.execution_policy.missing_target {
                    TimerMissingTargetPolicy::Block => TimerRunStatus::Blocked,
                    TimerMissingTargetPolicy::Fail => TimerRunStatus::Failed,
                };
                return self.record_terminal_short_circuit(
                    trigger,
                    source,
                    idempotency_key,
                    def.executor.executor_type.clone(),
                    def.executor.executor_version,
                    def.executor.config_revision,
                    status,
                    &err,
                    now_ms,
                );
            }
        }

        // 6. Overlap policy check against active runs for this Timer.
        let (active_count, queued_count) = self
            .inner
            .lock()
            .map(|g| {
                let mut active = 0usize;
                let mut queued = 0usize;
                for r in g.runs.values() {
                    if r.timer_id == trigger.timer_id {
                        if r.status.is_active() {
                            active += 1;
                        } else if r.status == TimerRunStatus::Scheduled {
                            queued += 1;
                        }
                    }
                }
                (active, queued)
            })
            .unwrap_or((0, 0));

        if active_count > 0 {
            match def.execution_policy.overlap {
                TimerOverlapPolicy::Skip => {
                    return self.record_terminal_short_circuit(
                        trigger,
                        source,
                        idempotency_key,
                        def.executor.executor_type.clone(),
                        def.executor.executor_version,
                        def.executor.config_revision,
                        TimerRunStatus::Skipped,
                        "previous run still active (overlap policy: skip)",
                        now_ms,
                    );
                }
                TimerOverlapPolicy::Queue { max_depth } => {
                    if queued_count >= max_depth as usize {
                        return self.record_terminal_short_circuit(
                            trigger,
                            source,
                            idempotency_key,
                            def.executor.executor_type.clone(),
                            def.executor.executor_version,
                            def.executor.config_revision,
                            TimerRunStatus::Skipped,
                            "overlap queue is full",
                            now_ms,
                        );
                    }
                    return self.record_terminal_short_circuit(
                        trigger,
                        source,
                        idempotency_key,
                        def.executor.executor_type.clone(),
                        def.executor.executor_version,
                        def.executor.config_revision,
                        TimerRunStatus::Scheduled,
                        "queued behind active run",
                        now_ms,
                    );
                }
                TimerOverlapPolicy::BoundedCatchUp { max_catch_up } => {
                    if queued_count >= max_catch_up as usize {
                        return self.record_terminal_short_circuit(
                            trigger,
                            source,
                            idempotency_key,
                            def.executor.executor_type.clone(),
                            def.executor.executor_version,
                            def.executor.config_revision,
                            TimerRunStatus::Skipped,
                            "bounded catch-up queue is full",
                            now_ms,
                        );
                    }
                }
            }
        }

        // 7. Resolve, authorize, and schema-validate executor fail-closed.
        let val_ctx = ExecutorValidationContext {
            agent_id: self.agent_id.clone(),
            timer_id: def.timer_id.clone(),
            owner_kind: def.owner.owner_kind().into(),
            owner_id: def.owner.owner_id().into(),
            granted_permissions: granted_permissions.clone(),
        };
        let _handler = match self.executors.validate_and_authorize(
            &def.executor,
            &granted_permissions,
            &val_ctx,
        ) {
            Ok(h) => h,
            Err(err) => {
                return self.record_terminal_short_circuit(
                    trigger,
                    source,
                    idempotency_key,
                    def.executor.executor_type.clone(),
                    def.executor.executor_version,
                    def.executor.config_revision,
                    TimerRunStatus::Blocked,
                    &err.to_string(),
                    now_ms,
                );
            }
        };

        // 8. Durably create Preparing record before calling prepare/start.
        let run_id = format!("{TIMER_RUN_ID_PREFIX}{}", uuid::Uuid::new_v4().simple());
        let initial = TimerRunRecord {
            run_id: run_id.clone(),
            timer_id: def.timer_id.clone(),
            agent_id: self.agent_id.clone(),
            epoch: desired.epoch,
            desired_revision: def.revision,
            config_revision: def.executor.config_revision,
            planned_slot_ms: trigger.planned_slot_ms,
            idempotency_key: idempotency_key.clone(),
            trigger_source: source,
            executor_type: def.executor.executor_type.clone(),
            executor_version: def.executor.executor_version,
            status: TimerRunStatus::Preparing,
            attempt: 1,
            created_at_ms: now_ms,
            started_at_ms: Some(now_ms),
            finished_at_ms: None,
            submission_receipt: None,
            result_ref: None,
            result_summary: None,
            error_reason: None,
            possible_external_side_effect: false,
            exactly_once_guaranteed: false,
            local_log_retained: false,
            next_due_at_ms: None,
            updated_at_ms: now_ms,
            session_name: None,
            session_instance_id: None,
            provider_id: None,
            conversation_id: None,
            native_turn_ref: None,
            event_cursor: None,
            business_outcome: None,
            cleanup_status: None,
            keep_session: None,
            attention_reason: None,
            worker_id: None,
            worker_revision: None,
            runtime_instance_id: None,
            work_ref: None,
        };
        if let Some(existing) = self.insert_run_if_absent(initial.clone()) {
            return existing;
        }
        let lag_ms = now_ms.saturating_sub(trigger.planned_slot_ms).max(0);
        self.observability.record_event(
            &run_id,
            now_ms,
            TimerRunEventStage::TriggerReceived,
            TimerRunEventLevel::Info,
            &format!("Triggered by {} (lag_ms={lag_ms}ms)", source.as_str()),
            vec![
                ("trigger_source", source.as_str().into()),
                ("planned_slot_ms", trigger.planned_slot_ms.to_string()),
                ("lag_ms", lag_ms.to_string()),
            ],
        );
        let _ = self.observability.append_log(
            &run_id,
            now_ms,
            TimerRunEventStage::TriggerReceived,
            TimerRunEventLevel::Info,
            &format!(
                "source={} planned_slot_ms={} lag_ms={lag_ms}ms",
                source.as_str(),
                trigger.planned_slot_ms
            ),
        );
        let conn_label = match &def.execution_policy.connectivity_mode {
            TimerConnectivityMode::OnlineRequired => "online_required",
            TimerConnectivityMode::OfflineAllowed { .. } => "offline_allowed",
        };
        let overlap_label = match &def.execution_policy.overlap {
            TimerOverlapPolicy::Skip => "skip",
            TimerOverlapPolicy::Queue { .. } => "queue",
            TimerOverlapPolicy::BoundedCatchUp { .. } => "bounded_catch_up",
        };
        self.observability.record_event(
            &run_id,
            now_ms,
            TimerRunEventStage::PolicyChecked,
            TimerRunEventLevel::Info,
            &format!(
                "Epoch {} valid · {conn_label} lease OK · overlap allowed ({overlap_label})",
                desired.epoch
            ),
            vec![
                ("epoch", desired.epoch.to_string()),
                ("connectivity", conn_label.into()),
                ("overlap", "allowed".into()),
                ("overlap_policy", overlap_label.into()),
            ],
        );
        let _ = self.observability.append_log(
            &run_id,
            now_ms,
            TimerRunEventStage::PolicyChecked,
            TimerRunEventLevel::Info,
            &format!(
                "epoch={} connectivity={conn_label} overlap=allowed policy={overlap_label}",
                desired.epoch
            ),
        );

        self.execute_run_record(
            &run_id,
            initial,
            trigger,
            idempotency_key,
            resolved_work_context,
            now_ms,
        )
        .await
    }

    async fn execute_run_record(
        &self,
        run_id: &str,
        fallback_run: TimerRunRecord,
        trigger: &TimerTriggerRecord,
        idempotency_key: String,
        resolved_work_context: Option<ResolvedWorkContext>,
        now_ms: i64,
    ) -> TimerRunRecord {
        let Some(desired) = self.timer_store.get_desired(&trigger.timer_id) else {
            return self
                .update_run(run_id, |r| {
                    r.status = TimerRunStatus::Blocked;
                    r.error_reason = Some(
                        "timer definition not present on Agent (missing or tombstoned)".into(),
                    );
                    r.finished_at_ms = Some(now_ms);
                    r.updated_at_ms = now_ms;
                })
                .unwrap_or(fallback_run);
        };
        let def = &desired.definition;
        let lease_opt = self
            .inner
            .lock()
            .ok()
            .and_then(|g| g.leases.get(&trigger.timer_id).cloned())
            .or_else(|| desired.lease.clone());
        let granted_permissions = match check_connectivity_and_lease(
            &def.execution_policy.connectivity_mode,
            lease_opt.as_ref(),
            desired.epoch,
            &self.agent_id,
            self.is_server_connected(),
            now_ms,
        ) {
            Ok(perms) => perms,
            Err(reason) => {
                return self
                    .update_run(run_id, |r| {
                        r.status = TimerRunStatus::Blocked;
                        r.error_reason = sanitize_text(Some(&reason));
                        r.finished_at_ms = Some(now_ms);
                        r.updated_at_ms = now_ms;
                    })
                    .unwrap_or(fallback_run);
            }
        };
        let val_ctx = ExecutorValidationContext {
            agent_id: self.agent_id.clone(),
            timer_id: def.timer_id.clone(),
            owner_kind: def.owner.owner_kind().into(),
            owner_id: def.owner.owner_id().into(),
            granted_permissions: granted_permissions.clone(),
        };
        let handler = match self.executors.validate_and_authorize(
            &def.executor,
            &granted_permissions,
            &val_ctx,
        ) {
            Ok(h) => h,
            Err(err) => {
                return self
                    .update_run(run_id, |r| {
                        r.status = TimerRunStatus::Blocked;
                        r.error_reason = sanitize_text(Some(&err.to_string()));
                        r.finished_at_ms = Some(now_ms);
                        r.updated_at_ms = now_ms;
                    })
                    .unwrap_or(fallback_run);
            }
        };
        let _ = self.update_run(run_id, |r| {
            r.status = TimerRunStatus::Preparing;
            r.started_at_ms = Some(now_ms);
            r.error_reason = None;
            r.updated_at_ms = now_ms;
        });

        let inv_ctx = ExecutorInvocationContext {
            run_id: run_id.to_string(),
            timer_id: def.timer_id.clone(),
            agent_id: self.agent_id.clone(),
            epoch: desired.epoch,
            desired_revision: def.revision,
            config_revision: def.executor.config_revision,
            planned_slot_ms: trigger.planned_slot_ms,
            attempt: 1,
            idempotency_key,
            config: def.executor.config.clone(),
            granted_permissions,
            fencing_token: format!("{}:{}:{}", self.agent_id, desired.epoch, def.revision),
            materialized: desired.materialized.clone(),
            resolved_work_context,
        };

        let prep_receipt = match handler.prepare(&inv_ctx).await {
            Ok(receipt) => receipt,
            Err(err) => {
                let prep_ts = chrono::Utc::now().timestamp_millis();
                let local_log = self.write_local_log(run_id, err.raw_log.as_deref());
                let _ = self.observability.append_log(
                    run_id,
                    prep_ts,
                    TimerRunEventStage::Prepared,
                    TimerRunEventLevel::Error,
                    &format!("prepare failed: {}", err.message),
                );
                self.observability.record_event(
                    run_id,
                    prep_ts,
                    TimerRunEventStage::Prepared,
                    TimerRunEventLevel::Error,
                    &format!("Prepare failed: {}", err.message),
                    vec![(
                        "status",
                        if err.blocking { "blocked" } else { "failed" }.into(),
                    )],
                );
                let ctx_lines = self
                    .observability
                    .recent_context_lines(run_id, TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES);
                let summary = build_failure_summary(&err.message, &ctx_lines);
                return self
                    .update_run(run_id, |r| {
                        r.status = if err.blocking {
                            TimerRunStatus::Blocked
                        } else {
                            TimerRunStatus::Failed
                        };
                        r.error_reason = summary;
                        r.possible_external_side_effect = err.possible_external_side_effect;
                        r.local_log_retained = local_log;
                        r.finished_at_ms = Some(prep_ts);
                        r.updated_at_ms = prep_ts;
                    })
                    .unwrap_or(fallback_run);
            }
        };

        let prep_ts = chrono::Utc::now().timestamp_millis();
        let env_keys_str = format_env_keys(&prep_receipt.env_keys);
        let work_ref_str = prep_receipt
            .work_ref_status
            .clone()
            .unwrap_or_else(|| "none".into());
        let prep_summary = prep_receipt.detail.clone().unwrap_or_else(|| {
            format!(
                "Prepared {} v{} (env_keys={env_keys_str}, work_ref={work_ref_str})",
                def.executor.executor_type, def.executor.executor_version
            )
        });
        self.observability.record_event(
            run_id,
            prep_ts,
            TimerRunEventStage::Prepared,
            TimerRunEventLevel::Info,
            &prep_summary,
            vec![
                (
                    "executor",
                    format!(
                        "{}@v{}",
                        def.executor.executor_type, def.executor.executor_version
                    ),
                ),
                ("env_keys", env_keys_str.clone()),
                ("work_ref_status", work_ref_str.clone()),
            ],
        );
        let _ = self.observability.append_log(
            run_id,
            prep_ts,
            TimerRunEventStage::Prepared,
            TimerRunEventLevel::Info,
            &format!("{prep_summary} env_keys={env_keys_str} work_ref={work_ref_str}"),
        );

        let _ = self.update_run(run_id, |r| {
            r.status = TimerRunStatus::Starting;
            r.updated_at_ms = prep_ts;
        });

        let timeout = Duration::from_secs(def.execution_policy.timeout_seconds.max(1));
        let start_res = tokio::time::timeout(timeout, handler.start(&inv_ctx)).await;
        let end_ms = chrono::Utc::now().timestamp_millis();

        match start_res {
            Ok(Ok(ExecutorStartReceipt::Completed {
                submission_receipt,
                result_ref,
                result_summary,
                raw_log,
                session_meta,
            })) => {
                let retained = self.write_local_log(run_id, raw_log.as_deref());
                record_session_and_submit_events(
                    &self.observability,
                    run_id,
                    end_ms,
                    &submission_receipt,
                    session_meta.as_ref(),
                );
                let keep_flag = session_meta
                    .as_ref()
                    .and_then(|m| m.keep_session)
                    .unwrap_or(false);
                let fin = handler
                    .finalize(&ExecutorFinalizeContext {
                        run_id: run_id.to_string(),
                        timer_id: def.timer_id.clone(),
                        submission_receipt: Some(submission_receipt.clone()),
                        succeeded: true,
                        result_ref: result_ref.clone(),
                        keep_session: keep_flag,
                    })
                    .await
                    .unwrap_or_default();
                let fin_label =
                    format_cleanup_decision(fin.cleanup_status, fin.cleanup_note.as_deref());
                self.observability.record_event(
                    run_id,
                    end_ms,
                    TimerRunEventStage::Finalized,
                    TimerRunEventLevel::Info,
                    &format!("Finalized (completed) · cleanup: {fin_label}"),
                    vec![
                        ("status", "completed".into()),
                        ("cleanup", fin_label.clone()),
                    ],
                );
                let _ = self.observability.append_log(
                    run_id,
                    end_ms,
                    TimerRunEventStage::Finalized,
                    TimerRunEventLevel::Info,
                    &format!("Finalized completed cleanup={fin_label}"),
                );
                self.update_run(run_id, |r| {
                    r.submission_receipt = Some(submission_receipt);
                    r.result_ref = sanitize_text(result_ref.as_deref());
                    r.result_summary = sanitize_text(result_summary.as_deref());
                    r.local_log_retained = retained;
                    apply_session_meta(r, session_meta.as_ref());
                    if let Some(cs) = fin.cleanup_status {
                        r.cleanup_status = Some(cs);
                    }
                    r.status = TimerRunStatus::Completed;
                    r.finished_at_ms = Some(end_ms);
                    r.updated_at_ms = end_ms;
                })
                .unwrap_or(fallback_run)
            }
            Ok(Ok(ExecutorStartReceipt::InFlight {
                submission_receipt,
                external_ref,
                session_meta,
            })) => {
                record_session_and_submit_events(
                    &self.observability,
                    run_id,
                    end_ms,
                    &submission_receipt,
                    session_meta.as_ref(),
                );
                self.update_run(run_id, |r| {
                    r.submission_receipt = Some(submission_receipt);
                    r.result_ref = sanitize_text(external_ref.as_deref());
                    apply_session_meta(r, session_meta.as_ref());
                    r.status = TimerRunStatus::Running;
                    r.updated_at_ms = end_ms;
                })
                .unwrap_or(fallback_run)
            }
            Ok(Err(err)) => {
                let retained = self.write_local_log(run_id, err.raw_log.as_deref());
                let status = if err.possible_external_side_effect {
                    TimerRunStatus::Unknown
                } else if err.blocking {
                    TimerRunStatus::Blocked
                } else {
                    TimerRunStatus::Failed
                };
                let _ = self.observability.append_log(
                    run_id,
                    end_ms,
                    TimerRunEventStage::SessionReady,
                    TimerRunEventLevel::Error,
                    &format!("start failed ({}): {}", status.as_str(), err.message),
                );
                self.observability.record_event(
                    run_id,
                    end_ms,
                    TimerRunEventStage::SessionReady,
                    TimerRunEventLevel::Error,
                    &format!("Execution start failed: {}", err.message),
                    vec![("status", status.as_str().into())],
                );
                let ctx_lines = self
                    .observability
                    .recent_context_lines(run_id, TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES);
                let summary = if matches!(status, TimerRunStatus::Failed | TimerRunStatus::Blocked)
                {
                    build_failure_summary(&err.message, &ctx_lines)
                } else {
                    sanitize_text(Some(&err.message))
                };
                self.update_run(run_id, |r| {
                    r.status = status;
                    r.error_reason = summary;
                    r.possible_external_side_effect = err.possible_external_side_effect;
                    r.local_log_retained = retained;
                    r.finished_at_ms = Some(end_ms);
                    r.updated_at_ms = end_ms;
                })
                .unwrap_or(fallback_run)
            }
            Err(_) => {
                let cancel_outcome = handler
                    .cancel(&ExecutorCancelContext {
                        run_id: run_id.to_string(),
                        timer_id: def.timer_id.clone(),
                        submission_receipt: None,
                        reason: format!(
                            "execution timed out after {}s",
                            def.execution_policy.timeout_seconds
                        ),
                        session_name: None,
                        session_instance_id: None,
                        runtime_instance_id: None,
                        provider_id: None,
                        native_turn_ref: None,
                    })
                    .await;
                let (status, reason, possible_effect) = match cancel_outcome {
                    Ok(ExecutorCancelOutcome::Stopped { reason }) => (
                        TimerRunStatus::Failed,
                        reason.unwrap_or_else(|| "timed out and cancelled".into()),
                        false,
                    ),
                    Ok(ExecutorCancelOutcome::Ambiguous { reason }) => (
                        TimerRunStatus::Unknown,
                        format!("timed out; cancel ambiguous: {reason}"),
                        true,
                    ),
                    Err(err) => (
                        TimerRunStatus::Unknown,
                        format!("timed out; cancel error: {}", err.message),
                        true,
                    ),
                };
                let outcome_label = if status == TimerRunStatus::Failed {
                    "stopped"
                } else {
                    "ambiguous"
                };
                self.observability.record_event(
                    run_id,
                    end_ms,
                    TimerRunEventStage::TimeoutTriggered,
                    TimerRunEventLevel::Error,
                    &format!("Timeout during start ({outcome_label}): {reason}"),
                    vec![
                        (
                            "timeout_seconds",
                            def.execution_policy.timeout_seconds.to_string(),
                        ),
                        ("outcome", outcome_label.into()),
                    ],
                );
                let _ = self.observability.append_log(
                    run_id,
                    end_ms,
                    TimerRunEventStage::TimeoutTriggered,
                    TimerRunEventLevel::Error,
                    &format!("start timeout outcome={outcome_label}: {reason}"),
                );
                let ctx_lines = self
                    .observability
                    .recent_context_lines(run_id, TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES);
                let summary = if status == TimerRunStatus::Failed {
                    build_failure_summary(&reason, &ctx_lines)
                } else {
                    sanitize_text(Some(&reason))
                };
                self.update_run(run_id, |r| {
                    r.status = status;
                    r.error_reason = summary;
                    r.possible_external_side_effect = possible_effect;
                    r.finished_at_ms = Some(end_ms);
                    r.updated_at_ms = end_ms;
                })
                .unwrap_or(fallback_run)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_terminal_short_circuit(
        &self,
        trigger: &TimerTriggerRecord,
        source: TimerTriggerSource,
        idempotency_key: String,
        executor_type: String,
        executor_version: u32,
        config_revision: u64,
        status: TimerRunStatus,
        reason: &str,
        now_ms: i64,
    ) -> TimerRunRecord {
        let run = TimerRunRecord {
            run_id: format!("{TIMER_RUN_ID_PREFIX}{}", uuid::Uuid::new_v4().simple()),
            timer_id: trigger.timer_id.clone(),
            agent_id: self.agent_id.clone(),
            epoch: trigger.epoch,
            desired_revision: trigger.revision,
            config_revision,
            planned_slot_ms: trigger.planned_slot_ms,
            idempotency_key,
            trigger_source: source,
            executor_type,
            executor_version,
            status,
            attempt: 1,
            created_at_ms: now_ms,
            started_at_ms: None,
            finished_at_ms: if status.is_terminal() {
                Some(now_ms)
            } else {
                None
            },
            submission_receipt: None,
            result_ref: None,
            result_summary: None,
            error_reason: sanitize_text(Some(reason)),
            possible_external_side_effect: false,
            exactly_once_guaranteed: false,
            local_log_retained: false,
            next_due_at_ms: None,
            updated_at_ms: now_ms,
            session_name: None,
            session_instance_id: None,
            provider_id: None,
            conversation_id: None,
            native_turn_ref: None,
            event_cursor: None,
            business_outcome: None,
            cleanup_status: None,
            keep_session: None,
            attention_reason: None,
            worker_id: None,
            worker_revision: None,
            runtime_instance_id: None,
            work_ref: None,
        };
        if let Some(existing) = self.insert_run_if_absent(run.clone()) {
            return existing;
        }
        let lag_ms = now_ms.saturating_sub(trigger.planned_slot_ms).max(0);
        self.observability.record_event(
            &run.run_id,
            now_ms,
            TimerRunEventStage::TriggerReceived,
            TimerRunEventLevel::Info,
            &format!("Triggered by {} (lag_ms={lag_ms}ms)", source.as_str()),
            vec![
                ("trigger_source", source.as_str().into()),
                ("planned_slot_ms", trigger.planned_slot_ms.to_string()),
                ("lag_ms", lag_ms.to_string()),
            ],
        );
        let level = if matches!(status, TimerRunStatus::Failed | TimerRunStatus::Blocked) {
            TimerRunEventLevel::Error
        } else {
            TimerRunEventLevel::Warn
        };
        let _ = self.observability.append_log(
            &run.run_id,
            now_ms,
            TimerRunEventStage::PolicyChecked,
            level,
            &format!("{}: {reason}", status.as_str()),
        );
        self.observability.record_event(
            &run.run_id,
            now_ms,
            TimerRunEventStage::PolicyChecked,
            level,
            &format!("Short-circuited ({}): {reason}", status.as_str()),
            vec![("status", status.as_str().into())],
        );
        run
    }

    fn insert_run_if_absent(&self, run: TimerRunRecord) -> Option<TimerRunRecord> {
        let Ok(mut guard) = self.inner.lock() else {
            return None;
        };
        if let Some(existing_id) = guard.idempotency_index.get(&run.idempotency_key) {
            if let Some(existing) = guard.runs.get(existing_id) {
                return Some(existing.clone());
            }
        }
        let id = run.run_id.clone();
        guard
            .idempotency_index
            .insert(run.idempotency_key.clone(), id.clone());
        guard.runs.insert(id.clone(), run);
        guard.pending_reports.insert(id);
        prune_journal_locked(&mut guard);
        let active_ids: BTreeSet<String> = guard
            .runs
            .iter()
            .filter(|(_, r)| r.status.is_active())
            .map(|(id, _)| id.clone())
            .collect();
        let terminal: Vec<(String, i64)> = guard
            .runs
            .iter()
            .filter(|(_, r)| r.status.is_terminal())
            .map(|(id, r)| (id.clone(), r.finished_at_ms.unwrap_or(r.updated_at_ms)))
            .collect();
        let pruned_ids = self.observability.prune_runs(
            &active_ids,
            &terminal,
            chrono::Utc::now().timestamp_millis(),
        );
        for pruned_id in pruned_ids {
            if let Some(r) = guard.runs.get_mut(&pruned_id) {
                r.local_log_retained = false;
            }
        }
        self.persist_locked(&guard);
        None
    }

    fn update_run<F>(&self, run_id: &str, f: F) -> Option<TimerRunRecord>
    where
        F: FnOnce(&mut TimerRunRecord),
    {
        let mut guard = self.inner.lock().ok()?;
        let rec = guard.runs.get_mut(run_id)?;
        f(rec);
        let cloned = rec.clone();
        guard.pending_reports.insert(run_id.to_string());
        self.persist_locked(&guard);
        Some(cloned)
    }

    fn write_local_log(&self, run_id: &str, raw_log: Option<&str>) -> bool {
        let Some(content) = raw_log else {
            return false;
        };
        self.observability.append_raw_log_lines(
            run_id,
            chrono::Utc::now().timestamp_millis(),
            TimerRunEventStage::EventObserved,
            TimerRunEventLevel::Info,
            content,
        )
    }

    fn persist_locked(&self, state: &PersistedJournal) {
        if let Some(path) = &self.journal_path {
            if let Err(err) = persist_journal(path, state) {
                warn!(
                    "Failed to persist Timer run journal at {}: {err:#}",
                    path.display()
                );
            }
        }
    }
}

fn apply_session_meta(run: &mut TimerRunRecord, meta: Option<&ExecutorSessionMeta>) {
    let Some(m) = meta else {
        return;
    };
    if m.session_name.is_some() {
        run.session_name = sanitize_text(m.session_name.as_deref());
    }
    if m.session_instance_id.is_some() {
        run.session_instance_id = sanitize_text(m.session_instance_id.as_deref());
    }
    if m.provider_id.is_some() {
        run.provider_id = sanitize_text(m.provider_id.as_deref());
    }
    if m.conversation_id.is_some() {
        run.conversation_id = sanitize_text(m.conversation_id.as_deref());
    }
    if m.native_turn_ref.is_some() {
        run.native_turn_ref = sanitize_text(m.native_turn_ref.as_deref());
    }
    if m.event_cursor.is_some() {
        run.event_cursor = sanitize_text(m.event_cursor.as_deref());
    }
    if m.business_outcome.is_some() {
        run.business_outcome = sanitize_text(m.business_outcome.as_deref());
    }
    if let Some(cs) = m.cleanup_status {
        run.cleanup_status = Some(cs);
    }
    if let Some(keep) = m.keep_session {
        run.keep_session = Some(keep);
    }
    if m.attention_reason.is_some() {
        run.attention_reason = sanitize_text(m.attention_reason.as_deref());
    }
    if m.worker_id.is_some() {
        run.worker_id = sanitize_text(m.worker_id.as_deref());
    }
    if let Some(rev) = m.worker_revision {
        run.worker_revision = Some(rev);
    }
    if m.runtime_instance_id.is_some() {
        run.runtime_instance_id = sanitize_text(m.runtime_instance_id.as_deref());
    }
    if m.work_ref.is_some() {
        run.work_ref = sanitize_text(m.work_ref.as_deref());
    }
}

fn check_connectivity_and_lease(
    mode: &TimerConnectivityMode,
    lease: Option<&TimerExecutionLease>,
    expected_epoch: u64,
    expected_agent_id: &str,
    online: bool,
    now_ms: i64,
) -> std::result::Result<Vec<String>, String> {
    match mode {
        TimerConnectivityMode::OnlineRequired => {
            if !online {
                return Err("online_required: Server unreachable; dispatch refused".into());
            }
            let Some(lease) = lease else {
                return Err("online_required: missing Server authorization lease".into());
            };
            validate_lease_match(lease, expected_epoch, expected_agent_id, now_ms)?;
            Ok(lease.authorized_permissions.clone())
        }
        TimerConnectivityMode::OfflineAllowed { .. } => {
            let Some(lease) = lease else {
                return Err("offline_allowed: missing persisted authorization lease".into());
            };
            validate_lease_match(lease, expected_epoch, expected_agent_id, now_ms)?;
            Ok(lease.authorized_permissions.clone())
        }
    }
}

fn validate_lease_match(
    lease: &TimerExecutionLease,
    expected_epoch: u64,
    expected_agent_id: &str,
    now_ms: i64,
) -> std::result::Result<(), String> {
    if lease.revoked {
        return Err("authorization lease has been revoked".into());
    }
    if lease.agent_id != expected_agent_id || lease.epoch != expected_epoch {
        return Err("authorization lease epoch or agent_id mismatch".into());
    }
    if now_ms >= lease.expires_at_ms {
        return Err("offline lease expired".into());
    }
    Ok(())
}

fn format_cleanup_decision(
    status: Option<TimerSessionCleanupStatus>,
    note: Option<&str>,
) -> String {
    match (status, note) {
        (Some(st), Some(n)) if !n.trim().is_empty() => format!("{}({n})", st.as_str()),
        (Some(st), _) => st.as_str().to_string(),
        (None, Some(n)) => n.to_string(),
        (None, None) => "not_applicable".into(),
    }
}

fn record_session_and_submit_events(
    obs: &TimerRunObservabilityStore,
    run_id: &str,
    ts_ms: i64,
    submission_receipt: &str,
    session_meta: Option<&ExecutorSessionMeta>,
) {
    let mut sess_meta = Vec::new();
    if let Some(m) = session_meta {
        if let Some(s) = &m.session_name {
            sess_meta.push(("session_name", s.clone()));
        }
        if let Some(i) = &m.session_instance_id {
            sess_meta.push(("instance_id", i.clone()));
        }
        if let Some(rt) = &m.runtime_instance_id {
            sess_meta.push(("runtime_instance_id", rt.clone()));
        }
        if let Some(cwd) = &m.working_dir {
            sess_meta.push(("working_dir", cwd.clone()));
        }
        if let Some(sb) = &m.sandbox_profile {
            sess_meta.push(("sandbox_profile", sb.clone()));
        }
    }
    let sess_summary = match session_meta.and_then(|m| m.session_name.as_deref()) {
        Some(name) => format!("Session `{name}` verified and ready"),
        None => "Executor ready without managed Session".into(),
    };
    obs.record_event(
        run_id,
        ts_ms,
        TimerRunEventStage::SessionReady,
        TimerRunEventLevel::Info,
        &sess_summary,
        sess_meta,
    );
    let _ = obs.append_log(
        run_id,
        ts_ms,
        TimerRunEventStage::SessionReady,
        TimerRunEventLevel::Info,
        &sess_summary,
    );

    let mut sub_meta = vec![("submission_receipt", submission_receipt.to_string())];
    if let Some(m) = session_meta {
        if let Some(turn) = &m.native_turn_ref {
            sub_meta.push(("native_turn_ref", turn.clone()));
        }
        if let Some(conv) = &m.conversation_id {
            sub_meta.push(("conversation_id", conv.clone()));
        }
        if let Some(wb) = &m.work_binding_status {
            sub_meta.push(("work_binding_status", wb.clone()));
        }
    }
    let sub_summary = format!("Prompt submitted (receipt={submission_receipt})");
    obs.record_event(
        run_id,
        ts_ms,
        TimerRunEventStage::PromptSubmitted,
        TimerRunEventLevel::Info,
        &sub_summary,
        sub_meta,
    );
    let _ = obs.append_log(
        run_id,
        ts_ms,
        TimerRunEventStage::PromptSubmitted,
        TimerRunEventLevel::Info,
        &sub_summary,
    );
}

/// Sanitize summaries/error strings before persistence/wire projection: strip
/// known credential patterns via canonical [`redact_secret_patterns`] and
/// enforce [`TIMER_SUMMARY_MAX_CHARS`].
pub fn sanitize_text(input: Option<&str>) -> Option<String> {
    let raw = input?.trim();
    if raw.is_empty() {
        return None;
    }
    let mut sanitized = redact_secret_patterns(raw);
    if sanitized.chars().count() > TIMER_SUMMARY_MAX_CHARS {
        sanitized = sanitized.chars().take(TIMER_SUMMARY_MAX_CHARS).collect();
    }
    Some(sanitized)
}

fn prune_journal_locked(state: &mut PersistedJournal) {
    while state.runs.len() > MAX_JOURNAL_RUNS {
        let Some(oldest_id) = state
            .runs
            .iter()
            .filter(|(_, r)| r.status.is_terminal())
            .min_by_key(|(_, r)| r.created_at_ms)
            .map(|(id, _)| id.clone())
        else {
            break;
        };
        if let Some(removed) = state.runs.remove(&oldest_id) {
            state.idempotency_index.remove(&removed.idempotency_key);
            state.pending_reports.remove(&oldest_id);
        }
    }
}

fn load_journal(path: &Path) -> Result<PersistedJournal> {
    if !path.exists() {
        return Ok(PersistedJournal::default());
    }
    let bytes =
        fs::read(path).with_context(|| format!("reading timer journal {}", path.display()))?;
    let state: PersistedJournal =
        serde_json::from_slice(&bytes).context("decoding timer journal JSON")?;
    Ok(state)
}

fn persist_journal(path: &Path, state: &PersistedJournal) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating timer journal dir {}", parent.display()))?;
    }
    let encoded = serde_json::to_vec_pretty(state).context("encoding timer journal")?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)
            .with_context(|| format!("creating temp journal {}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        f.write_all(&encoded)
            .with_context(|| format!("writing temp journal {}", tmp.display()))?;
        f.sync_all()
            .with_context(|| format!("syncing temp journal {}", tmp.display()))?;
    }
    fs::rename(&tmp, path)
        .with_context(|| format!("renaming {} -> {}", tmp.display(), path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::executor::{ExecutorError, ExecutorRegistryBuilder, TimerExecutorHandler};
    use super::*;
    use async_trait::async_trait;
    use nession_protocol::contracts::timer::v1::{
        AgentTimerApplyPayload, TimerDefinition, TimerExecutionPolicy, TimerExecutorAvailability,
        TimerExecutorBinding, TimerExecutorDescriptor, TimerExecutorSideEffect, TimerOwner,
        TimerSchedule,
    };
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;

    struct StaticSessionChecker(std::result::Result<(), String>);

    #[async_trait]
    impl SessionInstanceChecker for StaticSessionChecker {
        async fn verify_session_instance(
            &self,
            _agent_id: &str,
            _session_name: &str,
            _expected_instance_id: &str,
        ) -> std::result::Result<(), String> {
            self.0.clone()
        }
    }

    struct SlowOrFlakyExecutor {
        count: Arc<AtomicUsize>,
        delay_ms: u64,
        cancel_ambiguous: bool,
        raw_secret_log: Option<String>,
    }

    #[async_trait]
    impl TimerExecutorHandler for SlowOrFlakyExecutor {
        fn descriptor(&self) -> TimerExecutorDescriptor {
            TimerExecutorDescriptor {
                executor_type: "test.ext".into(),
                executor_version: 1,
                owner: "test-ext".into(),
                description: "Slow/flaky test executor".into(),
                input_schema: json!({"type": "object"}),
                output_schema: json!({"type": "object"}),
                portability: vec!["linux".into()],
                availability: TimerExecutorAvailability::Available,
                availability_reason: None,
                required_permissions: vec!["ext.run".into()],
                side_effect: TimerExecutorSideEffect::External,
                supports_idempotent_replay: false,
                supports_cancellation: !self.cancel_ambiguous,
            }
        }

        async fn start(
            &self,
            ctx: &ExecutorInvocationContext,
        ) -> std::result::Result<ExecutorStartReceipt, ExecutorError> {
            self.count.fetch_add(1, Ordering::SeqCst);
            if self.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            }
            Ok(ExecutorStartReceipt::Completed {
                submission_receipt: format!("rcpt-{}", ctx.run_id),
                result_ref: Some("res-1".into()),
                result_summary: Some("ok sk-secret12345".into()),
                raw_log: self.raw_secret_log.clone(),
                session_meta: None,
            })
        }

        async fn cancel(
            &self,
            _ctx: &ExecutorCancelContext,
        ) -> std::result::Result<ExecutorCancelOutcome, ExecutorError> {
            if self.cancel_ambiguous {
                Ok(ExecutorCancelOutcome::Ambiguous {
                    reason: "remote process still draining".into(),
                })
            } else {
                Ok(ExecutorCancelOutcome::Stopped {
                    reason: Some("stopped".into()),
                })
            }
        }
    }

    fn seed_timer(
        store: &AgentTimerStore,
        timer_id: &str,
        agent_id: &str,
        epoch: u64,
        policy: TimerExecutionPolicy,
        placement: TimerPlacementPolicy,
        lease: Option<TimerExecutionLease>,
    ) {
        let item = TimerDesiredItem {
            definition: TimerDefinition {
                timer_id: timer_id.into(),
                owner: TimerOwner::User {
                    owner_id: "u1".into(),
                },
                name: "Test".into(),
                description: None,
                schedule: TimerSchedule::Interval {
                    every_seconds: 60,
                    start_at_ms: None,
                },
                executor: TimerExecutorBinding {
                    executor_type: "test.ext".into(),
                    executor_version: 1,
                    config_revision: 1,
                    config: json!({}),
                },
                placement_policy: placement,
                execution_policy: policy,
                enabled: true,
                revision: 1,
                deleted_at_ms: None,
                created_at_ms: 1,
                updated_at_ms: 1,
            },
            agent_id: agent_id.into(),
            epoch,
            lease,
            materialized: None,
        };
        assert!(
            store
                .apply(AgentTimerApplyPayload {
                    desired: Some(item),
                    tombstone: None,
                })
                .accepted
        );
    }

    fn lease(
        timer_id: &str,
        agent_id: &str,
        epoch: u64,
        mode: TimerConnectivityMode,
        expires_at_ms: i64,
    ) -> TimerExecutionLease {
        TimerExecutionLease {
            timer_id: timer_id.into(),
            agent_id: agent_id.into(),
            epoch,
            desired_revision: 1,
            mode,
            authorized_permissions: vec!["ext.run".into()],
            issued_at_ms: 100,
            expires_at_ms,
            revoked: false,
        }
    }

    #[tokio::test]
    async fn duplicate_trigger_creates_single_run_and_sanitizes_server_projection() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(AgentTimerStore::in_memory());
        let exec_count = Arc::new(AtomicUsize::new(0));
        let mut builder = ExecutorRegistryBuilder::new();
        builder
            .register(Arc::new(SlowOrFlakyExecutor {
                count: Arc::clone(&exec_count),
                delay_ms: 0,
                cancel_ambiguous: false,
                raw_secret_log: Some("full raw diagnostic log line".into()),
            }))
            .unwrap();
        let mgr = TimerRunManager::open(
            "agent-a".into(),
            Arc::clone(&store),
            Arc::new(builder.build()),
            Arc::new(UnwiredSessionInstanceChecker),
            Some(DurableTriggerQueue::new(dir.path().join("triggers"))),
            Some(dir.path().join("journal.json")),
            Some(dir.path().join("logs")),
        );
        mgr.set_server_connected(true);
        let l = lease(
            "timer-d",
            "agent-a",
            1,
            TimerConnectivityMode::OnlineRequired,
            10_000,
        );
        seed_timer(
            &store,
            "timer-d",
            "agent-a",
            1,
            TimerExecutionPolicy::default(),
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
            Some(l),
        );

        let trig = TimerTriggerRecord {
            trigger_id: "t1".into(),
            agent_id: "agent-a".into(),
            timer_id: "timer-d".into(),
            epoch: 1,
            revision: 1,
            planned_slot_ms: 500,
            enqueued_at_ms: 501,
            provider_kind: "systemd".into(),
        };
        let r1 = mgr.dispatch_trigger(&trig, 502).await;
        let r2 = mgr.dispatch_trigger(&trig, 505).await;
        assert_eq!(r1.run_id, r2.run_id);
        assert_eq!(exec_count.load(Ordering::SeqCst), 1);
        assert_eq!(r1.status, TimerRunStatus::Completed);
        assert!(!r1.exactly_once_guaranteed);
        assert_eq!(r1.result_summary.as_deref(), Some("ok [REDACTED]"));
        assert!(r1.local_log_retained);
        let log_path = mgr.local_log_path(&r1.run_id).unwrap();
        let disk_log = fs::read_to_string(&log_path).unwrap();
        assert!(
            disk_log.contains("full raw diagnostic log line"),
            "got: {disk_log}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&log_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let tl = mgr.run_timeline(&r1.timer_id, &r1.run_id);
        assert!(tl.available);
        assert!(!tl.events.is_empty());
        assert_eq!(mgr.pending_reports().len(), 1);
        mgr.ack_reported(std::slice::from_ref(&r1.run_id));
        assert!(mgr.pending_reports().is_empty());
    }

    #[tokio::test]
    async fn timeout_with_ambiguous_cancel_marks_unknown_and_never_retries() {
        let store = Arc::new(AgentTimerStore::in_memory());
        let exec_count = Arc::new(AtomicUsize::new(0));
        let mut builder = ExecutorRegistryBuilder::new();
        builder
            .register(Arc::new(SlowOrFlakyExecutor {
                count: Arc::clone(&exec_count),
                delay_ms: 2500,
                cancel_ambiguous: true,
                raw_secret_log: None,
            }))
            .unwrap();
        let mgr = TimerRunManager::in_memory(
            "agent-a".into(),
            Arc::clone(&store),
            Arc::new(builder.build()),
        );
        mgr.set_server_connected(true);
        let l = lease(
            "timer-to",
            "agent-a",
            1,
            TimerConnectivityMode::OnlineRequired,
            10_000,
        );
        seed_timer(
            &store,
            "timer-to",
            "agent-a",
            1,
            TimerExecutionPolicy {
                timeout_seconds: 1,
                ..TimerExecutionPolicy::default()
            },
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
            Some(l),
        );
        let trig = TimerTriggerRecord {
            trigger_id: "t-to".into(),
            agent_id: "agent-a".into(),
            timer_id: "timer-to".into(),
            epoch: 1,
            revision: 1,
            planned_slot_ms: 1000,
            enqueued_at_ms: 1000,
            provider_kind: "internal".into(),
        };
        let run = mgr.dispatch_trigger(&trig, 1000).await;
        assert_eq!(run.status, TimerRunStatus::Unknown);
        assert!(run.possible_external_side_effect);
        assert!(!run.exactly_once_guaranteed);
        assert_eq!(exec_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn crash_after_submission_receipt_recovers_as_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let jpath = dir.path().join("journal.json");
        let mut j = PersistedJournal::default();
        j.runs.insert(
            "run-inflight".into(),
            TimerRunRecord {
                run_id: "run-inflight".into(),
                timer_id: "timer-c".into(),
                agent_id: "agent-a".into(),
                epoch: 1,
                desired_revision: 1,
                config_revision: 1,
                planned_slot_ms: 200,
                idempotency_key: "slot:timer-c:1:200".into(),
                trigger_source: TimerTriggerSource::NativeScheduler,
                executor_type: "test.ext".into(),
                executor_version: 1,
                status: TimerRunStatus::Running,
                attempt: 1,
                created_at_ms: 200,
                started_at_ms: Some(200),
                finished_at_ms: None,
                submission_receipt: Some("rcpt-99".into()),
                result_ref: None,
                result_summary: None,
                error_reason: None,
                possible_external_side_effect: false,
                exactly_once_guaranteed: false,
                local_log_retained: false,
                next_due_at_ms: None,
                updated_at_ms: 200,
                session_name: None,
                session_instance_id: None,
                provider_id: None,
                conversation_id: None,
                native_turn_ref: None,
                event_cursor: None,
                business_outcome: None,
                cleanup_status: None,
                keep_session: None,
                attention_reason: None,
                worker_id: None,
                worker_revision: None,
                runtime_instance_id: None,
                work_ref: None,
            },
        );
        persist_journal(&jpath, &j).unwrap();

        let mgr = TimerRunManager::open(
            "agent-a".into(),
            Arc::new(AgentTimerStore::in_memory()),
            Arc::new(ExecutorRegistry::empty()),
            Arc::new(UnwiredSessionInstanceChecker),
            None,
            Some(jpath),
            None,
        );
        let rec = mgr.recover_after_restart(999);
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].status, TimerRunStatus::Unknown);
        assert!(rec[0].possible_external_side_effect);
        assert_eq!(mgr.pending_reports().len(), 1);
    }

    #[tokio::test]
    async fn offline_required_refuses_offline_and_offline_allowed_expires_and_stale_session_blocks()
    {
        let store = Arc::new(AgentTimerStore::in_memory());
        let mut builder = ExecutorRegistryBuilder::new();
        builder
            .register(Arc::new(SlowOrFlakyExecutor {
                count: Arc::new(AtomicUsize::new(0)),
                delay_ms: 0,
                cancel_ambiguous: false,
                raw_secret_log: None,
            }))
            .unwrap();
        let mgr = TimerRunManager::open(
            "agent-a".into(),
            Arc::clone(&store),
            Arc::new(builder.build()),
            Arc::new(StaticSessionChecker(Err("stale instance id".into()))),
            None,
            None,
            None,
        );
        // Online-required while offline
        let l_on = lease(
            "timer-on",
            "agent-a",
            1,
            TimerConnectivityMode::OnlineRequired,
            5_000,
        );
        seed_timer(
            &store,
            "timer-on",
            "agent-a",
            1,
            TimerExecutionPolicy::default(),
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
            Some(l_on),
        );
        let r_on = mgr
            .dispatch_trigger(
                &TimerTriggerRecord {
                    trigger_id: "t1".into(),
                    agent_id: "agent-a".into(),
                    timer_id: "timer-on".into(),
                    epoch: 1,
                    revision: 1,
                    planned_slot_ms: 1000,
                    enqueued_at_ms: 1000,
                    provider_kind: "internal".into(),
                },
                1000,
            )
            .await;
        assert_eq!(r_on.status, TimerRunStatus::Blocked);

        // Offline-allowed before expiry succeeds, after expiry blocks
        let l_off = lease(
            "timer-off",
            "agent-a",
            1,
            TimerConnectivityMode::OfflineAllowed {
                lease_ttl_seconds: 60,
            },
            2_000,
        );
        seed_timer(
            &store,
            "timer-off",
            "agent-a",
            1,
            TimerExecutionPolicy {
                connectivity_mode: TimerConnectivityMode::OfflineAllowed {
                    lease_ttl_seconds: 60,
                },
                ..TimerExecutionPolicy::default()
            },
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
            Some(l_off),
        );
        let ok = mgr
            .dispatch_trigger(
                &TimerTriggerRecord {
                    trigger_id: "t2".into(),
                    agent_id: "agent-a".into(),
                    timer_id: "timer-off".into(),
                    epoch: 1,
                    revision: 1,
                    planned_slot_ms: 1500,
                    enqueued_at_ms: 1500,
                    provider_kind: "internal".into(),
                },
                1500,
            )
            .await;
        assert_eq!(ok.status, TimerRunStatus::Completed);
        let expired = mgr
            .dispatch_trigger(
                &TimerTriggerRecord {
                    trigger_id: "t3".into(),
                    agent_id: "agent-a".into(),
                    timer_id: "timer-off".into(),
                    epoch: 1,
                    revision: 1,
                    planned_slot_ms: 2500,
                    enqueued_at_ms: 2500,
                    provider_kind: "internal".into(),
                },
                2500,
            )
            .await;
        assert_eq!(expired.status, TimerRunStatus::Blocked);

        // Stale Session instance blocks fail-closed
        let l_sess = lease(
            "timer-sess",
            "agent-a",
            1,
            TimerConnectivityMode::OnlineRequired,
            5_000,
        );
        seed_timer(
            &store,
            "timer-sess",
            "agent-a",
            1,
            TimerExecutionPolicy::default(),
            TimerPlacementPolicy::SessionAffinity {
                agent_id: "agent-a".into(),
                session_name: "work".into(),
                instance_id: "old-inst".into(),
            },
            Some(l_sess),
        );
        mgr.set_server_connected(true);
        let r_sess = mgr
            .dispatch_trigger(
                &TimerTriggerRecord {
                    trigger_id: "t4".into(),
                    agent_id: "agent-a".into(),
                    timer_id: "timer-sess".into(),
                    epoch: 1,
                    revision: 1,
                    planned_slot_ms: 1200,
                    enqueued_at_ms: 1200,
                    provider_kind: "internal".into(),
                },
                1200,
            )
            .await;
        assert_eq!(r_sess.status, TimerRunStatus::Blocked);
        assert!(r_sess
            .error_reason
            .unwrap_or_default()
            .contains("stale instance"));
    }

    #[tokio::test]
    async fn manual_cancel_missed_slots_overlap_and_revoke_lease_paths() {
        let store = Arc::new(AgentTimerStore::in_memory());
        let exec_count = Arc::new(AtomicUsize::new(0));
        let mut builder = ExecutorRegistryBuilder::new();
        builder
            .register(Arc::new(SlowOrFlakyExecutor {
                count: Arc::clone(&exec_count),
                delay_ms: 0,
                cancel_ambiguous: false,
                raw_secret_log: None,
            }))
            .unwrap();
        let mgr = TimerRunManager::in_memory(
            "agent-a".into(),
            Arc::clone(&store),
            Arc::new(builder.build()),
        );
        mgr.set_server_connected(true);

        let l = lease(
            "timer-ops",
            "agent-a",
            1,
            TimerConnectivityMode::OnlineRequired,
            50_000,
        );
        seed_timer(
            &store,
            "timer-ops",
            "agent-a",
            1,
            TimerExecutionPolicy {
                missed_slot: TimerMissedSlotPolicy::BoundedCatchUp,
                overlap: TimerOverlapPolicy::BoundedCatchUp { max_catch_up: 2 },
                ..TimerExecutionPolicy::default()
            },
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
            Some(l.clone()),
        );

        // Manual run with idempotency key deduplicates on repeat.
        let m1 = mgr
            .dispatch_manual(
                AgentTimerRunNowPayload {
                    timer_id: "timer-ops".into(),
                    epoch: 1,
                    desired_revision: 1,
                    idempotency_key: "manual-k1".into(),
                    lease: l,
                    resolved_work_context: None,
                },
                1_000,
            )
            .await;
        let m2 = mgr
            .dispatch_manual(
                AgentTimerRunNowPayload {
                    timer_id: "timer-ops".into(),
                    epoch: 1,
                    desired_revision: 1,
                    idempotency_key: "manual-k1".into(),
                    lease: lease(
                        "timer-ops",
                        "agent-a",
                        1,
                        TimerConnectivityMode::OnlineRequired,
                        50_000,
                    ),
                    resolved_work_context: None,
                },
                1_001,
            )
            .await;
        assert!(m1.accepted);
        assert_eq!(m1.run.as_ref().unwrap().run_id, m2.run.unwrap().run_id);
        assert_eq!(exec_count.load(Ordering::SeqCst), 1);

        // Bounded catch-up picks only the latest 2 missed slots.
        let catchup = mgr
            .apply_missed_slots("timer-ops", &[100, 200, 300, 400], 2_000)
            .await;
        assert_eq!(catchup.len(), 2);
        assert_eq!(catchup[0].planned_slot_ms, 300);
        assert_eq!(catchup[1].planned_slot_ms, 400);
        assert_eq!(mgr.list_runs("timer-ops").len(), 3);

        // Cancelling a terminal run returns accepted=true without mutating it.
        let already_id = m1.run.unwrap().run_id;
        let c_done = mgr.cancel_run("timer-ops", &already_id, 2_500).await;
        assert!(c_done.accepted);
        assert_eq!(c_done.run.unwrap().status, TimerRunStatus::Completed);

        // Cancelling an active run transitions it to Cancelled.
        let active_id = "run-active-cancel".to_string();
        let mut active_rec = mgr.get_run(&already_id).unwrap();
        active_rec.run_id = active_id.clone();
        active_rec.idempotency_key = "manual:timer-ops:1:active".into();
        active_rec.status = TimerRunStatus::Running;
        active_rec.finished_at_ms = None;
        if let Ok(mut guard) = mgr.inner.lock() {
            guard.runs.insert(active_id.clone(), active_rec);
        }
        let c_act = mgr.cancel_run("timer-ops", &active_id, 2_600).await;
        assert!(c_act.accepted);
        assert_eq!(c_act.run.unwrap().status, TimerRunStatus::Cancelled);

        // Revoking lease blocks subsequent runs.
        mgr.revoke_lease("timer-ops");
        let after_revoke = mgr
            .dispatch_trigger(
                &TimerTriggerRecord {
                    trigger_id: "t-rev".into(),
                    agent_id: "agent-a".into(),
                    timer_id: "timer-ops".into(),
                    epoch: 1,
                    revision: 1,
                    planned_slot_ms: 9_000,
                    enqueued_at_ms: 9_000,
                    provider_kind: "internal".into(),
                },
                9_000,
            )
            .await;
        assert_eq!(after_revoke.status, TimerRunStatus::Blocked);
    }

    struct InFlightHandler {
        cancel_ambiguous: bool,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl crate::timer::executor::TimerExecutorHandler for InFlightHandler {
        fn descriptor(&self) -> TimerExecutorDescriptor {
            TimerExecutorDescriptor {
                executor_type: "test.inflight".into(),
                executor_version: 1,
                owner: "test".into(),
                description: "Async test executor".into(),
                input_schema: json!({ "type": "object" }),
                output_schema: json!({ "type": "object" }),
                portability: vec!["linux".into(), "macos".into()],
                availability: TimerExecutorAvailability::Available,
                availability_reason: None,
                required_permissions: vec!["test.inflight.run".into()],
                side_effect: TimerExecutorSideEffect::Mutating,
                supports_idempotent_replay: false,
                supports_cancellation: true,
            }
        }

        async fn start(
            &self,
            ctx: &ExecutorInvocationContext,
        ) -> std::result::Result<ExecutorStartReceipt, ExecutorError> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            Ok(ExecutorStartReceipt::InFlight {
                submission_receipt: format!("rcpt-{n}-{}", ctx.run_id),
                external_ref: Some(format!("ext-{n}")),
                session_meta: None,
            })
        }

        async fn observe(
            &self,
            _ctx: &ExecutorObserveContext,
        ) -> std::result::Result<ExecutorObservation, ExecutorError> {
            Ok(ExecutorObservation::Completed {
                result_ref: Some("res-done".into()),
                result_summary: Some("finished".into()),
                raw_log: None,
                session_meta: None,
            })
        }

        async fn cancel(
            &self,
            _ctx: &ExecutorCancelContext,
        ) -> std::result::Result<ExecutorCancelOutcome, ExecutorError> {
            if self.cancel_ambiguous {
                Ok(ExecutorCancelOutcome::Ambiguous {
                    reason: "still running".into(),
                })
            } else {
                Ok(ExecutorCancelOutcome::Stopped {
                    reason: Some("confirmed stopped".into()),
                })
            }
        }
    }

    #[tokio::test]
    async fn full_lifecycle_timeout_enforces_running_deadline_and_queue_dequeues_fifo() {
        let store = Arc::new(AgentTimerStore::in_memory());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut builder = crate::timer::executor::ExecutorRegistryBuilder::new();
        builder
            .register(Arc::new(InFlightHandler {
                cancel_ambiguous: false,
                calls: Arc::clone(&calls),
            }))
            .unwrap();
        let mgr = TimerRunManager::open(
            "agent-a".into(),
            Arc::clone(&store),
            Arc::new(builder.build()),
            Arc::new(UnwiredSessionInstanceChecker),
            None,
            None,
            None,
        );
        mgr.set_server_connected(true);
        let item = TimerDesiredItem {
            definition: TimerDefinition {
                timer_id: "timer-q".into(),
                owner: TimerOwner::User {
                    owner_id: "u1".into(),
                },
                name: "Queued".into(),
                description: None,
                schedule: TimerSchedule::Interval {
                    every_seconds: 60,
                    start_at_ms: None,
                },
                executor: TimerExecutorBinding {
                    executor_type: "test.inflight".into(),
                    executor_version: 1,
                    config_revision: 1,
                    config: json!({}),
                },
                placement_policy: TimerPlacementPolicy::Agent {
                    agent_id: "agent-a".into(),
                },
                execution_policy: TimerExecutionPolicy {
                    connectivity_mode: TimerConnectivityMode::OfflineAllowed {
                        lease_ttl_seconds: 600,
                    },
                    overlap: TimerOverlapPolicy::Queue { max_depth: 4 },
                    timeout_seconds: 10,
                    ..Default::default()
                },
                enabled: true,
                revision: 1,
                deleted_at_ms: None,
                created_at_ms: 1,
                updated_at_ms: 1,
            },
            agent_id: "agent-a".into(),
            epoch: 1,
            lease: Some(TimerExecutionLease {
                timer_id: "timer-q".into(),
                agent_id: "agent-a".into(),
                epoch: 1,
                desired_revision: 1,
                mode: TimerConnectivityMode::OfflineAllowed {
                    lease_ttl_seconds: 600,
                },
                authorized_permissions: vec!["test.inflight.run".into()],
                issued_at_ms: 1_000,
                expires_at_ms: 600_000,
                revoked: false,
            }),
            materialized: None,
        };
        assert!(
            store
                .apply(AgentTimerApplyPayload {
                    desired: Some(item),
                    tombstone: None,
                })
                .accepted
        );

        let r1 = mgr
            .dispatch_trigger(
                &TimerTriggerRecord {
                    trigger_id: "t1".into(),
                    agent_id: "agent-a".into(),
                    timer_id: "timer-q".into(),
                    epoch: 1,
                    revision: 1,
                    planned_slot_ms: 10_000,
                    enqueued_at_ms: 10_000,
                    provider_kind: "internal".into(),
                },
                10_000,
            )
            .await;
        assert_eq!(r1.status, TimerRunStatus::Running);

        // Second overlapping trigger is queued as Scheduled.
        let r2 = mgr
            .dispatch_trigger(
                &TimerTriggerRecord {
                    trigger_id: "t2".into(),
                    agent_id: "agent-a".into(),
                    timer_id: "timer-q".into(),
                    epoch: 1,
                    revision: 1,
                    planned_slot_ms: 11_000,
                    enqueued_at_ms: 11_000,
                    provider_kind: "internal".into(),
                },
                11_000,
            )
            .await;
        assert_eq!(r2.status, TimerRunStatus::Scheduled);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Timeout at +10s cancels r1 -> Failed AND dequeue promotes r2 -> Running!
        let timed_out = mgr.enforce_timeouts(20_000).await;
        assert_eq!(timed_out.len(), 1);
        assert_eq!(timed_out[0].run_id, r1.run_id);
        assert_eq!(timed_out[0].status, TimerRunStatus::Failed);
        assert!(!timed_out[0].possible_external_side_effect);

        let dequeued = mgr.dequeue_scheduled_runs(20_000).await;
        assert_eq!(dequeued.len(), 1);
        assert_eq!(dequeued[0].run_id, r2.run_id);
        assert_eq!(dequeued[0].status, TimerRunStatus::Running);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);

        // observe_active_runs completes r2.
        let observed = mgr.observe_active_runs(21_000).await;
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].run_id, r2.run_id);
        assert_eq!(observed[0].status, TimerRunStatus::Completed);
    }

    #[tokio::test]
    async fn full_lifecycle_timeout_ambiguous_records_unknown_with_possible_side_effect() {
        let store = Arc::new(AgentTimerStore::in_memory());
        let mut builder = crate::timer::executor::ExecutorRegistryBuilder::new();
        builder
            .register(Arc::new(InFlightHandler {
                cancel_ambiguous: true,
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }))
            .unwrap();
        let mgr = TimerRunManager::open(
            "agent-a".into(),
            Arc::clone(&store),
            Arc::new(builder.build()),
            Arc::new(UnwiredSessionInstanceChecker),
            None,
            None,
            None,
        );
        let item = TimerDesiredItem {
            definition: TimerDefinition {
                timer_id: "timer-amb".into(),
                owner: TimerOwner::User {
                    owner_id: "u1".into(),
                },
                name: "Ambiguous".into(),
                description: None,
                schedule: TimerSchedule::Interval {
                    every_seconds: 60,
                    start_at_ms: None,
                },
                executor: TimerExecutorBinding {
                    executor_type: "test.inflight".into(),
                    executor_version: 1,
                    config_revision: 1,
                    config: json!({}),
                },
                placement_policy: TimerPlacementPolicy::Agent {
                    agent_id: "agent-a".into(),
                },
                execution_policy: TimerExecutionPolicy {
                    connectivity_mode: TimerConnectivityMode::OfflineAllowed {
                        lease_ttl_seconds: 600,
                    },
                    timeout_seconds: 5,
                    ..Default::default()
                },
                enabled: true,
                revision: 1,
                deleted_at_ms: None,
                created_at_ms: 1,
                updated_at_ms: 1,
            },
            agent_id: "agent-a".into(),
            epoch: 1,
            lease: Some(TimerExecutionLease {
                timer_id: "timer-amb".into(),
                agent_id: "agent-a".into(),
                epoch: 1,
                desired_revision: 1,
                mode: TimerConnectivityMode::OfflineAllowed {
                    lease_ttl_seconds: 600,
                },
                authorized_permissions: vec!["test.inflight.run".into()],
                issued_at_ms: 1_000,
                expires_at_ms: 600_000,
                revoked: false,
            }),
            materialized: None,
        };
        store.apply(AgentTimerApplyPayload {
            desired: Some(item),
            tombstone: None,
        });
        let r = mgr
            .dispatch_trigger(
                &TimerTriggerRecord {
                    trigger_id: "ta".into(),
                    agent_id: "agent-a".into(),
                    timer_id: "timer-amb".into(),
                    epoch: 1,
                    revision: 1,
                    planned_slot_ms: 5_000,
                    enqueued_at_ms: 5_000,
                    provider_kind: "internal".into(),
                },
                5_000,
            )
            .await;
        assert_eq!(r.status, TimerRunStatus::Running);
        let timed = mgr.enforce_timeouts(10_000).await;
        assert_eq!(timed[0].status, TimerRunStatus::Unknown);
        assert!(timed[0].possible_external_side_effect);
        assert!(!timed[0].exactly_once_guaranteed);
    }
}
