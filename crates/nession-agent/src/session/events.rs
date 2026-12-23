//! Agent-side durable Session Event outbox and authoritative native provider /
//! workflow event producer (#5581, #5658).
//!
//! Ownership boundaries:
//! - [`SessionEventOutbox`] owns bounded local durability before wire send,
//!   monotonic `(source_epoch, source_sequence)` assignment, ACK-gated removal
//!   on `SessionEventPublishReceipt`, reconnect replay, and non-blocking
//!   degraded accounting (`source_gap_before`) when full or when disk I/O fails.
//! - [`SessionEventProducer`] translates verified Session lifecycle, native
//!   provider (`agy`, `claude-code`, `codex`) and workflow transitions into
//!   canonical [`AgentSessionEventPublishPayload`] facts without scraping raw
//!   terminal output, ANSI silence timers, or CPU heuristics (#5658 SC-05).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use nession_common::session_activity::{ActivityState, AttentionState, SessionActivitySnapshot};
use nession_protocol::contracts::session::v1::{
    AgentSessionEventPublishPayload, SessionAttentionReason, SessionAttentionSeverity,
    SessionAttentionStatus, SessionEventDetail, SessionEventErrorCode, SessionEventProvenance,
    SessionEventPublishReceipt, SessionEventSource, SessionEventSourceKind, SessionEventType,
    SessionExecutionState, SessionLifecycleState,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tracing::warn;

/// Maximum unacknowledged events retained in the Agent's local durable outbox.
pub const MAX_DURABLE_OUTBOX_EVENTS: usize = 512;
/// Maximum serialized byte budget for unacknowledged events in the local outbox.
pub const MAX_DURABLE_OUTBOX_BYTES: usize = 1024 * 1024;
/// Minimum interval before re-transmitting an unacknowledged event on the same
/// live connection when an ACK was dropped in flight.
pub const DEFAULT_IN_FLIGHT_RETRY_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum frames flushed per writer pass so heartbeats and command responses
/// remain responsive.
pub const MAX_OUTBOX_FLUSH_BATCH: usize = 16;

/// Authoritative input to [`SessionEventOutbox::enqueue`], prior to
/// `event_id` / `(source_epoch, source_sequence)` assignment.
#[derive(Debug, Clone)]
pub struct SessionEventDraft {
    pub session_name: String,
    pub instance_id: String,
    pub server_instance_id: Option<String>,
    pub native_session_id: Option<String>,
    pub event_type: SessionEventType,
    pub source: SessionEventSource,
    pub execution_ref: Option<String>,
    pub correlation_id: Option<String>,
    pub causation_id: Option<String>,
    pub occurred_at_ms: i64,
    pub detail: SessionEventDetail,
}

/// Observable health snapshot of the Agent's durable event outbox (#5581).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionEventOutboxHealth {
    pub pending_events: usize,
    pub pending_bytes: usize,
    pub degraded_drops: u64,
    pub persistence_errors: u64,
    pub next_gap_pending: bool,
}

