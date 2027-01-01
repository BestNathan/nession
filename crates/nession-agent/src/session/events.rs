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
/// Maximum retry age matching the Server's 7-day dedup receipt window (#5581 SC-03).
pub const DEFAULT_MAX_RETRY_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// Maximum recent emitted events kept in memory for local consumers such as
/// the Timer `observe_run` loop (#5771), independent of Server ACK retirement.
pub const MAX_RECENT_LOCAL_EVENTS: usize = 1024;

/// Result of polling local `#5581` Session Events by sequence cursor (#5771).
#[derive(Debug, Clone)]
pub enum LocalSessionEventPoll {
    Events {
        events: Vec<AgentSessionEventPublishPayload>,
        next_sequence: u64,
    },
    /// Stored cursor predates the retained in-memory ring; caller must run
    /// authoritative snapshot reconciliation.
    CursorExpired,
}

/// Normalize equivalent provider spellings via the canonical protocol owner
/// (`claude` / `claude-code` / `claude.exe` -> `claude`,
/// `agy` / `antigravity` / `agy-cli` -> `agy`) (#5830, #5886).
pub(crate) fn canonical_provider_id(provider_id: &str) -> &str {
    nession_protocol::contracts::coding_agent::CodingAgentProviderId::normalize_or_passthrough(
        provider_id,
    )
}

fn attention_ref_matches_provider(
    attention_ref: &str,
    provider_id: &str,
    include_generic_osc7501: bool,
) -> bool {
    let Some((prefix, _)) = attention_ref.split_once(':') else {
        return false;
    };
    let canonical_prefix = canonical_provider_id(prefix);
    canonical_prefix == canonical_provider_id(provider_id)
        || (include_generic_osc7501 && canonical_prefix == "osc7501")
}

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
    pub oldest_pending_age_ms: i64,
    pub degraded_drops: u64,
    pub expired_drops: u64,
    pub persistence_errors: u64,
    pub acked_events: u64,
    pub retried_events: u64,
    pub next_gap_pending: bool,
    pub peer_unsupported: bool,
}

