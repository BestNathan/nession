//! Canonical Session Event System and Attention Projection service (#5581, #5658).
//!
//! Single Server-side owner for:
//! - durable SQLite event ingestion, idempotent 7-day dedup receipts, and
//!   conflicting-duplicate refusal;
//! - independent open-attention request projection (`session_attention_requests`)
//!   that survives 24–72h event-log retention pruning and Server restarts;
//! - per-instance execution projection (`session_execution_projections`) fenced
//!   against delayed old-instance events;
//! - Project-scoped ACL authorization, credential/ANSI redaction, and live stream
//!   revocation;
//! - bounded historical query (`server.session.event.list`, `GET /api/v1/events`)
//!   and isolated HTTP/SSE delivery (`GET /api/v1/events/stream`) with no DB
//!   transaction held across network writes and no shared WebSocket queue.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use nession_protocol::contracts::session::v1::{
    decode_session_id, encode_session_id, redact_and_bound_text, AgentSessionEventPublishPayload,
    ClientSessionAttentionActPayload, ClientSessionAttentionActResponse,
    ClientSessionEventAckPayload, ClientSessionEventAckResponse, ClientSessionEventListPayload,
    ClientSessionEventListResponse, ClientSessionEventSubscribeResponse, DecodedSessionId,
    ProjectAttentionCount, SessionAttentionAction, SessionAttentionReason, SessionAttentionRequest,
    SessionAttentionSeverity, SessionAttentionStatus, SessionCodingAgentBindingProjection,
    SessionConnectivityState, SessionEventDetail, SessionEventErrorCode, SessionEventFilter,
    SessionEventProvenance, SessionEventPublishReceipt, SessionEventRecord, SessionEventSource,
    SessionEventSourceKind, SessionEventStartPosition, SessionEventStreamFrame,
    SessionEventSubscription, SessionEventSubscriptionAction, SessionEventType,
    SessionExecutionProjection, SessionExecutionState, SessionLifecycleState, SessionRoute,
    ATTENTION_REFERENCE_MAX_CHARS, SESSION_EVENT_SSE_CHECKPOINT_TYPE,
    SESSION_EVENT_SSE_RESET_REQUIRED_TYPE, SESSION_EVENT_SSE_SNAPSHOT_TYPE,
    SUBSCRIPTION_NAME_MAX_CHARS,
};
use nession_protocol::{ProtocolMessage, TokenVerifier};
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait, Value as SeaValue};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

use crate::db::Database;
use crate::registry::{AgentRegistry, AgentStatus, SessionRegistry};

/// Default event-log retention window (72 hours, configurable 24..=72).
pub const DEFAULT_EVENT_RETENTION_HOURS: i32 = 72;
/// Minimum configurable retention window (24 hours).
pub const MIN_EVENT_RETENTION_HOURS: i32 = 24;
/// Maximum configurable retention window (72 hours).
pub const MAX_EVENT_RETENTION_HOURS: i32 = 72;
/// Dedup receipt retention window (7 days), covering retry windows beyond log retention.
pub const DEDUP_RECEIPT_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// Default page/replay batch size.
pub const DEFAULT_EVENT_QUERY_LIMIT: u32 = 100;
/// Hard ceiling on a single historical event query.
pub const MAX_EVENT_QUERY_LIMIT: u32 = 500;
/// Per-principal active SSE stream quota.
pub const MAX_SSE_STREAMS_PER_PRINCIPAL: usize = 16;
/// Per-principal durable subscription quota.
pub const MAX_SUBSCRIPTIONS_PER_PRINCIPAL: usize = 64;
/// Bounded outbound SSE frame queue per consumer stream.
pub const SSE_STREAM_QUEUE_CAPACITY: usize = 32;
/// Bounded wait when writing a frame into a consumer's SSE channel before
/// classifying the reader as stalled/slow and disconnecting it (#5581 SC-06).
pub const DEFAULT_SSE_SLOW_CONSUMER_TIMEOUT: Duration = Duration::from_secs(5);
/// SSE heartbeat comment cadence.
pub const SSE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

pub const EVENTS_QUERY_PATH: &str = "/api/v1/events";
pub const EVENTS_STREAM_PATH: &str = "/api/v1/events/stream";
pub const EVENTS_SUBSCRIPTIONS_PATH: &str = "/api/v1/events/subscriptions";
pub const EVENTS_SUBSCRIPTION_PATH: &str = "/api/v1/events/subscriptions/{id}";
pub const EVENTS_SUBSCRIPTION_ACK_PATH: &str = "/api/v1/events/subscriptions/{id}/ack";
pub const EVENTS_SUBSCRIPTION_RESET_PATH: &str = "/api/v1/events/subscriptions/{id}/reset";

/// Authorized project and agent visibility/action scope for an Event/Attention caller (#5581, #5658).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventAclScope {
    /// Owner/full-server principal authorized across all Projects, Agents and unassigned Sessions.
    FullAccess { principal_id: String },
    /// Scoped principal restricted to an explicit Project set (and optional Agent set).
    ScopedProjects {
        principal_id: String,
        allowed_projects: BTreeSet<String>,
        allow_unassigned: bool,
        allowed_agents: Option<BTreeSet<String>>,
    },
}

impl EventAclScope {
    pub fn full(principal_id: impl Into<String>) -> Self {
        Self::FullAccess {
            principal_id: principal_id.into(),
        }
    }

    pub fn principal_id(&self) -> &str {
        match self {
            Self::FullAccess { principal_id } | Self::ScopedProjects { principal_id, .. } => {
                principal_id
            }
        }
    }

    pub fn permits_project(&self, project_id: Option<&str>) -> bool {
        match self {
            Self::FullAccess { .. } => true,
            Self::ScopedProjects {
                allowed_projects,
                allow_unassigned,
                ..
            } => match project_id {
                Some(id) => allowed_projects.contains(id),
                None => *allow_unassigned,
            },
        }
    }

    pub fn permits_agent(&self, agent_id: &str) -> bool {
        match self {
            Self::FullAccess { .. } => true,
            Self::ScopedProjects {
                allowed_agents: None,
                ..
            } => true,
            Self::ScopedProjects {
                allowed_agents: Some(allowed),
                ..
            } => allowed.contains(agent_id),
        }
    }

    /// Verify every explicitly requested project filter lies within the caller's ACL.
    pub fn validate_requested_projects(&self, requested: &[String]) -> bool {
        match self {
            Self::FullAccess { .. } => true,
            Self::ScopedProjects {
                allowed_projects,
                allow_unassigned,
                ..
            } => requested.iter().all(|entry| {
                if entry == "unbound" || entry == "unassigned" {
                    *allow_unassigned
                } else {
                    let normalized = entry.strip_prefix("project:").unwrap_or(entry);
                    allowed_projects.contains(normalized)
                }
            }),
        }
    }

    /// Verify every explicitly requested agent filter lies within the caller's ACL.
    pub fn validate_requested_agents(&self, requested: &[String]) -> bool {
        match self {
            Self::FullAccess { .. } => true,
            Self::ScopedProjects {
                allowed_agents: None,
                ..
            } => true,
            Self::ScopedProjects {
                allowed_agents: Some(allowed),
                ..
            } => requested.iter().all(|entry| allowed.contains(entry)),
        }
    }
}

/// Snapshot of Server-side Session Event operational metrics (#5581).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct EventServiceMetricsSnapshot {
    pub events_ingested: u64,
    pub ingestion_duplicates: u64,
    pub ingestion_conflicts: u64,
    pub ingestion_failures: u64,
    pub active_sse_streams: usize,
    pub slow_consumer_disconnects: u64,
    pub expired_cursor_rejections: u64,
    pub retention_runs: u64,
    pub retention_pruned_events: u64,
    pub durable_subscriptions_active: u64,
    pub max_consumer_lag_offsets: u64,
}

#[derive(Default)]
struct EventServiceMetrics {
    events_ingested: AtomicU64,
    ingestion_duplicates: AtomicU64,
    ingestion_conflicts: AtomicU64,
    ingestion_failures: AtomicU64,
    slow_consumer_disconnects: AtomicU64,
    expired_cursor_rejections: AtomicU64,
    retention_runs: AtomicU64,
    retention_pruned_events: AtomicU64,
}

/// Options controlling one SSE stream attachment (`GET /api/v1/events/stream`).
#[derive(Debug, Clone, Default)]
pub struct SseStreamOptions {
    pub subscription_id: Option<String>,
    pub start: Option<String>,
}

#[derive(Clone)]
struct ScopedGrant {
    verifier: TokenVerifier,
    scope: EventAclScope,
    revoked: CancellationToken,
}

#[derive(Debug, Clone)]
struct StoreMeta {
    store_epoch: String,
    pruned_through_offset: i64,
    high_watermark_offset: i64,
    retention_hours: i32,
    dedup_pruned_before_ms: i64,
}

/// Canonical Server Event & Attention service (#5581, #5658).
pub struct EventService {
    db: Arc<Database>,
    initialized: tokio::sync::OnceCell<()>,
    notify: Notify,
    scoped_grants: RwLock<HashMap<String, ScopedGrant>>,
    active_streams: RwLock<HashMap<String, usize>>,
    active_leases: RwLock<HashMap<String, (u64, CancellationToken)>>,
    slow_consumer_timeout: RwLock<Duration>,
    metrics: EventServiceMetrics,
}

impl EventService {
    pub fn new_lazy(db: Arc<Database>) -> Self {
        Self {
            db,
            initialized: tokio::sync::OnceCell::new(),
            notify: Notify::new(),
            scoped_grants: RwLock::new(HashMap::new()),
            active_streams: RwLock::new(HashMap::new()),
            active_leases: RwLock::new(HashMap::new()),
            slow_consumer_timeout: RwLock::new(DEFAULT_SSE_SLOW_CONSUMER_TIMEOUT),
            metrics: EventServiceMetrics::default(),
        }
    }

    /// Override the bounded wait before disconnecting a stalled SSE consumer.
    pub fn set_slow_consumer_timeout(&self, timeout: Duration) {
        let mut guard = self
            .slow_consumer_timeout
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = timeout.max(Duration::from_millis(20));
    }

    fn slow_consumer_timeout(&self) -> Duration {
        *self
            .slow_consumer_timeout
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Observe Server-side Session Event operational metrics (#5581).
    pub async fn metrics_snapshot(&self) -> Result<EventServiceMetricsSnapshot> {
        self.ensure_ready().await?;
        let conn = self.db.connection();
        let meta = Self::read_meta_on(conn).await?;
        let sub_row = conn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT COUNT(*) AS cnt, COALESCE(MIN(o.committed_offset), ?1) AS min_committed \
                 FROM event_subscriptions s \
                 JOIN event_consumer_offsets o ON o.subscription_id = s.subscription_id \
                 WHERE s.enabled = 1",
                [SeaValue::from(meta.high_watermark_offset)],
            ))
            .await
            .context("query subscription lag metrics")?;
        let (durable_active, min_committed) = match sub_row {
            Some(row) => (
                u64::try_from(row.try_get::<i64>("", "cnt").unwrap_or(0).max(0)).unwrap_or(0),
                row.try_get::<i64>("", "min_committed")
                    .unwrap_or(meta.high_watermark_offset),
            ),
            None => (0, meta.high_watermark_offset),
        };
        let lag = if durable_active == 0 {
            0
        } else {
            u64::try_from(
                meta.high_watermark_offset
                    .saturating_sub(min_committed)
                    .max(0),
            )
            .unwrap_or(0)
        };
        let active_sse_streams: usize = self
            .active_streams
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .sum();
        Ok(EventServiceMetricsSnapshot {
            events_ingested: self.metrics.events_ingested.load(Ordering::Relaxed),
            ingestion_duplicates: self.metrics.ingestion_duplicates.load(Ordering::Relaxed),
            ingestion_conflicts: self.metrics.ingestion_conflicts.load(Ordering::Relaxed),
            ingestion_failures: self.metrics.ingestion_failures.load(Ordering::Relaxed),
            active_sse_streams,
            slow_consumer_disconnects: self
                .metrics
                .slow_consumer_disconnects
                .load(Ordering::Relaxed),
            expired_cursor_rejections: self
                .metrics
                .expired_cursor_rejections
                .load(Ordering::Relaxed),
            retention_runs: self.metrics.retention_runs.load(Ordering::Relaxed),
            retention_pruned_events: self.metrics.retention_pruned_events.load(Ordering::Relaxed),
            durable_subscriptions_active: durable_active,
            max_consumer_lag_offsets: lag,
        })
    }

    pub async fn new(db: Arc<Database>) -> Result<Self> {
        let service = Self::new_lazy(db);
        service.ensure_ready().await?;
        Ok(service)
    }

    async fn ensure_ready(&self) -> Result<()> {
        self.initialized
            .get_or_try_init(|| async {
                let _ = self.ensure_initialized().await?;
                Ok::<(), anyhow::Error>(())
            })
            .await
            .copied()
    }

