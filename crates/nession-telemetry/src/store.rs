//! Dedicated SQLite telemetry store (`#4851`):
//! - Config desired state & per-node sync tracking
//! - Event ledger with `UNIQUE(source_namespace, event_id)` deduplication
//! - Payload-hash conflict quarantine (never silently overwrites)
//! - Atomic transaction for ledger + typed projections + forwarding outbox
//! - Separate bounded metric snapshots table
//! - Explicit retention, dedup horizon, gaps, and history preservation

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::TelemetryError;
use crate::model::TelemetryConfigDocument;

/// Structured business event persisted into the ledger and projections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusinessEventEnvelope {
    pub source_namespace: String,
    pub event_id: String,
    pub schema_version: String,
    pub event_time_ms: i64,
    pub observed_time_ms: i64,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    pub class_set: Vec<String>,
    pub kind: BusinessEventKind,
}

/// Typed projection payload variants for durable business events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BusinessEventKind {
    UsageRecord {
        provider: String,
        model: Option<String>,
        client: Option<String>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cache_read_tokens: Option<u64>,
        cache_write_tokens: Option<u64>,
        reasoning_tokens: Option<u64>,
        is_subagent: bool,
        coverage_status: String,
    },
    WorkInterval {
        state: String,
        start_ms: i64,
        end_ms: i64,
        session_lifetime: bool,
    },
    IssueExecution {
        attempt_kind: String,
        parent_attempt_id: Option<String>,
        lead_start_ms: Option<i64>,
        execution_start_ms: Option<i64>,
        execution_end_ms: Option<i64>,
        review_start_ms: Option<i64>,
        review_end_ms: Option<i64>,
        accepted: bool,
    },
    Generic {
        event_name: String,
        payload_json: String,
    },
}

/// Outcome of committing one event into the ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerInsertOutcome {
    Inserted,
    DuplicateIdempotent,
    QuarantinedConflict,
}

/// Node configuration reconciliation record persisted on the Server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSyncRecord {
    pub node_id: String,
    pub desired_revision: u64,
    pub applied_revision: u64,
    pub sync_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_applied_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_snapshot_at_ms: Option<i64>,
}

/// One pending durable forwarding item written atomically with ingest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardOutboxItem {
    pub id: i64,
    pub sink_id: String,
    pub signal: String,
    pub payload: Vec<u8>,
    pub attempts: u32,
}

/// Retention and storage health metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionStatus {
    pub ledger_count: u64,
    pub quarantine_count: u64,
    pub outbox_pending_count: u64,
    pub metric_snapshot_count: u64,
    pub dedup_horizon_ms: Option<i64>,
    pub purged_before_ms: Option<i64>,
    pub gap_count: u64,
    pub last_storage_error: Option<String>,
}

/// Persisted metric snapshot entry (separate from business event ledger).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredMetricSnapshot {
    pub id: i64,
    pub node_id: String,
    pub collected_at_ms: i64,
    pub generation: u64,
    pub payload_json: String,
}

/// Summary of one atomic ingest transaction.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IngestCommitSummary {
    pub inserted: u64,
    pub duplicates: u64,
    pub quarantined: u64,
    pub outbox_enqueued: u64,
}

/// Dedicated SQLite store owned by the Server (never shares transactions with
/// core DB).
#[derive(Clone)]
pub struct TelemetryStore {
    conn: Arc<Mutex<Connection>>,
}

impl std::fmt::Debug for TelemetryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryStore").finish()
    }
}

