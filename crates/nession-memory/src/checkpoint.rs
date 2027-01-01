//! Local SQLite WAL checkpoint store for incremental sync, rewrite/compaction
//! detection, and crash-safe resume (`SC-02`).

use std::path::Path;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::MemoryError;
use crate::identity::{sha256_hex, CanonicalConversationIdentity};

/// Lifecycle status stored alongside each conversation checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointStatus {
    Active,
    Synced,
    Uploading,
    Rewritten,
    EmptyNoTranscript,
    PruningGap,
    BlockedRedaction,
}

impl CheckpointStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Synced => "synced",
            Self::Uploading => "uploading",
            Self::Rewritten => "rewritten",
            Self::EmptyNoTranscript => "empty_no_transcript",
            Self::PruningGap => "pruning_gap",
            Self::BlockedRedaction => "blocked_redaction",
        }
    }

    fn parse(raw: &str) -> Self {
        match raw {
            "synced" => Self::Synced,
            "uploading" => Self::Uploading,
            "rewritten" => Self::Rewritten,
            "empty_no_transcript" => Self::EmptyNoTranscript,
            "pruning_gap" => Self::PruningGap,
            "blocked_redaction" => Self::BlockedRedaction,
            _ => Self::Active,
        }
    }
}

/// Persisted checkpoint record for one canonical conversation identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointRecord {
    pub identity: CanonicalConversationIdentity,
    pub source_generation: u64,
    pub byte_offset: u64,
    pub prefix_sha256: String,
    pub line_count: u64,
    pub last_activity_at: DateTime<Utc>,
    pub last_segment_seq: u32,
    pub last_segment_sha256: Option<String>,
    pub status: CheckpointStatus,
}

/// Persisted immutable sealed segment ledger entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedSegmentRecord {
    pub identity: CanonicalConversationIdentity,
    pub source_generation: u64,
    pub segment_seq: u32,
    pub segment_sha256: String,
    pub logical_bytes: u64,
    pub line_count: u64,
    pub byte_start: u64,
    pub byte_end: u64,
    pub confirmed_remote: bool,
    pub created_at: DateTime<Utc>,
}

/// Classification of the logical source bytes relative to the stored checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceDelta {
    /// First time seeing this conversation.
    Initial { generation: u64 },
    /// Exact prefix matches and no new complete bytes exist.
    Unchanged { generation: u64 },
    /// Exact prefix matches and new bytes were appended after `start_offset`.
    Appended { generation: u64, start_offset: u64 },
    /// Truncation or prefix SHA-256 mismatch (rewrite/compaction): open a new generation.
    Rewritten {
        previous_generation: u64,
        new_generation: u64,
    },
}

/// Pure classifier distinguishing initial, unchanged, append, and rewrite/compaction.
pub fn classify_source_delta(
    checkpoint: Option<&CheckpointRecord>,
    logical_bytes: &[u8],
) -> SourceDelta {
    let Some(cp) = checkpoint else {
        return SourceDelta::Initial { generation: 1 };
    };

    let Ok(offset) = usize::try_from(cp.byte_offset) else {
        return SourceDelta::Rewritten {
            previous_generation: cp.source_generation,
            new_generation: cp.source_generation.saturating_add(1),
        };
    };

    let Some(prefix) = logical_bytes.get(..offset) else {
        return SourceDelta::Rewritten {
            previous_generation: cp.source_generation,
            new_generation: cp.source_generation.saturating_add(1),
        };
    };

    let actual_prefix_sha = sha256_hex(prefix);
    if actual_prefix_sha != cp.prefix_sha256 {
        return SourceDelta::Rewritten {
            previous_generation: cp.source_generation,
            new_generation: cp.source_generation.saturating_add(1),
        };
    }

    if logical_bytes.len() == offset {
        SourceDelta::Unchanged {
            generation: cp.source_generation,
        }
    } else {
        SourceDelta::Appended {
            generation: cp.source_generation,
            start_offset: cp.byte_offset,
        }
    }
}

/// Local SQLite WAL checkpoint store.
pub struct CheckpointStore {
    conn: std::sync::Mutex<Connection>,
}

impl CheckpointStore {
    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, MemoryError> {
        self.conn
            .lock()
            .map_err(|_| MemoryError::Checkpoint("checkpoint sqlite mutex poisoned".into()))
    }