    async fn ensure_initialized(&self) -> Result<StoreMeta> {
        let conn = self.db.connection();
        let epoch = uuid::Uuid::new_v4().to_string();
        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO session_event_store_meta \
             (singleton_key, store_epoch, pruned_through_offset, high_watermark_offset, retention_hours) \
             VALUES ('store', ?1, 0, 0, ?2) \
             ON CONFLICT(singleton_key) DO NOTHING",
            [
                SeaValue::from(epoch),
                SeaValue::from(DEFAULT_EVENT_RETENTION_HOURS),
            ],
        ))
        .await
        .context("initialize session_event_store_meta")?;
        Self::read_meta_on(conn).await
    }

    async fn read_meta_on(conn: &impl ConnectionTrait) -> Result<StoreMeta> {
        let row = conn
            .query_one_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT store_epoch, pruned_through_offset, high_watermark_offset, retention_hours, \
                        dedup_pruned_before_ms \
                 FROM session_event_store_meta WHERE singleton_key = 'store'"
                    .to_string(),
            ))
            .await
            .context("query session_event_store_meta")?
            .context("missing session_event_store_meta singleton row")?;
        Ok(StoreMeta {
            store_epoch: row.try_get("", "store_epoch")?,
            pruned_through_offset: row.try_get("", "pruned_through_offset")?,
            high_watermark_offset: row.try_get("", "high_watermark_offset")?,
            retention_hours: row.try_get("", "retention_hours")?,
            dedup_pruned_before_ms: row.try_get("", "dedup_pruned_before_ms").unwrap_or(0),
        })
    }

    pub async fn store_epoch(&self) -> Result<String> {
        self.ensure_ready().await?;
        Ok(Self::read_meta_on(self.db.connection()).await?.store_epoch)
    }

    /// Configure retention hours within the canonical 24..=72h range (#5581).
    pub async fn set_retention_hours(&self, hours: i32) -> Result<()> {
        self.ensure_ready().await?;
        anyhow::ensure!(
            (MIN_EVENT_RETENTION_HOURS..=MAX_EVENT_RETENTION_HOURS).contains(&hours),
            "retention_hours must be within {MIN_EVENT_RETENTION_HOURS}..={MAX_EVENT_RETENTION_HOURS}"
        );
        self.db
            .connection()
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "UPDATE session_event_store_meta SET retention_hours = ?1 WHERE singleton_key = 'store'",
                [SeaValue::from(hours)],
            ))
            .await
            .context("update retention_hours")?;
        Ok(())
    }

    /// Rotate `store_epoch` after a backup/restore so stale cursors cannot claim
    /// false continuity (#5581 SC-05, #5658 SC-04).
    pub async fn rotate_store_epoch(&self) -> Result<String> {
        self.ensure_ready().await?;
        let next = uuid::Uuid::new_v4().to_string();
        self.db
            .connection()
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "UPDATE session_event_store_meta SET store_epoch = ?1 WHERE singleton_key = 'store'",
                [SeaValue::from(next.clone())],
            ))
            .await
            .context("rotate store_epoch")?;
        self.notify.notify_waiters();
        Ok(next)
    }

    /// Register a Project-scoped principal token for ACL-isolated access (#5658 SC-06).
    pub fn register_scoped_grant(
        &self,
        principal_id: impl Into<String>,
        token: impl Into<String>,
        allowed_projects: BTreeSet<String>,
        allow_unassigned: bool,
    ) -> CancellationToken {
        self.register_scoped_grant_with_agents(
            principal_id,
            token,
            allowed_projects,
            allow_unassigned,
            None,
        )
    }

    /// Register a principal token restricted by Project and optional Agent sets (#5581 SC-05).
    pub fn register_scoped_grant_with_agents(
        &self,
        principal_id: impl Into<String>,
        token: impl Into<String>,
        allowed_projects: BTreeSet<String>,
        allow_unassigned: bool,
        allowed_agents: Option<BTreeSet<String>>,
    ) -> CancellationToken {
        let principal_id = principal_id.into();
        let revoked = CancellationToken::new();
        let grant = ScopedGrant {
            verifier: TokenVerifier::new(token),
            scope: EventAclScope::ScopedProjects {
                principal_id: principal_id.clone(),
                allowed_projects,
                allow_unassigned,
                allowed_agents,
            },
            revoked: revoked.clone(),
        };
        let mut grants = self
            .scoped_grants
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        grants.insert(principal_id, grant);
        revoked
    }

    /// Update or revoke a scoped principal's project permissions; closes active
    /// SSE streams whose authorization was revoked (#5581 SC-05, #5658 SC-06).
    pub fn revoke_scoped_grant(&self, principal_id: &str) -> bool {
        let removed = {
            let mut grants = self
                .scoped_grants
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            grants.remove(principal_id)
        };
        if let Some(grant) = removed {
            grant.revoked.cancel();
            self.notify.notify_waiters();
            true
        } else {
            false
        }
    }

    /// Resolve HTTP request credentials into an authorized [`EventAclScope`].
    ///
    /// Bearer tokens in URL query parameters (`?token=`, `?access_token=`,
    /// `?auth_token=`) are unconditionally rejected so secrets never leak via
    /// URLs or access logs (#5581).
    pub fn authenticate_http(
        &self,
        server_auth: &TokenVerifier,
        headers: &HeaderMap,
        raw_query: Option<&str>,
    ) -> std::result::Result<(EventAclScope, Option<CancellationToken>), StatusCode> {
        if let Some(query) = raw_query {
            for pair in query.split('&') {
                let key = pair.split('=').next().unwrap_or_default();
                if matches!(
                    key.to_ascii_lowercase().as_str(),
                    "token" | "access_token" | "auth_token" | "bearer"
                ) {
                    return Err(StatusCode::UNAUTHORIZED);
                }
            }
        }

        let presented = extract_bearer_or_cookie(headers);
        if let Some(token) = presented.as_deref() {
            {
                let grants = self
                    .scoped_grants
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for grant in grants.values() {
                    if !grant.revoked.is_cancelled() && grant.verifier.verify(token) {
                        return Ok((grant.scope.clone(), Some(grant.revoked.clone())));
                    }
                }
            }
            if server_auth.is_enabled() {
                if server_auth.verify(token) {
                    return Ok((apply_header_project_restriction(headers, "owner"), None));
                }
                return Err(StatusCode::UNAUTHORIZED);
            }
        } else if server_auth.is_enabled() {
            return Err(StatusCode::UNAUTHORIZED);
        }

        Ok((apply_header_project_restriction(headers, "anonymous"), None))
    }

    fn try_acquire_stream_slot(self: &Arc<Self>, principal_id: &str) -> Option<StreamQuotaGuard> {
        let mut counts = self
            .active_streams
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = counts.entry(principal_id.to_string()).or_insert(0);
        if *entry >= MAX_SSE_STREAMS_PER_PRINCIPAL {
            return None;
        }
        *entry += 1;
        Some(StreamQuotaGuard {
            service: Arc::clone(self),
            principal_id: principal_id.to_string(),
        })
    }

    /// Ingest one Agent-published Session Event atomically into SQLite (#5581, #5658).
    pub async fn publish_agent_event(
        &self,
        authorized_agent_id: &str,
        payload: AgentSessionEventPublishPayload,
        session_registry: &SessionRegistry,
        now_ms: i64,
    ) -> Result<SessionEventPublishReceipt> {
        self.ensure_ready().await?;
        if payload.agent_id != authorized_agent_id {
            return Ok(refused_receipt(
                &payload.event_id,
                SessionEventErrorCode::Unauthorized,
                "agent_id does not match authenticated connection identity",
            ));
        }
        if payload.event_id.trim().is_empty()
            || payload.session_name.trim().is_empty()
            || payload.instance_id.trim().is_empty()
        {
            return Ok(refused_receipt(
                &payload.event_id,
                SessionEventErrorCode::InvalidPayload,
                "event_id, session_name and instance_id are required",
            ));
        }

        let route = match (&payload.server_instance_id, &payload.native_session_id) {
            (Some(srv), Some(native)) => SessionRoute::scoped(
                authorized_agent_id,
                &payload.session_name,
                srv,
                native,
                Some(payload.instance_id.clone()),
            ),
            (None, None) => SessionRoute::primary(authorized_agent_id, &payload.session_name, None),
            _ => {
                return Ok(refused_receipt(
                    &payload.event_id,
                    SessionEventErrorCode::InvalidPayload,
                    "scoped Session route requires both server_instance_id and native_session_id",
                ));
            }
        };
        let Ok(session_id) = encode_session_id(&route) else {
            return Ok(refused_receipt(
                &payload.event_id,
                SessionEventErrorCode::InvalidPayload,
                "invalid Session route identity",
            ));
        };

        // Resolve authoritative live Session & Project membership at occurrence.
        let live_session = session_registry.get(&session_id).await;
        let replaced_by_newer_live_instance = live_session
            .as_ref()
            .and_then(|info| info.instance_id.as_deref())
            .is_some_and(|live_instance| live_instance != payload.instance_id);

        let project_id = if let Some(ref info) = live_session {
            if info.instance_id.as_deref() == Some(payload.instance_id.as_str()) {
                session_registry
                    .project_memberships_for(std::slice::from_ref(info))
                    .await
                    .remove(&session_id)
                    .map(|m| m.project_id)
            } else {
                self.lookup_stored_instance_project(&payload.instance_id)
                    .await?
            }
        } else {
            self.lookup_stored_instance_project(&payload.instance_id)
                .await?
        };

        let sanitized_detail = payload.detail.sanitized();
        let execution_ref = payload
            .execution_ref
            .as_deref()
            .map(|value| redact_and_bound_text(value, ATTENTION_REFERENCE_MAX_CHARS));
        let correlation_id = payload
            .correlation_id
            .as_deref()
            .map(|value| redact_and_bound_text(value, ATTENTION_REFERENCE_MAX_CHARS));
        let causation_id = payload
            .causation_id
            .as_deref()
            .map(|value| redact_and_bound_text(value, ATTENTION_REFERENCE_MAX_CHARS));

        let content_hash = compute_event_content_hash(
            authorized_agent_id,
            &session_id,
            &payload.instance_id,
            payload.event_type,
            &payload.source,
            execution_ref.as_deref(),
            payload.occurred_at_ms,
            &sanitized_detail,
        )?;

        let txn = self
            .db
            .connection()
            .begin()
            .await
            .context("begin session event publish transaction")?;

        // 1. Check 7-day idempotent dedup receipt table first.
        if let Some(existing) = txn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT content_hash, offset, recorded_at_ms \
                 FROM session_event_dedup_receipts WHERE event_id = ?1",
                [SeaValue::from(payload.event_id.clone())],
            ))
            .await
            .context("query dedup receipt")?
        {
            let stored_hash: String = existing.try_get("", "content_hash")?;
            let stored_offset: i64 = existing.try_get("", "offset")?;
            let stored_recorded_at: i64 = existing.try_get("", "recorded_at_ms")?;
            txn.rollback().await.ok();
            if stored_hash == content_hash {
                self.metrics
                    .ingestion_duplicates
                    .fetch_add(1, Ordering::Relaxed);
                return Ok(SessionEventPublishReceipt {
                    accepted: true,
                    event_id: payload.event_id,
                    offset: Some(stored_offset.to_string()),
                    recorded_at_ms: Some(stored_recorded_at),
                    deduplicated: true,
                    error_code: None,
                    error: None,
                });
            }
            self.metrics
                .ingestion_conflicts
                .fetch_add(1, Ordering::Relaxed);
            return Ok(refused_receipt(
                &payload.event_id,
                SessionEventErrorCode::ConflictingDuplicate,
                "event_id already committed with different immutable payload",
            ));
        }

        // 1b. Validate instance ownership even for delayed historical events (#5581 SC-03):
        //     an authenticated Agent cannot publish events for an instance owned by another Agent.
        let owner_row = txn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT agent_id FROM session_execution_projections WHERE instance_id = ?1 \
                 UNION ALL \
                 SELECT agent_id FROM session_events WHERE instance_id = ?1 \
                 LIMIT 1",
                [SeaValue::from(payload.instance_id.clone())],
            ))
            .await
            .context("verify instance ownership")?;
        if let Some(row) = owner_row {
            let existing_owner: String = row.try_get("", "agent_id")?;
            if existing_owner != authorized_agent_id {
                txn.rollback().await.ok();
                self.metrics
                    .ingestion_failures
                    .fetch_add(1, Ordering::Relaxed);
                return Ok(refused_receipt(
                    &payload.event_id,
                    SessionEventErrorCode::Unauthorized,
                    "instance_id is owned by a different authenticated agent",
                ));
            }
        }

        // 2. Check whether this instance is already marked terminated in DB.
        let instance_terminated = txn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT lifecycle FROM session_execution_projections WHERE instance_id = ?1",
                [SeaValue::from(payload.instance_id.clone())],
            ))
            .await
            .context("query instance lifecycle")?
            .and_then(|row| row.try_get::<String>("", "lifecycle").ok())
            .is_some_and(|lifecycle| lifecycle == "terminated");

        let is_stale_or_terminated_instance =
            replaced_by_newer_live_instance || instance_terminated;

        // 3. Allocate monotonic offset from singleton watermark and guard dedup expiry horizon.
        let meta = Self::read_meta_on(&txn).await?;
        if meta.dedup_pruned_before_ms > 0 && payload.occurred_at_ms < meta.dedup_pruned_before_ms {
            txn.rollback().await.ok();
            self.metrics
                .ingestion_failures
                .fetch_add(1, Ordering::Relaxed);
            return Ok(refused_receipt(
                &payload.event_id,
                SessionEventErrorCode::InvalidPayload,
                "event predates the 7-day dedup retention horizon; refusing expired duplicate reinsertion",
            ));
        }
        let next_offset = meta.high_watermark_offset + 1;
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE session_event_store_meta SET high_watermark_offset = ?1 WHERE singleton_key = 'store'",
            [SeaValue::from(next_offset)],
        ))
        .await
        .context("advance high_watermark_offset")?;

        let source_json = serde_json::to_string(&payload.source)?;
        let detail_json = serde_json::to_string(&sanitized_detail)?;

        // 4. Insert event record & 7-day dedup receipt.
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO session_events \
             (offset, event_id, content_hash, agent_id, session_id, instance_id, project_id, \
              event_type, source_json, source_epoch, source_sequence, execution_ref, \
              correlation_id, causation_id, occurred_at_ms, recorded_at_ms, source_gap_before, detail_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            [
                SeaValue::from(next_offset),
                SeaValue::from(payload.event_id.clone()),
                SeaValue::from(content_hash.clone()),
                SeaValue::from(authorized_agent_id.to_string()),
                SeaValue::from(session_id.clone()),
                SeaValue::from(payload.instance_id.clone()),
                SeaValue::from(project_id.clone()),
                SeaValue::from(payload.event_type.as_str().to_string()),
                SeaValue::from(source_json.clone()),
                SeaValue::from(payload.source_epoch.clone()),
                SeaValue::from(payload.source_sequence.and_then(|v| i64::try_from(v).ok())),
                SeaValue::from(execution_ref.clone()),
                SeaValue::from(correlation_id),
                SeaValue::from(causation_id),
                SeaValue::from(payload.occurred_at_ms),
                SeaValue::from(now_ms),
                SeaValue::from(payload.source_gap_before),
                SeaValue::from(detail_json),
            ],
        ))
        .await
        .context("insert session_events row")?;

        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO session_event_dedup_receipts (event_id, content_hash, offset, recorded_at_ms) \
             VALUES (?1, ?2, ?3, ?4)",
            [
                SeaValue::from(payload.event_id.clone()),
                SeaValue::from(content_hash),
                SeaValue::from(next_offset),
                SeaValue::from(now_ms),
            ],
        ))
        .await
        .context("insert session_event_dedup_receipts row")?;

        // 5. Update current open-attention and execution projections when the
        //    instance is still current (or being terminated). Delayed events
        //    from a replaced/terminated old instance are retained as historical
        //    facts above and never mutate the replacement instance (#5581, #5658).
        if !is_stale_or_terminated_instance
            || payload.event_type == SessionEventType::SessionTerminated
        {
            Self::apply_projections_on(
                &txn,
                authorized_agent_id,
                &session_id,
                &payload.instance_id,
                project_id.as_deref(),
                payload.event_type,
                &payload.source,
                execution_ref.as_deref(),
                payload.occurred_at_ms,
                now_ms,
                &sanitized_detail,
            )
            .await?;
            if !is_stale_or_terminated_instance {
                Self::reconcile_orphaned_attention_on(
                    &txn,
                    authorized_agent_id,
                    &session_id,
                    &payload.instance_id,
                    project_id.as_deref(),
                    &payload.event_id,
                    payload.event_type,
                    &payload.source,
                    execution_ref.as_deref(),
                    payload.occurred_at_ms,
                    now_ms,
                    &sanitized_detail,
                    next_offset,
                )
                .await?;
            }
        }

        txn.commit()
            .await
            .context("commit session event publish transaction")?;
        self.metrics.events_ingested.fetch_add(1, Ordering::Relaxed);
        self.notify.notify_waiters();

        Ok(SessionEventPublishReceipt {
            accepted: true,
            event_id: payload.event_id,
            offset: Some(next_offset.to_string()),
            recorded_at_ms: Some(now_ms),
            deduplicated: false,
            error_code: None,
            error: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_projections_on(
        txn: &impl ConnectionTrait,
        agent_id: &str,
        session_id: &str,
        instance_id: &str,
        project_id: Option<&str>,
        event_type: SessionEventType,
        source: &SessionEventSource,
        execution_ref: Option<&str>,
        occurred_at_ms: i64,
        now_ms: i64,
        detail: &SessionEventDetail,
    ) -> Result<()> {
        let source_json = serde_json::to_string(source)?;

        match (event_type, detail) {
            (
                SessionEventType::AttentionRequired,
                SessionEventDetail::AttentionRequired {
                    attention_ref,
                    reason,
                    severity,
                    title,
                    summary,
                    reference,
                },
            ) => {
                let existing = txn
                    .query_one_raw(Statement::from_sql_and_values(
                        DbBackend::Sqlite,
                        "SELECT revision, created_at_ms, status, reason, severity, title, summary, reference \
                         FROM session_attention_requests \
                         WHERE instance_id = ?1 AND attention_ref = ?2",
                        [
                            SeaValue::from(instance_id.to_string()),
                            SeaValue::from(attention_ref.clone()),
                        ],
                    ))
                    .await
                    .context("query existing attention request")?;

                let reason_str = serde_plain_enum(reason)?;
                let severity_str = serde_plain_enum(severity)?;

                if let Some(row) = existing {
                    let prev_rev: i64 = row.try_get("", "revision")?;
                    let prev_status: String = row.try_get("", "status")?;
                    let prev_reason: String = row.try_get("", "reason")?;
                    let prev_severity: String = row.try_get("", "severity")?;
                    let prev_title: String = row.try_get("", "title")?;
                    let prev_summary: String = row.try_get("", "summary")?;
                    let prev_reference: Option<String> = row.try_get("", "reference")?;

                    let still_open = matches!(prev_status.as_str(), "pending" | "acknowledged");
                    let unchanged = still_open
                        && prev_reason == reason_str
                        && prev_severity == severity_str
                        && prev_title == *title
                        && prev_summary == *summary
                        && prev_reference == *reference;

                    if !unchanged {
                        let next_status = if still_open {
                            prev_status.as_str()
                        } else {
                            "pending"
                        };
                        txn.execute_raw(Statement::from_sql_and_values(
                            DbBackend::Sqlite,
                            "UPDATE session_attention_requests \
                             SET project_id = COALESCE(?1, project_id), execution_ref = ?2, \
                                 source_json = ?3, reason = ?4, severity = ?5, title = ?6, \
                                 summary = ?7, reference = ?8, revision = ?9, updated_at_ms = ?10, \
                                 status = ?11, resolution_reason = NULL \
                             WHERE instance_id = ?12 AND attention_ref = ?13",
                            [
                                SeaValue::from(project_id.map(str::to_string)),
                                SeaValue::from(execution_ref.map(str::to_string)),
                                SeaValue::from(source_json),
                                SeaValue::from(reason_str),
                                SeaValue::from(severity_str),
                                SeaValue::from(title.clone()),
                                SeaValue::from(summary.clone()),
                                SeaValue::from(reference.clone()),
                                SeaValue::from(prev_rev + 1),
                                SeaValue::from(now_ms),
                                SeaValue::from(next_status.to_string()),
                                SeaValue::from(instance_id.to_string()),
                                SeaValue::from(attention_ref.clone()),
                            ],
                        ))
                        .await
                        .context("update attention request")?;
                    }
                } else {
                    txn.execute_raw(Statement::from_sql_and_values(
                        DbBackend::Sqlite,
                        "INSERT INTO session_attention_requests \
                         (instance_id, attention_ref, agent_id, session_id, project_id, execution_ref, \
                          source_json, reason, severity, title, summary, reference, revision, \
                          created_at_ms, updated_at_ms, status, resolution_reason) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 1, ?13, ?14, 'pending', NULL)",
                        [
                            SeaValue::from(instance_id.to_string()),
                            SeaValue::from(attention_ref.clone()),
                            SeaValue::from(agent_id.to_string()),
                            SeaValue::from(session_id.to_string()),
                            SeaValue::from(project_id.map(str::to_string)),
                            SeaValue::from(execution_ref.map(str::to_string)),
                            SeaValue::from(source_json),
                            SeaValue::from(reason_str),
                            SeaValue::from(severity_str),
                            SeaValue::from(title.clone()),
                            SeaValue::from(summary.clone()),
                            SeaValue::from(reference.clone()),
                            SeaValue::from(occurred_at_ms),
                            SeaValue::from(now_ms),
                        ],
                    ))
                    .await
                    .context("insert attention request")?;
                }
            }
            (
                SessionEventType::AttentionResolved,
                SessionEventDetail::AttentionResolved {
                    attention_ref,
                    status,
                    reason,
                },
            ) => {
                let terminal_status = if *status == SessionAttentionStatus::Cancelled {
                    "cancelled"
                } else {
                    "resolved"
                };
                txn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "UPDATE session_attention_requests \
                     SET status = ?1, resolution_reason = ?2, revision = revision + 1, updated_at_ms = ?3 \
                     WHERE instance_id = ?4 AND attention_ref = ?5 \
                       AND status IN ('pending', 'acknowledged')",
                    [
                        SeaValue::from(terminal_status.to_string()),
                        SeaValue::from(reason.clone()),
                        SeaValue::from(now_ms),
                        SeaValue::from(instance_id.to_string()),
                        SeaValue::from(attention_ref.clone()),
                    ],
                ))
                .await
                .context("resolve attention request")?;
            }
            (SessionEventType::SessionTerminated, _) => {
                txn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "UPDATE session_attention_requests \
                     SET status = 'cancelled', resolution_reason = 'session_terminated', \
                         revision = revision + 1, updated_at_ms = ?1 \
                     WHERE instance_id = ?2 AND status IN ('pending', 'acknowledged')",
                    [
                        SeaValue::from(now_ms),
                        SeaValue::from(instance_id.to_string()),
                    ],
                ))
                .await
                .context("cancel attention requests on termination")?;

                Self::upsert_execution_on(
                    txn,
                    agent_id,
                    session_id,
                    instance_id,
                    project_id,
                    "terminated",
                    SessionExecutionState::Idle,
                    execution_ref,
                    source.provider_id.as_deref(),
                    source.provenance,
                    now_ms,
                    occurred_at_ms,
                )
                .await?;
            }
            (_, SessionEventDetail::Execution { status, .. }) => {
                Self::upsert_execution_on(
                    txn,
                    agent_id,
                    session_id,
                    instance_id,
                    project_id,
                    "active",
                    *status,
                    execution_ref,
                    source.provider_id.as_deref(),
                    source.provenance,
                    now_ms,
                    occurred_at_ms,
                )
                .await?;
            }
            (SessionEventType::SessionCreationFailed | SessionEventType::SessionTerminating, _) => {
                // `session.creation_failed` refers to a reserved attempt ID and
                // must never invent an active session projection (#5581 SC-02).
                // `session.terminating` keeps existing state until confirmed terminated.
            }
            (SessionEventType::SessionCreated | SessionEventType::SessionStarted, _) => {
                Self::upsert_execution_on(
                    txn,
                    agent_id,
                    session_id,
                    instance_id,
                    project_id,
                    "active",
                    SessionExecutionState::Idle,
                    execution_ref,
                    source.provider_id.as_deref(),
                    source.provenance,
                    now_ms,
                    occurred_at_ms,
                )
                .await?;
            }
            (
                event_type @ (SessionEventType::BindingEstablished
                | SessionEventType::BindingRestored
                | SessionEventType::BindingInvalidated),
                SessionEventDetail::Binding {
                    provider_id,
                    conversation_id,
                    reason,
                    storage_scope_id,
                    runtime_instance_id,
                    binding_state,
                    control_mode,
                    activity,
                    waiting_reason,
                    freshness,
                },
            ) => {
                let is_verified = matches!(
                    event_type,
                    SessionEventType::BindingEstablished | SessionEventType::BindingRestored
                ) && binding_state.as_deref().unwrap_or("verified") == "verified"
                    && conversation_id.is_some();
                let next_state = binding_state.as_deref().unwrap_or(if is_verified {
                    "verified"
                } else {
                    "unbound"
                });
                let next_activity = activity.as_deref().unwrap_or("unknown");
                let next_freshness =
                    freshness
                        .as_deref()
                        .unwrap_or(if is_verified { "current" } else { "stale" });
                let prov_str = serde_plain_enum(&source.provenance)?;
                let live_conv = is_verified.then_some(conversation_id.as_deref()).flatten();
                let live_scope = is_verified.then_some(storage_scope_id.as_deref()).flatten();
                let verified_conv = is_verified.then_some(conversation_id.as_deref()).flatten();
                let verified_scope = is_verified.then_some(storage_scope_id.as_deref()).flatten();
                txn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT INTO session_execution_projections \
                     (instance_id, agent_id, session_id, project_id, lifecycle, execution, execution_ref, \
                      provider_id, provenance, updated_at_ms, last_meaningful_at_ms, \
                      binding_provider_id, binding_state, binding_conversation_id, binding_storage_scope_id, \
                      last_verified_conversation_id, last_verified_storage_scope_id, \
                      binding_runtime_instance_id, binding_activity, binding_waiting_reason, \
                      binding_reason, binding_control_mode, binding_freshness, binding_updated_at_ms) \
                     VALUES (?1, ?2, ?3, ?4, 'active', 'unknown', NULL, \
                      ?5, ?6, ?7, ?8, \
                      ?5, ?9, ?10, ?11, \
                      ?12, ?13, \
                      ?14, ?15, ?16, \
                      ?17, ?18, ?19, ?8) \
                     ON CONFLICT(instance_id) DO UPDATE SET \
                       project_id = COALESCE(excluded.project_id, session_execution_projections.project_id), \
                       provider_id = COALESCE(excluded.provider_id, session_execution_projections.provider_id), \
                       updated_at_ms = MAX(session_execution_projections.updated_at_ms, excluded.updated_at_ms), \
                       last_meaningful_at_ms = MAX(session_execution_projections.last_meaningful_at_ms, excluded.last_meaningful_at_ms), \
                       binding_provider_id = excluded.binding_provider_id, \
                       binding_state = excluded.binding_state, \
                       binding_conversation_id = excluded.binding_conversation_id, \
                       binding_storage_scope_id = excluded.binding_storage_scope_id, \
                       last_verified_conversation_id = COALESCE(excluded.last_verified_conversation_id, session_execution_projections.last_verified_conversation_id), \
                       last_verified_storage_scope_id = COALESCE(excluded.last_verified_storage_scope_id, session_execution_projections.last_verified_storage_scope_id), \
                       binding_runtime_instance_id = COALESCE(excluded.binding_runtime_instance_id, session_execution_projections.binding_runtime_instance_id), \
                       binding_activity = excluded.binding_activity, \
                       binding_waiting_reason = excluded.binding_waiting_reason, \
                       binding_reason = excluded.binding_reason, \
                       binding_control_mode = COALESCE(excluded.binding_control_mode, session_execution_projections.binding_control_mode), \
                       binding_freshness = excluded.binding_freshness, \
                       binding_updated_at_ms = excluded.binding_updated_at_ms",
                    [
                        SeaValue::from(instance_id.to_string()),
                        SeaValue::from(agent_id.to_string()),
                        SeaValue::from(session_id.to_string()),
                        SeaValue::from(project_id.map(str::to_string)),
                        SeaValue::from(provider_id.clone()),
                        SeaValue::from(prov_str),
                        SeaValue::from(now_ms),
                        SeaValue::from(occurred_at_ms),
                        SeaValue::from(next_state.to_string()),
                        SeaValue::from(live_conv.map(str::to_string)),
                        SeaValue::from(live_scope.map(str::to_string)),
                        SeaValue::from(verified_conv.map(str::to_string)),
                        SeaValue::from(verified_scope.map(str::to_string)),
                        SeaValue::from(runtime_instance_id.clone()),
                        SeaValue::from(next_activity.to_string()),
                        SeaValue::from(waiting_reason.clone()),
                        SeaValue::from(reason.clone()),
                        SeaValue::from(control_mode.clone()),
                        SeaValue::from(next_freshness.to_string()),
                    ],
                ))
                .await
                .context("upsert coding agent binding projection")?;
            }
            _ => {}
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn reconcile_orphaned_attention_on(
        txn: &impl ConnectionTrait,
        agent_id: &str,
        session_id: &str,
        instance_id: &str,
        project_id: Option<&str>,
        causation_event_id: &str,
        event_type: SessionEventType,
        source: &SessionEventSource,
        execution_ref: Option<&str>,
        occurred_at_ms: i64,
        now_ms: i64,
        detail: &SessionEventDetail,
        base_offset: i64,
    ) -> Result<()> {
        if source.provenance == SessionEventProvenance::Diagnostic
            || source.kind == SessionEventSourceKind::Workflow
        {
            return Ok(());
        }

        let (reconcile_reason, event_provider, include_explicit_permissions) =
            match (event_type, detail) {
                (
                    SessionEventType::ExecutionStarted,
                    SessionEventDetail::Execution {
                        status: SessionExecutionState::Running,
                        reason,
                        recoverable: false,
                    },
                ) => {
                    let include_perms = reason.as_deref() == Some("permissions_reconciled_empty");
                    (
                        "reconciled_execution_running",
                        source.provider_id.as_deref(),
                        include_perms,
                    )
                }
                (SessionEventType::ExecutionCompleted, SessionEventDetail::Execution { .. }) => (
                    "reconciled_execution_completed",
                    source.provider_id.as_deref(),
                    false,
                ),
                (
                    SessionEventType::ExecutionInterrupted | SessionEventType::ExecutionFailed,
                    SessionEventDetail::Execution { .. },
                ) => (
                    "reconciled_execution_ended",
                    source.provider_id.as_deref(),
                    false,
                ),
                (
                    SessionEventType::SessionStarted,
                    SessionEventDetail::Execution {
                        status: SessionExecutionState::Idle,
                        reason,
                        ..
                    },
                ) => {
                    let include_perms = reason.as_deref() == Some("permissions_reconciled_empty");
                    (
                        "reconciled_session_idle",
                        source.provider_id.as_deref(),
                        include_perms,
                    )
                }
                (
                    SessionEventType::BindingEstablished | SessionEventType::BindingRestored,
                    SessionEventDetail::Binding {
                        provider_id,
                        activity: Some(act),
                        waiting_reason: None,
                        ..
                    },
                ) if matches!(act.as_str(), "busy" | "idle") => {
                    let reason = if act == "busy" {
                        "reconciled_binding_busy"
                    } else {
                        "reconciled_binding_idle"
                    };
                    (reason, Some(provider_id.as_str()), false)
                }
                (
                    SessionEventType::BindingInvalidated,
                    SessionEventDetail::Binding {
                        provider_id,
                        reason: Some(r),
                        ..
                    },
                ) if r == "process_absent" => (
                    "reconciled_provider_absent",
                    Some(provider_id.as_str()),
                    true,
                ),
                _ => return Ok(()),
            };

        let open_rows = txn
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT instance_id, attention_ref, agent_id, session_id, project_id, execution_ref, \
                        source_json, reason, severity, title, summary, reference, revision, \
                        created_at_ms, updated_at_ms, status, resolution_reason \
                 FROM session_attention_requests \
                 WHERE instance_id = ?1 AND status IN ('pending', 'acknowledged') \
                 ORDER BY attention_ref ASC",
                [SeaValue::from(instance_id.to_string())],
            ))
            .await
            .context("query open attention requests for orphan reconciliation")?;

        let mut to_close = Vec::new();
        for row in open_rows {
            let req = parse_attention_row(&row)?;
            // Never auto-close workflow or server-authored blockers.
            if matches!(
                req.source.kind,
                SessionEventSourceKind::Workflow | SessionEventSourceKind::Server
            ) {
                continue;
            }
            // Causal guard: only converge blockers opened at or before this event.
            if occurred_at_ms < req.created_at_ms {
                continue;
            }
            // Preserve explicit canonical pending permissions unless the provider
            // explicitly confirmed empty permissions or process exit.
            if !include_explicit_permissions && is_explicit_pending_permission(&req) {
                continue;
            }
            if !attention_matches_reconcile_source(&req, event_provider, source.kind) {
                continue;
            }
            to_close.push(req);
        }

        if to_close.is_empty() {
            return Ok(());
        }

        let mut next_offset = base_offset;
        for req in to_close {
            txn.execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "UPDATE session_attention_requests \
                 SET status = 'resolved', resolution_reason = ?1, \
                     revision = revision + 1, updated_at_ms = ?2 \
                 WHERE instance_id = ?3 AND attention_ref = ?4 \
                   AND status IN ('pending', 'acknowledged')",
                [
                    SeaValue::from(reconcile_reason.to_string()),
                    SeaValue::from(now_ms),
                    SeaValue::from(instance_id.to_string()),
                    SeaValue::from(req.attention_ref.clone()),
                ],
            ))
            .await
            .context("reconcile orphaned attention request")?;

            next_offset += 1;
            let resolve_source = SessionEventSource {
                kind: SessionEventSourceKind::Server,
                provider_id: req.source.provider_id.clone(),
                provenance: SessionEventProvenance::Observed,
            };
            let resolve_detail = SessionEventDetail::AttentionResolved {
                attention_ref: req.attention_ref.clone(),
                status: SessionAttentionStatus::Resolved,
                reason: Some(reconcile_reason.to_string()),
            };
            let resolve_event_id = uuid::Uuid::new_v4().to_string();
            let resolve_hash = compute_event_content_hash(
                agent_id,
                session_id,
                instance_id,
                SessionEventType::AttentionResolved,
                &resolve_source,
                execution_ref,
                occurred_at_ms,
                &resolve_detail,
            )?;
            let source_json = serde_json::to_string(&resolve_source)?;
            let detail_json = serde_json::to_string(&resolve_detail)?;
            txn.execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT INTO session_events \
                 (offset, event_id, content_hash, agent_id, session_id, instance_id, project_id, \
                  event_type, source_json, source_epoch, source_sequence, execution_ref, \
                  correlation_id, causation_id, occurred_at_ms, recorded_at_ms, source_gap_before, detail_json) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, NULL, ?10, NULL, ?11, ?12, ?13, 0, ?14)",
                [
                    SeaValue::from(next_offset),
                    SeaValue::from(resolve_event_id.clone()),
                    SeaValue::from(resolve_hash.clone()),
                    SeaValue::from(agent_id.to_string()),
                    SeaValue::from(session_id.to_string()),
                    SeaValue::from(instance_id.to_string()),
                    SeaValue::from(project_id.map(str::to_string).or(req.project_id)),
                    SeaValue::from(SessionEventType::AttentionResolved.as_str().to_string()),
                    SeaValue::from(source_json),
                    SeaValue::from(execution_ref.map(str::to_string)),
                    SeaValue::from(Some(causation_event_id.to_string())),
                    SeaValue::from(occurred_at_ms),
                    SeaValue::from(now_ms),
                    SeaValue::from(detail_json),
                ],
            ))
            .await
            .context("insert reconciled attention.resolved event")?;

            txn.execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT INTO session_event_dedup_receipts (event_id, content_hash, offset, recorded_at_ms) \
                 VALUES (?1, ?2, ?3, ?4)",
                [
                    SeaValue::from(resolve_event_id),
                    SeaValue::from(resolve_hash),
                    SeaValue::from(next_offset),
                    SeaValue::from(now_ms),
                ],
            ))
            .await
            .context("insert reconciled attention.resolved dedup receipt")?;
        }

        if next_offset > base_offset {
            txn.execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "UPDATE session_event_store_meta SET high_watermark_offset = ?1 WHERE singleton_key = 'store'",
                [SeaValue::from(next_offset)],
            ))
            .await
            .context("advance high_watermark_offset after orphan reconciliation")?;
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn upsert_execution_on(
        txn: &impl ConnectionTrait,
        agent_id: &str,
        session_id: &str,
        instance_id: &str,
        project_id: Option<&str>,
        lifecycle: &str,
        execution: SessionExecutionState,
        execution_ref: Option<&str>,
        provider_id: Option<&str>,
        provenance: SessionEventProvenance,
        updated_at_ms: i64,
        meaningful_at_ms: i64,
    ) -> Result<()> {
        let exec_str = serde_plain_enum(&execution)?;
        let prov_str = serde_plain_enum(&provenance)?;
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO session_execution_projections \
             (instance_id, agent_id, session_id, project_id, lifecycle, execution, execution_ref, \
              provider_id, provenance, updated_at_ms, last_meaningful_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
             ON CONFLICT(instance_id) DO UPDATE SET \
               project_id = COALESCE(excluded.project_id, session_execution_projections.project_id), \
               lifecycle = CASE WHEN session_execution_projections.lifecycle = 'terminated' \
                                THEN 'terminated' ELSE excluded.lifecycle END, \
               execution = excluded.execution, \
               execution_ref = COALESCE(excluded.execution_ref, session_execution_projections.execution_ref), \
               provider_id = COALESCE(excluded.provider_id, session_execution_projections.provider_id), \
               provenance = excluded.provenance, \
               updated_at_ms = excluded.updated_at_ms, \
               last_meaningful_at_ms = MAX(session_execution_projections.last_meaningful_at_ms, excluded.last_meaningful_at_ms)",
            [
                SeaValue::from(instance_id.to_string()),
                SeaValue::from(agent_id.to_string()),
                SeaValue::from(session_id.to_string()),
                SeaValue::from(project_id.map(str::to_string)),
                SeaValue::from(lifecycle.to_string()),
                SeaValue::from(exec_str),
                SeaValue::from(execution_ref.map(str::to_string)),
                SeaValue::from(provider_id.map(str::to_string)),
                SeaValue::from(prov_str),
                SeaValue::from(updated_at_ms),
                SeaValue::from(meaningful_at_ms),
            ],
        ))
        .await
        .context("upsert session_execution_projections")?;
        Ok(())
    }

    async fn lookup_stored_instance_project(&self, instance_id: &str) -> Result<Option<String>> {
        let row = self
            .db
            .connection()
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT project_id FROM session_execution_projections WHERE instance_id = ?1 \
                 UNION ALL \
                 SELECT project_id FROM session_attention_requests WHERE instance_id = ?1 AND project_id IS NOT NULL \
                 LIMIT 1",
                [SeaValue::from(instance_id.to_string())],
            ))
            .await
            .context("lookup stored project_id for instance")?;
        Ok(row.and_then(|r| r.try_get::<Option<String>>("", "project_id").ok().flatten()))
    }

    /// Synchronize durable Project membership change onto open attention and
    /// active execution rows for the exact current Session incarnation (#5658).
    pub async fn sync_instance_project_membership(
        &self,
        session_id: &str,
        instance_id: &str,
        project_id: Option<&str>,
    ) -> Result<()> {
        self.ensure_ready().await?;
        if instance_id.trim().is_empty() {
            return Ok(());
        }
        let conn = self.db.connection();
        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE session_attention_requests SET project_id = ?1 \
             WHERE session_id = ?2 AND instance_id = ?3 AND status IN ('pending', 'acknowledged')",
            [
                SeaValue::from(project_id.map(str::to_string)),
                SeaValue::from(session_id.to_string()),
                SeaValue::from(instance_id.to_string()),
            ],
        ))
        .await
        .context("sync project_id on open attention requests")?;
        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE session_execution_projections SET project_id = ?1 \
             WHERE session_id = ?2 AND instance_id = ?3 AND lifecycle = 'active'",
            [
                SeaValue::from(project_id.map(str::to_string)),
                SeaValue::from(session_id.to_string()),
                SeaValue::from(instance_id.to_string()),
            ],
        ))
        .await
        .context("sync project_id on active execution projection")?;
        self.notify.notify_waiters();
        Ok(())
    }

    /// Server-side lifecycle hook: cancel obsolete open attention requests when
    /// a Session incarnation is confirmed terminated (#5658 SC-03).
    pub async fn record_instance_terminated(
        &self,
        agent_id: &str,
        session_id: &str,
        session_name: &str,
        instance_id: &str,
        session_registry: &SessionRegistry,
        now_ms: i64,
    ) -> Result<()> {
        if instance_id.trim().is_empty() {
            return Ok(());
        }
        let (server_instance_id, native_session_id, effective_name) =
            match decode_session_id(session_id) {
                Ok(DecodedSessionId::Scoped(identity)) => {
                    let effective = if session_name.trim().is_empty() {
                        identity.native_session_id.clone()
                    } else {
                        session_name.to_string()
                    };
                    (
                        Some(identity.server_instance_id),
                        Some(identity.native_session_id),
                        effective,
                    )
                }
                Ok(DecodedSessionId::Legacy(route)) => (None, None, route.session_name),
                Err(_) => (None, None, session_name.to_string()),
            };
        if effective_name.trim().is_empty() {
            return Ok(());
        }
        let event_id = format!("srv-terminated-{instance_id}");
        let payload = AgentSessionEventPublishPayload {
            event_id,
            agent_id: agent_id.to_string(),
            session_name: effective_name,
            instance_id: instance_id.to_string(),
            server_instance_id,
            native_session_id,
            event_type: SessionEventType::SessionTerminated,
            source: SessionEventSource {
                kind: SessionEventSourceKind::Runtime,
                provider_id: None,
                provenance: SessionEventProvenance::Observed,
            },
            source_epoch: None,
            source_sequence: None,
            execution_ref: None,
            correlation_id: None,
            causation_id: None,
            occurred_at_ms: now_ms,
            detail: SessionEventDetail::Lifecycle {
                status: SessionLifecycleState::Terminated,
                reason: Some("session_terminated".to_string()),
            },
            source_gap_before: false,
        };
        let _ = self
            .publish_agent_event(agent_id, payload, session_registry, now_ms)
            .await?;
        Ok(())
    }

    /// Cancel any open attention or active execution rows from older incarnations
    /// sharing `session_id` when a newer `current_instance_id` replaces them (#5658 SC-03).
    pub async fn cancel_replaced_session_instances(
        &self,
        agent_id: &str,
        session_id: &str,
        session_name: &str,
        current_instance_id: &str,
        session_registry: &SessionRegistry,
        now_ms: i64,
    ) -> Result<()> {
        self.ensure_ready().await?;
        if current_instance_id.trim().is_empty() {
            return Ok(());
        }
        let stale_rows = self
            .db
            .connection()
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT DISTINCT instance_id FROM ( \
                   SELECT instance_id FROM session_attention_requests \
                   WHERE session_id = ?1 AND instance_id != ?2 AND status IN ('pending', 'acknowledged') \
                   UNION \
                   SELECT instance_id FROM session_execution_projections \
                   WHERE session_id = ?1 AND instance_id != ?2 AND lifecycle = 'active' \
                 )",
                [
                    SeaValue::from(session_id.to_string()),
                    SeaValue::from(current_instance_id.to_string()),
                ],
            ))
            .await
            .context("query stale replaced session instances")?;
        for row in stale_rows {
            let old_instance: String = row.try_get("", "instance_id")?;
            self.record_instance_terminated(
                agent_id,
                session_id,
                session_name,
                &old_instance,
                session_registry,
                now_ms,
            )
            .await?;
        }
        Ok(())
    }

    /// Server-side connectivity observation hook: records disconnect/reconnect
    /// without ever resolving open attention requests (#5658 SC-02, SC-04).
    pub async fn record_agent_connectivity_for_sessions(
        &self,
        agent_id: &str,
        status: SessionConnectivityState,
        episode_tag: &str,
        session_registry: &SessionRegistry,
        now_ms: i64,
    ) -> Result<()> {
        let sessions = session_registry.list_by_agent(agent_id).await;
        let event_type = match status {
            SessionConnectivityState::Online => SessionEventType::ConnectivityReconnected,
            SessionConnectivityState::Offline => SessionEventType::ConnectivityDisconnected,
            SessionConnectivityState::Degraded | SessionConnectivityState::Unknown => {
                SessionEventType::ConnectivityUnreachable
            }
        };
        for session in sessions {
            let Some(instance_id) = session.instance_id.as_deref() else {
                continue;
            };
            let payload = AgentSessionEventPublishPayload {
                event_id: format!("srv-conn-{agent_id}-{instance_id}-{episode_tag}"),
                agent_id: agent_id.to_string(),
                session_name: session.session_name.clone(),
                instance_id: instance_id.to_string(),
                server_instance_id: session.server_instance_id.clone(),
                native_session_id: session.native_session_id.clone(),
                event_type,
                source: SessionEventSource {
                    kind: SessionEventSourceKind::Server,
                    provider_id: None,
                    provenance: SessionEventProvenance::Observed,
                },
                source_epoch: None,
                source_sequence: None,
                execution_ref: None,
                correlation_id: None,
                causation_id: None,
                occurred_at_ms: now_ms,
                detail: SessionEventDetail::Connectivity {
                    status,
                    reason: Some(episode_tag.to_string()),
                },
                source_gap_before: false,
            };
            let _ = self
                .publish_agent_event(agent_id, payload, session_registry, now_ms)
                .await?;
        }
        Ok(())
    }

    /// Bounded historical query + consistent open-attention/execution snapshot (#5581, #5658).
    pub async fn list_events_and_snapshot(
        &self,
        acl: &EventAclScope,
        query: &ClientSessionEventListPayload,
        agent_registry: &AgentRegistry,
    ) -> Result<ClientSessionEventListResponse> {
        self.ensure_ready().await?;
        let meta = Self::read_meta_on(self.db.connection()).await?;

        if !acl.validate_requested_projects(&query.project_ids)
            || !acl.validate_requested_agents(&query.agent_ids)
        {
            return Ok(error_list_response(
                &meta,
                SessionEventErrorCode::Unauthorized,
                "requested filter exceeds caller authorization",
            ));
        }

        if let Some(expected_epoch) = query.expected_store_epoch.as_deref() {
            if !expected_epoch.is_empty() && expected_epoch != meta.store_epoch {
                self.metrics
                    .expired_cursor_rejections
                    .fetch_add(1, Ordering::Relaxed);
                return Ok(error_list_response(
                    &meta,
                    SessionEventErrorCode::StoreEpochMismatch,
                    "event store epoch changed; reset consumer snapshot and cursor",
                ));
            }
        }

        let after_offset = match query.after_offset.as_deref() {
            None | Some("") => 0_i64,
            Some(raw) => match raw.parse::<i64>() {
                Ok(parsed) if parsed >= 0 => parsed,
                _ => {
                    return Ok(error_list_response(
                        &meta,
                        SessionEventErrorCode::InvalidCursor,
                        "after_offset must be a non-negative decimal integer",
                    ));
                }
            },
        };

        if after_offset > 0 && after_offset < meta.pruned_through_offset {
            self.metrics
                .expired_cursor_rejections
                .fetch_add(1, Ordering::Relaxed);
            return Ok(error_list_response(
                &meta,
                SessionEventErrorCode::OffsetExpired,
                "cursor precedes retention floor; reset from snapshot watermark",
            ));
        }

        let limit = query
            .limit
            .unwrap_or(DEFAULT_EVENT_QUERY_LIMIT)
            .min(MAX_EVENT_QUERY_LIMIT);

        // Single consistent read transaction so snapshot + scanned_through_offset agree.
        let txn = self
            .db
            .connection()
            .begin()
            .await
            .context("begin consistent event read")?;
        let tx_meta = Self::read_meta_on(&txn).await?;

        let (events, scanned_through) = if limit == 0 {
            (Vec::new(), after_offset.max(tx_meta.high_watermark_offset))
        } else {
            Self::scan_events_batch_on(
                &txn,
                acl,
                query,
                after_offset,
                limit,
                tx_meta.high_watermark_offset,
            )
            .await?
        };

        let (open_attention, execution_states, project_attention_counts) = if query.include_snapshot
        {
            Self::read_snapshot_on(&txn, acl, query, agent_registry).await?
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        txn.commit().await.ok();

        Ok(ClientSessionEventListResponse {
            ok: true,
            store_epoch: tx_meta.store_epoch,
            retention_floor_offset: tx_meta.pruned_through_offset.to_string(),
            high_watermark_offset: tx_meta.high_watermark_offset.to_string(),
            scanned_through_offset: scanned_through.to_string(),
            events,
            open_attention,
            execution_states,
            project_attention_counts,
            error_code: None,
            error: None,
        })
    }

    async fn scan_events_batch_on(
        conn: &impl ConnectionTrait,
        acl: &EventAclScope,
        query: &ClientSessionEventListPayload,
        after_offset: i64,
        limit: u32,
        high_watermark: i64,
    ) -> Result<(Vec<SessionEventRecord>, i64)> {
        let scan_cap = (u64::from(limit) * 4).clamp(100, 1000);
        let rows = conn
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT offset, event_id, agent_id, session_id, instance_id, project_id, \
                        event_type, source_json, source_epoch, source_sequence, execution_ref, \
                        correlation_id, causation_id, occurred_at_ms, recorded_at_ms, \
                        source_gap_before, detail_json \
                 FROM session_events \
                 WHERE offset > ?1 AND offset <= ?2 \
                 ORDER BY offset ASC \
                 LIMIT ?3",
                [
                    SeaValue::from(after_offset),
                    SeaValue::from(high_watermark),
                    SeaValue::from(i64::try_from(scan_cap).unwrap_or(1000)),
                ],
            ))
            .await
            .context("scan session_events batch")?;

        if rows.is_empty() {
            return Ok((Vec::new(), high_watermark.max(after_offset)));
        }

        let mut matched = Vec::new();
        let mut scanned_through = after_offset;
        for row in rows {
            let offset: i64 = row.try_get("", "offset")?;
            scanned_through = offset;
            let record = parse_event_row(&row, offset)?;
            if event_matches_filters(&record, acl, query) {
                matched.push(record);
                if u32::try_from(matched.len()).unwrap_or(u32::MAX) >= limit {
                    break;
                }
            }
        }
        Ok((matched, scanned_through))
    }

    async fn read_snapshot_on(
        conn: &impl ConnectionTrait,
        acl: &EventAclScope,
        query: &ClientSessionEventListPayload,
        agent_registry: &AgentRegistry,
    ) -> Result<(
        Vec<SessionAttentionRequest>,
        Vec<SessionExecutionProjection>,
        Vec<ProjectAttentionCount>,
    )> {
        let attention_rows = conn
            .query_all_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT instance_id, attention_ref, agent_id, session_id, project_id, execution_ref, \
                        source_json, reason, severity, title, summary, reference, revision, \
                        created_at_ms, updated_at_ms, status, resolution_reason \
                 FROM session_attention_requests \
                 WHERE status IN ('pending', 'acknowledged') \
                 ORDER BY created_at_ms ASC, attention_ref ASC"
                    .to_string(),
            ))
            .await
            .context("query open session_attention_requests")?;

        let mut all_authorized_open = Vec::new();
        let mut filtered_open = Vec::new();
        for row in attention_rows {
            let req = parse_attention_row(&row)?;
            if !acl.permits_project(req.project_id.as_deref()) || !acl.permits_agent(&req.agent_id)
            {
                continue;
            }
            all_authorized_open.push(req.clone());
            if attention_matches_filters(&req, query) {
                filtered_open.push(req);
            }
        }

        // Compute authorized distinct-session counts per project scope (#5658).
        let mut by_project: BTreeMap<Option<String>, (BTreeSet<String>, u32)> = BTreeMap::new();
        for req in &all_authorized_open {
            let entry = by_project
                .entry(req.project_id.clone())
                .or_insert_with(|| (BTreeSet::new(), 0));
            entry.0.insert(req.session_id.clone());
            entry.1 += 1;
        }
        let project_counts = by_project
            .into_iter()
            .map(|(project_id, (sessions, requests))| ProjectAttentionCount {
                project_id,
                distinct_session_count: u32::try_from(sessions.len()).unwrap_or(u32::MAX),
                open_request_count: requests,
            })
            .collect();

        let agents = agent_registry.list().await;
        let online_agents: BTreeSet<String> = agents
            .into_iter()
            .filter(|a| a.status == AgentStatus::Online)
            .map(|a| a.agent_id)
            .collect();

        let exec_rows = conn
            .query_all_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT instance_id, agent_id, session_id, project_id, execution, execution_ref, \
                        provider_id, provenance, updated_at_ms, last_meaningful_at_ms, \
                        binding_provider_id, binding_state, binding_conversation_id, binding_storage_scope_id, \
                        last_verified_conversation_id, last_verified_storage_scope_id, \
                        binding_runtime_instance_id, binding_activity, binding_waiting_reason, \
                        binding_reason, binding_control_mode, binding_freshness, binding_updated_at_ms \
                 FROM session_execution_projections \
                 WHERE lifecycle = 'active'"
                    .to_string(),
            ))
            .await
            .context("query active session_execution_projections")?;

        let mut executions = Vec::new();
        for row in exec_rows {
            let mut proj = parse_execution_row(&row)?;
            if !acl.permits_project(proj.project_id.as_deref())
                || !acl.permits_agent(&proj.agent_id)
            {
                continue;
            }
            if !execution_matches_filters(&proj, query) {
                continue;
            }
            // Offline Agents cannot verify live execution state (#5658 SC-02):
            // project Unknown while offline, without erasing open attention.
            if !online_agents.contains(&proj.agent_id) {
                proj.execution = SessionExecutionState::Unknown;
                if let Some(ref mut binding) = proj.coding_agent_binding {
                    binding.freshness = "stale".to_string();
                }
            }
            executions.push(proj);
        }

        Ok((filtered_open, executions, project_counts))
    }

    /// Revision- and instance-fenced attention action (#5658 SC-03, SC-06).
    pub async fn act_on_attention(
        &self,
        acl: &EventAclScope,
        payload: ClientSessionAttentionActPayload,
        agent_registry: &AgentRegistry,
        session_registry: &SessionRegistry,
        now_ms: i64,
    ) -> Result<ClientSessionAttentionActResponse> {
        self.ensure_ready().await?;
        let txn = self
            .db
            .connection()
            .begin()
            .await
            .context("begin attention action transaction")?;

        let row = txn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT instance_id, attention_ref, agent_id, session_id, project_id, execution_ref, \
                        source_json, reason, severity, title, summary, reference, revision, \
                        created_at_ms, updated_at_ms, status, resolution_reason \
                 FROM session_attention_requests \
                 WHERE session_id = ?1 AND attention_ref = ?2 \
                 ORDER BY revision DESC LIMIT 1",
                [
                    SeaValue::from(payload.session_id.clone()),
                    SeaValue::from(payload.attention_ref.clone()),
                ],
            ))
            .await
            .context("lookup attention request for action")?;

        let Some(row) = row else {
            txn.rollback().await.ok();
            return Ok(refused_act(
                None,
                SessionEventErrorCode::NotFound,
                "attention request not found",
            ));
        };

        let existing = parse_attention_row(&row)?;

        // Enforce ACL before revealing instance/revision mismatches across projects or agents!
        if !acl.permits_project(existing.project_id.as_deref())
            || !acl.permits_agent(&existing.agent_id)
        {
            txn.rollback().await.ok();
            return Ok(refused_act(
                None,
                SessionEventErrorCode::Unauthorized,
                "caller is not authorized for this Session's Project or Agent",
            ));
        }
        if let Some(expected_proj) = payload.expected_project_id.as_deref() {
            if existing.project_id.as_deref() != Some(expected_proj) {
                txn.rollback().await.ok();
                return Ok(refused_act(
                    Some(existing.revision),
                    SessionEventErrorCode::Unauthorized,
                    "expected_project_id does not match request's Project binding",
                ));
            }
        }
        if existing.instance_id != payload.expected_instance_id {
            txn.rollback().await.ok();
            return Ok(refused_act(
                Some(existing.revision),
                SessionEventErrorCode::StaleInstance,
                "expected_instance_id does not match owning Session incarnation",
            ));
        }
        if let Some(live) = session_registry.get(&payload.session_id).await {
            if live
                .instance_id
                .as_deref()
                .is_some_and(|live_inst| live_inst != payload.expected_instance_id)
            {
                txn.rollback().await.ok();
                return Ok(refused_act(
                    Some(existing.revision),
                    SessionEventErrorCode::StaleInstance,
                    "Session incarnation has been replaced",
                ));
            }
        }
        if existing.revision != payload.expected_revision {
            txn.rollback().await.ok();
            return Ok(refused_act(
                Some(existing.revision),
                SessionEventErrorCode::StaleRevision,
                "expected_revision is stale",
            ));
        }
        if !existing.status.is_open() {
            txn.rollback().await.ok();
            return Ok(refused_act(
                Some(existing.revision),
                SessionEventErrorCode::StaleRevision,
                "attention request is already terminal",
            ));
        }

        match payload.action {
            SessionAttentionAction::Acknowledge => {
                // Acknowledge is optional read state — never resolves (#5658 SC-03)!
                let next_rev = if existing.status == SessionAttentionStatus::Acknowledged {
                    existing.revision
                } else {
                    existing.revision + 1
                };
                txn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "UPDATE session_attention_requests \
                     SET status = 'acknowledged', revision = ?1, updated_at_ms = ?2 \
                     WHERE instance_id = ?3 AND attention_ref = ?4",
                    [
                        SeaValue::from(i64::try_from(next_rev).unwrap_or(1)),
                        SeaValue::from(now_ms),
                        SeaValue::from(existing.instance_id.clone()),
                        SeaValue::from(existing.attention_ref.clone()),
                    ],
                ))
                .await
                .context("acknowledge attention request")?;
                txn.commit().await.context("commit acknowledge")?;
                let mut updated = existing;
                updated.status = SessionAttentionStatus::Acknowledged;
                updated.revision = next_rev;
                updated.updated_at_ms = now_ms;
                self.notify.notify_waiters();
                Ok(ClientSessionAttentionActResponse {
                    ok: true,
                    request: Some(updated),
                    current_revision: Some(next_rev),
                    error_code: None,
                    error: None,
                })
            }
            SessionAttentionAction::Dismiss { .. } => {
                // Fenced user dismissal (#5830 SC-04): allows authenticated
                // callers with Session ACL to dismiss a manually handled or
                // stale attention request without granting provider/runtime
                // `SourceConfirmResolve` authority.
                txn.rollback().await.ok();

                let resolution_reason = "user_dismissed".to_string();
                let (session_name, server_instance_id, native_session_id) =
                    match decode_session_id(&existing.session_id) {
                        Ok(DecodedSessionId::Legacy(route)) => (route.session_name, None, None),
                        Ok(DecodedSessionId::Scoped(identity)) => {
                            let display_name = session_registry
                                .get(&existing.session_id)
                                .await
                                .map(|s| s.session_name)
                                .unwrap_or_else(|| identity.native_session_id.clone());
                            (
                                display_name,
                                Some(identity.server_instance_id),
                                Some(identity.native_session_id),
                            )
                        }
                        Err(_) => (
                            existing
                                .session_id
                                .split_once(':')
                                .map_or(existing.session_id.as_str(), |(_, name)| name)
                                .to_string(),
                            None,
                            None,
                        ),
                    };
                let publish = AgentSessionEventPublishPayload {
                    event_id: uuid::Uuid::new_v4().to_string(),
                    agent_id: existing.agent_id.clone(),
                    session_name,
                    instance_id: existing.instance_id.clone(),
                    server_instance_id,
                    native_session_id,
                    event_type: SessionEventType::AttentionResolved,
                    source: SessionEventSource {
                        kind: SessionEventSourceKind::Server,
                        provider_id: existing.source.provider_id.clone(),
                        provenance: SessionEventProvenance::Observed,
                    },
                    source_epoch: None,
                    source_sequence: None,
                    execution_ref: existing.execution_ref.clone(),
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: now_ms,
                    detail: SessionEventDetail::AttentionResolved {
                        attention_ref: existing.attention_ref.clone(),
                        status: SessionAttentionStatus::Resolved,
                        reason: Some(resolution_reason.clone()),
                    },
                    source_gap_before: false,
                };
                let receipt = self
                    .publish_agent_event(&existing.agent_id, publish, session_registry, now_ms)
                    .await?;
                if !receipt.accepted {
                    return Ok(refused_act(
                        Some(existing.revision),
                        receipt
                            .error_code
                            .unwrap_or(SessionEventErrorCode::StorageUnavailable),
                        receipt
                            .error
                            .as_deref()
                            .unwrap_or("failed to commit dismissal"),
                    ));
                }

                let mut updated = existing;
                updated.status = SessionAttentionStatus::Resolved;
                updated.resolution_reason = Some(resolution_reason);
                updated.revision += 1;
                updated.updated_at_ms = now_ms;
                Ok(ClientSessionAttentionActResponse {
                    ok: true,
                    current_revision: Some(updated.revision),
                    request: Some(updated),
                    error_code: None,
                    error: None,
                })
            }
            SessionAttentionAction::SourceConfirmResolve { ref reason }
            | SessionAttentionAction::SourceConfirmCancel { ref reason } => {
                // Viewing or ordinary client UI calls without source authority
                // can NEVER resolve a request (#5658 Domain & SC-03/SC-06).
                let Some(authority) = payload.authority else {
                    txn.rollback().await.ok();
                    return Ok(refused_act(
                        Some(existing.revision),
                        SessionEventErrorCode::SourceConfirmationRequired,
                        "only authoritative source confirmation may resolve or cancel an attention request",
                    ));
                };
                if existing.source.kind == SessionEventSourceKind::Provider {
                    let agent_online = agent_registry
                        .get(&existing.agent_id)
                        .await
                        .is_some_and(|agent| agent.status == AgentStatus::Online);
                    if !agent_online && authority != SessionEventSourceKind::Runtime {
                        txn.rollback().await.ok();
                        return Ok(refused_act(
                            Some(existing.revision),
                            SessionEventErrorCode::AgentOffline,
                            "owning Agent is offline; request retained until source reconnects",
                        ));
                    }
                }
                txn.rollback().await.ok();

                let is_cancel = matches!(
                    payload.action,
                    SessionAttentionAction::SourceConfirmCancel { .. }
                );
                let terminal_status = if is_cancel {
                    SessionAttentionStatus::Cancelled
                } else {
                    SessionAttentionStatus::Resolved
                };
                let sanitized_reason = reason
                    .as_deref()
                    .map(|r| redact_and_bound_text(r, ATTENTION_REFERENCE_MAX_CHARS));

                // Emit through the canonical event transaction so the event log
                // and open-request projection advance together!
                let (session_name, server_instance_id, native_session_id) =
                    match decode_session_id(&existing.session_id) {
                        Ok(DecodedSessionId::Legacy(route)) => (route.session_name, None, None),
                        Ok(DecodedSessionId::Scoped(identity)) => {
                            let display_name = session_registry
                                .get(&existing.session_id)
                                .await
                                .map(|s| s.session_name)
                                .unwrap_or_else(|| identity.native_session_id.clone());
                            (
                                display_name,
                                Some(identity.server_instance_id),
                                Some(identity.native_session_id),
                            )
                        }
                        Err(_) => (
                            existing
                                .session_id
                                .split_once(':')
                                .map_or(existing.session_id.as_str(), |(_, name)| name)
                                .to_string(),
                            None,
                            None,
                        ),
                    };
                let publish = AgentSessionEventPublishPayload {
                    event_id: uuid::Uuid::new_v4().to_string(),
                    agent_id: existing.agent_id.clone(),
                    session_name,
                    instance_id: existing.instance_id.clone(),
                    server_instance_id,
                    native_session_id,
                    event_type: SessionEventType::AttentionResolved,
                    source: SessionEventSource {
                        kind: authority,
                        provider_id: existing.source.provider_id.clone(),
                        provenance: existing.source.provenance,
                    },
                    source_epoch: None,
                    source_sequence: None,
                    execution_ref: existing.execution_ref.clone(),
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: now_ms,
                    detail: SessionEventDetail::AttentionResolved {
                        attention_ref: existing.attention_ref.clone(),
                        status: terminal_status,
                        reason: sanitized_reason.clone(),
                    },
                    source_gap_before: false,
                };
                let receipt = self
                    .publish_agent_event(&existing.agent_id, publish, session_registry, now_ms)
                    .await?;
                if !receipt.accepted {
                    return Ok(refused_act(
                        Some(existing.revision),
                        receipt
                            .error_code
                            .unwrap_or(SessionEventErrorCode::StorageUnavailable),
                        receipt
                            .error
                            .as_deref()
                            .unwrap_or("failed to commit resolution"),
                    ));
                }

                let mut updated = existing;
                updated.status = terminal_status;
                updated.resolution_reason = sanitized_reason;
                updated.revision += 1;
                updated.updated_at_ms = now_ms;
                Ok(ClientSessionAttentionActResponse {
                    ok: true,
                    current_revision: Some(updated.revision),
                    request: Some(updated),
                    error_code: None,
                    error: None,
                })
            }
        }
    }

    /// Prune expired event-log rows and 7-day dedup receipts while preserving
    /// durable `pruned_through_offset` and open `session_attention_requests` (#5581 SC-05, #5658 SC-04).
    pub async fn prune_retained_events(&self, now_ms: i64, batch_limit: u32) -> Result<u64> {
        self.ensure_ready().await?;
        let txn = self
            .db
            .connection()
            .begin()
            .await
            .context("begin event retention cleanup")?;
        let meta = Self::read_meta_on(&txn).await?;
        let retention_ms = i64::from(meta.retention_hours) * 3600 * 1000;
        let event_cutoff_ms = now_ms.saturating_sub(retention_ms);
        let dedup_cutoff_ms = now_ms.saturating_sub(DEDUP_RECEIPT_RETENTION_MS);
        let cap = i64::from(batch_limit.clamp(1, 2000));

        let expired_max = txn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT MAX(offset) AS max_offset, COUNT(*) AS cnt FROM ( \
                   SELECT offset FROM session_events \
                   WHERE recorded_at_ms < ?1 \
                   ORDER BY offset ASC LIMIT ?2 \
                 )",
                [SeaValue::from(event_cutoff_ms), SeaValue::from(cap)],
            ))
            .await
            .context("select expired session_events")?;

        let mut deleted_events = 0_u64;
        if let Some(row) = expired_max {
            let max_offset: Option<i64> = row.try_get("", "max_offset")?;
            if let Some(floor) = max_offset {
                let res = txn
                    .execute_raw(Statement::from_sql_and_values(
                        DbBackend::Sqlite,
                        "DELETE FROM session_events WHERE offset <= ?1",
                        [SeaValue::from(floor)],
                    ))
                    .await
                    .context("delete expired session_events")?;
                deleted_events = res.rows_affected();
                let next_floor = meta.pruned_through_offset.max(floor);
                txn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "UPDATE session_event_store_meta SET pruned_through_offset = ?1 \
                     WHERE singleton_key = 'store'",
                    [SeaValue::from(next_floor)],
                ))
                .await
                .context("advance pruned_through_offset")?;
            }
        }

        let res_dedup = txn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "DELETE FROM session_event_dedup_receipts WHERE recorded_at_ms < ?1",
                [SeaValue::from(dedup_cutoff_ms)],
            ))
            .await
            .context("prune expired dedup receipts")?;
        if res_dedup.rows_affected() > 0 || meta.dedup_pruned_before_ms > 0 {
            let next_dedup_horizon = meta.dedup_pruned_before_ms.max(dedup_cutoff_ms);
            txn.execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "UPDATE session_event_store_meta SET dedup_pruned_before_ms = ?1 \
                 WHERE singleton_key = 'store'",
                [SeaValue::from(next_dedup_horizon)],
            ))
            .await
            .context("advance dedup_pruned_before_ms")?;
        }

        // Terminal resolved/cancelled attention rows older than retention can be pruned,
        // while open ('pending', 'acknowledged') requests are NEVER pruned by retention!
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM session_attention_requests \
             WHERE status IN ('resolved', 'cancelled') AND updated_at_ms < ?1",
            [SeaValue::from(event_cutoff_ms)],
        ))
        .await
        .context("prune old terminal attention receipts")?;

        txn.commit().await.context("commit retention cleanup")?;
        self.metrics.retention_runs.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .retention_pruned_events
            .fetch_add(deleted_events, Ordering::Relaxed);
        if deleted_events > 0 {
            self.notify.notify_waiters();
        }
        Ok(deleted_events)
    }

    // ── Durable Subscriptions, Exclusive Lease Fencing & Cumulative ACK (#5581 SC-04) ──

    /// Dispatch a typed `server.session.event.subscribe` action against SQLite.
    pub async fn handle_subscription_action(
        &self,
        acl: &EventAclScope,
        action: SessionEventSubscriptionAction,
        now_ms: i64,
    ) -> Result<ClientSessionEventSubscribeResponse> {
        self.ensure_ready().await?;
        match action {
            SessionEventSubscriptionAction::Create {
                name,
                filter,
                start_position,
            } => {
                self.create_subscription(acl, &name, filter, start_position, now_ms)
                    .await
            }
            SessionEventSubscriptionAction::Get { subscription_id } => {
                self.get_subscription(acl, &subscription_id).await
            }
            SessionEventSubscriptionAction::List => self.list_subscriptions(acl).await,
            SessionEventSubscriptionAction::Delete { subscription_id } => {
                self.delete_subscription(acl, &subscription_id).await
            }
            SessionEventSubscriptionAction::Reset {
                subscription_id,
                filter,
                expected_filter_revision,
                start_position,
            } => {
                self.reset_subscription(
                    acl,
                    &subscription_id,
                    filter,
                    expected_filter_revision,
                    start_position,
                    now_ms,
                )
                .await
            }
        }
    }

    fn resolve_start_cursor(
        meta: &StoreMeta,
        start_position: &SessionEventStartPosition,
    ) -> std::result::Result<i64, (SessionEventErrorCode, &'static str)> {
        match start_position {
            SessionEventStartPosition::Latest => Ok(meta.high_watermark_offset),
            SessionEventStartPosition::Earliest => Ok(meta.pruned_through_offset),
            SessionEventStartPosition::AfterOffset { after_offset } => {
                let parsed = after_offset.parse::<i64>().map_err(|_| {
                    (
                        SessionEventErrorCode::InvalidCursor,
                        "after_offset must be a non-negative decimal integer",
                    )
                })?;
                if parsed < 0 {
                    return Err((
                        SessionEventErrorCode::InvalidCursor,
                        "after_offset must be a non-negative decimal integer",
                    ));
                }
                if parsed > 0 && parsed < meta.pruned_through_offset {
                    return Err((
                        SessionEventErrorCode::OffsetExpired,
                        "after_offset precedes retention floor",
                    ));
                }
                Ok(parsed)
            }
        }
    }

    /// Create an owner-scoped durable subscription backed by `event_subscriptions`
    /// and `event_consumer_offsets` (#5581 SC-04).
    pub async fn create_subscription(
        &self,
        acl: &EventAclScope,
        name: &str,
        filter: SessionEventFilter,
        start_position: SessionEventStartPosition,
        now_ms: i64,
    ) -> Result<ClientSessionEventSubscribeResponse> {
        self.ensure_ready().await?;
        let trimmed_name = redact_and_bound_text(name, SUBSCRIPTION_NAME_MAX_CHARS);
        let txn = self
            .db
            .connection()
            .begin()
            .await
            .context("begin create subscription")?;
        let meta = Self::read_meta_on(&txn).await?;

        if trimmed_name.is_empty() {
            txn.rollback().await.ok();
            return Ok(error_subscribe_response(
                &meta,
                SessionEventErrorCode::InvalidPayload,
                "subscription name is required",
            ));
        }
        if !acl.validate_requested_projects(&filter.project_ids)
            || !acl.validate_requested_agents(&filter.agent_ids)
        {
            txn.rollback().await.ok();
            return Ok(error_subscribe_response(
                &meta,
                SessionEventErrorCode::Unauthorized,
                "subscription filter exceeds caller authorization",
            ));
        }

        let count_row = txn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT COUNT(*) AS cnt FROM event_subscriptions WHERE owner_principal_id = ?1",
                [SeaValue::from(acl.principal_id().to_string())],
            ))
            .await
            .context("count principal subscriptions")?;
        let existing_count = usize::try_from(
            count_row
                .and_then(|r| r.try_get::<i64>("", "cnt").ok())
                .unwrap_or(0)
                .max(0),
        )
        .unwrap_or(usize::MAX);
        if existing_count >= MAX_SUBSCRIPTIONS_PER_PRINCIPAL {
            txn.rollback().await.ok();
            return Ok(error_subscribe_response(
                &meta,
                SessionEventErrorCode::QuotaExceeded,
                "per-principal durable subscription quota exceeded",
            ));
        }

        let initial_cursor = match Self::resolve_start_cursor(&meta, &start_position) {
            Ok(c) => c,
            Err((code, msg)) => {
                if code == SessionEventErrorCode::OffsetExpired {
                    self.metrics
                        .expired_cursor_rejections
                        .fetch_add(1, Ordering::Relaxed);
                }
                txn.rollback().await.ok();
                return Ok(error_subscribe_response(&meta, code, msg));
            }
        };

        let subscription_id = uuid::Uuid::new_v4().to_string();
        let filter_json = serde_json::to_string(&filter)?;
        let start_json = serde_json::to_string(&start_position)?;

        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO event_subscriptions \
             (subscription_id, owner_principal_id, name, filter_revision, filter_json, enabled, \
              start_position_json, store_epoch, created_at_ms, updated_at_ms) \
             VALUES (?1, ?2, ?3, 1, ?4, 1, ?5, ?6, ?7, ?7)",
            [
                SeaValue::from(subscription_id.clone()),
                SeaValue::from(acl.principal_id().to_string()),
                SeaValue::from(trimmed_name.clone()),
                SeaValue::from(filter_json),
                SeaValue::from(start_json),
                SeaValue::from(meta.store_epoch.clone()),
                SeaValue::from(now_ms),
            ],
        ))
        .await
        .context("insert event_subscriptions row")?;

        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO event_consumer_offsets \
             (subscription_id, committed_offset, delivered_offset, lease_generation, updated_at_ms) \
             VALUES (?1, ?2, ?2, 0, ?3)",
            [
                SeaValue::from(subscription_id.clone()),
                SeaValue::from(initial_cursor),
                SeaValue::from(now_ms),
            ],
        ))
        .await
        .context("insert event_consumer_offsets row")?;

        txn.commit().await.context("commit create subscription")?;

        Ok(ClientSessionEventSubscribeResponse {
            ok: true,
            subscription: Some(SessionEventSubscription {
                subscription_id,
                owner_principal_id: acl.principal_id().to_string(),
                name: trimmed_name,
                filter_revision: 1,
                filter,
                enabled: true,
                start_position,
                committed_offset: initial_cursor.to_string(),
                delivered_offset: initial_cursor.to_string(),
                lease_generation: 0,
                store_epoch: meta.store_epoch.clone(),
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            }),
            subscriptions: Vec::new(),
            store_epoch: meta.store_epoch,
            retention_floor_offset: meta.pruned_through_offset.to_string(),
            high_watermark_offset: meta.high_watermark_offset.to_string(),
            error_code: None,
            error: None,
        })
    }

    pub async fn get_subscription(
        &self,
        acl: &EventAclScope,
        subscription_id: &str,
    ) -> Result<ClientSessionEventSubscribeResponse> {
        self.ensure_ready().await?;
        let conn = self.db.connection();
        let meta = Self::read_meta_on(conn).await?;
        let Some(sub) = Self::load_subscription_on(conn, subscription_id).await? else {
            return Ok(error_subscribe_response(
                &meta,
                SessionEventErrorCode::SubscriptionNotFound,
                "subscription not found",
            ));
        };
        if sub.owner_principal_id != acl.principal_id() {
            return Ok(error_subscribe_response(
                &meta,
                SessionEventErrorCode::Unauthorized,
                "caller does not own this subscription",
            ));
        }
        Ok(ClientSessionEventSubscribeResponse {
            ok: true,
            subscription: Some(sub),
            subscriptions: Vec::new(),
            store_epoch: meta.store_epoch,
            retention_floor_offset: meta.pruned_through_offset.to_string(),
            high_watermark_offset: meta.high_watermark_offset.to_string(),
            error_code: None,
            error: None,
        })
    }

    pub async fn list_subscriptions(
        &self,
        acl: &EventAclScope,
    ) -> Result<ClientSessionEventSubscribeResponse> {
        self.ensure_ready().await?;
        let conn = self.db.connection();
        let meta = Self::read_meta_on(conn).await?;
        let rows = conn
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT s.subscription_id, s.owner_principal_id, s.name, s.filter_revision, \
                        s.filter_json, s.enabled, s.start_position_json, s.store_epoch, \
                        s.created_at_ms, s.updated_at_ms, \
                        o.committed_offset, o.delivered_offset, o.lease_generation \
                 FROM event_subscriptions s \
                 JOIN event_consumer_offsets o ON o.subscription_id = s.subscription_id \
                 WHERE s.owner_principal_id = ?1 \
                 ORDER BY s.created_at_ms ASC, s.subscription_id ASC",
                [SeaValue::from(acl.principal_id().to_string())],
            ))
            .await
            .context("list event subscriptions")?;
        let mut subscriptions = Vec::with_capacity(rows.len());
        for row in rows {
            subscriptions.push(parse_subscription_row(&row)?);
        }
        Ok(ClientSessionEventSubscribeResponse {
            ok: true,
            subscription: None,
            subscriptions,
            store_epoch: meta.store_epoch,
            retention_floor_offset: meta.pruned_through_offset.to_string(),
            high_watermark_offset: meta.high_watermark_offset.to_string(),
            error_code: None,
            error: None,
        })
    }

    pub async fn delete_subscription(
        &self,
        acl: &EventAclScope,
        subscription_id: &str,
    ) -> Result<ClientSessionEventSubscribeResponse> {
        self.ensure_ready().await?;
        let txn = self
            .db
            .connection()
            .begin()
            .await
            .context("begin delete subscription")?;
        let meta = Self::read_meta_on(&txn).await?;
        let Some(sub) = Self::load_subscription_on(&txn, subscription_id).await? else {
            txn.rollback().await.ok();
            return Ok(error_subscribe_response(
                &meta,
                SessionEventErrorCode::SubscriptionNotFound,
                "subscription not found",
            ));
        };
        if sub.owner_principal_id != acl.principal_id() {
            txn.rollback().await.ok();
            return Ok(error_subscribe_response(
                &meta,
                SessionEventErrorCode::Unauthorized,
                "caller does not own this subscription",
            ));
        }
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM event_consumer_offsets WHERE subscription_id = ?1",
            [SeaValue::from(subscription_id.to_string())],
        ))
        .await?;
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM event_subscriptions WHERE subscription_id = ?1",
            [SeaValue::from(subscription_id.to_string())],
        ))
        .await?;
        txn.commit().await.context("commit delete subscription")?;
        if let Some((_, tok)) = self
            .active_leases
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(subscription_id)
        {
            tok.cancel();
        }
        Ok(ClientSessionEventSubscribeResponse {
            ok: true,
            subscription: Some(sub),
            subscriptions: Vec::new(),
            store_epoch: meta.store_epoch,
            retention_floor_offset: meta.pruned_through_offset.to_string(),
            high_watermark_offset: meta.high_watermark_offset.to_string(),
            error_code: None,
            error: None,
        })
    }

    /// Explicitly reset a durable subscription's cursor, store epoch, and
    /// optionally its filter revision after `OFFSET_EXPIRED` or `STORE_EPOCH_MISMATCH`.
    pub async fn reset_subscription(
        &self,
        acl: &EventAclScope,
        subscription_id: &str,
        next_filter: Option<SessionEventFilter>,
        expected_filter_revision: Option<u64>,
        start_position: SessionEventStartPosition,
        now_ms: i64,
    ) -> Result<ClientSessionEventSubscribeResponse> {
        self.ensure_ready().await?;
        let txn = self
            .db
            .connection()
            .begin()
            .await
            .context("begin reset subscription")?;
        let meta = Self::read_meta_on(&txn).await?;
        let Some(mut sub) = Self::load_subscription_on(&txn, subscription_id).await? else {
            txn.rollback().await.ok();
            return Ok(error_subscribe_response(
                &meta,
                SessionEventErrorCode::SubscriptionNotFound,
                "subscription not found",
            ));
        };
        if sub.owner_principal_id != acl.principal_id() {
            txn.rollback().await.ok();
            return Ok(error_subscribe_response(
                &meta,
                SessionEventErrorCode::Unauthorized,
                "caller does not own this subscription",
            ));
        }
        if let Some(expected_rev) = expected_filter_revision {
            if sub.filter_revision != expected_rev {
                txn.rollback().await.ok();
                return Ok(error_subscribe_response(
                    &meta,
                    SessionEventErrorCode::FilterRevisionMismatch,
                    "expected_filter_revision does not match current subscription revision",
                ));
            }
        }
        let effective_filter = next_filter.unwrap_or_else(|| sub.filter.clone());
        if !acl.validate_requested_projects(&effective_filter.project_ids)
            || !acl.validate_requested_agents(&effective_filter.agent_ids)
        {
            txn.rollback().await.ok();
            return Ok(error_subscribe_response(
                &meta,
                SessionEventErrorCode::Unauthorized,
                "subscription filter exceeds caller authorization",
            ));
        }
        let new_cursor = match Self::resolve_start_cursor(&meta, &start_position) {
            Ok(c) => c,
            Err((code, msg)) => {
                if code == SessionEventErrorCode::OffsetExpired {
                    self.metrics
                        .expired_cursor_rejections
                        .fetch_add(1, Ordering::Relaxed);
                }
                txn.rollback().await.ok();
                return Ok(error_subscribe_response(&meta, code, msg));
            }
        };
        let next_rev = if effective_filter != sub.filter {
            sub.filter_revision + 1
        } else {
            sub.filter_revision
        };
        let filter_json = serde_json::to_string(&effective_filter)?;
        let start_json = serde_json::to_string(&start_position)?;
        let next_lease = sub.lease_generation + 1;

        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE event_subscriptions \
             SET filter_revision = ?1, filter_json = ?2, start_position_json = ?3, \
                 store_epoch = ?4, updated_at_ms = ?5 \
             WHERE subscription_id = ?6",
            [
                SeaValue::from(i64::try_from(next_rev).unwrap_or(1)),
                SeaValue::from(filter_json),
                SeaValue::from(start_json),
                SeaValue::from(meta.store_epoch.clone()),
                SeaValue::from(now_ms),
                SeaValue::from(subscription_id.to_string()),
            ],
        ))
        .await?;
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE event_consumer_offsets \
             SET committed_offset = ?1, delivered_offset = ?1, lease_generation = ?2, updated_at_ms = ?3 \
             WHERE subscription_id = ?4",
            [
                SeaValue::from(new_cursor),
                SeaValue::from(i64::try_from(next_lease).unwrap_or(1)),
                SeaValue::from(now_ms),
                SeaValue::from(subscription_id.to_string()),
            ],
        ))
        .await?;
        txn.commit().await.context("commit reset subscription")?;

        if let Some((_, tok)) = self
            .active_leases
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(subscription_id)
        {
            tok.cancel();
        }

        sub.filter_revision = next_rev;
        sub.filter = effective_filter;
        sub.start_position = start_position;
        sub.store_epoch = meta.store_epoch.clone();
        sub.committed_offset = new_cursor.to_string();
        sub.delivered_offset = new_cursor.to_string();
        sub.lease_generation = next_lease;
        sub.updated_at_ms = now_ms;

        Ok(ClientSessionEventSubscribeResponse {
            ok: true,
            subscription: Some(sub),
            subscriptions: Vec::new(),
            store_epoch: meta.store_epoch,
            retention_floor_offset: meta.pruned_through_offset.to_string(),
            high_watermark_offset: meta.high_watermark_offset.to_string(),
            error_code: None,
            error: None,
        })
    }

    /// Commit a cumulative, lease-fenced consumer ACK (`POST /api/v1/events/subscriptions/{id}/ack`).
    pub async fn ack_subscription(
        &self,
        acl: &EventAclScope,
        payload: ClientSessionEventAckPayload,
        now_ms: i64,
    ) -> Result<ClientSessionEventAckResponse> {
        self.ensure_ready().await?;
        let ack_offset = match payload.scanned_through_offset.parse::<i64>() {
            Ok(val) if val >= 0 => val,
            _ => {
                return Ok(refused_ack(
                    &payload.subscription_id,
                    SessionEventErrorCode::InvalidAck,
                    "scanned_through_offset must be a non-negative decimal integer",
                ));
            }
        };

        let txn = self
            .db
            .connection()
            .begin()
            .await
            .context("begin ack subscription")?;
        let meta = Self::read_meta_on(&txn).await?;
        let Some(sub) = Self::load_subscription_on(&txn, &payload.subscription_id).await? else {
            txn.rollback().await.ok();
            return Ok(refused_ack(
                &payload.subscription_id,
                SessionEventErrorCode::SubscriptionNotFound,
                "subscription not found",
            ));
        };
        if sub.owner_principal_id != acl.principal_id() {
            txn.rollback().await.ok();
            return Ok(refused_ack(
                &payload.subscription_id,
                SessionEventErrorCode::Unauthorized,
                "caller does not own this subscription",
            ));
        }
        if !acl.validate_requested_projects(&sub.filter.project_ids)
            || !acl.validate_requested_agents(&sub.filter.agent_ids)
        {
            txn.rollback().await.ok();
            return Ok(refused_ack(
                &payload.subscription_id,
                SessionEventErrorCode::Unauthorized,
                "subscription filter exceeds caller authorization",
            ));
        }
        if payload.store_epoch != meta.store_epoch || sub.store_epoch != meta.store_epoch {
            txn.rollback().await.ok();
            self.metrics
                .expired_cursor_rejections
                .fetch_add(1, Ordering::Relaxed);
            return Ok(refused_ack(
                &payload.subscription_id,
                SessionEventErrorCode::StoreEpochMismatch,
                "store_epoch mismatch; reset subscription from snapshot",
            ));
        }
        if payload.lease_generation == 0 || payload.lease_generation != sub.lease_generation {
            txn.rollback().await.ok();
            return Ok(refused_ack(
                &payload.subscription_id,
                SessionEventErrorCode::StaleLease,
                "lease_generation is stale or inactive",
            ));
        }
        let committed = sub.committed_offset.parse::<i64>().unwrap_or(0);
        let delivered = sub.delivered_offset.parse::<i64>().unwrap_or(0);
        if ack_offset > delivered {
            txn.rollback().await.ok();
            return Ok(refused_ack(
                &payload.subscription_id,
                SessionEventErrorCode::InvalidAck,
                "cannot ACK beyond server-delivered watermark",
            ));
        }
        if ack_offset < committed {
            txn.rollback().await.ok();
            return Ok(refused_ack(
                &payload.subscription_id,
                SessionEventErrorCode::InvalidAck,
                "cannot regress committed subscription cursor",
            ));
        }
        if ack_offset == committed {
            txn.rollback().await.ok();
            return Ok(ClientSessionEventAckResponse {
                ok: true,
                subscription_id: payload.subscription_id,
                committed_offset: Some(committed.to_string()),
                lease_generation: Some(sub.lease_generation),
                idempotent: true,
                error_code: None,
                error: None,
            });
        }

        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE event_consumer_offsets SET committed_offset = ?1, updated_at_ms = ?2 \
             WHERE subscription_id = ?3 AND lease_generation = ?4",
            [
                SeaValue::from(ack_offset),
                SeaValue::from(now_ms),
                SeaValue::from(payload.subscription_id.clone()),
                SeaValue::from(i64::try_from(sub.lease_generation).unwrap_or(0)),
            ],
        ))
        .await
        .context("advance committed_offset")?;
        txn.commit().await.context("commit ack")?;

        Ok(ClientSessionEventAckResponse {
            ok: true,
            subscription_id: payload.subscription_id,
            committed_offset: Some(ack_offset.to_string()),
            lease_generation: Some(sub.lease_generation),
            idempotent: false,
            error_code: None,
            error: None,
        })
    }

    async fn acquire_subscription_lease(
        &self,
        acl: &EventAclScope,
        subscription_id: &str,
        now_ms: i64,
    ) -> Result<
        std::result::Result<
            (SessionEventSubscription, CancellationToken, StoreMeta),
            (StatusCode, ClientSessionEventListResponse),
        >,
    > {
        self.ensure_ready().await?;
        let txn = self
            .db
            .connection()
            .begin()
            .await
            .context("begin acquire subscription lease")?;
        let meta = Self::read_meta_on(&txn).await?;
        let Some(mut sub) = Self::load_subscription_on(&txn, subscription_id).await? else {
            txn.rollback().await.ok();
            return Ok(Err((
                StatusCode::NOT_FOUND,
                error_list_response(
                    &meta,
                    SessionEventErrorCode::SubscriptionNotFound,
                    "subscription not found",
                ),
            )));
        };
        if sub.owner_principal_id != acl.principal_id()
            || !acl.validate_requested_projects(&sub.filter.project_ids)
            || !acl.validate_requested_agents(&sub.filter.agent_ids)
        {
            txn.rollback().await.ok();
            return Ok(Err((
                StatusCode::FORBIDDEN,
                error_list_response(
                    &meta,
                    SessionEventErrorCode::Unauthorized,
                    "caller is not authorized for this subscription",
                ),
            )));
        }
        if sub.store_epoch != meta.store_epoch {
            txn.rollback().await.ok();
            self.metrics
                .expired_cursor_rejections
                .fetch_add(1, Ordering::Relaxed);
            return Ok(Err((
                StatusCode::GONE,
                error_list_response(
                    &meta,
                    SessionEventErrorCode::StoreEpochMismatch,
                    "event store epoch changed; reset subscription from snapshot",
                ),
            )));
        }
        let committed = sub.committed_offset.parse::<i64>().unwrap_or(0);
        if committed > 0 && committed < meta.pruned_through_offset {
            txn.rollback().await.ok();
            self.metrics
                .expired_cursor_rejections
                .fetch_add(1, Ordering::Relaxed);
            return Ok(Err((
                StatusCode::GONE,
                error_list_response(
                    &meta,
                    SessionEventErrorCode::OffsetExpired,
                    "subscription cursor precedes retention floor; reset from snapshot",
                ),
            )));
        }

        let next_lease = sub.lease_generation + 1;
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE event_consumer_offsets \
             SET lease_generation = ?1, delivered_offset = ?2, updated_at_ms = ?3 \
             WHERE subscription_id = ?4",
            [
                SeaValue::from(i64::try_from(next_lease).unwrap_or(1)),
                SeaValue::from(committed),
                SeaValue::from(now_ms),
                SeaValue::from(subscription_id.to_string()),
            ],
        ))
        .await
        .context("advance subscription lease_generation")?;
        txn.commit().await.context("commit subscription lease")?;

        let lease_token = CancellationToken::new();
        {
            let mut leases = self
                .active_leases
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((_, prev_token)) = leases.insert(
                subscription_id.to_string(),
                (next_lease, lease_token.clone()),
            ) {
                // Fence previous active connection for this subscription immediately!
                prev_token.cancel();
            }
        }
        sub.lease_generation = next_lease;
        sub.delivered_offset = committed.to_string();
        Ok(Ok((sub, lease_token, meta)))
    }

    async fn record_subscription_delivered(
        &self,
        subscription_id: &str,
        lease_generation: u64,
        delivered_offset: i64,
        now_ms: i64,
    ) -> Result<()> {
        self.db
            .connection()
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "UPDATE event_consumer_offsets \
                 SET delivered_offset = MAX(delivered_offset, ?1), updated_at_ms = ?2 \
                 WHERE subscription_id = ?3 AND lease_generation = ?4",
                [
                    SeaValue::from(delivered_offset),
                    SeaValue::from(now_ms),
                    SeaValue::from(subscription_id.to_string()),
                    SeaValue::from(i64::try_from(lease_generation).unwrap_or(0)),
                ],
            ))
            .await
            .context("update subscription delivered_offset")?;
        Ok(())
    }

    async fn load_subscription_on(
        conn: &impl ConnectionTrait,
        subscription_id: &str,
    ) -> Result<Option<SessionEventSubscription>> {
        let row = conn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT s.subscription_id, s.owner_principal_id, s.name, s.filter_revision, \
                        s.filter_json, s.enabled, s.start_position_json, s.store_epoch, \
                        s.created_at_ms, s.updated_at_ms, \
                        o.committed_offset, o.delivered_offset, o.lease_generation \
                 FROM event_subscriptions s \
                 JOIN event_consumer_offsets o ON o.subscription_id = s.subscription_id \
                 WHERE s.subscription_id = ?1",
                [SeaValue::from(subscription_id.to_string())],
            ))
            .await
            .context("load event subscription")?;
        row.map(|r| parse_subscription_row(&r)).transpose()
    }

    async fn lookup_attention_for_event(
        &self,
        instance_id: &str,
        detail: &SessionEventDetail,
    ) -> Result<Option<SessionAttentionRequest>> {
        let attention_ref = match detail {
            SessionEventDetail::AttentionRequired { attention_ref, .. }
            | SessionEventDetail::AttentionResolved { attention_ref, .. } => attention_ref,
            _ => return Ok(None),
        };
        let row = self
            .db
            .connection()
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT instance_id, attention_ref, agent_id, session_id, project_id, execution_ref, \
                        source_json, reason, severity, title, summary, reference, revision, \
                        created_at_ms, updated_at_ms, status, resolution_reason \
                 FROM session_attention_requests \
                 WHERE instance_id = ?1 AND attention_ref = ?2",
                [
                    SeaValue::from(instance_id.to_string()),
                    SeaValue::from(attention_ref.clone()),
                ],
            ))
            .await?;
        row.map(|r| parse_attention_row(&r)).transpose()
    }

    /// Verify whether `(agent_id, session_id, instance_id)` identifies an
    /// active Smart Session incarnation eligible for Work bindings (#5879).
    ///
    /// A Session incarnation qualifies when either:
    /// - its active `session_execution_projections` row carries a non-shell
    ///   Coding Agent binding (`binding_state` neither `unbound` nor
    ///   `unsupported`), or
    /// - it has durable `worker_session_provenance` (atomic Worker launch path)
    ///   and its Session row, if present, matches `agent_id` and is not exited.
    pub async fn is_active_smart_session_incarnation(
        &self,
        agent_id: &str,
        session_id: &str,
        instance_id: &str,
    ) -> Result<bool> {
        let proj_row = self
            .db
            .connection()
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT lifecycle, binding_provider_id, binding_state \
                 FROM session_execution_projections \
                 WHERE instance_id = ?1 AND agent_id = ?2 AND session_id = ?3",
                [
                    SeaValue::from(instance_id.to_string()),
                    SeaValue::from(agent_id.to_string()),
                    SeaValue::from(session_id.to_string()),
                ],
            ))
            .await
            .context("verify smart session binding projection")?;
        if let Some(row) = proj_row {
            let lifecycle: String = row.try_get("", "lifecycle")?;
            if lifecycle == "terminated" {
                return Ok(false);
            }
            if lifecycle == "active" {
                let provider_id: Option<String> = row.try_get("", "binding_provider_id")?;
                let binding_state: Option<String> = row.try_get("", "binding_state")?;
                let has_coding_agent = provider_id
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|p| !p.is_empty() && !p.eq_ignore_ascii_case("shell"));
                let state_ok = !matches!(
                    binding_state.as_deref().unwrap_or("unbound"),
                    "unbound" | "unsupported"
                );
                if has_coding_agent && state_ok {
                    return Ok(true);
                }
            }
        }

        // Atomic WorkerLauncher path: a Worker-launched Session may be bound
        // before its first Coding Agent binding event lands in projections.
        let prov_row = self
            .db
            .connection()
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT 1 AS found FROM worker_session_provenance \
                 WHERE session_id = ?1 AND instance_id = ?2",
                [
                    SeaValue::from(session_id.to_string()),
                    SeaValue::from(instance_id.to_string()),
                ],
            ))
            .await
            .context("verify worker session provenance for work binding")?;
        if prov_row.is_none() {
            return Ok(false);
        }
        let session_row = self
            .db
            .connection()
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT agent_id, status FROM sessions WHERE session_id = ?1",
                [SeaValue::from(session_id.to_string())],
            ))
            .await
            .context("verify session row for worker work binding")?;
        if let Some(row) = session_row {
            let row_agent: String = row.try_get("", "agent_id")?;
            let status: String = row.try_get("", "status")?;
            return Ok(row_agent == agent_id && !status.eq_ignore_ascii_case("exited"));
        }
        Ok(true)
    }

    /// Batch read authoritative Coding Agent binding projections for a set of
    /// live Session `instance_id`s in a single bounded SQLite query (#5707).
    /// Zero N+1 provider scans; marks `freshness = "stale"` for offline Agents.
    pub async fn batch_binding_projections(
        &self,
        instance_ids: &[String],
        online_agents: &std::collections::HashSet<String>,
    ) -> Result<HashMap<String, SessionCodingAgentBindingProjection>> {
        if instance_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let capped = instance_ids
            .get(..instance_ids.len().min(512))
            .unwrap_or(instance_ids);
        let placeholders = (1..=capped.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT instance_id, agent_id, binding_provider_id, binding_state, \
                    binding_conversation_id, binding_storage_scope_id, \
                    last_verified_conversation_id, last_verified_storage_scope_id, \
                    binding_runtime_instance_id, binding_activity, binding_waiting_reason, \
                    binding_reason, binding_control_mode, binding_freshness, binding_updated_at_ms \
             FROM session_execution_projections \
             WHERE instance_id IN ({placeholders}) \
               AND lifecycle = 'active' \
               AND binding_provider_id IS NOT NULL"
        );
        let values: Vec<SeaValue> = capped.iter().cloned().map(SeaValue::from).collect();
        let rows = self
            .db
            .connection()
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                sql,
                values,
            ))
            .await
            .context("batch query coding agent binding projections")?;
        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let instance_id: String = row.try_get("", "instance_id")?;
            let agent_id: String = row.try_get("", "agent_id")?;
            if let Some(mut binding) = parse_binding_columns(&row)? {
                if !online_agents.contains(&agent_id) {
                    binding.freshness = "stale".to_string();
                }
                out.insert(instance_id, binding);
            }
        }
        Ok(out)
    }

    async fn lookup_execution_for_instance(
        &self,
        instance_id: &str,
        agent_registry: &AgentRegistry,
    ) -> Result<Option<SessionExecutionProjection>> {
        let row = self
            .db
            .connection()
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT instance_id, agent_id, session_id, project_id, execution, execution_ref, \
                        provider_id, provenance, updated_at_ms, last_meaningful_at_ms, \
                        binding_provider_id, binding_state, binding_conversation_id, binding_storage_scope_id, \
                        last_verified_conversation_id, last_verified_storage_scope_id, \
                        binding_runtime_instance_id, binding_activity, binding_waiting_reason, \
                        binding_reason, binding_control_mode, binding_freshness, binding_updated_at_ms \
                 FROM session_execution_projections \
                 WHERE instance_id = ?1 AND lifecycle = 'active'",
                [SeaValue::from(instance_id.to_string())],
            ))
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mut proj = parse_execution_row(&row)?;
        let online = agent_registry
            .get(&proj.agent_id)
            .await
            .is_some_and(|a| a.status == AgentStatus::Online);
        if !online {
            proj.execution = SessionExecutionState::Unknown;
            if let Some(ref mut binding) = proj.coding_agent_binding {
                binding.freshness = "stale".to_string();
            }
        }
        Ok(Some(proj))
    }

    /// Build a bounded, isolated HTTP/SSE stream response (`GET /api/v1/events/stream`).
    #[allow(clippy::too_many_arguments)]
    pub async fn open_sse_stream(
        self: &Arc<Self>,
        acl: EventAclScope,
        revocation: Option<CancellationToken>,
        query: ClientSessionEventListPayload,
        last_event_id: Option<&str>,
        agent_registry: Arc<AgentRegistry>,
        shutdown: CancellationToken,
        approved_origin: Option<HeaderValue>,
    ) -> Response {
        self.open_sse_stream_with_options(
            acl,
            revocation,
            query,
            last_event_id,
            SseStreamOptions::default(),
            agent_registry,
            shutdown,
            approved_origin,
        )
        .await
    }

    /// Build a bounded, isolated HTTP/SSE stream for either an ephemeral
    /// filter stream (`start=latest|earliest`, `after_offset` / `Last-Event-ID`)
    /// or a durable owner-scoped subscription (`subscription_id`, #5581 SC-04).
    #[allow(clippy::too_many_arguments)]
    pub async fn open_sse_stream_with_options(
        self: &Arc<Self>,
        acl: EventAclScope,
        revocation: Option<CancellationToken>,
        query: ClientSessionEventListPayload,
        last_event_id: Option<&str>,
        options: SseStreamOptions,
        agent_registry: Arc<AgentRegistry>,
        shutdown: CancellationToken,
        approved_origin: Option<HeaderValue>,
    ) -> Response {
        let durable_lease = if let Some(ref sub_id) = options.subscription_id {
            match self
                .acquire_subscription_lease(&acl, sub_id, chrono::Utc::now().timestamp_millis())
                .await
            {
                Ok(Ok(lease)) => Some(lease),
                Ok(Err((status, refused))) => {
                    return json_response(status, approved_origin, &refused);
                }
                Err(error) => {
                    return json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        approved_origin,
                        &serde_json::json!({
                            "ok": false,
                            "error_code": "storage_unavailable",
                            "error": error.to_string(),
                        }),
                    );
                }
            }
        } else {
            None
        };

        let mut effective_query = query;
        let (subscription_id, lease_generation, filter_revision, lease_token) =
            if let Some((ref sub, ref token, _)) = durable_lease {
                // Durable resume ALWAYS uses SQLite committed_offset regardless
                // of browser Last-Event-ID (#5581 SC-04).
                effective_query.after_offset = Some(sub.committed_offset.clone());
                effective_query.expected_store_epoch = Some(sub.store_epoch.clone());
                effective_query.project_ids = sub.filter.project_ids.clone();
                effective_query.agent_ids = sub.filter.agent_ids.clone();
                effective_query.instance_ids = sub.filter.instance_ids.clone();
                effective_query.event_types = sub.filter.event_types.clone();
                effective_query.limit = Some(DEFAULT_EVENT_QUERY_LIMIT);
                (
                    Some(sub.subscription_id.clone()),
                    Some(sub.lease_generation),
                    Some(sub.filter_revision),
                    Some(token.clone()),
                )
            } else {
                if effective_query.after_offset.is_none() {
                    if let Some(last_id) = last_event_id.filter(|v| !v.trim().is_empty()) {
                        effective_query.after_offset = Some(last_id.trim().to_string());
                    } else if let Some(start) = options.start.as_deref() {
                        if start.eq_ignore_ascii_case("latest") {
                            if let Ok(meta) = self.ensure_initialized().await {
                                effective_query.after_offset =
                                    Some(meta.high_watermark_offset.to_string());
                            }
                        } else if start.eq_ignore_ascii_case("earliest") {
                            if let Ok(meta) = self.ensure_initialized().await {
                                effective_query.after_offset =
                                    Some(meta.pruned_through_offset.to_string());
                            }
                        }
                    }
                }
                (None, None, None, None)
            };

        // Preflight ACL, store_epoch and cursor BEFORE sending 200 SSE headers (#5581).
        let initial = match self
            .list_events_and_snapshot(&acl, &effective_query, &agent_registry)
            .await
        {
            Ok(resp) => resp,
            Err(error) => {
                return json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    approved_origin,
                    &serde_json::json!({
                        "ok": false,
                        "error_code": "storage_unavailable",
                        "error": error.to_string(),
                    }),
                );
            }
        };

        if !initial.ok {
            let status = match initial.error_code {
                Some(SessionEventErrorCode::Unauthorized) => StatusCode::FORBIDDEN,
                Some(
                    SessionEventErrorCode::OffsetExpired
                    | SessionEventErrorCode::StoreEpochMismatch,
                ) => StatusCode::GONE,
                _ => StatusCode::BAD_REQUEST,
            };
            return json_response(status, approved_origin, &initial);
        }

        let Some(quota_guard) = self.try_acquire_stream_slot(acl.principal_id()) else {
            return json_response(
                StatusCode::TOO_MANY_REQUESTS,
                approved_origin,
                &serde_json::json!({
                    "ok": false,
                    "error_code": "quota_exceeded",
                    "error": "per-principal SSE stream quota exceeded",
                }),
            );
        };

        let (tx, rx) = mpsc::channel::<Bytes>(SSE_STREAM_QUEUE_CAPACITY);
        let service = Arc::clone(self);
        let send_timeout = self.slow_consumer_timeout();

        // Advance cursor from initial scan (distinct from starting cursor so
        // skipped non-matching offsets emit a Checkpoint frame!).
        let start_cursor = effective_query
            .after_offset
            .as_deref()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let mut cursor = initial
            .scanned_through_offset
            .parse::<i64>()
            .unwrap_or(start_cursor);
        let expected_epoch = initial.store_epoch.clone();

        tokio::spawn(async move {
            let _quota = quota_guard;

            if effective_query.include_snapshot {
                let snapshot_frame = SessionEventStreamFrame::Snapshot {
                    store_epoch: initial.store_epoch.clone(),
                    retention_floor_offset: initial.retention_floor_offset.clone(),
                    watermark_offset: initial.scanned_through_offset.clone(),
                    open_attention: initial.open_attention,
                    execution_states: initial.execution_states,
                    project_attention_counts: initial.project_attention_counts,
                    subscription_id: subscription_id.clone(),
                    lease_generation,
                    filter_revision,
                };
                if !send_sse_frame_bounded(
                    &tx,
                    None,
                    SESSION_EVENT_SSE_SNAPSHOT_TYPE,
                    &snapshot_frame,
                    send_timeout,
                    &service.metrics,
                )
                .await
                {
                    return;
                }
            }

            let mut last_sent_offset = start_cursor;
            for event in initial.events {
                let offset_val = event.offset.parse::<i64>().unwrap_or(last_sent_offset);
                if let (Some(ref sub_id), Some(lease_gen)) = (&subscription_id, lease_generation) {
                    let _ = service
                        .record_subscription_delivered(
                            sub_id,
                            lease_gen,
                            offset_val,
                            chrono::Utc::now().timestamp_millis(),
                        )
                        .await;
                }
                let attention = service
                    .lookup_attention_for_event(&event.instance_id, &event.detail)
                    .await
                    .ok()
                    .flatten();
                let execution = service
                    .lookup_execution_for_instance(&event.instance_id, &agent_registry)
                    .await
                    .ok()
                    .flatten();
                let offset_id = event.offset.clone();
                let wire_name = event.event_type.as_str();
                let frame = SessionEventStreamFrame::Event {
                    store_epoch: expected_epoch.clone(),
                    scanned_through_offset: offset_id.clone(),
                    event: Box::new(event),
                    attention: attention.map(Box::new),
                    execution: execution.map(Box::new),
                    subscription_id: subscription_id.clone(),
                    lease_generation,
                    filter_revision,
                };
                if !send_sse_frame_bounded(
                    &tx,
                    Some(&offset_id),
                    wire_name,
                    &frame,
                    send_timeout,
                    &service.metrics,
                )
                .await
                {
                    return;
                }
                last_sent_offset = offset_val;
            }

            if cursor > last_sent_offset {
                if let (Some(ref sub_id), Some(lease_gen)) = (&subscription_id, lease_generation) {
                    let _ = service
                        .record_subscription_delivered(
                            sub_id,
                            lease_gen,
                            cursor,
                            chrono::Utc::now().timestamp_millis(),
                        )
                        .await;
                }
                let checkpoint = SessionEventStreamFrame::Checkpoint {
                    store_epoch: expected_epoch.clone(),
                    scanned_through_offset: cursor.to_string(),
                    subscription_id: subscription_id.clone(),
                    lease_generation,
                    filter_revision,
                };
                let cursor_str = cursor.to_string();
                if !send_sse_frame_bounded(
                    &tx,
                    Some(&cursor_str),
                    SESSION_EVENT_SSE_CHECKPOINT_TYPE,
                    &checkpoint,
                    send_timeout,
                    &service.metrics,
                )
                .await
                {
                    return;
                }
            }

            let mut heartbeat = tokio::time::interval(SSE_HEARTBEAT_INTERVAL);
            heartbeat.tick().await;
            let mut catchup = tokio::time::interval(Duration::from_secs(2));
            catchup.tick().await;

            loop {
                if revocation
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled)
                    || lease_token
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled)
                {
                    break;
                }

                // Single ordered DB scan for replay/live join (#5581).
                let step_query = ClientSessionEventListPayload {
                    after_offset: Some(cursor.to_string()),
                    expected_store_epoch: Some(expected_epoch.clone()),
                    limit: Some(DEFAULT_EVENT_QUERY_LIMIT),
                    include_snapshot: false,
                    project_ids: effective_query.project_ids.clone(),
                    agent_ids: effective_query.agent_ids.clone(),
                    instance_ids: effective_query.instance_ids.clone(),
                    event_types: effective_query.event_types.clone(),
                };

                let notified = service.notify.notified();
                tokio::pin!(notified);

                match service
                    .list_events_and_snapshot(&acl, &step_query, &agent_registry)
                    .await
                {
                    Ok(batch) if batch.ok => {
                        let next_cursor = batch
                            .scanned_through_offset
                            .parse::<i64>()
                            .unwrap_or(cursor);
                        let mut loop_last_sent = cursor;
                        for event in batch.events {
                            if revocation
                                .as_ref()
                                .is_some_and(CancellationToken::is_cancelled)
                                || lease_token
                                    .as_ref()
                                    .is_some_and(CancellationToken::is_cancelled)
                            {
                                return;
                            }
                            let offset_val = event.offset.parse::<i64>().unwrap_or(loop_last_sent);
                            if let (Some(ref sub_id), Some(lease_gen)) =
                                (&subscription_id, lease_generation)
                            {
                                let _ = service
                                    .record_subscription_delivered(
                                        sub_id,
                                        lease_gen,
                                        offset_val,
                                        chrono::Utc::now().timestamp_millis(),
                                    )
                                    .await;
                            }
                            let attention = service
                                .lookup_attention_for_event(&event.instance_id, &event.detail)
                                .await
                                .ok()
                                .flatten();
                            let execution = service
                                .lookup_execution_for_instance(&event.instance_id, &agent_registry)
                                .await
                                .ok()
                                .flatten();
                            let offset_id = event.offset.clone();
                            let wire_name = event.event_type.as_str();
                            let frame = SessionEventStreamFrame::Event {
                                store_epoch: batch.store_epoch.clone(),
                                scanned_through_offset: offset_id.clone(),
                                event: Box::new(event),
                                attention: attention.map(Box::new),
                                execution: execution.map(Box::new),
                                subscription_id: subscription_id.clone(),
                                lease_generation,
                                filter_revision,
                            };
                            if !send_sse_frame_bounded(
                                &tx,
                                Some(&offset_id),
                                wire_name,
                                &frame,
                                send_timeout,
                                &service.metrics,
                            )
                            .await
                            {
                                return;
                            }
                            loop_last_sent = offset_val;
                        }
                        if next_cursor > loop_last_sent {
                            if let (Some(ref sub_id), Some(lease_gen)) =
                                (&subscription_id, lease_generation)
                            {
                                let _ = service
                                    .record_subscription_delivered(
                                        sub_id,
                                        lease_gen,
                                        next_cursor,
                                        chrono::Utc::now().timestamp_millis(),
                                    )
                                    .await;
                            }
                            let checkpoint = SessionEventStreamFrame::Checkpoint {
                                store_epoch: batch.store_epoch,
                                scanned_through_offset: next_cursor.to_string(),
                                subscription_id: subscription_id.clone(),
                                lease_generation,
                                filter_revision,
                            };
                            let cursor_str = next_cursor.to_string();
                            if !send_sse_frame_bounded(
                                &tx,
                                Some(&cursor_str),
                                SESSION_EVENT_SSE_CHECKPOINT_TYPE,
                                &checkpoint,
                                send_timeout,
                                &service.metrics,
                            )
                            .await
                            {
                                return;
                            }
                        }
                        if next_cursor > cursor {
                            cursor = next_cursor;
                            continue;
                        }
                    }
                    Ok(refused) => {
                        let reset = SessionEventStreamFrame::ResetRequired {
                            error_code: refused
                                .error_code
                                .unwrap_or(SessionEventErrorCode::OffsetExpired),
                            store_epoch: refused.store_epoch,
                            retention_floor_offset: refused.retention_floor_offset,
                            high_watermark_offset: refused.high_watermark_offset,
                            reason: refused
                                .error
                                .unwrap_or_else(|| "cursor reset required".to_string()),
                            subscription_id: subscription_id.clone(),
                            lease_generation,
                            irrecoverable_history_gap: true,
                        };
                        let _ = send_sse_frame_bounded(
                            &tx,
                            None,
                            SESSION_EVENT_SSE_RESET_REQUIRED_TYPE,
                            &reset,
                            send_timeout,
                            &service.metrics,
                        )
                        .await;
                        break;
                    }
                    Err(_) => break,
                }

                tokio::select! {
                    biased;
                    () = shutdown.cancelled() => break,
                    () = async {
                        match &revocation {
                            Some(token) => token.cancelled().await,
                            None => std::future::pending::<()>().await,
                        }
                    } => break,
                    () = async {
                        match &lease_token {
                            Some(token) => token.cancelled().await,
                            None => std::future::pending::<()>().await,
                        }
                    } => break,
                    () = tx.closed() => break,
                    () = &mut notified => {}
                    _ = catchup.tick() => {}
                    _ = heartbeat.tick() => {
                        if tokio::time::timeout(
                            send_timeout,
                            tx.send(Bytes::from_static(b": heartbeat\n\n")),
                        )
                        .await
                        .is_err()
                        {
                            service
                                .metrics
                                .slow_consumer_disconnects
                                .fetch_add(1, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            }
        });

        let body_stream = stream::unfold(rx, |mut receiver| async move {
            receiver
                .recv()
                .await
                .map(|bytes| (Ok::<Bytes, std::convert::Infallible>(bytes), receiver))
        });

        let mut response = Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-cache, no-transform")
            .header("X-Accel-Buffering", "no")
            .body(Body::from_stream(body_stream))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        attach_cors_headers(response.headers_mut(), approved_origin);
        response
    }
}