impl TelemetryStore {
    pub fn open(path: &Path) -> Result<Self, TelemetryError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    TelemetryError::Storage(format!(
                        "create telemetry store dir '{}': {err}",
                        parent.display()
                    ))
                })?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|err| TelemetryError::Storage(format!("open telemetry db: {err}")))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, TelemetryError> {
        let conn = Connection::open_in_memory().map_err(|err| {
            TelemetryError::Storage(format!("open in-memory telemetry db: {err}"))
        })?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, TelemetryError> {
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|err| TelemetryError::Storage(format!("telemetry busy_timeout: {err}")))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = FULL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS telemetry_config_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                revision INTEGER NOT NULL,
                document_json TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS telemetry_node_sync (
                node_id TEXT PRIMARY KEY,
                desired_revision INTEGER NOT NULL,
                applied_revision INTEGER NOT NULL DEFAULT 0,
                sync_state TEXT NOT NULL,
                last_error TEXT,
                last_applied_at_ms INTEGER,
                last_snapshot_at_ms INTEGER
            );

            CREATE TABLE IF NOT EXISTS telemetry_secret_refs (
                ref_id TEXT PRIMARY KEY,
                scheme TEXT NOT NULL,
                header_name TEXT,
                secret_value TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS telemetry_event_ledger (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                source_namespace TEXT NOT NULL,
                event_id TEXT NOT NULL,
                schema_version TEXT NOT NULL,
                event_time_ms INTEGER NOT NULL,
                observed_time_ms INTEGER NOT NULL,
                received_time_ms INTEGER NOT NULL,
                agent_id TEXT NOT NULL,
                session_id TEXT,
                instance_id TEXT,
                project_id TEXT,
                repo TEXT,
                issue_ref TEXT,
                task_id TEXT,
                attempt_id TEXT,
                conversation_id TEXT,
                class_set TEXT NOT NULL,
                payload_hash TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                UNIQUE(source_namespace, event_id)
            );
            CREATE INDEX IF NOT EXISTS idx_ledger_event_time
                ON telemetry_event_ledger (event_time_ms);

            CREATE TABLE IF NOT EXISTS telemetry_event_quarantine (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                source_namespace TEXT NOT NULL,
                event_id TEXT NOT NULL,
                existing_hash TEXT NOT NULL,
                incoming_hash TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                reason TEXT NOT NULL,
                quarantined_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS telemetry_usage_records (
                ledger_id INTEGER PRIMARY KEY REFERENCES telemetry_event_ledger(id) ON DELETE CASCADE,
                event_time_ms INTEGER NOT NULL,
                agent_id TEXT NOT NULL,
                project_id TEXT,
                session_id TEXT,
                issue_ref TEXT,
                provider TEXT NOT NULL,
                model TEXT,
                client TEXT,
                input_tokens INTEGER,
                output_tokens INTEGER,
                cache_read_tokens INTEGER,
                cache_write_tokens INTEGER,
                reasoning_tokens INTEGER,
                is_subagent INTEGER NOT NULL DEFAULT 0,
                coverage_status TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_usage_event_time
                ON telemetry_usage_records (event_time_ms, provider);

            CREATE TABLE IF NOT EXISTS telemetry_work_intervals (
                ledger_id INTEGER PRIMARY KEY REFERENCES telemetry_event_ledger(id) ON DELETE CASCADE,
                agent_id TEXT NOT NULL,
                project_id TEXT,
                session_id TEXT,
                issue_ref TEXT,
                state TEXT NOT NULL,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL,
                session_lifetime INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS telemetry_issue_executions (
                ledger_id INTEGER PRIMARY KEY REFERENCES telemetry_event_ledger(id) ON DELETE CASCADE,
                agent_id TEXT NOT NULL,
                project_id TEXT,
                issue_ref TEXT,
                attempt_id TEXT,
                parent_attempt_id TEXT,
                attempt_kind TEXT NOT NULL,
                lead_start_ms INTEGER,
                execution_start_ms INTEGER,
                execution_end_ms INTEGER,
                review_start_ms INTEGER,
                review_end_ms INTEGER,
                accepted INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS telemetry_metric_snapshots (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                node_id TEXT NOT NULL,
                collected_at_ms INTEGER NOT NULL,
                generation INTEGER NOT NULL,
                payload_json TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_metric_snapshots_time
                ON telemetry_metric_snapshots (collected_at_ms);

            CREATE TABLE IF NOT EXISTS telemetry_forward_outbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                sink_id TEXT NOT NULL,
                signal TEXT NOT NULL,
                payload BLOB NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                next_attempt_at_ms INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                created_at_ms INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_forward_outbox_sink
                ON telemetry_forward_outbox (sink_id, next_attempt_at_ms, id);

            CREATE TABLE IF NOT EXISTS telemetry_retention_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                dedup_horizon_ms INTEGER,
                purged_before_ms INTEGER,
                gap_count INTEGER NOT NULL DEFAULT 0,
                last_storage_error TEXT
            );
            INSERT OR IGNORE INTO telemetry_retention_state (id, gap_count) VALUES (1, 0);
            "#,
        )
        .map_err(|err| TelemetryError::Storage(format!("init telemetry schema: {err}")))?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Load persisted config document or return safe default (`revision = 0`, disabled).
    pub fn load_config(&self) -> Result<TelemetryConfigDocument, TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT document_json FROM telemetry_config_state WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| TelemetryError::Storage(format!("load config: {err}")))?;
        match raw {
            Some(json) => serde_json::from_str(&json)
                .map_err(|err| TelemetryError::Storage(format!("decode config json: {err}"))),
            None => Ok(TelemetryConfigDocument::default()),
        }
    }

    /// Persist config document atomically using monotonic revision CAS.
    pub fn save_config_cas(
        &self,
        expected_revision: u64,
        doc: &TelemetryConfigDocument,
    ) -> Result<u64, TelemetryError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction()
            .map_err(|err| TelemetryError::Storage(format!("begin config cas tx: {err}")))?;
        let current_rev: u64 = tx
            .query_row(
                "SELECT revision FROM telemetry_config_state WHERE id = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|err| TelemetryError::Storage(format!("read current config rev: {err}")))?
            .and_then(|v| u64::try_from(v).ok())
            .unwrap_or(0);

        if current_rev != expected_revision {
            return Err(TelemetryError::RevisionConflict {
                expected: expected_revision,
                current: current_rev,
            });
        }
        let next_rev = current_rev.saturating_add(1);
        let mut persisted = doc.clone();
        persisted.revision = next_rev;
        let json = serde_json::to_string(&persisted)
            .map_err(|err| TelemetryError::Storage(format!("encode config json: {err}")))?;
        tx.execute(
            "INSERT INTO telemetry_config_state (id, revision, document_json, updated_at_ms)
             VALUES (1, ?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
                revision = excluded.revision,
                document_json = excluded.document_json,
                updated_at_ms = excluded.updated_at_ms",
            params![i64::try_from(next_rev).unwrap_or(i64::MAX), json, now_ms()],
        )
        .map_err(|err| TelemetryError::Storage(format!("upsert config: {err}")))?;
        tx.commit()
            .map_err(|err| TelemetryError::Storage(format!("commit config cas tx: {err}")))?;
        Ok(next_rev)
    }

    /// Store or update secret auth material for a destination ref (never exposed
    /// back through any config/status API).
    pub fn put_secret_ref(
        &self,
        ref_id: &str,
        scheme: &str,
        header_name: Option<&str>,
        secret_value: &str,
    ) -> Result<(), TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        conn.execute(
            "INSERT INTO telemetry_secret_refs (ref_id, scheme, header_name, secret_value, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(ref_id) DO UPDATE SET
                scheme = excluded.scheme,
                header_name = excluded.header_name,
                secret_value = excluded.secret_value,
                updated_at_ms = excluded.updated_at_ms",
            params![ref_id, scheme, header_name, secret_value, now_ms()],
        )
        .map_err(|err| TelemetryError::Storage(format!("store secret ref: {err}")))?;
        Ok(())
    }

    /// Read a secret ref internally for outbound HTTP export only.
    pub fn get_secret_ref(
        &self,
        ref_id: &str,
    ) -> Result<Option<(String, Option<String>, String)>, TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        conn.query_row(
            "SELECT scheme, header_name, secret_value FROM telemetry_secret_refs WHERE ref_id = ?1",
            [ref_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|err| TelemetryError::Storage(format!("load secret ref: {err}")))
    }

    /// Update desired/applied reconcile state for a node.
    pub fn upsert_node_sync(&self, rec: &NodeSyncRecord) -> Result<(), TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        conn.execute(
            "INSERT INTO telemetry_node_sync
             (node_id, desired_revision, applied_revision, sync_state, last_error, last_applied_at_ms, last_snapshot_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(node_id) DO UPDATE SET
                desired_revision = excluded.desired_revision,
                applied_revision = excluded.applied_revision,
                sync_state = excluded.sync_state,
                last_error = excluded.last_error,
                last_applied_at_ms = COALESCE(excluded.last_applied_at_ms, telemetry_node_sync.last_applied_at_ms),
                last_snapshot_at_ms = COALESCE(excluded.last_snapshot_at_ms, telemetry_node_sync.last_snapshot_at_ms)",
            params![
                rec.node_id,
                i64::try_from(rec.desired_revision).unwrap_or(i64::MAX),
                i64::try_from(rec.applied_revision).unwrap_or(i64::MAX),
                rec.sync_state,
                rec.last_error.as_deref().map(|s| s.chars().take(256).collect::<String>()),
                rec.last_applied_at_ms,
                rec.last_snapshot_at_ms
            ],
        )
        .map_err(|err| TelemetryError::Storage(format!("upsert node sync: {err}")))?;
        Ok(())
    }

    pub fn list_node_sync(&self) -> Result<Vec<NodeSyncRecord>, TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        let mut stmt = conn
            .prepare(
                "SELECT node_id, desired_revision, applied_revision, sync_state, last_error, last_applied_at_ms, last_snapshot_at_ms
                 FROM telemetry_node_sync ORDER BY node_id ASC",
            )
            .map_err(|err| TelemetryError::Storage(format!("prepare list node sync: {err}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(NodeSyncRecord {
                    node_id: row.get(0)?,
                    desired_revision: u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                    applied_revision: u64::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
                    sync_state: row.get(3)?,
                    last_error: row.get(4)?,
                    last_applied_at_ms: row.get(5)?,
                    last_snapshot_at_ms: row.get(6)?,
                })
            })
            .map_err(|err| TelemetryError::Storage(format!("query list node sync: {err}")))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|err| TelemetryError::Storage(format!("read node sync row: {err}")))
    }

    /// Commit business events, their typed projections, and optional per-sink
    /// forwarding outbox payloads in ONE atomic SQLite transaction (commit-before-ACK).
    pub fn commit_ingest_batch(
        &self,
        store_events: bool,
        events: &[BusinessEventEnvelope],
        forward_sinks: &[(String, String, Vec<u8>)],
    ) -> Result<IngestCommitSummary, TelemetryError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction()
            .map_err(|err| TelemetryError::Storage(format!("begin ingest tx: {err}")))?;

        let mut summary = IngestCommitSummary::default();
        let received_at = now_ms();

        if store_events {
            for ev in events {
                let payload_json = serde_json::to_string(&ev.kind).map_err(|err| {
                    TelemetryError::Storage(format!("encode event payload: {err}"))
                })?;
                let payload_hash = sha256_hex(&payload_json);

                let existing: Option<String> = tx
                    .query_row(
                        "SELECT payload_hash FROM telemetry_event_ledger
                         WHERE source_namespace = ?1 AND event_id = ?2",
                        params![ev.source_namespace, ev.event_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|err| TelemetryError::Storage(format!("check ledger dedup: {err}")))?;

                if let Some(existing_hash) = existing {
                    if existing_hash == payload_hash {
                        summary.duplicates = summary.duplicates.saturating_add(1);
                    } else {
                        tx.execute(
                            "INSERT INTO telemetry_event_quarantine
                             (source_namespace, event_id, existing_hash, incoming_hash, payload_json, reason, quarantined_at_ms)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                            params![
                                ev.source_namespace,
                                ev.event_id,
                                existing_hash,
                                payload_hash,
                                payload_json,
                                "conflicting payload hash for existing event_id",
                                received_at
                            ],
                        )
                        .map_err(|err| {
                            TelemetryError::Storage(format!("insert conflict quarantine: {err}"))
                        })?;
                        summary.quarantined = summary.quarantined.saturating_add(1);
                    }
                    continue;
                }

                tx.execute(
                    "INSERT INTO telemetry_event_ledger
                     (source_namespace, event_id, schema_version, event_time_ms, observed_time_ms, received_time_ms,
                      agent_id, session_id, instance_id, project_id, repo, issue_ref, task_id, attempt_id,
                      conversation_id, class_set, payload_hash, payload_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
                    params![
                        ev.source_namespace,
                        ev.event_id,
                        ev.schema_version,
                        ev.event_time_ms,
                        ev.observed_time_ms,
                        received_at,
                        ev.agent_id,
                        ev.session_id,
                        ev.instance_id,
                        ev.project_id,
                        ev.repo,
                        ev.issue_ref,
                        ev.task_id,
                        ev.attempt_id,
                        ev.conversation_id,
                        ev.class_set.join(","),
                        payload_hash,
                        payload_json
                    ],
                )
                .map_err(|err| TelemetryError::Storage(format!("insert event ledger: {err}")))?;
                let ledger_id = tx.last_insert_rowid();

                match &ev.kind {
                    BusinessEventKind::UsageRecord {
                        provider,
                        model,
                        client,
                        input_tokens,
                        output_tokens,
                        cache_read_tokens,
                        cache_write_tokens,
                        reasoning_tokens,
                        is_subagent,
                        coverage_status,
                    } => {
                        tx.execute(
                            "INSERT INTO telemetry_usage_records
                             (ledger_id, event_time_ms, agent_id, project_id, session_id, issue_ref,
                              provider, model, client, input_tokens, output_tokens, cache_read_tokens,
                              cache_write_tokens, reasoning_tokens, is_subagent, coverage_status)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                            params![
                                ledger_id,
                                ev.event_time_ms,
                                ev.agent_id,
                                ev.project_id,
                                ev.session_id,
                                ev.issue_ref,
                                provider,
                                model,
                                client,
                                input_tokens.and_then(|v| i64::try_from(v).ok()),
                                output_tokens.and_then(|v| i64::try_from(v).ok()),
                                cache_read_tokens.and_then(|v| i64::try_from(v).ok()),
                                cache_write_tokens.and_then(|v| i64::try_from(v).ok()),
                                reasoning_tokens.and_then(|v| i64::try_from(v).ok()),
                                i64::from(*is_subagent),
                                coverage_status
                            ],
                        )
                        .map_err(|err| TelemetryError::Storage(format!("insert usage projection: {err}")))?;
                    }
                    BusinessEventKind::WorkInterval {
                        state,
                        start_ms,
                        end_ms,
                        session_lifetime,
                    } => {
                        tx.execute(
                            "INSERT INTO telemetry_work_intervals
                             (ledger_id, agent_id, project_id, session_id, issue_ref, state, start_ms, end_ms, session_lifetime)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                            params![
                                ledger_id,
                                ev.agent_id,
                                ev.project_id,
                                ev.session_id,
                                ev.issue_ref,
                                state,
                                start_ms,
                                end_ms,
                                i64::from(*session_lifetime)
                            ],
                        )
                        .map_err(|err| TelemetryError::Storage(format!("insert work interval: {err}")))?;
                    }
                    BusinessEventKind::IssueExecution {
                        attempt_kind,
                        parent_attempt_id,
                        lead_start_ms,
                        execution_start_ms,
                        execution_end_ms,
                        review_start_ms,
                        review_end_ms,
                        accepted,
                    } => {
                        tx.execute(
                            "INSERT INTO telemetry_issue_executions
                             (ledger_id, agent_id, project_id, issue_ref, attempt_id, parent_attempt_id,
                              attempt_kind, lead_start_ms, execution_start_ms, execution_end_ms,
                              review_start_ms, review_end_ms, accepted)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                            params![
                                ledger_id,
                                ev.agent_id,
                                ev.project_id,
                                ev.issue_ref,
                                ev.attempt_id,
                                parent_attempt_id,
                                attempt_kind,
                                lead_start_ms,
                                execution_start_ms,
                                execution_end_ms,
                                review_start_ms,
                                review_end_ms,
                                i64::from(*accepted)
                            ],
                        )
                        .map_err(|err| TelemetryError::Storage(format!("insert issue execution: {err}")))?;
                    }
                    BusinessEventKind::Generic { .. } => {}
                }
                summary.inserted = summary.inserted.saturating_add(1);
            }
        }

        // Write forwarding outbox atomically inside the SAME transaction before ACK.
        // In store_and_forward mode, skip forwarding when every event in the batch
        // was a duplicate replay or conflict-quarantined.
        if !store_events || summary.inserted > 0 || events.is_empty() {
            for (sink_id, signal, payload) in forward_sinks {
                tx.execute(
                    "INSERT INTO telemetry_forward_outbox (sink_id, signal, payload, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![sink_id, signal, payload, received_at],
                )
                .map_err(|err| TelemetryError::Storage(format!("insert forward outbox: {err}")))?;
                summary.outbox_enqueued = summary.outbox_enqueued.saturating_add(1);
            }
        }

        tx.commit()
            .map_err(|err| TelemetryError::Storage(format!("commit ingest tx: {err}")))?;
        Ok(summary)
    }

    /// Persist a bounded metric snapshot separate from the business event ledger.
    pub fn store_metric_snapshot(
        &self,
        node_id: &str,
        collected_at_ms: i64,
        generation: u64,
        payload_json: &str,
        max_snapshots: usize,
    ) -> Result<(), TelemetryError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction()
            .map_err(|err| TelemetryError::Storage(format!("begin metric snapshot tx: {err}")))?;
        tx.execute(
            "INSERT INTO telemetry_metric_snapshots (node_id, collected_at_ms, generation, payload_json)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                node_id,
                collected_at_ms,
                i64::try_from(generation).unwrap_or(i64::MAX),
                payload_json
            ],
        )
        .map_err(|err| TelemetryError::Storage(format!("insert metric snapshot: {err}")))?;
        if max_snapshots > 0 {
            tx.execute(
                "DELETE FROM telemetry_metric_snapshots
                 WHERE id NOT IN (
                    SELECT id FROM telemetry_metric_snapshots ORDER BY id DESC LIMIT ?1
                 )",
                [i64::try_from(max_snapshots).unwrap_or(i64::MAX)],
            )
            .map_err(|err| TelemetryError::Storage(format!("cap metric snapshots: {err}")))?;
        }
        tx.commit()
            .map_err(|err| TelemetryError::Storage(format!("commit metric snapshot tx: {err}")))?;
        Ok(())
    }

    /// Lease due forwarding outbox items for one independent sink.
    pub fn lease_outbox(
        &self,
        sink_id: &str,
        limit: usize,
    ) -> Result<Vec<ForwardOutboxItem>, TelemetryError> {
        let now = now_ms();
        let next_lease = now.saturating_add(15_000);
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction()
            .map_err(|err| TelemetryError::Storage(format!("begin outbox lease tx: {err}")))?;
        let mut items = Vec::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT id, sink_id, signal, payload, attempts
                     FROM telemetry_forward_outbox
                     WHERE sink_id = ?1 AND next_attempt_at_ms <= ?2
                     ORDER BY id ASC LIMIT ?3",
                )
                .map_err(|err| TelemetryError::Storage(format!("prepare outbox lease: {err}")))?;
            let rows = stmt
                .query_map(
                    params![sink_id, now, i64::try_from(limit.max(1)).unwrap_or(32)],
                    |row| {
                        Ok(ForwardOutboxItem {
                            id: row.get(0)?,
                            sink_id: row.get(1)?,
                            signal: row.get(2)?,
                            payload: row.get(3)?,
                            attempts: u32::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
                        })
                    },
                )
                .map_err(|err| TelemetryError::Storage(format!("query outbox lease: {err}")))?;
            for row in rows {
                items.push(
                    row.map_err(|err| TelemetryError::Storage(format!("read outbox row: {err}")))?,
                );
            }
        }
        for item in &items {
            tx.execute(
                "UPDATE telemetry_forward_outbox
                 SET next_attempt_at_ms = ?1, attempts = attempts + 1
                 WHERE id = ?2",
                params![next_lease, item.id],
            )
            .map_err(|err| TelemetryError::Storage(format!("update outbox lease: {err}")))?;
        }
        tx.commit()
            .map_err(|err| TelemetryError::Storage(format!("commit outbox lease tx: {err}")))?;
        Ok(items)
    }

    pub fn ack_outbox(&self, id: i64) -> Result<(), TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        conn.execute("DELETE FROM telemetry_forward_outbox WHERE id = ?1", [id])
            .map_err(|err| TelemetryError::Storage(format!("ack outbox: {err}")))?;
        Ok(())
    }

    pub fn nack_outbox(
        &self,
        id: i64,
        retry_after_ms: i64,
        error: &str,
    ) -> Result<(), TelemetryError> {
        let next = now_ms().saturating_add(retry_after_ms.max(0));
        let bounded: String = error.chars().take(128).collect();
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        conn.execute(
            "UPDATE telemetry_forward_outbox SET next_attempt_at_ms = ?1, last_error = ?2 WHERE id = ?3",
            params![next, bounded, id],
        )
        .map_err(|err| TelemetryError::Storage(format!("nack outbox: {err}")))?;
        Ok(())
    }

    /// Query canonical usage totals grouped by provider (single Server writer,
    /// no duplicate Agent raw counters).
    pub fn query_usage_summary(&self) -> Result<BTreeMap<String, (u64, u64, u64)>, TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        let mut stmt = conn
            .prepare(
                "SELECT provider,
                        COALESCE(SUM(input_tokens), 0),
                        COALESCE(SUM(output_tokens), 0),
                        COUNT(*)
                 FROM telemetry_usage_records
                 WHERE is_subagent = 0
                 GROUP BY provider",
            )
            .map_err(|err| TelemetryError::Storage(format!("prepare usage summary: {err}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    (
                        u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                        u64::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
                        u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                    ),
                ))
            })
            .map_err(|err| TelemetryError::Storage(format!("query usage summary: {err}")))?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (provider, stats) =
                row.map_err(|err| TelemetryError::Storage(format!("read usage row: {err}")))?;
            out.insert(provider, stats);
        }
        Ok(out)
    }

    /// Query recent ledger events (read-only history remains viewable even with
    /// ingest/export disabled).
    pub fn list_events(&self, limit: usize) -> Result<Vec<BusinessEventEnvelope>, TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        let mut stmt = conn
            .prepare(
                "SELECT source_namespace, event_id, schema_version, event_time_ms, observed_time_ms,
                        agent_id, session_id, instance_id, project_id, repo, issue_ref, task_id,
                        attempt_id, conversation_id, class_set, payload_json
                 FROM telemetry_event_ledger
                 ORDER BY event_time_ms DESC, id DESC
                 LIMIT ?1",
            )
            .map_err(|err| TelemetryError::Storage(format!("prepare list events: {err}")))?;
        let rows = stmt
            .query_map([i64::try_from(limit.clamp(1, 500)).unwrap_or(100)], |row| {
                let class_csv: String = row.get(14)?;
                let kind_json: String = row.get(15)?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, Option<String>>(12)?,
                    row.get::<_, Option<String>>(13)?,
                    class_csv,
                    kind_json,
                ))
            })
            .map_err(|err| TelemetryError::Storage(format!("query list events: {err}")))?;

        let mut out = Vec::new();
        for row in rows {
            let (
                source_namespace,
                event_id,
                schema_version,
                event_time_ms,
                observed_time_ms,
                agent_id,
                session_id,
                instance_id,
                project_id,
                repo,
                issue_ref,
                task_id,
                attempt_id,
                conversation_id,
                class_csv,
                kind_json,
            ) = row.map_err(|err| TelemetryError::Storage(format!("read event row: {err}")))?;
            let kind: BusinessEventKind = serde_json::from_str(&kind_json)
                .map_err(|err| TelemetryError::Storage(format!("decode event kind: {err}")))?;
            out.push(BusinessEventEnvelope {
                source_namespace,
                event_id,
                schema_version,
                event_time_ms,
                observed_time_ms,
                agent_id,
                session_id,
                instance_id,
                project_id,
                repo,
                issue_ref,
                task_id,
                attempt_id,
                conversation_id,
                class_set: class_csv
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
                kind,
            });
        }
        Ok(out)
    }

    /// Enforce retention while preserving the declared dedup horizon and
    /// recording purge/gap markers.
    pub fn enforce_retention(
        &self,
        cutoff_ms: i64,
        preserve_dedup_after_ms: i64,
    ) -> Result<u64, TelemetryError> {
        let effective_cutoff = cutoff_ms.min(preserve_dedup_after_ms);
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction()
            .map_err(|err| TelemetryError::Storage(format!("begin retention tx: {err}")))?;
        let deleted = tx
            .execute(
                "DELETE FROM telemetry_event_ledger WHERE event_time_ms < ?1",
                [effective_cutoff],
            )
            .map_err(|err| TelemetryError::Storage(format!("prune ledger: {err}")))?;
        if deleted > 0 {
            tx.execute(
                "UPDATE telemetry_retention_state
                 SET purged_before_ms = MAX(COALESCE(purged_before_ms, 0), ?1),
                     dedup_horizon_ms = ?2,
                     gap_count = gap_count + 1
                 WHERE id = 1",
                params![effective_cutoff, preserve_dedup_after_ms],
            )
            .map_err(|err| TelemetryError::Storage(format!("update retention state: {err}")))?;
        }
        tx.commit()
            .map_err(|err| TelemetryError::Storage(format!("commit retention tx: {err}")))?;
        Ok(u64::try_from(deleted).unwrap_or(0))
    }

    pub fn retention_status(&self) -> Result<RetentionStatus, TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("telemetry store mutex poisoned".to_owned()))?;
        let ledger_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM telemetry_event_ledger", [], |r| {
                r.get(0)
            })
            .map_err(|err| TelemetryError::Storage(format!("count ledger: {err}")))?;
        let quarantine_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM telemetry_event_quarantine", [], |r| {
                r.get(0)
            })
            .map_err(|err| TelemetryError::Storage(format!("count quarantine: {err}")))?;
        let outbox_pending_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM telemetry_forward_outbox", [], |r| {
                r.get(0)
            })
            .map_err(|err| TelemetryError::Storage(format!("count outbox: {err}")))?;
        let metric_snapshot_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM telemetry_metric_snapshots", [], |r| {
                r.get(0)
            })
            .map_err(|err| TelemetryError::Storage(format!("count metric snapshots: {err}")))?;
        let (dedup_horizon_ms, purged_before_ms, gap_count, last_storage_error): (
            Option<i64>,
            Option<i64>,
            i64,
            Option<String>,
        ) = conn
            .query_row(
                "SELECT dedup_horizon_ms, purged_before_ms, gap_count, last_storage_error
                 FROM telemetry_retention_state WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(|err| TelemetryError::Storage(format!("read retention state: {err}")))?;

        Ok(RetentionStatus {
            ledger_count: u64::try_from(ledger_count).unwrap_or(0),
            quarantine_count: u64::try_from(quarantine_count).unwrap_or(0),
            outbox_pending_count: u64::try_from(outbox_pending_count).unwrap_or(0),
            metric_snapshot_count: u64::try_from(metric_snapshot_count).unwrap_or(0),
            dedup_horizon_ms,
            purged_before_ms,
            gap_count: u64::try_from(gap_count).unwrap_or(0),
            last_storage_error,
        })
    }
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}