impl SessionEventOutboxHealth {
    pub fn is_degraded(&self) -> bool {
        self.degraded_drops > 0
            || self.expired_drops > 0
            || self.persistence_errors > 0
            || self.next_gap_pending
            || self.peer_unsupported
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
    #[serde(default)]
    expired_drops: u64,
    events: Vec<AgentSessionEventPublishPayload>,
}

struct QueuedEvent {
    payload: AgentSessionEventPublishPayload,
    approx_bytes: usize,
    last_sent_at: Option<Instant>,
    send_attempts: u32,
    enqueued_at_ms: i64,
}

struct OutboxInner {
    agent_id: String,
    storage_path: Option<PathBuf>,
    max_events: usize,
    max_bytes: usize,
    retry_timeout: Duration,
    max_retry_age_ms: i64,
    source_epoch: String,
    next_sequence: u64,
    next_gap_pending: bool,
    degraded_drops: u64,
    expired_drops: u64,
    persistence_errors: u64,
    acked_events: u64,
    retried_events: u64,
    peer_unsupported: bool,
    pending_bytes: usize,
    queue: VecDeque<QueuedEvent>,
    /// Bounded local ring retained after Server ACK for local observers (#5771).
    recent_events: VecDeque<AgentSessionEventPublishPayload>,
    /// Lowest sequence retained in `recent_events` (or `None` when empty).
    earliest_recent_sequence: Option<u64>,
    /// Number of events evicted from `recent_events`.
    recent_evicted: bool,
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
        let mut expired_drops = 0_u64;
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
                        expired_drops = saved.expired_drops;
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
                                    send_attempts: 0,
                                    enqueued_at_ms: chrono::Utc::now().timestamp_millis(),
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
                max_retry_age_ms: DEFAULT_MAX_RETRY_AGE_MS,
                source_epoch,
                next_sequence,
                next_gap_pending,
                degraded_drops,
                expired_drops,
                persistence_errors,
                acked_events: 0,
                retried_events: 0,
                peer_unsupported: false,
                pending_bytes,
                queue,
                recent_events: VecDeque::new(),
                earliest_recent_sequence: None,
                recent_evicted: false,
            }),
            notify: Notify::new(),
        })
    }

    /// Return the latest assigned `source_sequence` (0 if no events emitted yet)
    /// so local observers can capture an initial cursor without losing events.
    pub fn latest_sequence(&self) -> u64 {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.next_sequence.saturating_sub(1)
    }

    /// Poll retained local `#5581` events for `(session_name, instance_id)`
    /// strictly after `after_sequence`. Returns `CursorExpired` if the ring has
    /// evicted events at or immediately after `after_sequence`.
    pub fn poll_session_events(
        &self,
        session_name: &str,
        instance_id: &str,
        after_sequence: Option<u64>,
    ) -> LocalSessionEventPoll {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let latest = guard.next_sequence.saturating_sub(1);
        let after = match after_sequence {
            Some(seq) => seq,
            None => {
                // No prior cursor: if evicted, ask caller for snapshot fallback.
                if guard.recent_evicted {
                    return LocalSessionEventPoll::CursorExpired;
                }
                0
            }
        };
        if let Some(earliest) = guard.earliest_recent_sequence {
            if guard.recent_evicted && after.saturating_add(1) < earliest {
                return LocalSessionEventPoll::CursorExpired;
            }
        } else if guard.recent_evicted {
            return LocalSessionEventPoll::CursorExpired;
        }
        let events: Vec<AgentSessionEventPublishPayload> = guard
            .recent_events
            .iter()
            .filter(|ev| {
                ev.session_name == session_name
                    && ev.instance_id == instance_id
                    && ev.source_sequence.is_some_and(|s| s > after)
            })
            .cloned()
            .collect();
        LocalSessionEventPoll::Events {
            events,
            next_sequence: latest,
        }
    }

    pub fn set_max_retry_age_ms(&self, max_retry_age_ms: i64) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.max_retry_age_ms = max_retry_age_ms.max(1);
    }

    pub fn mark_peer_unsupported(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.peer_unsupported {
            guard.peer_unsupported = true;
            warn!("Server does not advertise server.session.event.publish; pausing event delivery on this connection");
        }
    }

    pub fn clear_peer_unsupported(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.peer_unsupported = false;
    }

    pub fn is_peer_unsupported(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .peer_unsupported
    }

    pub fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }

    pub fn health(&self) -> SessionEventOutboxHealth {
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.health_at(now_ms)
    }

    pub fn health_at(&self, now_ms: i64) -> SessionEventOutboxHealth {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let oldest_pending_age_ms = guard.queue.front().map_or(0, |entry| {
            now_ms.saturating_sub(entry.enqueued_at_ms).max(0)
        });
        SessionEventOutboxHealth {
            pending_events: guard.queue.len(),
            pending_bytes: guard.pending_bytes,
            oldest_pending_age_ms,
            degraded_drops: guard.degraded_drops,
            expired_drops: guard.expired_drops,
            persistence_errors: guard.persistence_errors,
            acked_events: guard.acked_events,
            retried_events: guard.retried_events,
            next_gap_pending: guard.next_gap_pending,
            peer_unsupported: guard.peer_unsupported,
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
        if guard.recent_events.len() >= MAX_RECENT_LOCAL_EVENTS {
            guard.recent_events.pop_front();
            guard.recent_evicted = true;
        }
        guard.recent_events.push_back(payload.clone());
        guard.earliest_recent_sequence =
            guard.recent_events.front().and_then(|e| e.source_sequence);
        guard.queue.push_back(QueuedEvent {
            payload,
            approx_bytes,
            last_sent_at: None,
            send_attempts: 0,
            enqueued_at_ms: chrono::Utc::now().timestamp_millis(),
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
        guard.peer_unsupported = false;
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

    /// Retire unacknowledged events older than `max_retry_age_ms` so expired
    /// events are never reinserted beyond the Server's 7-day dedup window (#5581 SC-03).
    pub fn expire_aged_events(&self, now_ms: i64) -> u64 {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::expire_aged_locked(&mut guard, now_ms)
    }

    fn expire_aged_locked(inner: &mut OutboxInner, now_ms: i64) -> u64 {
        let cutoff = now_ms.saturating_sub(inner.max_retry_age_ms);
        let mut expired = 0_u64;
        let mut retained = VecDeque::with_capacity(inner.queue.len());
        while let Some(entry) = inner.queue.pop_front() {
            if entry.enqueued_at_ms < cutoff {
                inner.pending_bytes = inner.pending_bytes.saturating_sub(entry.approx_bytes);
                inner.expired_drops += 1;
                inner.next_gap_pending = true;
                expired += 1;
            } else {
                retained.push_back(entry);
            }
        }
        inner.queue = retained;
        if expired > 0 {
            Self::persist_locked(inner);
            warn!(
                expired,
                total_expired = inner.expired_drops,
                "Retired expired Session Events past 7-day retry window; gap flag armed"
            );
        }
        expired
    }

    /// Claim up to `max_batch` events eligible for immediate transmission or
    /// dropped-ACK retry. Events remain durable in the outbox until
    /// [`Self::acknowledge_receipt`] runs.
    pub fn next_ready_batch(&self, max_batch: usize) -> Vec<AgentSessionEventPublishPayload> {
        self.next_ready_batch_at(max_batch, chrono::Utc::now().timestamp_millis())
    }

    pub fn next_ready_batch_at(
        &self,
        max_batch: usize,
        now_ms: i64,
    ) -> Vec<AgentSessionEventPublishPayload> {
        let now = Instant::now();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.peer_unsupported {
            return Vec::new();
        }
        Self::expire_aged_locked(&mut guard, now_ms);
        let retry_timeout = guard.retry_timeout;
        let cap = max_batch.clamp(1, MAX_OUTBOX_FLUSH_BATCH);
        let mut batch = Vec::new();
        let mut retried = 0_u64;
        for entry in &mut guard.queue {
            let due = match entry.last_sent_at {
                None => true,
                Some(sent_at) => now.duration_since(sent_at) >= retry_timeout,
            };
            if due {
                if entry.send_attempts > 0 {
                    retried += 1;
                }
                entry.send_attempts = entry.send_attempts.saturating_add(1);
                entry.last_sent_at = Some(now);
                batch.push(entry.payload.clone());
                if batch.len() >= cap {
                    break;
                }
            }
        }
        guard.retried_events += retried;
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
        } else {
            guard.acked_events += 1;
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
            expired_drops: inner.expired_drops,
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
    /// Workload execution was explicitly interrupted/cancelled by caller or
    /// provider signal (#5581 SC-02).
    Interrupted {
        source_kind: SessionEventSourceKind,
        provider_id: Option<String>,
        execution_ref: Option<String>,
        summary: Option<String>,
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

    /// Record an authoritative Session creation transition (`session.created`).
    pub fn observe_session_created(
        &self,
        session_name: &str,
        instance_id: &str,
        server_instance_id: Option<&str>,
        native_session_id: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        if instance_id.trim().is_empty() {
            return None;
        }
        {
            let mut map = self
                .instances
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(instance_id.to_string())
                .or_insert_with(|| TrackedInstanceState {
                    session_name: session_name.to_string(),
                    execution: None,
                    provider_id: None,
                    open_blockers: HashMap::new(),
                });
        }
        self.outbox.enqueue(SessionEventDraft {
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
                status: SessionLifecycleState::Starting,
                reason: None,
            },
        })
    }

    /// Record a failed Session creation attempt using a reserved attempt/instance
    /// identity without inventing an active Session (#5581 SC-02).
    pub fn observe_session_creation_failed(
        &self,
        session_name: &str,
        attempt_instance_id: &str,
        reason: &str,
        now_ms: i64,
    ) -> Option<String> {
        if session_name.trim().is_empty() || attempt_instance_id.trim().is_empty() {
            return None;
        }
        self.outbox.enqueue(SessionEventDraft {
            session_name: session_name.to_string(),
            instance_id: attempt_instance_id.to_string(),
            server_instance_id: None,
            native_session_id: None,
            event_type: SessionEventType::SessionCreationFailed,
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
                status: SessionLifecycleState::CreationFailed,
                reason: Some(reason.to_string()),
            },
        })
    }

    /// Record a Session entering active runtime (`session.started`).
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
                event_type: SessionEventType::SessionStarted,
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

    /// Explicitly record `session.started` with optional causation reference to
    /// `session.created` (`#5581 SC-02`).
    pub fn emit_session_started(
        &self,
        session_name: &str,
        instance_id: &str,
        server_instance_id: Option<&str>,
        native_session_id: Option<&str>,
        causation_id: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        if instance_id.trim().is_empty() {
            return None;
        }
        {
            let mut map = self
                .instances
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(instance_id.to_string())
                .or_insert_with(|| TrackedInstanceState {
                    session_name: session_name.to_string(),
                    execution: None,
                    provider_id: None,
                    open_blockers: HashMap::new(),
                });
        }
        self.outbox.enqueue(SessionEventDraft {
            session_name: session_name.to_string(),
            instance_id: instance_id.to_string(),
            server_instance_id: server_instance_id.map(str::to_string),
            native_session_id: native_session_id.map(str::to_string),
            event_type: SessionEventType::SessionStarted,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Runtime,
                provider_id: None,
                provenance: SessionEventProvenance::Native,
            },
            execution_ref: None,
            correlation_id: None,
            causation_id: causation_id.map(str::to_string),
            occurred_at_ms: now_ms,
            detail: SessionEventDetail::Lifecycle {
                status: SessionLifecycleState::Active,
                reason: None,
            },
        })
    }

    /// Record an authoritative Session termination start (`session.terminating`).
    pub fn observe_session_terminating(
        &self,
        session_name: &str,
        instance_id: &str,
        server_instance_id: Option<&str>,
        native_session_id: Option<&str>,
        reason: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        if session_name.trim().is_empty() || instance_id.trim().is_empty() {
            return None;
        }
        self.outbox.enqueue(SessionEventDraft {
            session_name: session_name.to_string(),
            instance_id: instance_id.to_string(),
            server_instance_id: server_instance_id.map(str::to_string),
            native_session_id: native_session_id.map(str::to_string),
            event_type: SessionEventType::SessionTerminating,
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
                status: SessionLifecycleState::Terminating,
                reason: reason.map(str::to_string),
            },
        })
    }

    /// Record an explicit execution submission (`execution.submitted`).
    #[allow(clippy::too_many_arguments)]
    pub fn observe_execution_submitted(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        execution_ref: &str,
        correlation_id: Option<&str>,
        causation_id: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        let provider_id = canonical_provider_id(provider_id);
        self.outbox.enqueue(SessionEventDraft {
            session_name: session_name.to_string(),
            instance_id: instance_id.to_string(),
            server_instance_id: None,
            native_session_id: None,
            event_type: SessionEventType::ExecutionSubmitted,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Provider,
                provider_id: Some(provider_id.to_string()),
                provenance: SessionEventProvenance::Native,
            },
            execution_ref: Some(execution_ref.to_string()),
            correlation_id: correlation_id.map(str::to_string),
            causation_id: causation_id.map(str::to_string),
            occurred_at_ms: now_ms,
            detail: SessionEventDetail::Execution {
                status: SessionExecutionState::Waiting,
                reason: None,
                recoverable: false,
            },
        })
    }

    /// Record an explicit execution start (`execution.started`).
    #[allow(clippy::too_many_arguments)]
    pub fn observe_execution_started(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        execution_ref: &str,
        correlation_id: Option<&str>,
        causation_id: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        let provider_id = canonical_provider_id(provider_id);
        self.outbox.enqueue(SessionEventDraft {
            session_name: session_name.to_string(),
            instance_id: instance_id.to_string(),
            server_instance_id: None,
            native_session_id: None,
            event_type: SessionEventType::ExecutionStarted,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Provider,
                provider_id: Some(provider_id.to_string()),
                provenance: SessionEventProvenance::Native,
            },
            execution_ref: Some(execution_ref.to_string()),
            correlation_id: correlation_id.map(str::to_string),
            causation_id: causation_id.map(str::to_string),
            occurred_at_ms: now_ms,
            detail: SessionEventDetail::Execution {
                status: SessionExecutionState::Running,
                reason: None,
                recoverable: false,
            },
        })
    }

    /// Record an explicit execution completion (`execution.completed` — turn end,
    /// never inferred from quiet terminal output).
    #[allow(clippy::too_many_arguments)]
    pub fn observe_execution_completed(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        execution_ref: &str,
        correlation_id: Option<&str>,
        causation_id: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        let provider_id = canonical_provider_id(provider_id);
        self.outbox.enqueue(SessionEventDraft {
            session_name: session_name.to_string(),
            instance_id: instance_id.to_string(),
            server_instance_id: None,
            native_session_id: None,
            event_type: SessionEventType::ExecutionCompleted,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Provider,
                provider_id: Some(provider_id.to_string()),
                provenance: SessionEventProvenance::Native,
            },
            execution_ref: Some(execution_ref.to_string()),
            correlation_id: correlation_id.map(str::to_string),
            causation_id: causation_id.map(str::to_string),
            occurred_at_ms: now_ms,
            detail: SessionEventDetail::Execution {
                status: SessionExecutionState::Completed,
                reason: None,
                recoverable: false,
            },
        })
    }

    /// Record an explicit execution interruption/cancellation (`execution.interrupted`).
    #[allow(clippy::too_many_arguments)]
    pub fn observe_execution_interrupted(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        execution_ref: &str,
        reason: Option<&str>,
        correlation_id: Option<&str>,
        causation_id: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        let provider_id = canonical_provider_id(provider_id);
        self.outbox.enqueue(SessionEventDraft {
            session_name: session_name.to_string(),
            instance_id: instance_id.to_string(),
            server_instance_id: None,
            native_session_id: None,
            event_type: SessionEventType::ExecutionInterrupted,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Provider,
                provider_id: Some(provider_id.to_string()),
                provenance: SessionEventProvenance::Native,
            },
            execution_ref: Some(execution_ref.to_string()),
            correlation_id: correlation_id.map(str::to_string),
            causation_id: causation_id.map(str::to_string),
            occurred_at_ms: now_ms,
            detail: SessionEventDetail::Execution {
                status: SessionExecutionState::Idle,
                reason: reason.map(str::to_string),
                recoverable: false,
            },
        })
    }

    /// Record a coding-agent conversation binding establishment (`binding.established`).
    #[allow(clippy::too_many_arguments)]
    pub fn observe_binding_established(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        conversation_id: Option<&str>,
        reason: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        self.emit_binding_event(
            SessionEventType::BindingEstablished,
            session_name,
            instance_id,
            provider_id,
            conversation_id,
            reason,
            now_ms,
        )
    }

    /// Record a coding-agent conversation binding invalidation (`binding.invalidated`).
    #[allow(clippy::too_many_arguments)]
    pub fn observe_binding_invalidated(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        conversation_id: Option<&str>,
        reason: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        self.emit_binding_event(
            SessionEventType::BindingInvalidated,
            session_name,
            instance_id,
            provider_id,
            conversation_id,
            reason,
            now_ms,
        )
    }

    /// Record a coding-agent conversation binding restoration (`binding.restored`).
    #[allow(clippy::too_many_arguments)]
    pub fn observe_binding_restored(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        conversation_id: Option<&str>,
        reason: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        self.emit_binding_event(
            SessionEventType::BindingRestored,
            session_name,
            instance_id,
            provider_id,
            conversation_id,
            reason,
            now_ms,
        )
    }

    /// Emit a coding-agent binding transition carrying full additive `#5707`
    /// observation metadata (`storage_scope_id`, `runtime_instance_id`,
    /// `binding_state`, `control_mode`, `activity`, `waiting_reason`, `freshness`).
    #[allow(clippy::too_many_arguments)]
    pub fn observe_binding_transition(
        &self,
        event_type: SessionEventType,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        conversation_id: Option<&str>,
        reason: Option<&str>,
        storage_scope_id: Option<&str>,
        runtime_instance_id: Option<&str>,
        binding_state: Option<&str>,
        control_mode: Option<&str>,
        activity: Option<&str>,
        waiting_reason: Option<&str>,
        freshness: Option<&str>,
        provenance: SessionEventProvenance,
        now_ms: i64,
    ) -> Option<String> {
        let provider_id = canonical_provider_id(provider_id);
        self.outbox.enqueue(SessionEventDraft {
            session_name: session_name.to_string(),
            instance_id: instance_id.to_string(),
            server_instance_id: None,
            native_session_id: None,
            event_type,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Provider,
                provider_id: Some(provider_id.to_string()),
                provenance,
            },
            execution_ref: None,
            correlation_id: None,
            causation_id: None,
            occurred_at_ms: now_ms,
            detail: SessionEventDetail::Binding {
                provider_id: provider_id.to_string(),
                conversation_id: conversation_id.map(str::to_string),
                reason: reason.map(str::to_string),
                storage_scope_id: storage_scope_id.map(str::to_string),
                runtime_instance_id: runtime_instance_id.map(str::to_string),
                binding_state: binding_state.map(str::to_string),
                control_mode: control_mode.map(str::to_string),
                activity: activity.map(str::to_string),
                waiting_reason: waiting_reason.map(str::to_string),
                freshness: freshness.map(str::to_string),
            },
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_binding_event(
        &self,
        event_type: SessionEventType,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        conversation_id: Option<&str>,
        reason: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        let binding_state = match event_type {
            SessionEventType::BindingEstablished | SessionEventType::BindingRestored => {
                Some("verified")
            }
            SessionEventType::BindingInvalidated => Some("unbound"),
            _ => None,
        };
        self.observe_binding_transition(
            event_type,
            session_name,
            instance_id,
            provider_id,
            conversation_id,
            reason,
            None,
            None,
            binding_state,
            None,
            None,
            None,
            Some("current"),
            SessionEventProvenance::Native,
            now_ms,
        )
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
                    let provider_id = canonical_provider_id(&provider_id).to_string();
                    let source = SessionEventSource {
                        kind: source_kind,
                        provider_id: Some(provider_id.clone()),
                        provenance: SessionEventProvenance::Native,
                    };
                    let attention_ref = format!("{provider_id}:{blocker_key}");
                    let is_canonical_perm =
                        blocker_key.starts_with("perm:") || blocker_key.starts_with("osc7501:");
                    let provider_raw_perm_prefix = format!("{provider_id}:perm:");
                    let is_legacy_perm = blocker_key.starts_with(&provider_raw_perm_prefix);
                    let is_generic_wait = blocker_key == "permission_required"
                        || blocker_key == "input_required"
                        || is_legacy_perm;
                    if is_canonical_perm {
                        // Canonical structured/correlated permission (or OSC 7501
                        // blocker) supersedes paired generic runtime-wait and
                        // raw provider-host markers for the same (instance,
                        // provider) so only one actionable row shows (#5755, #5807).
                        let superseded_keys: Vec<String> = tracked
                            .open_blockers
                            .iter()
                            .filter(|(k, b)| {
                                (*k == "permission_required"
                                    || *k == "input_required"
                                    || k.starts_with(&provider_raw_perm_prefix))
                                    && attention_ref_matches_provider(
                                        &b.attention_ref,
                                        &provider_id,
                                        false,
                                    )
                            })
                            .map(|(k, _)| k.clone())
                            .collect();
                        for old_key in superseded_keys {
                            if let Some(removed) = tracked.open_blockers.remove(&old_key) {
                                drafts.push(SessionEventDraft {
                                    session_name: session_name.to_string(),
                                    instance_id: instance_id.to_string(),
                                    server_instance_id: None,
                                    native_session_id: None,
                                    event_type: SessionEventType::AttentionResolved,
                                    source: source.clone(),
                                    execution_ref: execution_ref.clone(),
                                    correlation_id: None,
                                    causation_id: None,
                                    occurred_at_ms: now_ms,
                                    detail: SessionEventDetail::AttentionResolved {
                                        attention_ref: removed.attention_ref,
                                        status: SessionAttentionStatus::Resolved,
                                        reason: Some(
                                            "superseded_by_canonical_permission".to_string(),
                                        ),
                                    },
                                });
                            }
                        }
                    }
                    let suppressed_by_canonical = is_generic_wait
                        && tracked.open_blockers.iter().any(|(k, b)| {
                            (k.starts_with("perm:") || k.starts_with("osc7501:"))
                                && attention_ref_matches_provider(
                                    &b.attention_ref,
                                    &provider_id,
                                    k.starts_with("osc7501:"),
                                )
                        });
                    if !suppressed_by_canonical {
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
                    let provider_id = provider_id.map(|p| canonical_provider_id(&p).to_string());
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
                    let provider_id = provider_id.map(|p| canonical_provider_id(&p).to_string());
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
                    let prev_execution = tracked.execution;
                    let target_state = if completed_turn {
                        SessionExecutionState::Completed
                    } else {
                        SessionExecutionState::Idle
                    };
                    if tracked.execution != Some(target_state) || tracked.provider_id != provider_id
                    {
                        tracked.execution = Some(target_state);
                        tracked.provider_id = provider_id;
                        // Never infer `execution.completed` from quiet terminal or
                        // generic idle polling (#5581 SC-02). Only an explicit
                        // provider turn-end signal emits `ExecutionCompleted`.
                        if completed_turn {
                            drafts.push(SessionEventDraft {
                                session_name: session_name.to_string(),
                                instance_id: instance_id.to_string(),
                                server_instance_id: None,
                                native_session_id: None,
                                event_type: SessionEventType::ExecutionCompleted,
                                source,
                                execution_ref,
                                correlation_id: None,
                                causation_id: None,
                                occurred_at_ms: now_ms,
                                detail: SessionEventDetail::Execution {
                                    status: SessionExecutionState::Completed,
                                    reason: None,
                                    recoverable: false,
                                },
                            });
                        } else if matches!(
                            prev_execution,
                            Some(
                                SessionExecutionState::Running
                                    | SessionExecutionState::Waiting
                                    | SessionExecutionState::Unknown
                            )
                        ) || (prev_execution.is_none()
                            && source_kind == SessionEventSourceKind::Provider
                            && source.provider_id.is_some())
                        {
                            // Publish the non-terminal transition back to `Idle`
                            // so Server projections stop displaying `running` /
                            // `waiting` and converge orphaned blockers without
                            // fabricating `ExecutionCompleted` (#5807, #5830).
                            drafts.push(SessionEventDraft {
                                session_name: session_name.to_string(),
                                instance_id: instance_id.to_string(),
                                server_instance_id: None,
                                native_session_id: None,
                                event_type: SessionEventType::SessionStarted,
                                source,
                                execution_ref,
                                correlation_id: None,
                                causation_id: None,
                                occurred_at_ms: now_ms,
                                detail: SessionEventDetail::Execution {
                                    status: SessionExecutionState::Idle,
                                    reason: None,
                                    recoverable: false,
                                },
                            });
                        }
                    }
                }
                NativeWorkloadObservation::Interrupted {
                    source_kind,
                    provider_id,
                    execution_ref,
                    summary,
                } => {
                    let provider_id = provider_id.map(|p| canonical_provider_id(&p).to_string());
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
                        "execution_interrupted",
                        now_ms,
                        &mut drafts,
                    );
                    tracked.execution = Some(SessionExecutionState::Idle);
                    tracked.provider_id = provider_id;
                    drafts.push(SessionEventDraft {
                        session_name: session_name.to_string(),
                        instance_id: instance_id.to_string(),
                        server_instance_id: None,
                        native_session_id: None,
                        event_type: SessionEventType::ExecutionInterrupted,
                        source,
                        execution_ref,
                        correlation_id: None,
                        causation_id: None,
                        occurred_at_ms: now_ms,
                        detail: SessionEventDetail::Execution {
                            status: SessionExecutionState::Idle,
                            reason: summary,
                            recoverable: false,
                        },
                    });
                }
                NativeWorkloadObservation::Failed {
                    source_kind,
                    provider_id,
                    execution_ref,
                    summary,
                } => {
                    let provider_id = provider_id.map(|p| canonical_provider_id(&p).to_string());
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
                    let provider_id = provider_id.map(|p| canonical_provider_id(&p).to_string());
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
                    // Avoid emitting a generic `input_required` marker when an
                    // authoritative `perm:*` or `osc7501:*` blocker is already
                    // open for this exact `(instance_id, provider_id)`.
                    let has_structured_blocker = {
                        let map = self
                            .instances
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        map.get(&snap.session_instance_id).is_some_and(|tracked| {
                            tracked.open_blockers.iter().any(|(k, b)| {
                                (k.starts_with("perm:") || k.starts_with("osc7501:"))
                                    && attention_ref_matches_provider(
                                        &b.attention_ref,
                                        &prov,
                                        k.starts_with("osc7501:"),
                                    )
                            })
                        })
                    };
                    if has_structured_blocker {
                        continue;
                    }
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
                (ActivityState::Idle, _) => {
                    // Preserve explicit `Completed` or `Failed` states for the
                    // same provider (e.g., OSC 7501 `done` / `error` mapped to
                    // non-spinning `ActivityState::Idle`).
                    let preserve_terminal = {
                        let map = self
                            .instances
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        map.get(&snap.session_instance_id).is_some_and(|tracked| {
                            tracked.provider_id == provider_id
                                && matches!(
                                    tracked.execution,
                                    Some(
                                        SessionExecutionState::Completed
                                            | SessionExecutionState::Failed
                                    )
                                )
                        })
                    };
                    if preserve_terminal {
                        continue;
                    }
                    NativeWorkloadObservation::Idle {
                        source_kind,
                        provider_id,
                        execution_ref: workload_ref,
                        completed_turn: false,
                    }
                }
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

    /// Reconcile activity snapshots on Agent reconnect so orphaned Server
    /// SQLite blockers converge even if a Coding Agent exited back to shell
    /// while the Agent was restarting or disconnected (#5830).
    pub fn reconcile_activity_snapshots_on_reconnect(
        &self,
        snapshots: &[SessionActivitySnapshot],
        now_ms: i64,
    ) {
        self.reconcile_activity_snapshots(snapshots, now_ms);
        for snap in snapshots {
            let is_shell_or_unowned = matches!(snap.capability_id.as_deref(), None | Some("shell"));
            if is_shell_or_unowned
                && snap.state == ActivityState::Idle
                && snap.attention.is_none()
                && !snap.session_name.trim().is_empty()
                && !snap.session_instance_id.trim().is_empty()
            {
                let _ = self.outbox.enqueue(SessionEventDraft {
                    session_name: snap.session_name.clone(),
                    instance_id: snap.session_instance_id.clone(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::SessionStarted,
                    source: SessionEventSource {
                        kind: SessionEventSourceKind::Runtime,
                        provider_id: None,
                        provenance: SessionEventProvenance::Observed,
                    },
                    execution_ref: None,
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: now_ms,
                    detail: SessionEventDetail::Execution {
                        status: SessionExecutionState::Idle,
                        reason: Some("reconnect_reconcile".to_string()),
                        recoverable: false,
                    },
                });
            }
        }
    }

    /// Emit an authoritative empty-permission reconciliation marker so Server
    /// closes orphaned `perm:*` rows left behind after Agent restart or missed
    /// `AttentionResolved` when the provider reports `Busy`/`Idle` with zero
    /// pending permissions (#5830).
    pub fn emit_permissions_reconciled_empty(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        is_busy: bool,
        now_ms: i64,
    ) {
        if session_name.trim().is_empty() || instance_id.trim().is_empty() {
            return;
        }
        let (event_type, status) = if is_busy {
            (
                SessionEventType::ExecutionStarted,
                SessionExecutionState::Running,
            )
        } else {
            (
                SessionEventType::SessionStarted,
                SessionExecutionState::Idle,
            )
        };
        let _ = self.outbox.enqueue(SessionEventDraft {
            session_name: session_name.to_string(),
            instance_id: instance_id.to_string(),
            server_instance_id: None,
            native_session_id: None,
            event_type,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Provider,
                provider_id: Some(provider_id.to_string()),
                provenance: SessionEventProvenance::Native,
            },
            execution_ref: None,
            correlation_id: None,
            causation_id: None,
            occurred_at_ms: now_ms,
            detail: SessionEventDetail::Execution {
                status,
                reason: Some("permissions_reconciled_empty".to_string()),
                recoverable: false,
            },
        });
    }

    /// Resolve any open `osc7501:*` attention blockers on `(session_name,
    /// instance_id)` when `state=clear`, a foreground command exit, or Session
    /// removal retires OSC 7501 status (#5807).
    pub fn resolve_osc7501_blockers(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: Option<&str>,
        now_ms: i64,
    ) {
        if session_name.trim().is_empty() || instance_id.trim().is_empty() {
            return;
        }
        let drafts = {
            let mut map = self
                .instances
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(tracked) = map.get_mut(instance_id) else {
                return;
            };
            let keys: Vec<String> = tracked
                .open_blockers
                .iter()
                .filter(|(k, b)| {
                    k.starts_with("osc7501:")
                        && match provider_id {
                            Some(prov) => {
                                attention_ref_matches_provider(&b.attention_ref, prov, true)
                            }
                            None => true,
                        }
                })
                .map(|(k, _)| k.clone())
                .collect();
            let mut out = Vec::with_capacity(keys.len());
            for key in keys {
                if let Some(removed) = tracked.open_blockers.remove(&key) {
                    let resolved_provider = provider_id.map(str::to_string).or_else(|| {
                        removed
                            .attention_ref
                            .split_once(':')
                            .map(|(p, _)| p.to_string())
                    });
                    out.push(SessionEventDraft {
                        session_name: session_name.to_string(),
                        instance_id: instance_id.to_string(),
                        server_instance_id: None,
                        native_session_id: None,
                        event_type: SessionEventType::AttentionResolved,
                        source: SessionEventSource {
                            kind: SessionEventSourceKind::Provider,
                            provider_id: resolved_provider,
                            provenance: SessionEventProvenance::Native,
                        },
                        execution_ref: None,
                        correlation_id: None,
                        causation_id: None,
                        occurred_at_ms: now_ms,
                        detail: SessionEventDetail::AttentionResolved {
                            attention_ref: removed.attention_ref,
                            status: SessionAttentionStatus::Resolved,
                            reason: Some("osc7501_cleared".to_string()),
                        },
                    });
                }
            }
            out
        };
        for draft in drafts {
            let _ = self.outbox.enqueue(draft);
        }
    }

    /// Resolve a single targeted attention blocker by `(instance_id,
    /// provider_id, blocker_key)` without closing unrelated open blockers on
    /// the same Session (#5755).
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_attention_blocker(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        blocker_key: &str,
        status: SessionAttentionStatus,
        reason: &str,
        now_ms: i64,
    ) {
        if session_name.trim().is_empty() || instance_id.trim().is_empty() {
            return;
        }
        let draft = {
            let mut map = self
                .instances
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(tracked) = map.get_mut(instance_id) else {
                return;
            };
            let matches_provider = tracked.open_blockers.get(blocker_key).is_some_and(|b| {
                attention_ref_matches_provider(&b.attention_ref, provider_id, false)
            });
            if !matches_provider {
                return;
            }
            let Some(removed) = tracked.open_blockers.remove(blocker_key) else {
                return;
            };
            SessionEventDraft {
                session_name: session_name.to_string(),
                instance_id: instance_id.to_string(),
                server_instance_id: None,
                native_session_id: None,
                event_type: SessionEventType::AttentionResolved,
                source: SessionEventSource {
                    kind: SessionEventSourceKind::Provider,
                    provider_id: Some(provider_id.to_string()),
                    provenance: SessionEventProvenance::Native,
                },
                execution_ref: None,
                correlation_id: None,
                causation_id: None,
                occurred_at_ms: now_ms,
                detail: SessionEventDetail::AttentionResolved {
                    attention_ref: removed.attention_ref,
                    status,
                    reason: Some(reason.to_string()),
                },
            }
        };
        let _ = self.outbox.enqueue(draft);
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
                Some(prov) => attention_ref_matches_provider(&blocker.attention_ref, prov, true),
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

    #[test]
    fn lifecycle_execution_binding_transitions_and_no_false_completion_from_idle_quiet_output() {
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = SessionEventProducer::new(Arc::clone(&outbox));

        let created_id = producer
            .observe_session_created("worker", INST_1, None, None, 1_000)
            .expect("created");
        producer.emit_session_started("worker", INST_1, None, None, Some(&created_id), 1_050);

        // Plain idle without explicit turn completion must NEVER emit ExecutionCompleted.
        producer.observe_native_workload(
            "worker",
            INST_1,
            NativeWorkloadObservation::Idle {
                source_kind: SessionEventSourceKind::Runtime,
                provider_id: Some("shell".to_string()),
                execution_ref: None,
                completed_turn: false,
            },
            1_100,
        );

        let _ = producer.observe_binding_established(
            "worker",
            INST_1,
            "codex",
            Some("conv-1"),
            Some("enter_new"),
            1_200,
        );
        let sub1 = producer
            .observe_execution_submitted(
                "worker",
                INST_1,
                "codex",
                "turn-1",
                Some("op-1"),
                None,
                1_300,
            )
            .expect("submitted 1");
        let _ = producer.observe_execution_started(
            "worker",
            INST_1,
            "codex",
            "turn-1",
            Some("op-1"),
            Some(&sub1),
            1_350,
        );
        let _ = producer.observe_execution_interrupted(
            "worker",
            INST_1,
            "codex",
            "turn-1",
            Some("cancel_confirmed"),
            Some("op-1"),
            Some(&sub1),
            1_400,
        );

        let sub2 = producer
            .observe_execution_submitted(
                "worker",
                INST_1,
                "codex",
                "turn-2",
                Some("op-2"),
                None,
                1_500,
            )
            .expect("submitted 2");
        let _ = producer.observe_execution_started(
            "worker",
            INST_1,
            "codex",
            "turn-2",
            Some("op-2"),
            Some(&sub2),
            1_550,
        );
        let _ = producer.observe_execution_completed(
            "worker",
            INST_1,
            "codex",
            "turn-2",
            Some("op-2"),
            Some(&sub2),
            1_600,
        );

        let _ = producer.observe_binding_invalidated(
            "worker",
            INST_1,
            "codex",
            Some("conv-1"),
            Some("provider_exit"),
            1_700,
        );
        let _ = producer.observe_binding_restored(
            "worker",
            INST_1,
            "codex",
            Some("conv-1"),
            Some("enter_resume"),
            1_800,
        );
        let _ =
            producer.observe_session_terminating("worker", INST_1, None, None, Some("kill"), 1_900);
        producer.observe_session_terminated("worker", INST_1, None, None, 2_000);
        let _ = producer.observe_session_creation_failed(
            "bad-sess",
            "99999999-9999-4999-8999-999999999999",
            "tmux refused",
            2_100,
        );

        let mut types = Vec::new();
        let mut completed_refs = Vec::new();
        loop {
            let batch = outbox.next_ready_batch(16);
            if batch.is_empty() {
                break;
            }
            for evt in batch {
                if evt.event_type == SessionEventType::ExecutionCompleted {
                    completed_refs.push(evt.execution_ref.clone());
                }
                types.push(evt.event_type);
                outbox.acknowledge_receipt(&SessionEventPublishReceipt {
                    accepted: true,
                    event_id: evt.event_id,
                    offset: Some("1".to_string()),
                    recorded_at_ms: Some(evt.occurred_at_ms),
                    deduplicated: false,
                    error_code: None,
                    error: None,
                });
            }
        }

        assert_eq!(
            types,
            vec![
                SessionEventType::SessionCreated,
                SessionEventType::SessionStarted,
                SessionEventType::BindingEstablished,
                SessionEventType::ExecutionSubmitted,
                SessionEventType::ExecutionStarted,
                SessionEventType::ExecutionInterrupted,
                SessionEventType::ExecutionSubmitted,
                SessionEventType::ExecutionStarted,
                SessionEventType::ExecutionCompleted,
                SessionEventType::BindingInvalidated,
                SessionEventType::BindingRestored,
                SessionEventType::SessionTerminating,
                SessionEventType::SessionTerminated,
                SessionEventType::SessionCreationFailed,
            ]
        );
        assert_eq!(completed_refs, vec![Some("turn-2".to_string())]);
    }

    #[test]
    fn outbox_expires_aged_unacked_events_records_disk_errors_and_handles_unsupported_peer() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Use a directory path as file path to trigger deterministic write failure.
        let unwritable_path = dir.path().join("is-a-directory");
        std::fs::create_dir_all(&unwritable_path).expect("mkdir");

        let outbox = SessionEventOutbox::with_options(
            "agent-1",
            Some(unwritable_path),
            16,
            MAX_DURABLE_OUTBOX_BYTES,
            Duration::from_millis(50),
        );
        outbox.set_max_retry_age_ms(1_000);

        let _ = outbox.enqueue(SessionEventDraft {
            session_name: "w".to_string(),
            instance_id: INST_1.to_string(),
            server_instance_id: None,
            native_session_id: None,
            event_type: SessionEventType::SessionStarted,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Runtime,
                provider_id: None,
                provenance: SessionEventProvenance::Native,
            },
            execution_ref: None,
            correlation_id: None,
            causation_id: None,
            occurred_at_ms: 100,
            detail: SessionEventDetail::Lifecycle {
                status: SessionLifecycleState::Active,
                reason: None,
            },
        });
        assert!(outbox.health_at(200).persistence_errors >= 1);
        assert!(outbox.health_at(200).is_degraded());

        // Unsupported peer pauses flushing without dropping or blocking.
        outbox.mark_peer_unsupported();
        assert!(outbox.is_peer_unsupported());
        assert!(outbox.next_ready_batch_at(16, 200).is_empty());
        outbox.reset_in_flight_for_reconnect();
        assert!(!outbox.is_peer_unsupported());

        // After max_retry_age_ms, event expires instead of retrying past 7d dedup horizon.
        let future_ms = chrono::Utc::now().timestamp_millis() + 5_000;
        assert!(outbox.next_ready_batch_at(16, future_ms).is_empty());
        let health = outbox.health_at(future_ms);
        assert_eq!(health.expired_drops, 1);
        assert!(health.next_gap_pending);
    }

    #[test]
    fn observe_binding_transition_emits_all_additive_binding_fields() {
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = SessionEventProducer::new(Arc::clone(&outbox));
        let event_id = producer
            .observe_binding_transition(
                SessionEventType::BindingEstablished,
                "work",
                INST_1,
                "agy",
                Some("conv-123"),
                None,
                Some("scope-1"),
                Some("rt-1"),
                Some("verified"),
                Some("observation_only"),
                Some("waiting"),
                Some("permission_required"),
                Some("current"),
                SessionEventProvenance::Native,
                1_234,
            )
            .expect("binding event emitted");
        assert!(!event_id.is_empty());
        let batch = outbox.next_ready_batch(4);
        assert_eq!(batch.len(), 1);
        match &batch[0].detail {
            SessionEventDetail::Binding {
                provider_id,
                conversation_id,
                storage_scope_id,
                runtime_instance_id,
                binding_state,
                control_mode,
                activity,
                waiting_reason,
                freshness,
                ..
            } => {
                assert_eq!(provider_id, "agy");
                assert_eq!(conversation_id.as_deref(), Some("conv-123"));
                assert_eq!(storage_scope_id.as_deref(), Some("scope-1"));
                assert_eq!(runtime_instance_id.as_deref(), Some("rt-1"));
                assert_eq!(binding_state.as_deref(), Some("verified"));
                assert_eq!(control_mode.as_deref(), Some("observation_only"));
                assert_eq!(activity.as_deref(), Some("waiting"));
                assert_eq!(waiting_reason.as_deref(), Some("permission_required"));
                assert_eq!(freshness.as_deref(), Some("current"));
            }
            other => panic!("unexpected detail: {other:?}"),
        }
    }

    #[test]
    fn canonical_permission_supersedes_generic_and_legacy_markers_and_resolves_independently() {
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = SessionEventProducer::new(Arc::clone(&outbox));

        // 1. Generic runtime wait and raw legacy host marker arrive first.
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "agy".into(),
                blocker_key: "permission_required".into(),
                reason: SessionAttentionReason::Approval,
                severity: SessionAttentionSeverity::Urgent,
                title: "agy requires attention".into(),
                summary: "Runtime waiting".into(),
                reference: None,
                execution_ref: None,
            },
            100,
        );
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "agy".into(),
                blocker_key: "agy:perm:rpc-1".into(),
                reason: SessionAttentionReason::Approval,
                severity: SessionAttentionSeverity::Urgent,
                title: "AGY permission required".into(),
                summary: "raw host marker".into(),
                reference: Some("rpc-1".into()),
                execution_ref: None,
            },
            101,
        );

        // 2. Canonical `perm:<ref>` arrives -> closes both redundant markers.
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "agy".into(),
                blocker_key: "perm:perm-aaa".into(),
                reason: SessionAttentionReason::Approval,
                severity: SessionAttentionSeverity::Urgent,
                title: "agy permission required".into(),
                summary: "Run cargo check".into(),
                reference: Some("perm-aaa".into()),
                execution_ref: None,
            },
            102,
        );
        // 3. Second distinct canonical permission remains independent.
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "agy".into(),
                blocker_key: "perm:perm-bbb".into(),
                reason: SessionAttentionReason::Approval,
                severity: SessionAttentionSeverity::Urgent,
                title: "agy permission required".into(),
                summary: "Edit file".into(),
                reference: Some("perm-bbb".into()),
                execution_ref: None,
            },
            103,
        );
        // Drain initial events first so the duplicate check below only sees
        // newly emitted events (next_ready_batch marks claimed events in-flight).
        let initial_events = outbox.next_ready_batch(100);
        let resolved_refs: Vec<String> = initial_events
            .iter()
            .filter_map(|e| match &e.detail {
                SessionEventDetail::AttentionResolved { attention_ref, .. } => {
                    Some(attention_ref.clone())
                }
                _ => None,
            })
            .collect();
        assert!(resolved_refs.contains(&"agy:permission_required".to_string()));
        assert!(resolved_refs.contains(&"agy:agy:perm:rpc-1".to_string()));

        // 4. Duplicate generic marker arriving while canonical is open is suppressed.
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "agy".into(),
                blocker_key: "permission_required".into(),
                reason: SessionAttentionReason::Approval,
                severity: SessionAttentionSeverity::Urgent,
                title: "duplicate wait".into(),
                summary: "should be suppressed".into(),
                reference: None,
                execution_ref: None,
            },
            104,
        );
        assert!(outbox.next_ready_batch(100).is_empty());

        // 5. Targeted resolve closes ONLY perm-aaa, leaving perm-bbb open.
        producer.resolve_attention_blocker(
            "work",
            INST_1,
            "agy",
            "perm:perm-aaa",
            SessionAttentionStatus::Resolved,
            "permission_responded",
            105,
        );
        let after_target = outbox.next_ready_batch(100);
        let final_resolved: Vec<String> = after_target
            .iter()
            .filter_map(|e| match &e.detail {
                SessionEventDetail::AttentionResolved { attention_ref, .. } => {
                    Some(attention_ref.clone())
                }
                _ => None,
            })
            .collect();
        assert!(final_resolved.contains(&"agy:perm:perm-aaa".to_string()));
        assert!(!final_resolved.contains(&"agy:perm:perm-bbb".to_string()));
    }

    #[test]
    fn osc7501_blockers_supersede_generic_wait_and_idle_transitions_without_false_completion() {
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = SessionEventProducer::new(Arc::clone(&outbox));

        // 1. Generic runtime wait opens first.
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "agy".into(),
                blocker_key: "input_required".into(),
                reason: SessionAttentionReason::Input,
                severity: SessionAttentionSeverity::Normal,
                title: "agy waiting".into(),
                summary: "generic".into(),
                reference: None,
                execution_ref: None,
            },
            200,
        );
        // 2. Authoritative OSC 7501 blocker supersedes generic marker.
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "agy".into(),
                blocker_key: "osc7501:permission".into(),
                reason: SessionAttentionReason::Approval,
                severity: SessionAttentionSeverity::Urgent,
                title: "agy permission required".into(),
                summary: "Run cargo test?".into(),
                reference: None,
                execution_ref: None,
            },
            201,
        );
        let events = outbox.next_ready_batch(100);
        assert!(events.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::AttentionResolved { attention_ref, .. }
                if attention_ref == "agy:input_required"
        )));

        // 3. Reconcile snapshot with InputRequired does not duplicate generic blocker.
        producer.reconcile_activity_snapshots(
            &[SessionActivitySnapshot {
                session_name: "work".into(),
                session_instance_id: INST_1.into(),
                state: ActivityState::Working,
                attention: Some(AttentionState::InputRequired),
                capability_id: Some("agy".into()),
                panes: Vec::new(),
                observed_at: None,
            }],
            202,
        );
        assert!(outbox.next_ready_batch(100).is_empty());

        // 4. `resolve_osc7501_blockers` clears `osc7501:permission`.
        producer.resolve_osc7501_blockers("work", INST_1, Some("agy"), 203);
        let cleared = outbox.next_ready_batch(100);
        assert!(cleared.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::AttentionResolved { attention_ref, .. }
                if attention_ref == "agy:osc7501:permission"
        )));

        // 5. Running -> Idle (completed_turn = false) emits Execution { Idle },
        //    never ExecutionCompleted.
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::Running {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: Some("agy".into()),
                execution_ref: None,
                summary: None,
                recoverable: false,
            },
            204,
        );
        let _ = outbox.next_ready_batch(100);
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::Idle {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: Some("agy".into()),
                execution_ref: None,
                completed_turn: false,
            },
            205,
        );
        let idle_events = outbox.next_ready_batch(100);
        assert!(idle_events.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::Execution {
                status: SessionExecutionState::Idle,
                ..
            }
        )));
        assert!(!idle_events
            .iter()
            .any(|e| e.event_type == SessionEventType::ExecutionCompleted));

        // 6. Explicit Failed is preserved when reconcile_activity_snapshots reports Idle.
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::Failed {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: Some("agy".into()),
                execution_ref: None,
                summary: "boom".into(),
            },
            206,
        );
        let _ = outbox.next_ready_batch(100);
        producer.reconcile_activity_snapshots(
            &[SessionActivitySnapshot {
                session_name: "work".into(),
                session_instance_id: INST_1.into(),
                state: ActivityState::Idle,
                attention: None,
                capability_id: Some("agy".into()),
                panes: Vec::new(),
                observed_at: None,
            }],
            207,
        );
        assert!(outbox.next_ready_batch(100).is_empty());
    }

    #[test]
    fn resolves_blockers_across_claude_aliases_generic_osc7501_and_reconnect_shell_idle() {
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = SessionEventProducer::new(Arc::clone(&outbox));

        // 1. Open alias `claude:input_required` alone, then resume `claude-code` Running
        //    -> alias matching closes `claude:input_required`.
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "claude".into(),
                blocker_key: "input_required".into(),
                reason: SessionAttentionReason::Input,
                severity: SessionAttentionSeverity::Normal,
                title: "claude waiting".into(),
                summary: "input".into(),
                reference: None,
                execution_ref: None,
            },
            300,
        );
        let _ = outbox.next_ready_batch(100);
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::Running {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: Some("claude-code".into()),
                execution_ref: None,
                summary: None,
                recoverable: false,
            },
            301,
        );
        let resolved_alias = outbox.next_ready_batch(100);
        assert!(resolved_alias.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::AttentionResolved { attention_ref, .. }
                if attention_ref == "claude:input_required"
        )));

        // 2. Open generic `osc7501:osc7501:permission`: subsequent generic `claude:input_required`
        //    is suppressed, and `claude-code` resuming Running closes `osc7501:osc7501:permission`.
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "osc7501".into(),
                blocker_key: "osc7501:permission".into(),
                reason: SessionAttentionReason::Approval,
                severity: SessionAttentionSeverity::Urgent,
                title: "generic osc blocker".into(),
                summary: "permission".into(),
                reference: None,
                execution_ref: None,
            },
            302,
        );
        let _ = outbox.next_ready_batch(100);
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "claude".into(),
                blocker_key: "input_required".into(),
                reason: SessionAttentionReason::Input,
                severity: SessionAttentionSeverity::Normal,
                title: "claude waiting".into(),
                summary: "suppressed by generic osc7501".into(),
                reference: None,
                execution_ref: None,
            },
            303,
        );
        let suppressed_events = outbox.next_ready_batch(100);
        assert!(
            !suppressed_events
                .iter()
                .any(|e| e.event_type == SessionEventType::AttentionRequired),
            "generic wait must not emit duplicate AttentionRequired while osc7501 blocker is open"
        );
        producer.observe_native_workload(
            "work",
            INST_1,
            NativeWorkloadObservation::Running {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: Some("claude-code".into()),
                execution_ref: None,
                summary: None,
                recoverable: false,
            },
            304,
        );
        let resolved_osc = outbox.next_ready_batch(100);
        assert!(resolved_osc.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::AttentionResolved { attention_ref, .. }
                if attention_ref == "osc7501:osc7501:permission"
        )));

        // Reconnect shell-idle emits `reconnect_reconcile` so Server closes orphaned blockers.
        producer.reconcile_activity_snapshots_on_reconnect(
            &[SessionActivitySnapshot {
                session_name: "work".into(),
                session_instance_id: "44444444-4444-4444-8444-444444444444".into(),
                state: ActivityState::Idle,
                attention: None,
                capability_id: Some("shell".into()),
                panes: Vec::new(),
                observed_at: None,
            }],
            303,
        );
        let recon = outbox.next_ready_batch(100);
        assert!(recon.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::Execution {
                status: SessionExecutionState::Idle,
                reason: Some(r),
                ..
            } if r == "reconnect_reconcile"
        )));

        // Empty-permission reconciliation marker carries explicit reason for Server.
        producer.emit_permissions_reconciled_empty("work", INST_1, "agy", true, 304);
        let empty = outbox.next_ready_batch(100);
        assert!(empty.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::Execution {
                status: SessionExecutionState::Running,
                reason: Some(r),
                ..
            } if r == "permissions_reconciled_empty"
        )));

        // Legacy "claude-code" observations emit canonical "claude" provider_id and attention_ref.
        producer.observe_native_workload(
            "work-legacy",
            INST_1,
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id: "claude-code".into(),
                blocker_key: "input_required".into(),
                reason: SessionAttentionReason::Input,
                severity: SessionAttentionSeverity::Normal,
                title: "waiting".into(),
                summary: "legacy alias".into(),
                reference: None,
                execution_ref: None,
            },
            305,
        );
        let legacy_events = outbox.next_ready_batch(100);
        assert!(legacy_events.iter().any(|e| {
            e.source.provider_id.as_deref() == Some("claude")
                && matches!(
                    &e.detail,
                    SessionEventDetail::AttentionRequired { attention_ref, .. }
                        if attention_ref == "claude:input_required"
                )
        }));
    }
}
