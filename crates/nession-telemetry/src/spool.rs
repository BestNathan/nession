//! Bounded WAL-mode SQLite durable spool for at-least-once OTLP delivery
//! (`#4851`).
//!
//! Guarantees:
//! - Pending batches are tagged by `(destination_id, route_revision, signal)`
//!   and are NEVER silently rerouted to a different destination on config change.
//! - Bounded by both `max_entries` and `max_bytes`; exhaustion surfaces
//!   `TelemetryError::SpoolExhausted` without blocking the terminal hot path.
//! - Batches are ACKed/deleted ONLY after the receiver commits and returns a
//!   full success response.
//! - Permanent invalid (4xx non-408/429) batches are moved to a local
//!   quarantine table instead of silently ACKed or deleted.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::TelemetryError;
use crate::identity::Signal;

/// Durable spool capacity bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolLimits {
    pub max_entries: usize,
    pub max_bytes: u64,
    pub max_batch_items: usize,
    pub lease_timeout_ms: i64,
}

impl Default for SpoolLimits {
    fn default() -> Self {
        Self {
            max_entries: 4_096,
            max_bytes: 32 * 1024 * 1024,
            max_batch_items: 64,
            lease_timeout_ms: 30_000,
        }
    }
}

/// One leased durable batch pending outbound delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpoolRecord {
    pub id: i64,
    pub destination_id: String,
    pub route_revision: u64,
    pub signal: Signal,
    pub payload: Vec<u8>,
    pub attempts: u32,
    pub created_at_ms: i64,
}

/// Bounded spool utilization snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SpoolStats {
    pub pending_entries: usize,
    pub pending_bytes: u64,
    pub quarantined_entries: usize,
    pub exhausted_rejects: u64,
}

/// Process-local WAL SQLite durable spool.
#[derive(Clone)]
pub struct DurableSpool {
    conn: Arc<Mutex<Connection>>,
    limits: SpoolLimits,
    exhausted_rejects: Arc<std::sync::atomic::AtomicU64>,
}

impl std::fmt::Debug for DurableSpool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DurableSpool")
            .field("limits", &self.limits)
            .finish()
    }
}