impl SessionEventOutboxHealth {
    pub fn is_degraded(&self) -> bool {
        self.degraded_drops > 0 || self.persistence_errors > 0 || self.next_gap_pending
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedOutboxFile {
    source_epoch: String,
    next_sequence: u64,
    #[serde(default)]
    next_gap_pending: bool,
    #[serde(default)]
    degraded_drops: u64,
    events: Vec<AgentSessionEventPublishPayload>,
}

struct QueuedEvent {
    payload: AgentSessionEventPublishPayload,
    approx_bytes: usize,
    last_sent_at: Option<Instant>,
}

struct OutboxInner {
    agent_id: String,
    storage_path: Option<PathBuf>,
    max_events: usize,
    max_bytes: usize,
    retry_timeout: Duration,
    source_epoch: String,
    next_sequence: u64,
    next_gap_pending: bool,
    degraded_drops: u64,
    persistence_errors: u64,
    pending_bytes: usize,
    queue: VecDeque<QueuedEvent>,
}

/// Bounded, disk-backed Agent Session Event outbox (#5581, #5658 SC-04).
pub struct SessionEventOutbox {
    inner: StdMutex<OutboxInner>,
    notify: Notify,
}

impl SessionEventOutbox {
    /// Create an in-memory outbox (used in tests without a durable runtime dir).
    pub fn in_memory(agent_id: impl Into<String>) -> Arc<Self> {
        Self::with_options(
            agent_id,
            None,
            MAX_DURABLE_OUTBOX_EVENTS,
            MAX_DURABLE_OUTBOX_BYTES,
            DEFAULT_IN_FLIGHT_RETRY_TIMEOUT,
        )
    }

    /// Open or restore a disk-backed durable outbox at `path`.
    ///
    /// Never blocks or panics on unreadable/corrupt state: a damaged file
    /// starts a fresh `source_epoch` with `next_gap_pending = true` and records
    /// `persistence_errors` so consumers see explicit gap metadata instead of
    /// silent loss.
    pub fn open_durable(agent_id: impl Into<String>, path: PathBuf) -> Arc<Self> {
        Self::with_options(
            agent_id,
            Some(path),
            MAX_DURABLE_OUTBOX_EVENTS,
            MAX_DURABLE_OUTBOX_BYTES,
            DEFAULT_IN_FLIGHT_RETRY_TIMEOUT,
        )
    }

    pub fn with_options(
        agent_id: impl Into<String>,
        storage_path: Option<PathBuf>,
        max_events: usize,
        max_bytes: usize,
        retry_timeout: Duration,
    ) -> Arc<Self> {
        let agent_id = agent_id.into();
        let mut source_epoch = uuid::Uuid::new_v4().to_string();
        let mut next_sequence = 1_u64;
        let mut next_gap_pending = false;
        let mut degraded_drops = 0_u64;
        let mut persistence_errors = 0_u64;
        let mut pending_bytes = 0_usize;
        let mut queue = VecDeque::new();

        if let Some(ref path) = storage_path {
            match std::fs::read(path) {
                Ok(bytes) => match serde_json::from_slice::<PersistedOutboxFile>(&bytes) {
                    Ok(saved) => {
                        if !saved.source_epoch.trim().is_empty() {
                            source_epoch = saved.source_epoch;
                        }
                        next_sequence = saved.next_sequence.max(1);
                        next_gap_pending = saved.next_gap_pending;
                        degraded_drops = saved.degraded_drops;
                        for mut event in saved.events {
                            if event.agent_id != agent_id {
                                event.agent_id = agent_id.clone();
                            }
                            let approx_bytes =
                                serde_json::to_vec(&event).map_or(256, |raw| raw.len());
                            if queue.len() < max_events.max(1)
                                && pending_bytes.saturating_add(approx_bytes) <= max_bytes.max(512)
                            {
                                pending_bytes += approx_bytes;
                                queue.push_back(QueuedEvent {
                                    payload: event,
                                    approx_bytes,
                                    last_sent_at: None,
                                });
                            } else {
                                next_gap_pending = true;
                                degraded_drops += 1;
                            }
                        }
                    }
                    Err(error) => {
                        warn!(
                            "corrupt Session Event outbox {}; starting new source_epoch with gap flag: {error}",
                            path.display()
                        );
                        next_gap_pending = true;
                        persistence_errors += 1;
                    }
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    warn!(
                        "could not read Session Event outbox {}: {error}",
                        path.display()
                    );
                    next_gap_pending = true;
                    persistence_errors += 1;
                }
            }
        }

        Arc::new(Self {
            inner: StdMutex::new(OutboxInner {
                agent_id,
                storage_path,
                max_events: max_events.max(1),
                max_bytes: max_bytes.max(512),
                retry_timeout,
                source_epoch,
                next_sequence,
                next_gap_pending,
                degraded_drops,
                persistence_errors,
                pending_bytes,
                queue,
            }),
            notify: Notify::new(),
        })
    }

    pub fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }

    pub fn health(&self) -> SessionEventOutboxHealth {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        SessionEventOutboxHealth {
            pending_events: guard.queue.len(),
            pending_bytes: guard.pending_bytes,
            degraded_drops: guard.degraded_drops,
            persistence_errors: guard.persistence_errors,
            next_gap_pending: guard.next_gap_pending,
        }
    }

    /// Persist and enqueue one canonical Session Event before wire transmission.
    ///
    /// Returns `Some(event_id)` when accepted into the outbox, or `None` when
    /// refused by the hard capacity budget (never blocking Session/terminal execution).
    pub fn enqueue(&self, draft: SessionEventDraft) -> Option<String> {
        if draft.session_name.trim().is_empty() || draft.instance_id.trim().is_empty() {
            return None;
        }
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let event_id = uuid::Uuid::new_v4().to_string();
        let seq = guard.next_sequence;
        let payload = AgentSessionEventPublishPayload {
            event_id: event_id.clone(),
            agent_id: guard.agent_id.clone(),
            session_name: draft.session_name,
            instance_id: draft.instance_id,
            server_instance_id: draft.server_instance_id,
            native_session_id: draft.native_session_id,
            event_type: draft.event_type,
            source: draft.source,
            source_epoch: Some(guard.source_epoch.clone()),
            source_sequence: Some(seq),
            execution_ref: draft.execution_ref,
            correlation_id: draft.correlation_id,
            causation_id: draft.causation_id,
            occurred_at_ms: draft.occurred_at_ms,
            detail: draft.detail.sanitized(),
            source_gap_before: guard.next_gap_pending,
        };

        let approx_bytes = serde_json::to_vec(&payload).map_or(512, |raw| raw.len());
        if guard.queue.len() >= guard.max_events
            || guard.pending_bytes.saturating_add(approx_bytes) > guard.max_bytes
        {
            guard.degraded_drops += 1;
            guard.next_gap_pending = true;
            Self::persist_locked(&mut guard);
            warn!(
                pending = guard.queue.len(),
                pending_bytes = guard.pending_bytes,
                degraded_drops = guard.degraded_drops,
                "Session Event outbox full; dropping event without blocking runtime"
            );
            return None;
        }

        guard.next_sequence = seq.saturating_add(1);
        guard.next_gap_pending = false;
        guard.pending_bytes += approx_bytes;
        guard.queue.push_back(QueuedEvent {
            payload,
            approx_bytes,
            last_sent_at: None,
        });
        Self::persist_locked(&mut guard);
        drop(guard);
        self.notify.notify_waiters();
        Some(event_id)
    }

    /// Clear in-flight send timestamps after a WebSocket disconnect/reconnect so
    /// every unacknowledged event is replayed immediately on the new connection.
    pub fn reset_in_flight_for_reconnect(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut any = false;
        for entry in &mut guard.queue {
            entry.last_sent_at = None;
            any = true;
        }
        drop(guard);
        if any {
            self.notify.notify_waiters();
        }
    }

    /// Claim up to `max_batch` events eligible for immediate transmission or
    /// dropped-ACK retry. Events remain durable in the outbox until
    /// [`Self::acknowledge_receipt`] runs.
    pub fn next_ready_batch(&self, max_batch: usize) -> Vec<AgentSessionEventPublishPayload> {
        let now = Instant::now();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let retry_timeout = guard.retry_timeout;
        let cap = max_batch.clamp(1, MAX_OUTBOX_FLUSH_BATCH);
        let mut batch = Vec::new();
        for entry in &mut guard.queue {
            let due = match entry.last_sent_at {
                None => true,
                Some(sent_at) => now.duration_since(sent_at) >= retry_timeout,
            };
            if due {
                entry.last_sent_at = Some(now);
                batch.push(entry.payload.clone());
                if batch.len() >= cap {
                    break;
                }
            }
        }
        batch
    }

    /// Process a Server `SessionEventPublishReceipt` and retire the matching
    /// durable entry when committed (or permanently non-retryable).
    pub fn acknowledge_receipt(&self, receipt: &SessionEventPublishReceipt) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let permanent_refusal = !receipt.accepted
            && matches!(
                receipt.error_code,
                Some(
                    SessionEventErrorCode::ConflictingDuplicate
                        | SessionEventErrorCode::InvalidPayload
                        | SessionEventErrorCode::Unauthorized
                )
            );

        if !receipt.accepted && !permanent_refusal {
            // Transient Server failure (e.g. StorageUnavailable): clear
            // `last_sent_at` so the next retry tick replays the same `event_id`.
            for entry in &mut guard.queue {
                if entry.payload.event_id == receipt.event_id {
                    entry.last_sent_at = None;
                }
            }
            return false;
        }

        let Some(pos) = guard
            .queue
            .iter()
            .position(|entry| entry.payload.event_id == receipt.event_id)
        else {
            return false;
        };

        if permanent_refusal {
            warn!(
                event_id = %receipt.event_id,
                code = ?receipt.error_code,
                error = ?receipt.error,
                "Server permanently refused Session Event; retiring from local outbox"
            );
            guard.degraded_drops += 1;
            guard.next_gap_pending = true;
        }

        if let Some(removed) = guard.queue.remove(pos) {
            guard.pending_bytes = guard.pending_bytes.saturating_sub(removed.approx_bytes);
        }
        Self::persist_locked(&mut guard);
        let more_ready = guard.queue.iter().any(|e| e.last_sent_at.is_none());
        drop(guard);
        if more_ready {
            self.notify.notify_waiters();
        }
        true
    }