struct StreamQuotaGuard {
    service: Arc<EventService>,
    principal_id: String,
}

impl Drop for StreamQuotaGuard {
    fn drop(&mut self) {
        let mut counts = self
            .service
            .active_streams
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = counts.get_mut(&self.principal_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.principal_id);
            }
        }
    }
}

/// Format and enqueue one SSE frame with a bounded wait.
///
/// Healthy replay batches pace naturally across the bounded 32-frame channel,
/// while a stalled reader that stops draining times out, increments
/// `slow_consumer_disconnects`, and disconnects cleanly without holding any DB
/// transaction or blocking other subscribers or WebSocket traffic (#5581 SC-06).
async fn send_sse_frame_bounded(
    tx: &mpsc::Sender<Bytes>,
    id: Option<&str>,
    event_name: &str,
    frame: &SessionEventStreamFrame,
    timeout: Duration,
    metrics: &EventServiceMetrics,
) -> bool {
    let envelope = ProtocolMessage {
        msg_type: event_name.to_string(),
        id: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().timestamp().unsigned_abs(),
        payload: frame,
    };
    let Ok(json) = serde_json::to_string(&envelope) else {
        return false;
    };
    let mut out = String::with_capacity(json.len() + 64);
    if let Some(id) = id {
        out.push_str("id: ");
        out.push_str(id);
        out.push('\n');
    }
    out.push_str("event: ");
    out.push_str(event_name);
    out.push('\n');
    out.push_str("data: ");
    out.push_str(&json);
    out.push_str("\n\n");
    match tokio::time::timeout(timeout, tx.send(Bytes::from(out))).await {
        Ok(Ok(())) => true,
        Ok(Err(_)) => false,
        Err(_) => {
            metrics
                .slow_consumer_disconnects
                .fetch_add(1, Ordering::Relaxed);
            false
        }
    }
}