impl DurableSpool {
    /// Open or initialize a persistent WAL-mode spool database.
    pub fn open(path: &Path, limits: SpoolLimits) -> Result<Self, TelemetryError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    TelemetryError::Storage(format!(
                        "create spool directory '{}': {err}",
                        parent.display()
                    ))
                })?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|err| TelemetryError::Storage(format!("open spool db: {err}")))?;
        Self::init_conn(conn, limits)
    }

    /// Open an isolated in-memory spool (for tests).
    pub fn open_in_memory(limits: SpoolLimits) -> Result<Self, TelemetryError> {
        let conn = Connection::open_in_memory()
            .map_err(|err| TelemetryError::Storage(format!("open in-memory spool db: {err}")))?;
        Self::init_conn(conn, limits)
    }

    fn init_conn(conn: Connection, limits: SpoolLimits) -> Result<Self, TelemetryError> {
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|err| TelemetryError::Storage(format!("spool busy_timeout: {err}")))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = FULL;
            CREATE TABLE IF NOT EXISTS telemetry_spool_entries (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                destination_id TEXT NOT NULL,
                route_revision INTEGER NOT NULL,
                signal TEXT NOT NULL,
                payload BLOB NOT NULL,
                payload_bytes INTEGER NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                leased_until_ms INTEGER NOT NULL DEFAULT 0,
                created_at_ms INTEGER NOT NULL,
                last_error TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_spool_dest_lease
                ON telemetry_spool_entries (destination_id, leased_until_ms, id);
            CREATE TABLE IF NOT EXISTS telemetry_spool_quarantine (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                original_id INTEGER NOT NULL,
                destination_id TEXT NOT NULL,
                route_revision INTEGER NOT NULL,
                signal TEXT NOT NULL,
                payload BLOB NOT NULL,
                reason TEXT NOT NULL,
                quarantined_at_ms INTEGER NOT NULL
            );
            "#,
        )
        .map_err(|err| TelemetryError::Storage(format!("init spool schema: {err}")))?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            limits,
            exhausted_rejects: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
    }

    pub fn limits(&self) -> SpoolLimits {
        self.limits
    }

    /// Persist a batch tagged with its original `(destination_id, route_revision)`.
    pub fn enqueue(
        &self,
        destination_id: &str,
        route_revision: u64,
        signal: Signal,
        payload: &[u8],
    ) -> Result<i64, TelemetryError> {
        let payload_bytes = u64::try_from(payload.len()).unwrap_or(u64::MAX);
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("spool mutex poisoned".to_owned()))?;

        let (count, bytes): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(payload_bytes), 0) FROM telemetry_spool_entries",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|err| TelemetryError::Storage(format!("query spool usage: {err}")))?;

        let cur_count = usize::try_from(count).unwrap_or(usize::MAX);
        let cur_bytes = u64::try_from(bytes).unwrap_or(u64::MAX);

        if cur_count >= self.limits.max_entries
            || cur_bytes.saturating_add(payload_bytes) > self.limits.max_bytes
        {
            self.exhausted_rejects
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Err(TelemetryError::SpoolExhausted {
                destination: destination_id.to_owned(),
                reason: format!(
                    "spool full (entries={cur_count}/{}, bytes={}/{})",
                    self.limits.max_entries,
                    cur_bytes.saturating_add(payload_bytes),
                    self.limits.max_bytes
                ),
            });
        }

        let now = now_ms();
        conn.execute(
            "INSERT INTO telemetry_spool_entries
             (destination_id, route_revision, signal, payload, payload_bytes, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                destination_id,
                i64::try_from(route_revision).unwrap_or(i64::MAX),
                signal.as_str(),
                payload,
                i64::try_from(payload_bytes).unwrap_or(i64::MAX),
                now
            ],
        )
        .map_err(|err| TelemetryError::Storage(format!("insert spool entry: {err}")))?;
        Ok(conn.last_insert_rowid())
    }

    /// Atomically lease up to `max_items` pending entries strictly for `destination_id`.
    pub fn lease_batch(
        &self,
        destination_id: &str,
        max_items: usize,
    ) -> Result<Vec<SpoolRecord>, TelemetryError> {
        let now = now_ms();
        let lease_until = now.saturating_add(self.limits.lease_timeout_ms);
        let limit = i64::try_from(max_items.min(self.limits.max_batch_items).max(1)).unwrap_or(64);
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("spool mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction()
            .map_err(|err| TelemetryError::Storage(format!("begin spool lease tx: {err}")))?;

        let mut records = Vec::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT id, destination_id, route_revision, signal, payload, attempts, created_at_ms
                     FROM telemetry_spool_entries
                     WHERE destination_id = ?1 AND leased_until_ms <= ?2
                     ORDER BY id ASC
                     LIMIT ?3",
                )
                .map_err(|err| TelemetryError::Storage(format!("prepare spool lease: {err}")))?;
            let rows = stmt
                .query_map(params![destination_id, now, limit], |row| {
                    let sig_str: String = row.get(3)?;
                    let rev: i64 = row.get(2)?;
                    let attempts: i64 = row.get(5)?;
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        u64::try_from(rev).unwrap_or(0),
                        sig_str,
                        row.get::<_, Vec<u8>>(4)?,
                        u32::try_from(attempts).unwrap_or(0),
                        row.get::<_, i64>(6)?,
                    ))
                })
                .map_err(|err| TelemetryError::Storage(format!("query spool lease: {err}")))?;

            for row in rows {
                let (id, dest, route_revision, sig_str, payload, attempts, created_at_ms) =
                    row.map_err(|err| TelemetryError::Storage(format!("read spool row: {err}")))?;
                let signal = match sig_str.as_str() {
                    "metrics" => Signal::Metrics,
                    "logs" => Signal::Logs,
                    "traces" => Signal::Traces,
                    _ => continue,
                };
                records.push(SpoolRecord {
                    id,
                    destination_id: dest,
                    route_revision,
                    signal,
                    payload,
                    attempts,
                    created_at_ms,
                });
            }
        }

        for rec in &records {
            tx.execute(
                "UPDATE telemetry_spool_entries
                 SET leased_until_ms = ?1, attempts = attempts + 1
                 WHERE id = ?2",
                params![lease_until, rec.id],
            )
            .map_err(|err| TelemetryError::Storage(format!("update spool lease: {err}")))?;
        }
        tx.commit()
            .map_err(|err| TelemetryError::Storage(format!("commit spool lease tx: {err}")))?;
        Ok(records)
    }

    /// Delete an entry only after durable downstream commit/ACK.
    pub fn ack(&self, id: i64) -> Result<(), TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("spool mutex poisoned".to_owned()))?;
        conn.execute("DELETE FROM telemetry_spool_entries WHERE id = ?1", [id])
            .map_err(|err| TelemetryError::Storage(format!("ack spool entry: {err}")))?;
        Ok(())
    }

    /// Release lease for retryable failures without losing the entry.
    pub fn nack_retryable(
        &self,
        id: i64,
        retry_after_ms: i64,
        error: &str,
    ) -> Result<(), TelemetryError> {
        let next = now_ms().saturating_add(retry_after_ms.max(0));
        let bounded_err: String = error.chars().take(128).collect();
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("spool mutex poisoned".to_owned()))?;
        conn.execute(
            "UPDATE telemetry_spool_entries SET leased_until_ms = ?1, last_error = ?2 WHERE id = ?3",
            params![next, bounded_err, id],
        )
        .map_err(|err| TelemetryError::Storage(format!("nack spool entry: {err}")))?;
        Ok(())
    }

    /// Move a permanent-invalid batch into local quarantine (never silently ACK/delete).
    pub fn quarantine_permanent_invalid(
        &self,
        id: i64,
        reason: &str,
    ) -> Result<bool, TelemetryError> {
        let bounded_reason: String = reason.chars().take(128).collect();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("spool mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction()
            .map_err(|err| TelemetryError::Storage(format!("begin quarantine tx: {err}")))?;
        let existing: Option<(String, i64, String, Vec<u8>)> = tx
            .query_row(
                "SELECT destination_id, route_revision, signal, payload FROM telemetry_spool_entries WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|err| TelemetryError::Storage(format!("read spool entry for quarantine: {err}")))?;

        let Some((dest, rev, sig, payload)) = existing else {
            return Ok(false);
        };
        tx.execute(
            "INSERT INTO telemetry_spool_quarantine
             (original_id, destination_id, route_revision, signal, payload, reason, quarantined_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, dest, rev, sig, payload, bounded_reason, now_ms()],
        )
        .map_err(|err| TelemetryError::Storage(format!("insert quarantine: {err}")))?;
        tx.execute("DELETE FROM telemetry_spool_entries WHERE id = ?1", [id])
            .map_err(|err| {
                TelemetryError::Storage(format!("remove quarantined spool entry: {err}"))
            })?;
        tx.commit()
            .map_err(|err| TelemetryError::Storage(format!("commit quarantine tx: {err}")))?;
        Ok(true)
    }

    /// Current bounded spool statistics.
    pub fn stats(&self) -> Result<SpoolStats, TelemetryError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| TelemetryError::Storage("spool mutex poisoned".to_owned()))?;
        let (pending_entries, pending_bytes): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(payload_bytes), 0) FROM telemetry_spool_entries",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|err| TelemetryError::Storage(format!("spool stats: {err}")))?;
        let quarantined_entries: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM telemetry_spool_quarantine",
                [],
                |row| row.get(0),
            )
            .map_err(|err| TelemetryError::Storage(format!("spool quarantine stats: {err}")))?;
        Ok(SpoolStats {
            pending_entries: usize::try_from(pending_entries).unwrap_or(0),
            pending_bytes: u64::try_from(pending_bytes).unwrap_or(0),
            quarantined_entries: usize::try_from(quarantined_entries).unwrap_or(0),
            exhausted_rejects: self
                .exhausted_rejects
                .load(std::sync::atomic::Ordering::Relaxed),
        })
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}