    pub fn open(path: &Path) -> Result<Self, MemoryError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| MemoryError::io("create checkpoint parent dir", e))?;
        }
        let conn = Connection::open(path)
            .map_err(|e| MemoryError::Checkpoint(format!("open sqlite checkpoint db: {e}")))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, MemoryError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| MemoryError::Checkpoint(format!("open in-memory checkpoint db: {e}")))?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, MemoryError> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = FULL;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS conversation_checkpoints (
                provider_id TEXT NOT NULL,
                storage_scope_id TEXT NOT NULL,
                conversation_id TEXT NOT NULL,
                source_generation INTEGER NOT NULL,
                byte_offset INTEGER NOT NULL,
                prefix_sha256 TEXT NOT NULL,
                line_count INTEGER NOT NULL,
                last_activity_at TEXT NOT NULL,
                last_segment_seq INTEGER NOT NULL,
                last_segment_sha256 TEXT,
                status TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (provider_id, storage_scope_id, conversation_id)
            );

            CREATE TABLE IF NOT EXISTS sealed_segments (
                provider_id TEXT NOT NULL,
                storage_scope_id TEXT NOT NULL,
                conversation_id TEXT NOT NULL,
                source_generation INTEGER NOT NULL,
                segment_seq INTEGER NOT NULL,
                segment_sha256 TEXT NOT NULL,
                logical_bytes INTEGER NOT NULL,
                line_count INTEGER NOT NULL,
                byte_start INTEGER NOT NULL,
                byte_end INTEGER NOT NULL,
                confirmed_remote INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                PRIMARY KEY (provider_id, storage_scope_id, conversation_id, source_generation, segment_seq)
            );
            ",
        )
        .map_err(|e| MemoryError::Checkpoint(format!("initialize checkpoint schema: {e}")))?;
        Ok(Self {
            conn: std::sync::Mutex::new(conn),
        })
    }

    pub fn journal_mode(&self) -> Result<String, MemoryError> {
        let conn = self.lock_conn()?;
        conn.query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .map_err(|e| MemoryError::Checkpoint(format!("query journal_mode: {e}")))
    }

    pub fn get(
        &self,
        identity: &CanonicalConversationIdentity,
    ) -> Result<Option<CheckpointRecord>, MemoryError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT source_generation, byte_offset, prefix_sha256, line_count,
                        last_activity_at, last_segment_seq, last_segment_sha256, status
                 FROM conversation_checkpoints
                 WHERE provider_id = ?1 AND storage_scope_id = ?2 AND conversation_id = ?3",
            params![
                identity.provider_id,
                identity.storage_scope_id,
                identity.conversation_id
            ],
            |row| {
                let source_generation_i64: i64 = row.get(0)?;
                let byte_offset_i64: i64 = row.get(1)?;
                let prefix_sha256: String = row.get(2)?;
                let line_count_i64: i64 = row.get(3)?;
                let last_activity_raw: String = row.get(4)?;
                let last_segment_seq_i64: i64 = row.get(5)?;
                let last_segment_sha256: Option<String> = row.get(6)?;
                let status_raw: String = row.get(7)?;
                let last_activity_at = DateTime::parse_from_rfc3339(&last_activity_raw)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                Ok(CheckpointRecord {
                    identity: identity.clone(),
                    source_generation: u64::try_from(source_generation_i64).unwrap_or(1),
                    byte_offset: u64::try_from(byte_offset_i64).unwrap_or(0),
                    prefix_sha256,
                    line_count: u64::try_from(line_count_i64).unwrap_or(0),
                    last_activity_at,
                    last_segment_seq: u32::try_from(last_segment_seq_i64).unwrap_or(0),
                    last_segment_sha256,
                    status: CheckpointStatus::parse(&status_raw),
                })
            },
        )
        .optional()
        .map_err(|e| MemoryError::Checkpoint(format!("read checkpoint: {e}")))
    }

    pub fn upsert(&self, record: &CheckpointRecord) -> Result<(), MemoryError> {
        let conn = self.lock_conn()?;
        let now = Utc::now().to_rfc3339();
        let last_activity = record.last_activity_at.to_rfc3339();
        conn.execute(
            "INSERT INTO conversation_checkpoints (
                    provider_id, storage_scope_id, conversation_id,
                    source_generation, byte_offset, prefix_sha256, line_count,
                    last_activity_at, last_segment_seq, last_segment_sha256,
                    status, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(provider_id, storage_scope_id, conversation_id) DO UPDATE SET
                    source_generation = excluded.source_generation,
                    byte_offset = excluded.byte_offset,
                    prefix_sha256 = excluded.prefix_sha256,
                    line_count = excluded.line_count,
                    last_activity_at = excluded.last_activity_at,
                    last_segment_seq = excluded.last_segment_seq,
                    last_segment_sha256 = excluded.last_segment_sha256,
                    status = excluded.status,
                    updated_at = excluded.updated_at",
            params![
                record.identity.provider_id,
                record.identity.storage_scope_id,
                record.identity.conversation_id,
                i64::try_from(record.source_generation).unwrap_or(i64::MAX),
                i64::try_from(record.byte_offset).unwrap_or(i64::MAX),
                record.prefix_sha256,
                i64::try_from(record.line_count).unwrap_or(i64::MAX),
                last_activity,
                i64::from(record.last_segment_seq),
                record.last_segment_sha256,
                record.status.as_str(),
                now,
            ],
        )
        .map_err(|e| MemoryError::Checkpoint(format!("upsert checkpoint: {e}")))?;
        Ok(())
    }

    pub fn record_sealed_segment(&self, seg: &SealedSegmentRecord) -> Result<(), MemoryError> {
        let conn = self.lock_conn()?;
        let existing: Option<String> = conn
            .query_row(
                "SELECT segment_sha256 FROM sealed_segments
                 WHERE provider_id = ?1 AND storage_scope_id = ?2 AND conversation_id = ?3
                   AND source_generation = ?4 AND segment_seq = ?5",
                params![
                    seg.identity.provider_id,
                    seg.identity.storage_scope_id,
                    seg.identity.conversation_id,
                    i64::try_from(seg.source_generation).unwrap_or(i64::MAX),
                    i64::from(seg.segment_seq),
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| MemoryError::Checkpoint(format!("lookup sealed segment: {e}")))?;

        if let Some(prev_sha) = existing {
            if prev_sha == seg.segment_sha256 {
                return Ok(());
            }
            return Err(MemoryError::ImmutableSegmentConflict {
                key: format!(
                    "{}/gen-{}/seg-{:04}.jsonl",
                    seg.identity.conversation_id, seg.source_generation, seg.segment_seq
                ),
                reason: "existing sealed segment digest differs from new write".into(),
            });
        }

        conn.execute(
            "INSERT INTO sealed_segments (
                    provider_id, storage_scope_id, conversation_id,
                    source_generation, segment_seq, segment_sha256,
                    logical_bytes, line_count, byte_start, byte_end,
                    confirmed_remote, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                seg.identity.provider_id,
                seg.identity.storage_scope_id,
                seg.identity.conversation_id,
                i64::try_from(seg.source_generation).unwrap_or(i64::MAX),
                i64::from(seg.segment_seq),
                seg.segment_sha256,
                i64::try_from(seg.logical_bytes).unwrap_or(i64::MAX),
                i64::try_from(seg.line_count).unwrap_or(i64::MAX),
                i64::try_from(seg.byte_start).unwrap_or(i64::MAX),
                i64::try_from(seg.byte_end).unwrap_or(i64::MAX),
                i64::from(seg.confirmed_remote),
                seg.created_at.to_rfc3339(),
            ],
        )
        .map_err(|e| MemoryError::Checkpoint(format!("insert sealed segment: {e}")))?;
        Ok(())
    }

    pub fn mark_segment_confirmed(
        &self,
        identity: &CanonicalConversationIdentity,
        source_generation: u64,
        segment_seq: u32,
    ) -> Result<(), MemoryError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE sealed_segments SET confirmed_remote = 1
                 WHERE provider_id = ?1 AND storage_scope_id = ?2 AND conversation_id = ?3
                   AND source_generation = ?4 AND segment_seq = ?5",
            params![
                identity.provider_id,
                identity.storage_scope_id,
                identity.conversation_id,
                i64::try_from(source_generation).unwrap_or(i64::MAX),
                i64::from(segment_seq),
            ],
        )
        .map_err(|e| MemoryError::Checkpoint(format!("confirm sealed segment: {e}")))?;
        Ok(())
    }

    pub fn list_segments(
        &self,
        identity: &CanonicalConversationIdentity,
        source_generation: u64,
    ) -> Result<Vec<SealedSegmentRecord>, MemoryError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT segment_seq, segment_sha256, logical_bytes, line_count,
                        byte_start, byte_end, confirmed_remote, created_at
                 FROM sealed_segments
                 WHERE provider_id = ?1 AND storage_scope_id = ?2 AND conversation_id = ?3
                   AND source_generation = ?4
                 ORDER BY segment_seq ASC",
            )
            .map_err(|e| MemoryError::Checkpoint(format!("prepare segment list: {e}")))?;
        let rows = stmt
            .query_map(
                params![
                    identity.provider_id,
                    identity.storage_scope_id,
                    identity.conversation_id,
                    i64::try_from(source_generation).unwrap_or(i64::MAX),
                ],
                |row| {
                    let seq_i64: i64 = row.get(0)?;
                    let sha: String = row.get(1)?;
                    let logical_bytes_i64: i64 = row.get(2)?;
                    let line_count_i64: i64 = row.get(3)?;
                    let byte_start_i64: i64 = row.get(4)?;
                    let byte_end_i64: i64 = row.get(5)?;
                    let confirmed_i64: i64 = row.get(6)?;
                    let created_raw: String = row.get(7)?;
                    let created_at = DateTime::parse_from_rfc3339(&created_raw)
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or_else(|_| Utc::now());
                    Ok(SealedSegmentRecord {
                        identity: identity.clone(),
                        source_generation,
                        segment_seq: u32::try_from(seq_i64).unwrap_or(0),
                        segment_sha256: sha,
                        logical_bytes: u64::try_from(logical_bytes_i64).unwrap_or(0),
                        line_count: u64::try_from(line_count_i64).unwrap_or(0),
                        byte_start: u64::try_from(byte_start_i64).unwrap_or(0),
                        byte_end: u64::try_from(byte_end_i64).unwrap_or(0),
                        confirmed_remote: confirmed_i64 != 0,
                        created_at,
                    })
                },
            )
            .map_err(|e| MemoryError::Checkpoint(format!("query segment list: {e}")))?;

        let mut out = Vec::new();
        for item in rows {
            out.push(
                item.map_err(|e| MemoryError::Checkpoint(format!("decode segment row: {e}")))?,
            );
        }
        Ok(out)
    }
}