/// Query string parameters accepted by `GET /api/v1/events` and `GET /api/v1/events/stream`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct HttpEventsQueryParams {
    pub subscription_id: Option<String>,
    pub start: Option<String>,
    pub after_offset: Option<String>,
    pub expected_store_epoch: Option<String>,
    pub limit: Option<u32>,
    pub include_snapshot: Option<bool>,
    /// Comma-separated list of project IDs (OR within dimension).
    pub project_ids: Option<String>,
    /// Comma-separated list of agent IDs (OR within dimension).
    pub agent_ids: Option<String>,
    /// Comma-separated list of instance IDs (OR within dimension).
    pub instance_ids: Option<String>,
    /// Comma-separated list of canonical event types (OR within dimension).
    pub event_types: Option<String>,
}

impl HttpEventsQueryParams {
    pub fn parse_query(raw_query: Option<&str>) -> std::result::Result<Self, String> {
        let mut params = Self::default();
        let Some(raw) = raw_query.filter(|q| !q.trim().is_empty()) else {
            return Ok(params);
        };
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            match key.as_ref() {
                "subscription_id" => params.subscription_id = Some(value.into_owned()),
                "start" => params.start = Some(value.into_owned()),
                "after_offset" => params.after_offset = Some(value.into_owned()),
                "expected_store_epoch" => params.expected_store_epoch = Some(value.into_owned()),
                "limit" => {
                    params.limit = Some(
                        value
                            .parse::<u32>()
                            .map_err(|e| format!("invalid limit: {e}"))?,
                    );
                }
                "include_snapshot" => {
                    params.include_snapshot = Some(match value.as_ref() {
                        "true" | "1" => true,
                        "false" | "0" => false,
                        other => return Err(format!("invalid include_snapshot: {other}")),
                    });
                }
                "project_ids" => params.project_ids = Some(value.into_owned()),
                "agent_ids" => params.agent_ids = Some(value.into_owned()),
                "instance_ids" => params.instance_ids = Some(value.into_owned()),
                "event_types" => params.event_types = Some(value.into_owned()),
                _ => {}
            }
        }
        Ok(params)
    }

    pub fn stream_options(&self) -> SseStreamOptions {
        SseStreamOptions {
            subscription_id: self
                .subscription_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            start: self
                .start
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        }
    }

    pub fn into_payload(self, default_include_snapshot: bool) -> ClientSessionEventListPayload {
        let split_csv = |raw: Option<String>| -> Vec<String> {
            raw.map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
        };
        let event_types = split_csv(self.event_types)
            .into_iter()
            .filter_map(|raw| {
                serde_json::from_value::<SessionEventType>(serde_json::Value::String(raw)).ok()
            })
            .collect();
        ClientSessionEventListPayload {
            after_offset: self.after_offset,
            expected_store_epoch: self.expected_store_epoch,
            limit: self.limit,
            include_snapshot: self.include_snapshot.unwrap_or(default_include_snapshot),
            project_ids: split_csv(self.project_ids),
            agent_ids: split_csv(self.agent_ids),
            instance_ids: split_csv(self.instance_ids),
            event_types,
        }
    }
}