    fn persist_locked(inner: &mut OutboxInner) {
        let Some(path) = inner.storage_path.clone() else {
            return;
        };
        let doc = PersistedOutboxFile {
            source_epoch: inner.source_epoch.clone(),
            next_sequence: inner.next_sequence,
            next_gap_pending: inner.next_gap_pending,
            degraded_drops: inner.degraded_drops,
            events: inner.queue.iter().map(|e| e.payload.clone()).collect(),
        };
        if let Err(error) = write_atomic_0600(&path, &doc) {
            inner.persistence_errors += 1;
            warn!(
                path = %path.display(),
                persistence_errors = inner.persistence_errors,
                "Session Event outbox persistence failed (degraded, non-blocking): {error:#}"
            );
        }
    }
}

fn write_atomic_0600(path: &Path, value: &PersistedOutboxFile) -> Result<()> {
    let parent = path
        .parent()
        .context("outbox path has no parent directory")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("create outbox directory {}", parent.display()))?;
    let bytes = serde_json::to_vec(value).context("serialize Session Event outbox")?;
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, &bytes).with_context(|| format!("write temp outbox {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path)
        .with_context(|| format!("rename {} -> {}", tmp.display(), path.display()))?;
    Ok(())
}

/// Structured native provider or workflow signal (#5658 SC-05).
///
/// Only verified native Coding Agent providers (`agy`, `claude-code`, `codex`)
/// and workflow coordinators report through this vocabulary; arbitrary terminal
/// byte scraping, ANSI output pauses, and CPU utilization are never inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeWorkloadObservation {
    /// Native Coding Agent or Workflow requires human intervention to proceed.
    HumanBlocker {
        source_kind: SessionEventSourceKind,
        provider_id: String,
        blocker_key: String,
        reason: SessionAttentionReason,
        severity: SessionAttentionSeverity,
        title: String,
        summary: String,
        reference: Option<String>,
        execution_ref: Option<String>,
    },
    /// Active processing, including automatic recovery (rate-limit backoff,
    /// transient retry, CI running, background subtask) that must NEVER enter
    /// `Needs attention` (#5658 SC-05).
    Running {
        source_kind: SessionEventSourceKind,
        provider_id: Option<String>,
        execution_ref: Option<String>,
        summary: Option<String>,
        recoverable: bool,
    },
    /// Quiescent / turn completed / interactive shell prompt waiting for new work
    /// (not blocked on an active human prompt).
    Idle {
        source_kind: SessionEventSourceKind,
        provider_id: Option<String>,
        execution_ref: Option<String>,
        completed_turn: bool,
    },
    /// Workload failed without a human prompt; closes any open blocker on the
    /// same key as cancelled/resolved rather than lingering.
    Failed {
        source_kind: SessionEventSourceKind,
        provider_id: Option<String>,
        execution_ref: Option<String>,
        summary: String,
    },
    /// Unsupported, unbound, or unreadable capability state — projected as
    /// `Unknown`, never fabricated `Idle`, `Running`, or `Needs attention`.
    Unknown { provider_id: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackedBlocker {
    attention_ref: String,
    reason: SessionAttentionReason,
    severity: SessionAttentionSeverity,
    title: String,
    summary: String,
    reference: Option<String>,
}

#[derive(Debug, Clone)]
struct TrackedInstanceState {
    session_name: String,
    execution: Option<SessionExecutionState>,
    provider_id: Option<String>,
    open_blockers: HashMap<String, TrackedBlocker>,
}

/// Authoritative Agent-side translator from native provider/workflow/activity
/// observations into durable [`SessionEventOutbox`] events (#5581, #5658).
pub struct SessionEventProducer {
    outbox: Arc<SessionEventOutbox>,
    instances: StdMutex<HashMap<String, TrackedInstanceState>>,
}

impl SessionEventProducer {
    pub fn new(outbox: Arc<SessionEventOutbox>) -> Self {
        Self {
            outbox,
            instances: StdMutex::new(HashMap::new()),
        }
    }

    pub fn outbox(&self) -> &Arc<SessionEventOutbox> {
        &self.outbox
    }

    /// Record a Session creation/discovery transition (`session.created`).
    pub fn observe_session_started(
        &self,
        session_name: &str,
        instance_id: &str,
        server_instance_id: Option<&str>,
        native_session_id: Option<&str>,
        now_ms: i64,
    ) {
        if instance_id.trim().is_empty() {
            return;
        }
        let is_new = {
            let mut map = self
                .instances
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if map.contains_key(instance_id) {
                false
            } else {
                map.insert(
                    instance_id.to_string(),
                    TrackedInstanceState {
                        session_name: session_name.to_string(),
                        execution: None,
                        provider_id: None,
                        open_blockers: HashMap::new(),
                    },
                );
                true
            }
        };
        if is_new {
            let _ = self.outbox.enqueue(SessionEventDraft {
                session_name: session_name.to_string(),
                instance_id: instance_id.to_string(),
                server_instance_id: server_instance_id.map(str::to_string),
                native_session_id: native_session_id.map(str::to_string),
                event_type: SessionEventType::SessionCreated,
                source: SessionEventSource {
                    kind: SessionEventSourceKind::Runtime,
                    provider_id: None,
                    provenance: SessionEventProvenance::Native,
                },
                execution_ref: None,
                correlation_id: None,
                causation_id: None,
                occurred_at_ms: now_ms,
                detail: SessionEventDetail::Lifecycle {
                    status: SessionLifecycleState::Active,
                    reason: None,
                },
            });
        }
    }

    /// Record an authoritative Session termination (`session.terminated`).
    pub fn observe_session_terminated(
        &self,
        session_name: &str,
        instance_id: &str,
        server_instance_id: Option<&str>,
        native_session_id: Option<&str>,
        now_ms: i64,
    ) {
        if instance_id.trim().is_empty() {
            return;
        }
        {
            let mut map = self
                .instances
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.remove(instance_id);
        }
        let _ = self.outbox.enqueue(SessionEventDraft {
            session_name: session_name.to_string(),
            instance_id: instance_id.to_string(),
            server_instance_id: server_instance_id.map(str::to_string),
            native_session_id: native_session_id.map(str::to_string),
            event_type: SessionEventType::SessionTerminated,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Runtime,
                provider_id: None,
                provenance: SessionEventProvenance::Native,
            },
            execution_ref: None,
            correlation_id: None,
            causation_id: None,
            occurred_at_ms: now_ms,
            detail: SessionEventDetail::Lifecycle {
                status: SessionLifecycleState::Terminated,
                reason: Some("session_terminated".to_string()),
            },
        });
    }

    /// Apply a structured native provider or workflow transition (#5658 SC-02, SC-03, SC-05).
    pub fn observe_native_workload(
        &self,
        session_name: &str,
        instance_id: &str,
        observation: NativeWorkloadObservation,
        now_ms: i64,
    ) {
        if session_name.trim().is_empty() || instance_id.trim().is_empty() {
            return;
        }

        let mut drafts = Vec::new();
        {
            let mut map = self
                .instances
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let tracked =
                map.entry(instance_id.to_string())
                    .or_insert_with(|| TrackedInstanceState {
                        session_name: session_name.to_string(),
                        execution: None,
                        provider_id: None,
                        open_blockers: HashMap::new(),
                    });
            tracked.session_name = session_name.to_string();

            match observation {
                NativeWorkloadObservation::HumanBlocker {
                    source_kind,
                    provider_id,
                    blocker_key,
                    reason,
                    severity,
                    title,
                    summary,
                    reference,
                    execution_ref,
                } => {
                    let source = SessionEventSource {
                        kind: source_kind,
                        provider_id: Some(provider_id.clone()),
                        provenance: SessionEventProvenance::Native,
                    };
                    let attention_ref = format!("{provider_id}:{blocker_key}");
                    let next_blocker = TrackedBlocker {
                        attention_ref: attention_ref.clone(),
                        reason,
                        severity,
                        title: title.clone(),
                        summary: summary.clone(),
                        reference: reference.clone(),
                    };
                    let blocker_changed =
                        tracked.open_blockers.get(&blocker_key) != Some(&next_blocker);
                    if blocker_changed {
                        tracked.open_blockers.insert(blocker_key, next_blocker);
                        drafts.push(SessionEventDraft {
                            session_name: session_name.to_string(),
                            instance_id: instance_id.to_string(),
                            server_instance_id: None,
                            native_session_id: None,
                            event_type: SessionEventType::AttentionRequired,
                            source: source.clone(),
                            execution_ref: execution_ref.clone(),
                            correlation_id: None,
                            causation_id: None,
                            occurred_at_ms: now_ms,
                            detail: SessionEventDetail::AttentionRequired {
                                attention_ref,
                                reason,
                                severity,
                                title,
                                summary,
                                reference,
                            },
                        });
                    }
                    if tracked.execution != Some(SessionExecutionState::Waiting)
                        || tracked.provider_id.as_deref() != Some(provider_id.as_str())
                    {
                        tracked.execution = Some(SessionExecutionState::Waiting);
                        tracked.provider_id = Some(provider_id);
                        drafts.push(SessionEventDraft {
                            session_name: session_name.to_string(),
                            instance_id: instance_id.to_string(),
                            server_instance_id: None,
                            native_session_id: None,
                            event_type: SessionEventType::ExecutionSubmitted,
                            source,
                            execution_ref,
                            correlation_id: None,
                            causation_id: None,
                            occurred_at_ms: now_ms,
                            detail: SessionEventDetail::Execution {
                                status: SessionExecutionState::Waiting,
                                reason: None,
                                recoverable: false,
                            },
                        });
                    }
                }
                NativeWorkloadObservation::Running {
                    source_kind,
                    provider_id,
                    execution_ref,
                    summary,
                    recoverable,
                } => {
                    let source = SessionEventSource {
                        kind: source_kind,
                        provider_id: provider_id.clone(),
                        provenance: if provider_id.is_some() {
                            SessionEventProvenance::Native
                        } else {
                            SessionEventProvenance::Observed
                        },
                    };
                    Self::resolve_matching_blockers(
                        tracked,
                        session_name,
                        instance_id,
                        &source,
                        execution_ref.as_deref(),
                        SessionAttentionStatus::Resolved,
                        "workload_resumed",
                        now_ms,
                        &mut drafts,
                    );
                    if tracked.execution != Some(SessionExecutionState::Running)
                        || tracked.provider_id != provider_id
                    {
                        tracked.execution = Some(SessionExecutionState::Running);
                        tracked.provider_id = provider_id;
                        drafts.push(SessionEventDraft {
                            session_name: session_name.to_string(),
                            instance_id: instance_id.to_string(),
                            server_instance_id: None,
                            native_session_id: None,
                            event_type: SessionEventType::ExecutionStarted,
                            source,
                            execution_ref,
                            correlation_id: None,
                            causation_id: None,
                            occurred_at_ms: now_ms,
                            detail: SessionEventDetail::Execution {
                                status: SessionExecutionState::Running,
                                reason: summary,
                                recoverable,
                            },
                        });
                    }
                }
                NativeWorkloadObservation::Idle {
                    source_kind,
                    provider_id,
                    execution_ref,
                    completed_turn,
                } => {
                    let source = SessionEventSource {
                        kind: source_kind,
                        provider_id: provider_id.clone(),
                        provenance: if provider_id.is_some() {
                            SessionEventProvenance::Native
                        } else {
                            SessionEventProvenance::Observed
                        },
                    };
                    Self::resolve_matching_blockers(
                        tracked,
                        session_name,
                        instance_id,
                        &source,
                        execution_ref.as_deref(),
                        SessionAttentionStatus::Resolved,
                        "turn_completed",
                        now_ms,
                        &mut drafts,
                    );
                    let target_state = if completed_turn {
                        SessionExecutionState::Completed
                    } else {
                        SessionExecutionState::Idle
                    };
                    let target_event = SessionEventType::ExecutionCompleted;
                    if tracked.execution != Some(target_state) || tracked.provider_id != provider_id
                    {
                        tracked.execution = Some(target_state);
                        tracked.provider_id = provider_id;
                        drafts.push(SessionEventDraft {
                            session_name: session_name.to_string(),
                            instance_id: instance_id.to_string(),
                            server_instance_id: None,
                            native_session_id: None,
                            event_type: target_event,
                            source,
                            execution_ref,
                            correlation_id: None,
                            causation_id: None,
                            occurred_at_ms: now_ms,
                            detail: SessionEventDetail::Execution {
                                status: target_state,
                                reason: None,
                                recoverable: false,
                            },
                        });
                    }
                }
                NativeWorkloadObservation::Failed {
                    source_kind,
                    provider_id,
                    execution_ref,
                    summary,
                } => {
                    let source = SessionEventSource {
                        kind: source_kind,
                        provider_id: provider_id.clone(),
                        provenance: SessionEventProvenance::Native,
                    };
                    Self::resolve_matching_blockers(
                        tracked,
                        session_name,
                        instance_id,
                        &source,
                        execution_ref.as_deref(),
                        SessionAttentionStatus::Cancelled,
                        "execution_failed",
                        now_ms,
                        &mut drafts,
                    );
                    tracked.execution = Some(SessionExecutionState::Failed);
                    tracked.provider_id = provider_id;
                    drafts.push(SessionEventDraft {
                        session_name: session_name.to_string(),
                        instance_id: instance_id.to_string(),
                        server_instance_id: None,
                        native_session_id: None,
                        event_type: SessionEventType::ExecutionFailed,
                        source,
                        execution_ref,
                        correlation_id: None,
                        causation_id: None,
                        occurred_at_ms: now_ms,
                        detail: SessionEventDetail::Execution {
                            status: SessionExecutionState::Failed,
                            reason: Some(summary),
                            recoverable: false,
                        },
                    });
                }
                NativeWorkloadObservation::Unknown { provider_id } => {
                    // Unsupported or unreadable state: project Unknown execution,
                    // NEVER fabricate Idle/Running or open/close attention (#5658 SC-02, SC-05).
                    if tracked.execution != Some(SessionExecutionState::Unknown)
                        || tracked.provider_id != provider_id
                    {
                        tracked.execution = Some(SessionExecutionState::Unknown);
                        tracked.provider_id = provider_id.clone();
                        drafts.push(SessionEventDraft {
                            session_name: session_name.to_string(),
                            instance_id: instance_id.to_string(),
                            server_instance_id: None,
                            native_session_id: None,
                            event_type: SessionEventType::SessionStarted,
                            source: SessionEventSource {
                                kind: SessionEventSourceKind::Runtime,
                                provider_id,
                                provenance: SessionEventProvenance::Observed,
                            },
                            execution_ref: None,
                            correlation_id: None,
                            causation_id: None,
                            occurred_at_ms: now_ms,
                            detail: SessionEventDetail::Execution {
                                status: SessionExecutionState::Unknown,
                                reason: None,
                                recoverable: false,
                            },
                        });
                    }
                }
            }
        }

        for draft in drafts {
            let _ = self.outbox.enqueue(draft);
        }
    }

    /// Reconcile [`SessionActivitySnapshot`]s produced by the Agent's
    /// [`SessionActivityCoordinator`] into canonical Session Events (#5581, #5658).
    pub fn reconcile_activity_snapshots(&self, snapshots: &[SessionActivitySnapshot], now_ms: i64) {
        for snap in snapshots {
            let capability = snap.capability_id.as_deref();
            let is_shell = capability == Some("shell");
            let source_kind = match capability {
                Some("shell") | None => SessionEventSourceKind::Runtime,
                Some(_) => SessionEventSourceKind::Provider,
            };
            let provider_id = capability.filter(|id| *id != "shell").map(str::to_string);
            let workload_ref = snap.panes.iter().find_map(|p| p.workload_ref.clone());

            let observation = match (snap.state, snap.attention) {
                (_, Some(AttentionState::InputRequired)) if !is_shell => {
                    let prov = provider_id
                        .clone()
                        .unwrap_or_else(|| "coding-agent".to_string());
                    NativeWorkloadObservation::HumanBlocker {
                        source_kind: SessionEventSourceKind::Provider,
                        provider_id: prov.clone(),
                        blocker_key: "input_required".to_string(),
                        reason: SessionAttentionReason::Input,
                        severity: SessionAttentionSeverity::Normal,
                        title: format!("{prov} is waiting for your input"),
                        summary: format!(
                            "Session '{}' reported an active human input prompt",
                            snap.session_name
                        ),
                        reference: workload_ref.clone(),
                        execution_ref: workload_ref,
                    }
                }
                (ActivityState::Working, _) => NativeWorkloadObservation::Running {
                    source_kind,
                    provider_id,
                    execution_ref: workload_ref,
                    summary: None,
                    recoverable: false,
                },
                (ActivityState::Idle, _) => NativeWorkloadObservation::Idle {
                    source_kind,
                    provider_id,
                    execution_ref: workload_ref,
                    completed_turn: false,
                },
                (ActivityState::Unknown, _) => NativeWorkloadObservation::Unknown { provider_id },
            };

            self.observe_native_workload(
                &snap.session_name,
                &snap.session_instance_id,
                observation,
                now_ms,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_matching_blockers(
        tracked: &mut TrackedInstanceState,
        session_name: &str,
        instance_id: &str,
        source: &SessionEventSource,
        execution_ref: Option<&str>,
        terminal_status: SessionAttentionStatus,
        reason: &str,
        now_ms: i64,
        drafts: &mut Vec<SessionEventDraft>,
    ) {
        let keys_to_close: Vec<String> = tracked
            .open_blockers
            .iter()
            .filter(|(_, blocker)| match source.provider_id.as_deref() {
                Some(prov) => blocker
                    .attention_ref
                    .strip_prefix(prov)
                    .is_some_and(|rest| rest.starts_with(':')),
                None => source.kind == SessionEventSourceKind::Runtime,
            })
            .map(|(k, _)| k.clone())
            .collect();

        for key in keys_to_close {
            if let Some(removed) = tracked.open_blockers.remove(&key) {
                drafts.push(SessionEventDraft {
                    session_name: session_name.to_string(),
                    instance_id: instance_id.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::AttentionResolved,
                    source: source.clone(),
                    execution_ref: execution_ref.map(str::to_string),
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: now_ms,
                    detail: SessionEventDetail::AttentionResolved {
                        attention_ref: removed.attention_ref,
                        status: terminal_status,
                        reason: Some(reason.to_string()),
                    },
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_common::session_activity::PaneActivitySnapshot;

    const INST_1: &str = "11111111-1111-4111-8111-111111111111";

    #[test]
    fn durable_outbox_persists_before_send_replays_on_dropped_ack_or_restart_and_bounds_degradation(
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("agent-events-outbox.json");

        let event_id_1 = {
            let outbox = SessionEventOutbox::with_options(
                "agent-1",
                Some(path.clone()),
                2,
                MAX_DURABLE_OUTBOX_BYTES,
                Duration::from_millis(50),
            );
            let producer = SessionEventProducer::new(Arc::clone(&outbox));
            producer.observe_native_workload(
                "worker",
                INST_1,
                NativeWorkloadObservation::HumanBlocker {
                    source_kind: SessionEventSourceKind::Provider,
                    provider_id: "agy".to_string(),
                    blocker_key: "perm-1".to_string(),
                    reason: SessionAttentionReason::Approval,
                    severity: SessionAttentionSeverity::Urgent,
                    title: "Allow network command".to_string(),
                    summary: "Token Bearer sk-secret-1234567890".to_string(),
                    reference: Some("acp:call-1".to_string()),
                    execution_ref: Some("turn-1".to_string()),
                },
                1_000,
            );

            // Both AttentionRequired + ExecutionWaiting were persisted (2 slots = full!).
            assert_eq!(outbox.health().pending_events, 2);
            assert!(path.exists(), "must persist to disk before wire send");

            // 3rd event while full must NOT block and must mark degraded_drops + next_gap_pending!
            let third = outbox.enqueue(SessionEventDraft {
                session_name: "worker".to_string(),
                instance_id: INST_1.to_string(),
                server_instance_id: None,
                native_session_id: None,
                event_type: SessionEventType::ExecutionStarted,
                source: SessionEventSource {
                    kind: SessionEventSourceKind::Provider,
                    provider_id: Some("agy".to_string()),
                    provenance: SessionEventProvenance::Native,
                },
                execution_ref: None,
                correlation_id: None,
                causation_id: None,
                occurred_at_ms: 1_100,
                detail: SessionEventDetail::Execution {
                    status: SessionExecutionState::Running,
                    reason: None,
                    recoverable: false,
                },
            });
            assert!(third.is_none());
            assert_eq!(outbox.health().degraded_drops, 1);
            assert!(outbox.health().is_degraded());

            // Simulate sending batch 1 where the Server ACK is dropped before Agent restart.
            let batch = outbox.next_ready_batch(10);
            assert_eq!(batch.len(), 2);
            if let SessionEventDetail::AttentionRequired { summary, .. } = &batch[0].detail {
                assert!(
                    !summary.contains("sk-secret"),
                    "outbox must sanitize secrets before persisting to local disk"
                );
            }
            batch[0].event_id.clone()
        };

        // Reopen durable outbox after simulated Agent restart / reconnect -> same immutable event_id replays!
        let reopened = SessionEventOutbox::open_durable("agent-1", path);
        assert_eq!(reopened.health().pending_events, 2);
        let replayed = reopened.next_ready_batch(10);
        assert_eq!(replayed.len(), 2);
        assert_eq!(replayed[0].event_id, event_id_1);

        // Only after positive Server receipt is the event retired from durable outbox!
        assert!(reopened.acknowledge_receipt(&SessionEventPublishReceipt {
            accepted: true,
            event_id: replayed[0].event_id.clone(),
            offset: Some("1".to_string()),
            recorded_at_ms: Some(2_000),
            deduplicated: false,
            error_code: None,
            error: None,
        }));
        assert!(reopened.acknowledge_receipt(&SessionEventPublishReceipt {
            accepted: true,
            event_id: replayed[1].event_id.clone(),
            offset: Some("2".to_string()),
            recorded_at_ms: Some(2_001),
            deduplicated: false,
            error_code: None,
            error: None,
        }));
        assert_eq!(reopened.health().pending_events, 0);

        // Next event after capacity drop carries `source_gap_before = true`!
        let after_gap = reopened.enqueue(SessionEventDraft {
            session_name: "worker".to_string(),
            instance_id: INST_1.to_string(),
            server_instance_id: None,
            native_session_id: None,
            event_type: SessionEventType::ExecutionCompleted,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Provider,
                provider_id: Some("agy".to_string()),
                provenance: SessionEventProvenance::Native,
            },
            execution_ref: None,
            correlation_id: None,
            causation_id: None,
            occurred_at_ms: 2_500,
            detail: SessionEventDetail::Execution {
                status: SessionExecutionState::Idle,
                reason: None,
                recoverable: false,
            },
        });
        assert!(after_gap.is_some());
        let gap_batch = reopened.next_ready_batch(10);
        assert_eq!(gap_batch.len(), 1);
        assert!(gap_batch[0].source_gap_before);
    }

    #[test]
    fn native_provider_and_workflow_blockers_distinguish_human_prompts_from_auto_recovery_shell_and_unknown(
    ) {
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = SessionEventProducer::new(Arc::clone(&outbox));

        // 1. Automatic recovery / non-blockers (rate-limit backoff, CI running, quiet shell prompt)
        //    MUST NEVER emit `AttentionRequired` (#5658 SC-05)!
        producer.observe_native_workload(
            "ci-runner",
            INST_1,
            NativeWorkloadObservation::Running {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: Some("codex".to_string()),
                execution_ref: Some("turn-backoff".to_string()),
                summary: Some("Rate limit backoff: retrying in 4s".to_string()),
                recoverable: true,
            },
            1_000,
        );
        producer.reconcile_activity_snapshots(
            &[
                SessionActivitySnapshot {
                    session_name: "shell-dev".to_string(),
                    session_instance_id: "22222222-2222-4222-8222-222222222222".to_string(),
                    state: ActivityState::Idle,
                    attention: None,
                    capability_id: Some("shell".to_string()),
                    observed_at: None,
                    panes: vec![PaneActivitySnapshot {
                        pane_id: "%1".to_string(),
                        state: ActivityState::Idle,
                        attention: None,
                        owner: Some("shell".to_string()),
                        workload_ref: Some("%1:zsh".to_string()),
                        observed_at: None,
                    }],
                },
                SessionActivitySnapshot {
                    session_name: "unknown-tool".to_string(),
                    session_instance_id: "33333333-3333-4333-8333-333333333333".to_string(),
                    state: ActivityState::Unknown,
                    attention: None,
                    capability_id: None,
                    observed_at: None,
                    panes: Vec::new(),
                },
            ],
            1_100,
        );

        let non_blocker_events = outbox.next_ready_batch(16);
        assert!(
            non_blocker_events
                .iter()
                .all(|e| e.event_type != SessionEventType::AttentionRequired),
            "rate-limit backoff, shell prompt and unknown workload must never emit AttentionRequired"
        );
        assert!(non_blocker_events.iter().any(|e| {
            e.session_name == "unknown-tool"
                && matches!(
                    e.detail,
                    SessionEventDetail::Execution {
                        status: SessionExecutionState::Unknown,
                        ..
                    }
                )
        }));
        for e in &non_blocker_events {
            outbox.acknowledge_receipt(&SessionEventPublishReceipt {
                accepted: true,
                event_id: e.event_id.clone(),
                offset: Some("1".to_string()),
                recorded_at_ms: Some(1_100),
                deduplicated: false,
                error_code: None,
                error: None,
            });
        }

        // 2. Native `claude-code` Waiting (`AttentionState::InputRequired`) + workflow `release_approval`
        //    DO emit `AttentionRequired`, and transition out emits `AttentionResolved`!
        producer.reconcile_activity_snapshots(
            &[SessionActivitySnapshot {
                session_name: "claude-sess".to_string(),
                session_instance_id: INST_1.to_string(),
                state: ActivityState::Working,
                attention: Some(AttentionState::InputRequired),
                capability_id: Some("claude-code".to_string()),
                observed_at: None,
                panes: vec![PaneActivitySnapshot {
                    pane_id: "%2".to_string(),
                    state: ActivityState::Working,
                    attention: Some(AttentionState::InputRequired),
                    owner: Some("claude-code".to_string()),
                    workload_ref: Some("conv-42".to_string()),
                    observed_at: None,
                }],
            }],
            2_000,
        );
        let blocker_batch = outbox.next_ready_batch(16);
        assert!(blocker_batch
            .iter()
            .any(|e| e.event_type == SessionEventType::AttentionRequired));
        for e in &blocker_batch {
            outbox.acknowledge_receipt(&SessionEventPublishReceipt {
                accepted: true,
                event_id: e.event_id.clone(),
                offset: Some("2".to_string()),
                recorded_at_ms: Some(2_000),
                deduplicated: false,
                error_code: None,
                error: None,
            });
        }

        // Claude resumes working after user answers -> authoritative `AttentionResolved` emitted!
        producer.reconcile_activity_snapshots(
            &[SessionActivitySnapshot {
                session_name: "claude-sess".to_string(),
                session_instance_id: INST_1.to_string(),
                state: ActivityState::Working,
                attention: None,
                capability_id: Some("claude-code".to_string()),
                observed_at: None,
                panes: Vec::new(),
            }],
            2_500,
        );
        let resolved_batch = outbox.next_ready_batch(16);
        assert!(resolved_batch
            .iter()
            .any(|e| e.event_type == SessionEventType::AttentionResolved));
    }
}