pub fn approved_cors_origin(
    allowed_origins: &[String],
    headers: &HeaderMap,
) -> Result<Option<HeaderValue>, StatusCode> {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return Ok(None);
    };
    let Ok(origin_str) = origin.to_str() else {
        return Err(StatusCode::FORBIDDEN);
    };
    if allowed_origins.iter().any(|allowed| allowed == origin_str) {
        Ok(Some(origin.clone()))
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

pub fn preflight_cors_response(approved_origin: Option<HeaderValue>) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    attach_cors_headers(response.headers_mut(), approved_origin);
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
    );
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "Authorization, Content-Type, Last-Event-ID, X-Nession-Project-Scope, X-Nession-Agent-Scope, X-Requested-With",
        ),
    );
    response
}

/// Reject cookie-authenticated mutating requests that lack an approved Origin
/// or custom request header (CSRF protection, #5581).
pub fn verify_mutation_csrf(
    allowed_origins: &[String],
    headers: &HeaderMap,
) -> std::result::Result<(), StatusCode> {
    let has_bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("Bearer ") || v.starts_with("bearer "));
    if has_bearer {
        return Ok(());
    }
    let has_cookie = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.contains("nession_token="));
    if !has_cookie {
        return Ok(());
    }
    let has_approved_origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|origin| allowed_origins.iter().any(|allowed| allowed == origin));
    let has_csrf_header = headers.contains_key("x-requested-with");
    if has_approved_origin || has_csrf_header {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

pub fn json_response<T: serde::Serialize>(
    status: StatusCode,
    approved_origin: Option<HeaderValue>,
    body: &T,
) -> Response {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    attach_cors_headers(response.headers_mut(), approved_origin);
    response
}

fn attach_cors_headers(headers: &mut HeaderMap, approved_origin: Option<HeaderValue>) {
    if let Some(origin) = approved_origin {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    }
}

fn extract_bearer_or_cookie(headers: &HeaderMap) -> Option<String> {
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(token) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
        {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    if let Some(cookies) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for cookie in cookies.split(';') {
            if let Some((k, v)) = cookie.trim().split_once('=') {
                if k.trim() == "nession_token" && !v.trim().is_empty() {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    None
}

fn apply_header_project_restriction(headers: &HeaderMap, default_principal: &str) -> EventAclScope {
    let scope_header = headers
        .get("x-nession-project-scope")
        .and_then(|v| v.to_str().ok());
    let agent_header = headers
        .get("x-nession-agent-scope")
        .and_then(|v| v.to_str().ok());
    if scope_header.is_none() && agent_header.is_none() {
        return EventAclScope::full(default_principal);
    }
    let (allowed_projects, allow_unassigned) = match scope_header {
        Some(raw) => {
            let mut allowed = BTreeSet::new();
            let mut unassigned = false;
            for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if part == "unbound" || part == "unassigned" {
                    unassigned = true;
                } else {
                    allowed.insert(part.strip_prefix("project:").unwrap_or(part).to_string());
                }
            }
            (allowed, unassigned)
        }
        None => (BTreeSet::new(), true),
    };
    let allowed_agents = agent_header.map(|raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect::<BTreeSet<_>>()
    });
    EventAclScope::ScopedProjects {
        principal_id: format!("{default_principal}:scoped"),
        allowed_projects,
        allow_unassigned,
        allowed_agents,
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_event_content_hash(
    agent_id: &str,
    session_id: &str,
    instance_id: &str,
    event_type: SessionEventType,
    source: &SessionEventSource,
    execution_ref: Option<&str>,
    occurred_at_ms: i64,
    detail: &SessionEventDetail,
) -> Result<String> {
    let canonical = serde_json::json!({
        "agent_id": agent_id,
        "session_id": session_id,
        "instance_id": instance_id,
        "event_type": event_type,
        "source": source,
        "execution_ref": execution_ref,
        "occurred_at_ms": occurred_at_ms,
        "detail": detail,
    });
    let bytes = serde_json::to_vec(&canonical)?;
    let digest = Sha256::digest(&bytes);
    Ok(format!("{digest:x}"))
}

fn serde_plain_enum<T: serde::Serialize>(val: &T) -> Result<String> {
    match serde_json::to_value(val)? {
        serde_json::Value::String(s) => Ok(s),
        other => Ok(other.to_string()),
    }
}

fn parse_plain_enum<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T> {
    Ok(serde_json::from_value(serde_json::Value::String(
        raw.to_string(),
    ))?)
}

fn parse_event_row(row: &sea_orm::QueryResult, offset: i64) -> Result<SessionEventRecord> {
    let event_type_raw: String = row.try_get("", "event_type")?;
    let source_raw: String = row.try_get("", "source_json")?;
    let detail_raw: String = row.try_get("", "detail_json")?;
    let seq_raw: Option<i64> = row.try_get("", "source_sequence")?;
    Ok(SessionEventRecord {
        offset: offset.to_string(),
        event_id: row.try_get("", "event_id")?,
        agent_id: row.try_get("", "agent_id")?,
        session_id: row.try_get("", "session_id")?,
        instance_id: row.try_get("", "instance_id")?,
        project_id: row.try_get("", "project_id")?,
        event_type: parse_plain_enum(&event_type_raw).unwrap_or(SessionEventType::Unknown),
        source: serde_json::from_str(&source_raw)?,
        source_epoch: row.try_get("", "source_epoch")?,
        source_sequence: seq_raw.and_then(|v| u64::try_from(v).ok()),
        execution_ref: row.try_get("", "execution_ref")?,
        correlation_id: row.try_get("", "correlation_id")?,
        causation_id: row.try_get("", "causation_id")?,
        occurred_at_ms: row.try_get("", "occurred_at_ms")?,
        recorded_at_ms: row.try_get("", "recorded_at_ms")?,
        source_gap_before: row.try_get("", "source_gap_before")?,
        detail: serde_json::from_str(&detail_raw).unwrap_or(SessionEventDetail::Unknown {}),
    })
}

fn canonical_provider_id(provider_id: &str) -> &str {
    match provider_id.trim() {
        "claude" | "claude-code" | "claude.exe" => "claude-code",
        "agy" | "antigravity" | "agy-cli" => "agy",
        other => other,
    }
}

fn is_explicit_pending_permission(req: &SessionAttentionRequest) -> bool {
    let is_osc7501 =
        req.attention_ref.starts_with("osc7501:") || req.attention_ref.contains(":osc7501:");
    let is_generic_wait = req.attention_ref == "permission_required"
        || req.attention_ref == "input_required"
        || req.attention_ref == "user_input_required"
        || req.attention_ref.ends_with(":permission_required")
        || req.attention_ref.ends_with(":input_required")
        || req.attention_ref.ends_with(":user_input_required")
        || req.attention_ref.contains(":startup_");
    !is_osc7501
        && !is_generic_wait
        && (req.reason == SessionAttentionReason::Approval
            || req.attention_ref.contains(":perm:")
            || req.attention_ref.starts_with("perm:"))
}

fn attention_matches_reconcile_source(
    req: &SessionAttentionRequest,
    event_provider: Option<&str>,
    event_source_kind: SessionEventSourceKind,
) -> bool {
    match event_provider {
        Some(ep) => {
            let ep_canon = canonical_provider_id(ep);
            let req_prov_canon = req.source.provider_id.as_deref().map(canonical_provider_id);
            let req_prefix_canon = req
                .attention_ref
                .split_once(':')
                .map(|(prefix, _)| canonical_provider_id(prefix));
            req.attention_ref.starts_with("osc7501:")
                || req_prov_canon == Some("osc7501")
                || req_prov_canon == Some(ep_canon)
                || req_prefix_canon == Some(ep_canon)
        }
        None => event_source_kind == SessionEventSourceKind::Runtime,
    }
}

fn parse_attention_row(row: &sea_orm::QueryResult) -> Result<SessionAttentionRequest> {
    let source_raw: String = row.try_get("", "source_json")?;
    let reason_raw: String = row.try_get("", "reason")?;
    let severity_raw: String = row.try_get("", "severity")?;
    let status_raw: String = row.try_get("", "status")?;
    let rev_raw: i64 = row.try_get("", "revision")?;
    Ok(SessionAttentionRequest {
        attention_ref: row.try_get("", "attention_ref")?,
        agent_id: row.try_get("", "agent_id")?,
        session_id: row.try_get("", "session_id")?,
        instance_id: row.try_get("", "instance_id")?,
        project_id: row.try_get("", "project_id")?,
        execution_ref: row.try_get("", "execution_ref")?,
        source: serde_json::from_str(&source_raw)?,
        reason: parse_plain_enum(&reason_raw).unwrap_or(SessionAttentionReason::Unknown),
        severity: parse_plain_enum(&severity_raw).unwrap_or(SessionAttentionSeverity::Normal),
        title: redact_and_bound_text(
            &row.try_get::<String>("", "title")?,
            nession_protocol::contracts::session::v1::ATTENTION_TITLE_MAX_CHARS,
        ),
        summary: redact_and_bound_text(
            &row.try_get::<String>("", "summary")?,
            nession_protocol::contracts::session::v1::ATTENTION_SUMMARY_MAX_CHARS,
        ),
        reference: row
            .try_get::<Option<String>>("", "reference")?
            .map(|r| redact_and_bound_text(&r, ATTENTION_REFERENCE_MAX_CHARS)),
        revision: u64::try_from(rev_raw).unwrap_or(1),
        created_at_ms: row.try_get("", "created_at_ms")?,
        updated_at_ms: row.try_get("", "updated_at_ms")?,
        status: parse_plain_enum(&status_raw).unwrap_or(SessionAttentionStatus::Pending),
        resolution_reason: row.try_get("", "resolution_reason")?,
    })
}

fn parse_binding_columns(
    row: &sea_orm::QueryResult,
) -> Result<Option<SessionCodingAgentBindingProjection>> {
    let provider_id: Option<String> = row.try_get("", "binding_provider_id").ok().flatten();
    let Some(provider_id) = provider_id.filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let binding_state: Option<String> = row.try_get("", "binding_state").ok().flatten();
    let activity: Option<String> = row.try_get("", "binding_activity").ok().flatten();
    let freshness: Option<String> = row.try_get("", "binding_freshness").ok().flatten();
    let updated_at_ms: Option<i64> = row.try_get("", "binding_updated_at_ms").ok().flatten();
    Ok(Some(SessionCodingAgentBindingProjection {
        provider_id,
        binding_state: binding_state.unwrap_or_else(|| "unbound".to_string()),
        conversation_id: row.try_get("", "binding_conversation_id").ok().flatten(),
        storage_scope_id: row.try_get("", "binding_storage_scope_id").ok().flatten(),
        last_verified_conversation_id: row
            .try_get("", "last_verified_conversation_id")
            .ok()
            .flatten(),
        last_verified_storage_scope_id: row
            .try_get("", "last_verified_storage_scope_id")
            .ok()
            .flatten(),
        runtime_instance_id: row
            .try_get("", "binding_runtime_instance_id")
            .ok()
            .flatten(),
        activity: activity.unwrap_or_else(|| "unknown".to_string()),
        waiting_reason: row.try_get("", "binding_waiting_reason").ok().flatten(),
        binding_reason: row.try_get("", "binding_reason").ok().flatten(),
        control_mode: row.try_get("", "binding_control_mode").ok().flatten(),
        freshness: freshness.unwrap_or_else(|| "unknown".to_string()),
        updated_at_ms: updated_at_ms.unwrap_or(0),
    }))
}

fn parse_execution_row(row: &sea_orm::QueryResult) -> Result<SessionExecutionProjection> {
    let exec_raw: String = row.try_get("", "execution")?;
    let prov_raw: String = row.try_get("", "provenance")?;
    let coding_agent_binding = parse_binding_columns(row)?;
    Ok(SessionExecutionProjection {
        agent_id: row.try_get("", "agent_id")?,
        session_id: row.try_get("", "session_id")?,
        instance_id: row.try_get("", "instance_id")?,
        project_id: row.try_get("", "project_id")?,
        execution: parse_plain_enum(&exec_raw).unwrap_or(SessionExecutionState::Unknown),
        execution_ref: row.try_get("", "execution_ref")?,
        provider_id: row.try_get("", "provider_id")?,
        provenance: parse_plain_enum(&prov_raw).unwrap_or(SessionEventProvenance::Observed),
        updated_at_ms: row.try_get("", "updated_at_ms")?,
        last_meaningful_at_ms: row.try_get("", "last_meaningful_at_ms")?,
        coding_agent_binding,
    })
}

fn project_filter_matches(filter: &[String], project_id: Option<&str>) -> bool {
    if filter.is_empty() {
        return true;
    }
    filter.iter().any(|entry| {
        if entry == "unbound" || entry == "unassigned" {
            project_id.is_none()
        } else {
            let normalized = entry.strip_prefix("project:").unwrap_or(entry);
            project_id == Some(normalized)
        }
    })
}

fn event_matches_filters(
    event: &SessionEventRecord,
    acl: &EventAclScope,
    query: &ClientSessionEventListPayload,
) -> bool {
    acl.permits_project(event.project_id.as_deref())
        && acl.permits_agent(&event.agent_id)
        && project_filter_matches(&query.project_ids, event.project_id.as_deref())
        && (query.agent_ids.is_empty() || query.agent_ids.iter().any(|a| a == &event.agent_id))
        && (query.instance_ids.is_empty()
            || query.instance_ids.iter().any(|i| i == &event.instance_id))
        && (query.event_types.is_empty() || query.event_types.contains(&event.event_type))
}

fn attention_matches_filters(
    req: &SessionAttentionRequest,
    query: &ClientSessionEventListPayload,
) -> bool {
    project_filter_matches(&query.project_ids, req.project_id.as_deref())
        && (query.agent_ids.is_empty() || query.agent_ids.iter().any(|a| a == &req.agent_id))
        && (query.instance_ids.is_empty()
            || query.instance_ids.iter().any(|i| i == &req.instance_id))
}

fn execution_matches_filters(
    proj: &SessionExecutionProjection,
    query: &ClientSessionEventListPayload,
) -> bool {
    project_filter_matches(&query.project_ids, proj.project_id.as_deref())
        && (query.agent_ids.is_empty() || query.agent_ids.iter().any(|a| a == &proj.agent_id))
        && (query.instance_ids.is_empty()
            || query.instance_ids.iter().any(|i| i == &proj.instance_id))
}

fn refused_receipt(
    event_id: &str,
    code: SessionEventErrorCode,
    message: &str,
) -> SessionEventPublishReceipt {
    SessionEventPublishReceipt {
        accepted: false,
        event_id: event_id.to_string(),
        offset: None,
        recorded_at_ms: None,
        deduplicated: false,
        error_code: Some(code),
        error: Some(message.to_string()),
    }
}

fn error_list_response(
    meta: &StoreMeta,
    code: SessionEventErrorCode,
    message: &str,
) -> ClientSessionEventListResponse {
    ClientSessionEventListResponse {
        ok: false,
        store_epoch: meta.store_epoch.clone(),
        retention_floor_offset: meta.pruned_through_offset.to_string(),
        high_watermark_offset: meta.high_watermark_offset.to_string(),
        scanned_through_offset: meta.pruned_through_offset.to_string(),
        events: Vec::new(),
        open_attention: Vec::new(),
        execution_states: Vec::new(),
        project_attention_counts: Vec::new(),
        error_code: Some(code),
        error: Some(message.to_string()),
    }
}

fn parse_subscription_row(row: &sea_orm::QueryResult) -> Result<SessionEventSubscription> {
    let filter_raw: String = row.try_get("", "filter_json")?;
    let start_raw: String = row.try_get("", "start_position_json")?;
    let filter_rev: i64 = row.try_get("", "filter_revision")?;
    let committed: i64 = row.try_get("", "committed_offset")?;
    let delivered: i64 = row.try_get("", "delivered_offset")?;
    let lease_gen: i64 = row.try_get("", "lease_generation")?;
    Ok(SessionEventSubscription {
        subscription_id: row.try_get("", "subscription_id")?,
        owner_principal_id: row.try_get("", "owner_principal_id")?,
        name: row.try_get("", "name")?,
        filter_revision: u64::try_from(filter_rev).unwrap_or(1),
        filter: serde_json::from_str(&filter_raw)?,
        enabled: row.try_get("", "enabled")?,
        start_position: serde_json::from_str(&start_raw)?,
        committed_offset: committed.to_string(),
        delivered_offset: delivered.to_string(),
        lease_generation: u64::try_from(lease_gen).unwrap_or(0),
        store_epoch: row.try_get("", "store_epoch")?,
        created_at_ms: row.try_get("", "created_at_ms")?,
        updated_at_ms: row.try_get("", "updated_at_ms")?,
    })
}

fn error_subscribe_response(
    meta: &StoreMeta,
    code: SessionEventErrorCode,
    message: &str,
) -> ClientSessionEventSubscribeResponse {
    ClientSessionEventSubscribeResponse {
        ok: false,
        subscription: None,
        subscriptions: Vec::new(),
        store_epoch: meta.store_epoch.clone(),
        retention_floor_offset: meta.pruned_through_offset.to_string(),
        high_watermark_offset: meta.high_watermark_offset.to_string(),
        error_code: Some(code),
        error: Some(message.to_string()),
    }
}

fn refused_ack(
    subscription_id: &str,
    code: SessionEventErrorCode,
    message: &str,
) -> ClientSessionEventAckResponse {
    ClientSessionEventAckResponse {
        ok: false,
        subscription_id: subscription_id.to_string(),
        committed_offset: None,
        lease_generation: None,
        idempotent: false,
        error_code: Some(code),
        error: Some(message.to_string()),
    }
}

fn status_for_event_error(code: Option<SessionEventErrorCode>) -> StatusCode {
    match code {
        Some(SessionEventErrorCode::Unauthorized) => StatusCode::FORBIDDEN,
        Some(SessionEventErrorCode::NotFound | SessionEventErrorCode::SubscriptionNotFound) => {
            StatusCode::NOT_FOUND
        }
        Some(SessionEventErrorCode::OffsetExpired | SessionEventErrorCode::StoreEpochMismatch) => {
            StatusCode::GONE
        }
        Some(
            SessionEventErrorCode::StaleLease
            | SessionEventErrorCode::StaleRevision
            | SessionEventErrorCode::StaleInstance
            | SessionEventErrorCode::FilterRevisionMismatch
            | SessionEventErrorCode::ConflictingDuplicate,
        ) => StatusCode::CONFLICT,
        Some(SessionEventErrorCode::QuotaExceeded) => StatusCode::TOO_MANY_REQUESTS,
        Some(SessionEventErrorCode::StorageUnavailable) => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    }
}

fn refused_act(
    current_revision: Option<u64>,
    code: SessionEventErrorCode,
    message: &str,
) -> ClientSessionAttentionActResponse {
    ClientSessionAttentionActResponse {
        ok: false,
        request: None,
        current_revision,
        error_code: Some(code),
        error: Some(message.to_string()),
    }
}

/// Convert a [`ClientSessionEventSubscribeResponse`] into a consistent HTTP JSON response.
pub fn subscribe_http_response(
    approved_origin: Option<HeaderValue>,
    resp: &ClientSessionEventSubscribeResponse,
) -> Response {
    let status = if resp.ok {
        StatusCode::OK
    } else {
        status_for_event_error(resp.error_code)
    };
    json_response(status, approved_origin, resp)
}

/// Convert a [`ClientSessionEventAckResponse`] into a consistent HTTP JSON response.
pub fn ack_http_response(
    approved_origin: Option<HeaderValue>,
    resp: &ClientSessionEventAckResponse,
) -> Response {
    let status = if resp.ok {
        StatusCode::OK
    } else {
        status_for_event_error(resp.error_code)
    };
    json_response(status, approved_origin, resp)
}

/// Helper for Axum HTTP `GET /api/v1/events` handler.
pub async fn handle_http_events_list(
    service: &Arc<EventService>,
    server_auth: &TokenVerifier,
    allowed_origins: &[String],
    headers: &HeaderMap,
    raw_query: Option<&str>,
    agent_registry: &AgentRegistry,
) -> Response {
    let approved_origin = match approved_cors_origin(allowed_origins, headers) {
        Ok(origin) => origin,
        Err(status) => return status.into_response(),
    };
    let (acl, _revocation) = match service.authenticate_http(server_auth, headers, raw_query) {
        Ok(ok) => ok,
        Err(status) => return status.into_response(),
    };
    let params = match HttpEventsQueryParams::parse_query(raw_query) {
        Ok(parsed) => parsed,
        Err(error) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                approved_origin,
                &serde_json::json!({
                    "ok": false,
                    "error_code": "invalid_payload",
                    "error": format!("invalid query parameters: {error}"),
                }),
            );
        }
    };
    let payload = params.into_payload(true);
    match service
        .list_events_and_snapshot(&acl, &payload, agent_registry)
        .await
    {
        Ok(resp) => {
            let status = if resp.ok {
                StatusCode::OK
            } else {
                match resp.error_code {
                    Some(SessionEventErrorCode::Unauthorized) => StatusCode::FORBIDDEN,
                    Some(
                        SessionEventErrorCode::OffsetExpired
                        | SessionEventErrorCode::StoreEpochMismatch,
                    ) => StatusCode::GONE,
                    _ => StatusCode::BAD_REQUEST,
                }
            };
            json_response(status, approved_origin, &resp)
        }
        Err(error) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            approved_origin,
            &serde_json::json!({
                "ok": false,
                "error_code": "storage_unavailable",
                "error": error.to_string(),
            }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{ProjectRow, SessionProjectBindingSet};
    use crate::registry::agent::AgentInfo;
    use crate::registry::session::{SessionInfo, SessionStatus};
    use chrono::Utc;
    use http_body_util::BodyExt;
    use nession_protocol::contracts::agent::v1::AgentMetadata;

    const INST_A: &str = "11111111-1111-4111-8111-111111111111";
    const INST_B: &str = "22222222-2222-4222-8222-222222222222";
    const INST_C: &str = "33333333-3333-4333-8333-333333333333";

    fn sample_agent(agent_id: &str, status: AgentStatus) -> AgentInfo {
        AgentInfo {
            agent_id: agent_id.to_string(),
            hostname: format!("{agent_id}.local"),
            ip_address: "127.0.0.1".to_string(),
            port: 9000,
            display_name: Some(agent_id.to_string()),
            connect_url: None,
            addresses: Vec::new(),
            registered_at: Utc::now(),
            last_heartbeat: Utc::now(),
            status,
            metadata: AgentMetadata {
                tmux_version: "3.4".to_string(),
                os_version: "linux x86_64".to_string(),
                nession_version: "0.1.0".to_string(),
                image_tag: "dev".to_string(),
                architecture: "x86_64".to_string(),
                os: "linux".to_string(),
                variant: None,
            },
            session_count: 1,
            active_sessions: 1,
            protocol_manifest: None,
            agent_token: None,
            probe_generation: 0,
            offline_generation: 0,
            registry_revision: 1,
            connectivity_generation: 0,
        }
    }

    fn sample_session(agent_id: &str, session_name: &str, instance_id: &str) -> SessionInfo {
        SessionInfo {
            session_id: format!("{agent_id}:{session_name}"),
            agent_id: agent_id.to_string(),
            session_name: session_name.to_string(),
            status: SessionStatus::Active,
            window_count: 1,
            attached_clients: 0,
            foreground_command: Some("agy".to_string()),
            working_dir: Some("/workspace".to_string()),
            created_at: Utc::now(),
            last_activity: Utc::now(),
            instance_id: Some(instance_id.to_string()),
            server_instance_id: None,
            native_session_id: None,
            parent: None,
            metadata: None,
            activity: None,
            activity_epoch: None,
            activity_generation: 0,
        }
    }

    fn provider_source(provider_id: &str) -> SessionEventSource {
        SessionEventSource {
            kind: SessionEventSourceKind::Provider,
            provider_id: Some(provider_id.to_string()),
            provenance: SessionEventProvenance::Native,
        }
    }

    #[tokio::test]
    async fn orthogonal_status_projection_preserves_open_attention_while_offline_projects_execution_unknown(
    ) -> Result<()> {
        let db = Arc::new(Database::new(":memory:").await?);
        let agent_registry = Arc::new(AgentRegistry::new(30, Arc::clone(&db)));
        let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));

        agent_registry
            .register(sample_agent("agent-a", AgentStatus::Online))
            .await;
        session_registry
            .update_session(sample_session("agent-a", "worker", INST_A))
            .await;

        // 1. Execution starts running.
        let r1 = db
            .events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-exec-1".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "worker".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::ExecutionStarted,
                    source: provider_source("agy"),
                    source_epoch: Some("ep-1".to_string()),
                    source_sequence: Some(1),
                    execution_ref: Some("turn-1".to_string()),
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 1_000,
                    detail: SessionEventDetail::Execution {
                        status: SessionExecutionState::Running,
                        reason: Some("Executing plan".to_string()),
                        recoverable: false,
                    },
                    source_gap_before: false,
                },
                &session_registry,
                1_000,
            )
            .await?;
        assert!(r1.accepted);

        // 2. Open attention request is raised.
        let r2 = db
            .events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-attn-1".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "worker".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::AttentionRequired,
                    source: provider_source("agy"),
                    source_epoch: Some("ep-1".to_string()),
                    source_sequence: Some(2),
                    execution_ref: Some("turn-1".to_string()),
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 1_500,
                    detail: SessionEventDetail::AttentionRequired {
                        attention_ref: "perm-1".to_string(),
                        reason: SessionAttentionReason::Approval,
                        severity: SessionAttentionSeverity::Urgent,
                        title: "Approve migration".to_string(),
                        summary: "Waiting for destructive SQL confirmation".to_string(),
                        reference: Some("tool:sql_exec".to_string()),
                    },
                    source_gap_before: false,
                },
                &session_registry,
                1_500,
            )
            .await?;
        assert!(r2.accepted);

        let online_snap = db
            .events()
            .list_events_and_snapshot(
                &EventAclScope::full("owner"),
                &ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert_eq!(online_snap.open_attention.len(), 1);
        assert_eq!(online_snap.execution_states.len(), 1);
        assert_eq!(
            online_snap.execution_states[0].execution,
            SessionExecutionState::Running
        );

        // 3. Agent goes offline: execution projects `Unknown` (never falsely
        //    claiming live `Running`), while open attention remains preserved!
        agent_registry
            .register(sample_agent("agent-a", AgentStatus::Offline))
            .await;
        db.events()
            .record_agent_connectivity_for_sessions(
                "agent-a",
                SessionConnectivityState::Offline,
                "ep-offline-1",
                &session_registry,
                2_000,
            )
            .await?;

        let offline_snap = db
            .events()
            .list_events_and_snapshot(
                &EventAclScope::full("owner"),
                &ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert_eq!(
            offline_snap.open_attention.len(),
            1,
            "disconnect must never resolve open attention"
        );
        assert_eq!(
            offline_snap.execution_states[0].execution,
            SessionExecutionState::Unknown,
            "offline Agent cannot assert live Running execution"
        );
        Ok(())
    }

    #[tokio::test]
    async fn attention_lifecycle_aggregates_multi_request_acknowledge_vs_source_confirm_and_fences_stale_or_terminated_instances(
    ) -> Result<()> {
        let db = Arc::new(Database::new(":memory:").await?);
        let agent_registry = Arc::new(AgentRegistry::new(30, Arc::clone(&db)));
        let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));

        agent_registry
            .register(sample_agent("agent-a", AgentStatus::Online))
            .await;
        session_registry
            .update_session(sample_session("agent-a", "api", INST_A))
            .await;

        // Publish two open requests on the same Session incarnation.
        for (idx, attn_ref) in ["req-1", "req-2"].into_iter().enumerate() {
            let receipt = db
                .events()
                .publish_agent_event(
                    "agent-a",
                    AgentSessionEventPublishPayload {
                        event_id: format!("evt-open-{idx}"),
                        agent_id: "agent-a".to_string(),
                        session_name: "api".to_string(),
                        instance_id: INST_A.to_string(),
                        server_instance_id: None,
                        native_session_id: None,
                        event_type: SessionEventType::AttentionRequired,
                        source: provider_source("claude-code"),
                        source_epoch: None,
                        source_sequence: None,
                        execution_ref: None,
                        correlation_id: None,
                        causation_id: None,
                        occurred_at_ms: 1_000 + i64::try_from(idx).unwrap_or(0) * 100,
                        detail: SessionEventDetail::AttentionRequired {
                            attention_ref: attn_ref.to_string(),
                            reason: SessionAttentionReason::Approval,
                            severity: SessionAttentionSeverity::Normal,
                            title: format!("Approval {attn_ref}"),
                            summary: "Approve step".to_string(),
                            reference: None,
                        },
                        source_gap_before: false,
                    },
                    &session_registry,
                    1_000 + i64::try_from(idx).unwrap_or(0) * 100,
                )
                .await?;
            assert!(receipt.accepted);
        }

        // Duplicate delivery of evt-open-0 is idempotent; conflicting payload with same event_id is refused.
        let dup = db
            .events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-open-0".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "api".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::AttentionRequired,
                    source: provider_source("claude-code"),
                    source_epoch: None,
                    source_sequence: None,
                    execution_ref: None,
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 1_000,
                    detail: SessionEventDetail::AttentionRequired {
                        attention_ref: "req-1".to_string(),
                        reason: SessionAttentionReason::Approval,
                        severity: SessionAttentionSeverity::Normal,
                        title: "Approval req-1".to_string(),
                        summary: "Approve step".to_string(),
                        reference: None,
                    },
                    source_gap_before: false,
                },
                &session_registry,
                1_500,
            )
            .await?;
        assert!(dup.accepted && dup.deduplicated);

        let conflict = db
            .events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-open-0".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "api".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::AttentionRequired,
                    source: provider_source("claude-code"),
                    source_epoch: None,
                    source_sequence: None,
                    execution_ref: None,
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 1_000,
                    detail: SessionEventDetail::AttentionRequired {
                        attention_ref: "req-1".to_string(),
                        reason: SessionAttentionReason::Approval,
                        severity: SessionAttentionSeverity::Urgent,
                        title: "Tampered payload".to_string(),
                        summary: "Approve step".to_string(),
                        reference: None,
                    },
                    source_gap_before: false,
                },
                &session_registry,
                1_500,
            )
            .await?;
        assert!(!conflict.accepted);
        assert_eq!(
            conflict.error_code,
            Some(SessionEventErrorCode::ConflictingDuplicate)
        );

        let acl = EventAclScope::full("owner");
        let snap1 = db
            .events()
            .list_events_and_snapshot(
                &acl,
                &ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert_eq!(snap1.open_attention.len(), 2);
        assert_eq!(snap1.project_attention_counts.len(), 1);
        assert_eq!(
            snap1.project_attention_counts[0].distinct_session_count, 1,
            "multiple requests on one Session count as 1 distinct Session"
        );
        assert_eq!(snap1.project_attention_counts[0].open_request_count, 2);

        // Acknowledge marks read state without resolving!
        let ack = db
            .events()
            .act_on_attention(
                &acl,
                ClientSessionAttentionActPayload {
                    session_id: "agent-a:api".to_string(),
                    expected_instance_id: INST_A.to_string(),
                    expected_project_id: None,
                    attention_ref: "req-1".to_string(),
                    expected_revision: 1,
                    action: SessionAttentionAction::Acknowledge,
                    authority: None,
                },
                &agent_registry,
                &session_registry,
                2_000,
            )
            .await?;
        assert!(ack.ok);
        assert_eq!(
            ack.request.as_ref().map(|r| r.status),
            Some(SessionAttentionStatus::Acknowledged)
        );

        // UI resolve attempt without source authority is refused!
        let no_auth_resolve = db
            .events()
            .act_on_attention(
                &acl,
                ClientSessionAttentionActPayload {
                    session_id: "agent-a:api".to_string(),
                    expected_instance_id: INST_A.to_string(),
                    expected_project_id: None,
                    attention_ref: "req-1".to_string(),
                    expected_revision: 2,
                    action: SessionAttentionAction::SourceConfirmResolve {
                        reason: Some("clicked row".to_string()),
                    },
                    authority: None,
                },
                &agent_registry,
                &session_registry,
                2_100,
            )
            .await?;
        assert!(!no_auth_resolve.ok);
        assert_eq!(
            no_auth_resolve.error_code,
            Some(SessionEventErrorCode::SourceConfirmationRequired)
        );

        // Authoritative source confirms req-1 resolved -> req-2 still keeps Session in open queue!
        let resolved_one = db
            .events()
            .act_on_attention(
                &acl,
                ClientSessionAttentionActPayload {
                    session_id: "agent-a:api".to_string(),
                    expected_instance_id: INST_A.to_string(),
                    expected_project_id: None,
                    attention_ref: "req-1".to_string(),
                    expected_revision: 2,
                    action: SessionAttentionAction::SourceConfirmResolve {
                        reason: Some("approved_in_provider".to_string()),
                    },
                    authority: Some(SessionEventSourceKind::Provider),
                },
                &agent_registry,
                &session_registry,
                2_200,
            )
            .await?;
        assert!(resolved_one.ok);

        let snap2 = db
            .events()
            .list_events_and_snapshot(
                &acl,
                &ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert_eq!(snap2.open_attention.len(), 1);
        assert_eq!(snap2.open_attention[0].attention_ref, "req-2");

        // Same-name Session replacement (INST_B) cancels obsolete open requests on INST_A
        // and fences delayed old-instance events from mutating INST_B!
        session_registry
            .update_session(sample_session("agent-a", "api", INST_B))
            .await;
        db.events()
            .cancel_replaced_session_instances(
                "agent-a",
                "agent-a:api",
                "api",
                INST_B,
                &session_registry,
                3_000,
            )
            .await?;

        let delayed_old = db
            .events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-delayed-old".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "api".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::AttentionRequired,
                    source: provider_source("claude-code"),
                    source_epoch: None,
                    source_sequence: None,
                    execution_ref: None,
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 2_500,
                    detail: SessionEventDetail::AttentionRequired {
                        attention_ref: "req-late".to_string(),
                        reason: SessionAttentionReason::Input,
                        severity: SessionAttentionSeverity::Urgent,
                        title: "Late event from old instance".to_string(),
                        summary: "Should not reopen".to_string(),
                        reference: None,
                    },
                    source_gap_before: false,
                },
                &session_registry,
                3_100,
            )
            .await?;
        assert!(delayed_old.accepted, "historical fact is still recorded");

        let snap3 = db
            .events()
            .list_events_and_snapshot(
                &acl,
                &ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert!(
            snap3.open_attention.is_empty(),
            "replaced/terminated instance requests must be cancelled and delayed old events fenced"
        );
        Ok(())
    }

    #[tokio::test]
    async fn snapshot_offset_durability_across_server_restart_retention_pruning_epoch_rotation_and_stalled_sse_isolation(
    ) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("events-durability.db");
        let db_path_str = db_path.to_str().expect("utf-8 temp path");

        let initial_epoch = {
            let db = Arc::new(Database::new(db_path_str).await?);
            let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));
            session_registry
                .update_session(sample_session("agent-a", "long-job", INST_A))
                .await;

            // Open an attention request recorded 80 hours ago (older than 72h event retention!).
            let receipt = db
                .events()
                .publish_agent_event(
                    "agent-a",
                    AgentSessionEventPublishPayload {
                        event_id: "evt-80h-old".to_string(),
                        agent_id: "agent-a".to_string(),
                        session_name: "long-job".to_string(),
                        instance_id: INST_A.to_string(),
                        server_instance_id: None,
                        native_session_id: None,
                        event_type: SessionEventType::AttentionRequired,
                        source: provider_source("agy"),
                        source_epoch: None,
                        source_sequence: None,
                        execution_ref: None,
                        correlation_id: None,
                        causation_id: None,
                        occurred_at_ms: 1_000,
                        detail: SessionEventDetail::AttentionRequired {
                            attention_ref: "long-open-1".to_string(),
                            reason: SessionAttentionReason::Blocked,
                            severity: SessionAttentionSeverity::Normal,
                            title: "Long-lived architecture decision".to_string(),
                            summary: "Still waiting after 80h".to_string(),
                            reference: None,
                        },
                        source_gap_before: false,
                    },
                    &session_registry,
                    1_000,
                )
                .await?;
            assert!(receipt.accepted);
            db.events().store_epoch().await?
        };

        // Reopen DB (simulating Server restart), prune 72h event log, and verify:
        // 1. store_epoch persisted across restart;
        // 2. open attention request survives both restart and >72h event pruning;
        // 3. stale offset < pruned_through_offset returns OFFSET_EXPIRED;
        // 4. store_epoch rotation returns STORE_EPOCH_MISMATCH;
        // 5. stalled SSE reader does not block fresh SSE reader or ingestion.
        let db = Arc::new(Database::new(db_path_str).await?);
        let agent_registry = Arc::new(AgentRegistry::new(30, Arc::clone(&db)));
        let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));
        agent_registry
            .register(sample_agent("agent-a", AgentStatus::Online))
            .await;
        session_registry
            .update_session(sample_session("agent-a", "long-job", INST_A))
            .await;

        assert_eq!(db.events().store_epoch().await?, initial_epoch);

        let eighty_hours_ms = 80 * 3600 * 1000;
        let pruned = db
            .events()
            .prune_retained_events(1_000 + eighty_hours_ms, 500)
            .await?;
        assert_eq!(pruned, 1);

        // Publish a fresh event at offset 2 so cursor=1 precedes retention floor=1? Wait:
        // cursor=1 == pruned_through_offset (already consumed offset 1), whereas if a second
        // old event at offset 2 is also pruned (pruned_through_offset = 2), after_offset = 1
        // is strictly behind retention floor and triggers OFFSET_EXPIRED!
        let _ = db
            .events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-79h-old".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "long-job".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::ExecutionSubmitted,
                    source: provider_source("agy"),
                    source_epoch: None,
                    source_sequence: None,
                    execution_ref: None,
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 2_000,
                    detail: SessionEventDetail::Execution {
                        status: SessionExecutionState::Waiting,
                        reason: None,
                        recoverable: false,
                    },
                    source_gap_before: false,
                },
                &session_registry,
                2_000,
            )
            .await?;
        db.events()
            .prune_retained_events(2_000 + eighty_hours_ms, 500)
            .await?;

        let acl = EventAclScope::full("owner");
        let expired = db
            .events()
            .list_events_and_snapshot(
                &acl,
                &ClientSessionEventListPayload {
                    after_offset: Some("1".to_string()),
                    include_snapshot: false,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert!(!expired.ok);
        assert_eq!(
            expired.error_code,
            Some(SessionEventErrorCode::OffsetExpired)
        );

        // Fresh snapshot recovery succeeds and STILL contains the 80h-old open attention request!
        let recovered = db
            .events()
            .list_events_and_snapshot(
                &acl,
                &ClientSessionEventListPayload {
                    after_offset: None,
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert!(recovered.ok);
        assert_eq!(recovered.open_attention.len(), 1);
        assert_eq!(recovered.open_attention[0].attention_ref, "long-open-1");

        // Stalled SSE reader isolation: open a stream whose body we NEVER poll,
        // overflow > SSE_STREAM_QUEUE_CAPACITY events, and verify ingestion and a
        // healthy consumer complete immediately without blocking.
        let shutdown = CancellationToken::new();
        let _stalled_response = db
            .events()
            .open_sse_stream(
                EventAclScope::full("stalled-client"),
                None,
                ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                None,
                Arc::clone(&agent_registry),
                shutdown.clone(),
                None,
            )
            .await;

        for idx in 0..(SSE_STREAM_QUEUE_CAPACITY + 12) {
            let receipt = db
                .events()
                .publish_agent_event(
                    "agent-a",
                    AgentSessionEventPublishPayload {
                        event_id: format!("evt-burst-{idx}"),
                        agent_id: "agent-a".to_string(),
                        session_name: "long-job".to_string(),
                        instance_id: INST_A.to_string(),
                        server_instance_id: None,
                        native_session_id: None,
                        event_type: SessionEventType::ExecutionStarted,
                        source: provider_source("agy"),
                        source_epoch: None,
                        source_sequence: None,
                        execution_ref: None,
                        correlation_id: None,
                        causation_id: None,
                        occurred_at_ms: 900_000_000 + i64::try_from(idx).unwrap_or(0),
                        detail: SessionEventDetail::Execution {
                            status: SessionExecutionState::Running,
                            reason: None,
                            recoverable: false,
                        },
                        source_gap_before: false,
                    },
                    &session_registry,
                    900_000_000 + i64::try_from(idx).unwrap_or(0),
                )
                .await?;
            assert!(receipt.accepted);
        }

        // Rotate store_epoch (backup/restore simulation) -> stale epoch cursor is refused cleanly.
        let rotated_epoch = db.events().rotate_store_epoch().await?;
        assert_ne!(rotated_epoch, initial_epoch);
        let epoch_mismatch = db
            .events()
            .list_events_and_snapshot(
                &acl,
                &ClientSessionEventListPayload {
                    expected_store_epoch: Some(initial_epoch),
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert!(!epoch_mismatch.ok);
        assert_eq!(
            epoch_mismatch.error_code,
            Some(SessionEventErrorCode::StoreEpochMismatch)
        );
        shutdown.cancel();
        Ok(())
    }

    #[tokio::test]
    async fn project_acl_live_sse_revocation_query_token_rejection_secret_redaction_and_stale_revision_refusal(
    ) -> Result<()> {
        let db = Arc::new(Database::new(":memory:").await?);
        let agent_registry = Arc::new(AgentRegistry::new(30, Arc::clone(&db)));
        let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));

        db.insert_project(&ProjectRow {
            project_id: "proj-alpha".to_string(),
            revision: 1,
            name: "Alpha".to_string(),
            description: None,
            source: None,
            locations: Vec::new(),
            session_defaults: None,
            image_digest: None,
            created_at: 1,
            updated_at: 1,
        })
        .await?;
        db.insert_project(&ProjectRow {
            project_id: "proj-beta".to_string(),
            revision: 1,
            name: "Beta".to_string(),
            description: None,
            source: None,
            locations: Vec::new(),
            session_defaults: None,
            image_digest: None,
            created_at: 1,
            updated_at: 1,
        })
        .await?;

        agent_registry
            .register(sample_agent("agent-a", AgentStatus::Online))
            .await;
        session_registry
            .update_session(sample_session("agent-a", "alpha-sess", INST_A))
            .await;
        session_registry
            .update_session(sample_session("agent-a", "beta-sess", INST_B))
            .await;
        session_registry
            .update_session(sample_session("agent-a", "unbound-sess", INST_C))
            .await;

        db.set_session_project_binding_if_revision(
            &SessionProjectBindingSet {
                session_id: "agent-a:alpha-sess".to_string(),
                agent_id: "agent-a".to_string(),
                project_id: "proj-alpha".to_string(),
                incarnation_id: INST_A.to_string(),
                agent_created_at: 1,
                updated_at: 1,
            },
            None,
        )
        .await?;
        db.set_session_project_binding_if_revision(
            &SessionProjectBindingSet {
                session_id: "agent-a:beta-sess".to_string(),
                agent_id: "agent-a".to_string(),
                project_id: "proj-beta".to_string(),
                incarnation_id: INST_B.to_string(),
                agent_created_at: 1,
                updated_at: 1,
            },
            None,
        )
        .await?;

        // Publish attention events to proj-alpha (with secret + ANSI in summary!), proj-beta, and unassigned.
        for (evt_id, name, inst, secret_text) in [
            (
                "evt-alpha",
                "alpha-sess",
                INST_A,
                "\u{1b}[31mApprove deploy\u{1b}[0m with Authorization: Bearer sk-live-secret-999999999",
            ),
            ("evt-beta", "beta-sess", INST_B, "Secret beta details"),
            ("evt-unbound", "unbound-sess", INST_C, "Unassigned details"),
        ] {
            let receipt = db
                .events()
                .publish_agent_event(
                    "agent-a",
                    AgentSessionEventPublishPayload {
                        event_id: evt_id.to_string(),
                        agent_id: "agent-a".to_string(),
                        session_name: name.to_string(),
                        instance_id: inst.to_string(),
                        server_instance_id: None,
                        native_session_id: None,
                        event_type: SessionEventType::AttentionRequired,
                        source: provider_source("agy"),
                        source_epoch: None,
                        source_sequence: None,
                        execution_ref: None,
                        correlation_id: None,
                        causation_id: None,
                        occurred_at_ms: 5_000,
                        detail: SessionEventDetail::AttentionRequired {
                            attention_ref: format!("ref-{evt_id}"),
                            reason: SessionAttentionReason::Approval,
                            severity: SessionAttentionSeverity::Urgent,
                            title: format!("Title {evt_id}"),
                            summary: secret_text.to_string(),
                            reference: Some("https://user:hunter2@internal.example/hook?token=xyz987654".to_string()),
                        },
                        source_gap_before: false,
                    },
                    &session_registry,
                    5_000,
                )
                .await?;
            assert!(receipt.accepted);
        }

        // Register scoped principal authorized ONLY for proj-alpha (no proj-beta, no unassigned).
        let mut allowed = BTreeSet::new();
        allowed.insert("proj-alpha".to_string());
        let _token_handle = db.events().register_scoped_grant(
            "viewer-alpha",
            "scoped-alpha-token-123",
            allowed,
            false,
        );

        let server_auth = TokenVerifier::new("owner-root-secret");

        // URL query token MUST be rejected with 401 even when valid!
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer scoped-alpha-token-123"),
        );
        assert_eq!(
            db.events()
                .authenticate_http(&server_auth, &headers, Some("token=scoped-alpha-token-123"))
                .unwrap_err(),
            StatusCode::UNAUTHORIZED
        );

        let (alpha_acl, alpha_revocation) = db
            .events()
            .authenticate_http(&server_auth, &headers, None)
            .expect("header bearer token authenticates");

        // Scoped snapshot + events contain ONLY proj-alpha, with secrets & ANSI redacted!
        let alpha_view = db
            .events()
            .list_events_and_snapshot(
                &alpha_acl,
                &ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert!(alpha_view.ok);
        assert_eq!(alpha_view.events.len(), 1);
        assert_eq!(alpha_view.open_attention.len(), 1);
        assert_eq!(
            alpha_view.open_attention[0].project_id.as_deref(),
            Some("proj-alpha")
        );
        assert!(!alpha_view.open_attention[0]
            .summary
            .contains("sk-live-secret"));
        assert!(!alpha_view.open_attention[0].summary.contains("\u{1b}"));
        assert!(!alpha_view.open_attention[0]
            .reference
            .as_deref()
            .unwrap_or_default()
            .contains("hunter2"));
        assert_eq!(alpha_view.project_attention_counts.len(), 1);
        assert_eq!(
            alpha_view.project_attention_counts[0].project_id.as_deref(),
            Some("proj-alpha")
        );

        // Requesting proj-beta explicitly is refused with Unauthorized and zero leaked counts!
        let forbidden_list = db
            .events()
            .list_events_and_snapshot(
                &alpha_acl,
                &ClientSessionEventListPayload {
                    project_ids: vec!["proj-beta".to_string()],
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert!(!forbidden_list.ok);
        assert_eq!(
            forbidden_list.error_code,
            Some(SessionEventErrorCode::Unauthorized)
        );
        assert!(forbidden_list.project_attention_counts.is_empty());

        // Cross-project action on proj-beta is refused with Unauthorized without revealing revision!
        let forbidden_act = db
            .events()
            .act_on_attention(
                &alpha_acl,
                ClientSessionAttentionActPayload {
                    session_id: "agent-a:beta-sess".to_string(),
                    expected_instance_id: INST_B.to_string(),
                    expected_project_id: Some("proj-beta".to_string()),
                    attention_ref: "ref-evt-beta".to_string(),
                    expected_revision: 999,
                    action: SessionAttentionAction::Acknowledge,
                    authority: None,
                },
                &agent_registry,
                &session_registry,
                6_000,
            )
            .await?;
        assert!(!forbidden_act.ok);
        assert_eq!(
            forbidden_act.error_code,
            Some(SessionEventErrorCode::Unauthorized)
        );
        assert_eq!(forbidden_act.current_revision, None);

        // Stale revision on authorized proj-alpha request is refused with StaleRevision + current_revision!
        let stale_rev = db
            .events()
            .act_on_attention(
                &alpha_acl,
                ClientSessionAttentionActPayload {
                    session_id: "agent-a:alpha-sess".to_string(),
                    expected_instance_id: INST_A.to_string(),
                    expected_project_id: Some("proj-alpha".to_string()),
                    attention_ref: "ref-evt-alpha".to_string(),
                    expected_revision: 99,
                    action: SessionAttentionAction::Acknowledge,
                    authority: None,
                },
                &agent_registry,
                &session_registry,
                6_100,
            )
            .await?;
        assert!(!stale_rev.ok);
        assert_eq!(
            stale_rev.error_code,
            Some(SessionEventErrorCode::StaleRevision)
        );
        assert_eq!(stale_rev.current_revision, Some(1));

        // Open live SSE stream for viewer-alpha, then revoke grant -> stream closes immediately!
        let shutdown = CancellationToken::new();
        let sse_resp = db
            .events()
            .open_sse_stream(
                alpha_acl,
                alpha_revocation,
                ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                None,
                Arc::clone(&agent_registry),
                shutdown.clone(),
                None,
            )
            .await;
        assert_eq!(sse_resp.status(), StatusCode::OK);
        assert!(db.events().revoke_scoped_grant("viewer-alpha"));

        let collected =
            tokio::time::timeout(Duration::from_secs(3), sse_resp.into_body().collect())
                .await
                .expect("revoked SSE stream must terminate promptly")?;
        let text = String::from_utf8_lossy(&collected.to_bytes()).into_owned();
        assert!(text.contains("event: session.event.snapshot"));
        assert!(!text.contains("proj-beta"));
        assert!(!text.contains("unbound-sess"));
        Ok(())
    }

    #[tokio::test]
    async fn binding_projection_persists_last_verified_and_marks_offline_stale() -> Result<()> {
        let db = Arc::new(Database::new(":memory:").await?);
        let agent_registry = Arc::new(AgentRegistry::new(30, Arc::clone(&db)));
        let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));

        agent_registry
            .register(sample_agent("agent-a", AgentStatus::Online))
            .await;
        session_registry
            .update_session(sample_session("agent-a", "worker", INST_A))
            .await;

        // Establish verified binding.
        db.events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-bind-1".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "worker".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::BindingEstablished,
                    source: provider_source("agy"),
                    source_epoch: Some("ep-1".to_string()),
                    source_sequence: Some(1),
                    execution_ref: None,
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 1_000,
                    detail: SessionEventDetail::Binding {
                        provider_id: "agy".to_string(),
                        conversation_id: Some("conv-live-1".to_string()),
                        reason: None,
                        storage_scope_id: Some("scope-1".to_string()),
                        runtime_instance_id: Some("rt-1".to_string()),
                        binding_state: Some("verified".to_string()),
                        control_mode: Some("observation_only".to_string()),
                        activity: Some("busy".to_string()),
                        waiting_reason: None,
                        freshness: Some("current".to_string()),
                    },
                    source_gap_before: false,
                },
                &session_registry,
                1_000,
            )
            .await?;

        let mut online = std::collections::HashSet::new();
        online.insert("agent-a".to_string());
        let batch_online = db
            .events()
            .batch_binding_projections(&[INST_A.to_string()], &online)
            .await?;
        let p = batch_online
            .get(INST_A)
            .expect("binding projection present");
        assert_eq!(p.provider_id, "agy");
        assert_eq!(p.binding_state, "verified");
        assert_eq!(p.conversation_id.as_deref(), Some("conv-live-1"));
        assert_eq!(
            p.last_verified_conversation_id.as_deref(),
            Some("conv-live-1")
        );
        assert_eq!(p.activity, "busy");
        assert_eq!(p.freshness, "current");

        // Invalidate binding: live conversation clears, last_verified_* survives.
        db.events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-bind-2".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "worker".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::BindingInvalidated,
                    source: provider_source("agy"),
                    source_epoch: Some("ep-1".to_string()),
                    source_sequence: Some(2),
                    execution_ref: None,
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 2_000,
                    detail: SessionEventDetail::Binding {
                        provider_id: "agy".to_string(),
                        conversation_id: Some("conv-live-1".to_string()),
                        reason: Some("process_absent".to_string()),
                        storage_scope_id: Some("scope-1".to_string()),
                        runtime_instance_id: Some("rt-1".to_string()),
                        binding_state: Some("unbound".to_string()),
                        control_mode: None,
                        activity: Some("unknown".to_string()),
                        waiting_reason: None,
                        freshness: Some("current".to_string()),
                    },
                    source_gap_before: false,
                },
                &session_registry,
                2_000,
            )
            .await?;

        let batch_after = db
            .events()
            .batch_binding_projections(&[INST_A.to_string()], &online)
            .await?;
        let inv = batch_after
            .get(INST_A)
            .expect("projection after invalidation");
        assert_eq!(inv.binding_state, "unbound");
        assert_eq!(inv.conversation_id, None);
        assert_eq!(
            inv.last_verified_conversation_id.as_deref(),
            Some("conv-live-1")
        );
        assert_eq!(inv.binding_reason.as_deref(), Some("process_absent"));
        assert_eq!(inv.freshness, "current");

        // Offline Agent degrades freshness to "stale" while preserving last_verified_*.
        let empty_online = std::collections::HashSet::new();
        let batch_offline = db
            .events()
            .batch_binding_projections(&[INST_A.to_string()], &empty_online)
            .await?;
        let off = batch_offline.get(INST_A).expect("projection while offline");
        assert_eq!(off.freshness, "stale");
        assert_eq!(
            off.last_verified_conversation_id.as_deref(),
            Some("conv-live-1")
        );

        // Snapshot execution projection exposes the same binding.
        let snap = db
            .events()
            .list_events_and_snapshot(
                &EventAclScope::full("owner"),
                &ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert_eq!(snap.execution_states.len(), 1);
        assert_eq!(
            snap.execution_states[0]
                .coding_agent_binding
                .as_ref()
                .and_then(|b| b.last_verified_conversation_id.as_deref()),
            Some("conv-live-1")
        );
        Ok(())
    }

    #[tokio::test]
    async fn orphan_attention_reconciles_on_resumed_execution_while_preserving_explicit_permissions_and_workflow(
    ) -> Result<()> {
        let db = Arc::new(Database::new(":memory:").await?);
        let agent_registry = Arc::new(AgentRegistry::new(30, Arc::clone(&db)));
        let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));

        agent_registry
            .register(sample_agent("agent-a", AgentStatus::Online))
            .await;
        session_registry
            .update_session(sample_session("agent-a", "worker", INST_A))
            .await;

        let open_cases = [
            (
                "evt-open-osc",
                provider_source("osc7501"),
                "osc7501:permission",
                SessionAttentionReason::Approval,
            ),
            (
                "evt-open-wait",
                provider_source("claude"),
                "claude:input_required",
                SessionAttentionReason::Input,
            ),
            (
                "evt-open-perm",
                provider_source("agy"),
                "agy:perm:real-1",
                SessionAttentionReason::Approval,
            ),
            (
                "evt-open-wf",
                SessionEventSource {
                    kind: SessionEventSourceKind::Workflow,
                    provider_id: Some("workflow".to_string()),
                    provenance: SessionEventProvenance::Native,
                },
                "workflow:release_gate",
                SessionAttentionReason::Approval,
            ),
        ];
        for (idx, (evt_id, src, attn_ref, reason)) in open_cases.into_iter().enumerate() {
            let receipt = db
                .events()
                .publish_agent_event(
                    "agent-a",
                    AgentSessionEventPublishPayload {
                        event_id: evt_id.to_string(),
                        agent_id: "agent-a".to_string(),
                        session_name: "worker".to_string(),
                        instance_id: INST_A.to_string(),
                        server_instance_id: None,
                        native_session_id: None,
                        event_type: SessionEventType::AttentionRequired,
                        source: src,
                        source_epoch: None,
                        source_sequence: None,
                        execution_ref: None,
                        correlation_id: None,
                        causation_id: None,
                        occurred_at_ms: 1_000 + i64::try_from(idx).unwrap_or(0),
                        detail: SessionEventDetail::AttentionRequired {
                            attention_ref: attn_ref.to_string(),
                            reason,
                            severity: SessionAttentionSeverity::Urgent,
                            title: attn_ref.to_string(),
                            summary: "Pending human action".to_string(),
                            reference: None,
                        },
                        source_gap_before: false,
                    },
                    &session_registry,
                    1_000 + i64::try_from(idx).unwrap_or(0),
                )
                .await?;
            assert!(receipt.accepted);
        }

        // Verified `claude-code` resumes Running: closes `claude:input_required` (alias!)
        // and generic `osc7501:permission`, while preserving explicit `agy:perm:real-1`
        // and `workflow:release_gate`!
        let r_run = db
            .events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-claude-run".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "worker".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::ExecutionStarted,
                    source: provider_source("claude-code"),
                    source_epoch: None,
                    source_sequence: None,
                    execution_ref: Some("turn-2".to_string()),
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 2_000,
                    detail: SessionEventDetail::Execution {
                        status: SessionExecutionState::Running,
                        reason: None,
                        recoverable: false,
                    },
                    source_gap_before: false,
                },
                &session_registry,
                2_000,
            )
            .await?;
        assert!(r_run.accepted);

        let acl = EventAclScope::full("owner");
        let after_run = db
            .events()
            .list_events_and_snapshot(
                &acl,
                &ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        let remaining_refs: Vec<&str> = after_run
            .open_attention
            .iter()
            .map(|r| r.attention_ref.as_str())
            .collect();
        assert_eq!(
            remaining_refs,
            vec!["agy:perm:real-1", "workflow:release_gate"]
        );
        assert!(after_run.events.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::AttentionResolved { attention_ref, reason, .. }
                if attention_ref == "claude:input_required"
                    && reason.as_deref() == Some("reconciled_execution_running")
        )));
        assert!(after_run.events.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::AttentionResolved { attention_ref, .. }
                if attention_ref == "osc7501:permission"
        )));

        // Authoritative empty-permission reconciliation from `agy` closes orphaned `agy:perm:real-1`
        // while keeping `workflow:release_gate` untouched!
        let r_empty = db
            .events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-agy-empty-perms".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "worker".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::SessionStarted,
                    source: provider_source("agy"),
                    source_epoch: None,
                    source_sequence: None,
                    execution_ref: None,
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 2_500,
                    detail: SessionEventDetail::Execution {
                        status: SessionExecutionState::Idle,
                        reason: Some("permissions_reconciled_empty".to_string()),
                        recoverable: false,
                    },
                    source_gap_before: false,
                },
                &session_registry,
                2_500,
            )
            .await?;
        assert!(r_empty.accepted);

        let after_empty = db
            .events()
            .list_events_and_snapshot(
                &acl,
                &ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        let final_refs: Vec<&str> = after_empty
            .open_attention
            .iter()
            .map(|r| r.attention_ref.as_str())
            .collect();
        assert_eq!(final_refs, vec!["workflow:release_gate"]);
        Ok(())
    }

    #[tokio::test]
    async fn user_dismiss_is_fenced_records_user_dismissed_and_preserves_source_confirm_boundary(
    ) -> Result<()> {
        let db = Arc::new(Database::new(":memory:").await?);
        let agent_registry = Arc::new(AgentRegistry::new(30, Arc::clone(&db)));
        let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));

        agent_registry
            .register(sample_agent("agent-a", AgentStatus::Online))
            .await;
        session_registry
            .update_session(sample_session("agent-a", "api", INST_A))
            .await;

        let opened = db
            .events()
            .publish_agent_event(
                "agent-a",
                AgentSessionEventPublishPayload {
                    event_id: "evt-dismiss-open".to_string(),
                    agent_id: "agent-a".to_string(),
                    session_name: "api".to_string(),
                    instance_id: INST_A.to_string(),
                    server_instance_id: None,
                    native_session_id: None,
                    event_type: SessionEventType::AttentionRequired,
                    source: provider_source("agy"),
                    source_epoch: None,
                    source_sequence: None,
                    execution_ref: None,
                    correlation_id: None,
                    causation_id: None,
                    occurred_at_ms: 1_000,
                    detail: SessionEventDetail::AttentionRequired {
                        attention_ref: "agy:osc7501:permission".to_string(),
                        reason: SessionAttentionReason::Approval,
                        severity: SessionAttentionSeverity::Urgent,
                        title: "Stuck permission".to_string(),
                        summary: "Already handled in terminal".to_string(),
                        reference: None,
                    },
                    source_gap_before: false,
                },
                &session_registry,
                1_000,
            )
            .await?;
        assert!(opened.accepted);

        let acl = EventAclScope::full("owner");
        // Untrusted browser SourceConfirmResolve without authority still refused (#5658 SC-06).
        let spoof_resolve = db
            .events()
            .act_on_attention(
                &acl,
                ClientSessionAttentionActPayload {
                    session_id: "agent-a:api".to_string(),
                    expected_instance_id: INST_A.to_string(),
                    expected_project_id: None,
                    attention_ref: "agy:osc7501:permission".to_string(),
                    expected_revision: 1,
                    action: SessionAttentionAction::SourceConfirmResolve {
                        reason: Some("spoofed".to_string()),
                    },
                    authority: None,
                },
                &agent_registry,
                &session_registry,
                1_100,
            )
            .await?;
        assert!(!spoof_resolve.ok);
        assert_eq!(
            spoof_resolve.error_code,
            Some(SessionEventErrorCode::SourceConfirmationRequired)
        );

        // Unauthorized ACL refused before revealing state.
        let denied_acl = EventAclScope::ScopedProjects {
            principal_id: "other".to_string(),
            allowed_projects: ["proj-other".to_string()].into_iter().collect(),
            allow_unassigned: false,
            allowed_agents: None,
        };
        let acl_refused = db
            .events()
            .act_on_attention(
                &denied_acl,
                ClientSessionAttentionActPayload {
                    session_id: "agent-a:api".to_string(),
                    expected_instance_id: INST_A.to_string(),
                    expected_project_id: None,
                    attention_ref: "agy:osc7501:permission".to_string(),
                    expected_revision: 1,
                    action: SessionAttentionAction::Dismiss { reason: None },
                    authority: None,
                },
                &agent_registry,
                &session_registry,
                1_150,
            )
            .await?;
        assert!(!acl_refused.ok);
        assert_eq!(
            acl_refused.error_code,
            Some(SessionEventErrorCode::Unauthorized)
        );

        // Stale instance_id refused.
        let stale_inst = db
            .events()
            .act_on_attention(
                &acl,
                ClientSessionAttentionActPayload {
                    session_id: "agent-a:api".to_string(),
                    expected_instance_id: INST_B.to_string(),
                    expected_project_id: None,
                    attention_ref: "agy:osc7501:permission".to_string(),
                    expected_revision: 1,
                    action: SessionAttentionAction::Dismiss { reason: None },
                    authority: None,
                },
                &agent_registry,
                &session_registry,
                1_200,
            )
            .await?;
        assert!(!stale_inst.ok);
        assert_eq!(
            stale_inst.error_code,
            Some(SessionEventErrorCode::StaleInstance)
        );

        // Stale revision refused.
        let stale_rev = db
            .events()
            .act_on_attention(
                &acl,
                ClientSessionAttentionActPayload {
                    session_id: "agent-a:api".to_string(),
                    expected_instance_id: INST_A.to_string(),
                    expected_project_id: None,
                    attention_ref: "agy:osc7501:permission".to_string(),
                    expected_revision: 99,
                    action: SessionAttentionAction::Dismiss { reason: None },
                    authority: None,
                },
                &agent_registry,
                &session_registry,
                1_250,
            )
            .await?;
        assert!(!stale_rev.ok);
        assert_eq!(
            stale_rev.error_code,
            Some(SessionEventErrorCode::StaleRevision)
        );

        // Valid fenced Dismiss succeeds with `user_dismissed` and emits canonical `attention.resolved`.
        let dismissed = db
            .events()
            .act_on_attention(
                &acl,
                ClientSessionAttentionActPayload {
                    session_id: "agent-a:api".to_string(),
                    expected_instance_id: INST_A.to_string(),
                    expected_project_id: None,
                    attention_ref: "agy:osc7501:permission".to_string(),
                    expected_revision: 1,
                    action: SessionAttentionAction::Dismiss { reason: None },
                    authority: None,
                },
                &agent_registry,
                &session_registry,
                1_300,
            )
            .await?;
        assert!(dismissed.ok);
        let req = dismissed.request.expect("dismissed request");
        assert_eq!(req.status, SessionAttentionStatus::Resolved);
        assert_eq!(req.resolution_reason.as_deref(), Some("user_dismissed"));
        assert_eq!(req.revision, 2);

        let snap = db
            .events()
            .list_events_and_snapshot(
                &acl,
                &ClientSessionEventListPayload {
                    include_snapshot: true,
                    ..Default::default()
                },
                &agent_registry,
            )
            .await?;
        assert!(snap.open_attention.is_empty());
        assert!(snap.events.iter().any(|e| matches!(
            (&e.source.kind, &e.detail),
            (
                SessionEventSourceKind::Server,
                SessionEventDetail::AttentionResolved {
                    attention_ref,
                    status: SessionAttentionStatus::Resolved,
                    reason,
                }
            ) if attention_ref == "agy:osc7501:permission"
                && reason.as_deref() == Some("user_dismissed")
        )));
        Ok(())
    }
}
