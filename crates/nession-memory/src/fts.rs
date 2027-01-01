//! Local derived SQLite FTS5 index over `main` curated Memory files (`SC-04`, `SC-05`).
//!
//! Design invariants:
//! - 100% offline, zero GitHub API dependency, deterministically rebuildable from
//!   `<350 KiB` curated Markdown files on `main`.
//! - Uses standalone FTS5 tables (`memory_fts_unicode` + `memory_fts_trigram`)
//!   keyed by `rowid = memory_docs.doc_id` so logical retraction deletions never
//!   corrupt external-content FTS indexes.
//! - Mixed Chinese/English recall combines `unicode61` (ASCII/Latin/digits),
//!   `trigram` (`>=3`-char CJK segments), and `instr(...)` fallback (`1..=2`-char
//!   CJK terms) with deterministic AND intersection and structured filters.
//! - Retracted records are immediately purged from `memory_docs` and both FTS5
//!   tables while preserving tombstone metadata in `memory_tombstones` for audit.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

use chrono::{DateTime, Utc};
use rusqlite::{params, types::Value as SqlValue, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::MemoryError;
use crate::identity::sha256_hex;
use crate::record::{
    MemoryBranch, MemoryKind, MemoryRecord, MemoryScope, MemoryStatus, CURATED_FILE_MAX_BYTES,
};
use crate::redaction::RedactionGate;
use crate::store::collect_markdown_files_sorted;

/// Default maximum search hits returned when `limit == 0` is not requested.
pub const DEFAULT_FTS_SEARCH_LIMIT: usize = 20;

/// Audit tombstone row retained in SQLite after a record is retracted (`SC-04`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedTombstone {
    pub memory_id: String,
    pub claim_key: String,
    pub version: u64,
    pub kind: MemoryKind,
    pub scope: MemoryScope,
    pub project_id: Option<String>,
    pub retracted_at: DateTime<Utc>,
    pub reason: String,
    pub retracted_by: String,
    pub purge_scheduled_at: Option<DateTime<Utc>>,
    pub physical_purge_required: bool,
}

/// Deterministic summary emitted by [`LocalMemoryFtsIndex::rebuild_from_main_dir`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtsRebuildReport {
    pub files_scanned: usize,
    pub active_indexed: usize,
    pub other_status_indexed: usize,
    pub retracted_tombstones: usize,
    pub max_file_bytes: usize,
    pub index_digest: String,
    pub elapsed_ms: u64,
}

/// Structured query executed against [`LocalMemoryFtsIndex`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtsSearchQuery {
    pub text: String,
    pub kinds: Vec<MemoryKind>,
    pub scopes: Vec<MemoryScope>,
    /// Empty defaults to `[MemoryStatus::Active]`. `Retracted` is never returned.
    pub statuses: Vec<MemoryStatus>,
    pub project_id: Option<String>,
    pub updated_after: Option<DateTime<Utc>>,
    pub updated_before: Option<DateTime<Utc>>,
    pub limit: usize,
}

impl Default for FtsSearchQuery {
    fn default() -> Self {
        Self {
            text: String::new(),
            kinds: Vec::new(),
            scopes: Vec::new(),
            statuses: Vec::new(),
            project_id: None,
            updated_after: None,
            updated_before: None,
            limit: DEFAULT_FTS_SEARCH_LIMIT,
        }
    }
}

/// One ranked search result returned by [`LocalMemoryFtsIndex::search`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FtsSearchHit {
    pub memory_id: String,
    pub kind: MemoryKind,
    pub scope: MemoryScope,
    pub project_id: Option<String>,
    pub claim_key: String,
    pub version: u64,
    pub status: MemoryStatus,
    pub title: String,
    pub updated_at: DateTime<Utc>,
    pub score: f64,
    pub snippet: String,
}

/// Local derived SQLite FTS5 index backed by `unicode61` + `trigram`.
pub struct LocalMemoryFtsIndex {
    conn: std::sync::Mutex<Connection>,
}

impl LocalMemoryFtsIndex {
    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, MemoryError> {
        self.conn
            .lock()
            .map_err(|_| MemoryError::Index("sqlite fts5 mutex poisoned".into()))
    }

    pub fn open(path: &Path) -> Result<Self, MemoryError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| MemoryError::io("create memory fts index parent dir", e))?;
        }
        let conn = Connection::open(path)
            .map_err(|e| MemoryError::Index(format!("open sqlite fts5 db: {e}")))?;
        let index = Self {
            conn: std::sync::Mutex::new(conn),
        };
        index.init_schema(true)?;
        Ok(index)
    }

    pub fn open_in_memory() -> Result<Self, MemoryError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| MemoryError::Index(format!("open in-memory sqlite fts5 db: {e}")))?;
        let index = Self {
            conn: std::sync::Mutex::new(conn),
        };
        index.init_schema(false)?;
        Ok(index)
    }

    fn init_schema(&self, enable_wal: bool) -> Result<(), MemoryError> {
        let conn = self.lock_conn()?;
        if enable_wal {
            conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
                .map_err(|e| MemoryError::Index(format!("configure sqlite WAL: {e}")))?;
        }
        conn.execute_batch(
            "
                CREATE TABLE IF NOT EXISTS memory_docs (
                    doc_id INTEGER PRIMARY KEY AUTOINCREMENT,
                    memory_id TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    scope TEXT NOT NULL,
                    project_id TEXT,
                    claim_key TEXT NOT NULL,
                    version INTEGER NOT NULL,
                    status TEXT NOT NULL,
                    title TEXT NOT NULL,
                    tags_text TEXT NOT NULL,
                    body_md TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    file_path TEXT NOT NULL,
                    file_bytes INTEGER NOT NULL,
                    content_sha256 TEXT NOT NULL,
                    in_fts INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_memory_docs_filters
                    ON memory_docs (status, kind, scope, project_id);
                CREATE INDEX IF NOT EXISTS idx_memory_docs_claim
                    ON memory_docs (claim_key);

                CREATE TABLE IF NOT EXISTS memory_tombstones (
                    memory_id TEXT PRIMARY KEY,
                    claim_key TEXT NOT NULL,
                    version INTEGER NOT NULL,
                    kind TEXT NOT NULL,
                    scope TEXT NOT NULL,
                    project_id TEXT,
                    retracted_at TEXT NOT NULL,
                    reason TEXT NOT NULL,
                    retracted_by TEXT NOT NULL,
                    purge_scheduled_at TEXT,
                    physical_purge_required INTEGER NOT NULL
                );

                CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts_unicode USING fts5(
                    memory_id UNINDEXED,
                    title,
                    claim_key,
                    tags_text,
                    body_md,
                    tokenize='unicode61 remove_diacritics 2'
                );

                CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts_trigram USING fts5(
                    memory_id UNINDEXED,
                    title,
                    claim_key,
                    tags_text,
                    body_md,
                    tokenize='trigram'
                );
                ",
        )
        .map_err(|e| MemoryError::Index(format!("initialize fts5 schema: {e}")))?;
        Ok(())
    }

    /// Upsert one validated record into the local index. Retracted records are
    /// immediately removed from `memory_docs` and both FTS5 tables while
    /// retaining tombstone metadata in `memory_tombstones`.
    pub fn upsert_record(
        &mut self,
        record: &MemoryRecord,
        file_path: &str,
        file_bytes: usize,
        content_sha256: &str,
    ) -> Result<(), MemoryError> {
        record.validate_schema()?;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction()
            .map_err(|e| MemoryError::Index(format!("begin upsert tx: {e}")))?;
        upsert_record_in_tx(&tx, record, file_path, file_bytes, content_sha256)?;
        tx.commit()
            .map_err(|e| MemoryError::Index(format!("commit upsert tx: {e}")))?;
        Ok(())
    }

    /// Immediately exclude a retracted record from FTS5 search while preserving
    /// its audit tombstone metadata (`SC-04`).
    pub fn apply_retraction(&mut self, tombstone: &MemoryRecord) -> Result<(), MemoryError> {
        if tombstone.status != MemoryStatus::Retracted {
            return Err(MemoryError::Validation(format!(
                "apply_retraction requires status 'retracted', got '{}'",
                tombstone.status.as_str()
            )));
        }
        let rel = tombstone.relative_path(MemoryBranch::Main)?;
        self.upsert_record(tombstone, &rel, 0, "")
    }

    /// Deterministically rebuild the entire SQLite FTS5 index from `<350 KiB`
    /// curated Markdown files under `main_dir/memory`.
    pub fn rebuild_from_main_dir(
        &mut self,
        main_dir: &Path,
        gate: &RedactionGate,
    ) -> Result<FtsRebuildReport, MemoryError> {
        let start = Instant::now();
        let memory_root = main_dir.join("memory");
        let files = collect_markdown_files_sorted(&memory_root)?;

        struct PreparedDoc {
            record: MemoryRecord,
            rel_path: String,
            file_bytes: usize,
            content_sha256: String,
        }

        let mut prepared = Vec::with_capacity(files.len());
        let mut seen_ids = BTreeSet::new();
        let mut max_file_bytes = 0usize;

        for (rel, full_path) in files {
            let bytes =
                fs::read(&full_path).map_err(|e| MemoryError::io("read main memory file", e))?;
            if bytes.len() >= CURATED_FILE_MAX_BYTES {
                return Err(MemoryError::CuratedFileTooLarge {
                    actual_bytes: bytes.len(),
                    max_bytes: CURATED_FILE_MAX_BYTES,
                    path: format!("memory/{rel}"),
                });
            }
            max_file_bytes = max_file_bytes.max(bytes.len());
            let file_bytes = bytes.len();
            let content_sha256 = sha256_hex(&bytes);
            let text = String::from_utf8(bytes).map_err(|_| {
                MemoryError::Validation(format!("memory file 'memory/{rel}' is not valid UTF-8"))
            })?;
            let record = MemoryRecord::from_markdown_frontmatter(&text)?;
            let _ = record.render_and_validate_for_branch(MemoryBranch::Main, gate)?;
            if !seen_ids.insert(record.memory_id.clone()) {
                return Err(MemoryError::ConflictState(format!(
                    "duplicate memory_id '{}' encountered during FTS5 rebuild",
                    record.memory_id
                )));
            }
            prepared.push(PreparedDoc {
                record,
                rel_path: format!("memory/{rel}"),
                file_bytes,
                content_sha256,
            });
        }

        // Compute deterministic digest over sorted (memory_id, status, content_sha256).
        let mut digest_rows: Vec<(&str, &str, &str)> = prepared
            .iter()
            .map(|p| {
                (
                    p.record.memory_id.as_str(),
                    p.record.status.as_str(),
                    p.content_sha256.as_str(),
                )
            })
            .collect();
        digest_rows.sort();
        let mut hasher = Sha256::new();
        for (id, status, sha) in digest_rows {
            hasher.update(id.as_bytes());
            hasher.update(b"\0");
            hasher.update(status.as_bytes());
            hasher.update(b"\0");
            hasher.update(sha.as_bytes());
            hasher.update(b"\n");
        }
        let index_digest = hex::encode(hasher.finalize());

        // Sort deterministically by memory_id so SQLite doc_id assignment is reproducible.
        prepared.sort_by(|a, b| a.record.memory_id.cmp(&b.record.memory_id));

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction()
            .map_err(|e| MemoryError::Index(format!("begin rebuild tx: {e}")))?;
        tx.execute_batch(
            "DELETE FROM memory_fts_unicode;
             DELETE FROM memory_fts_trigram;
             DELETE FROM memory_docs;
             DELETE FROM memory_tombstones;",
        )
        .map_err(|e| MemoryError::Index(format!("clear index tables: {e}")))?;

        let mut active_indexed = 0usize;
        let mut other_status_indexed = 0usize;
        let mut retracted_tombstones = 0usize;

        for doc in &prepared {
            upsert_record_in_tx(
                &tx,
                &doc.record,
                &doc.rel_path,
                doc.file_bytes,
                &doc.content_sha256,
            )?;
            match doc.record.status {
                MemoryStatus::Active => active_indexed += 1,
                MemoryStatus::Retracted => retracted_tombstones += 1,
                MemoryStatus::Superseded | MemoryStatus::Contested => other_status_indexed += 1,
            }
        }
        tx.commit()
            .map_err(|e| MemoryError::Index(format!("commit rebuild tx: {e}")))?;

        let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(FtsRebuildReport {
            files_scanned: prepared.len(),
            active_indexed,
            other_status_indexed,
            retracted_tombstones,
            max_file_bytes,
            index_digest,
            elapsed_ms,
        })
    }

    /// Execute a mixed Chinese/English offline search with structured filters.
    ///
    /// Empty `statuses` defaults strictly to `[MemoryStatus::Active]`.
    /// `MemoryStatus::Retracted` is never returned in search hits.
    pub fn search(&self, query: &FtsSearchQuery) -> Result<Vec<FtsSearchHit>, MemoryError> {
        let limit = if query.limit == 0 {
            DEFAULT_FTS_SEARCH_LIMIT
        } else {
            query.limit
        };

        let allowed_statuses: Vec<MemoryStatus> = if query.statuses.is_empty() {
            vec![MemoryStatus::Active]
        } else {
            query
                .statuses
                .iter()
                .copied()
                .filter(|s| *s != MemoryStatus::Retracted)
                .collect()
        };
        if allowed_statuses.is_empty() {
            return Ok(Vec::new());
        }

        let conn = self.lock_conn()?;
        let tokens = tokenize_mixed_query(&query.text);
        let candidate_scores: Option<BTreeMap<i64, f64>> = if tokens.is_empty() {
            None
        } else {
            let mut acc: Option<BTreeMap<i64, f64>> = None;
            for token in &tokens {
                let matches = match_single_token_with_conn(&conn, token)?;
                if matches.is_empty() {
                    return Ok(Vec::new());
                }
                acc = Some(match acc {
                    None => matches,
                    Some(existing) => {
                        let mut next = BTreeMap::new();
                        for (doc_id, prev_score) in existing {
                            if let Some(tok_score) = matches.get(&doc_id) {
                                next.insert(doc_id, prev_score + tok_score);
                            }
                        }
                        if next.is_empty() {
                            return Ok(Vec::new());
                        }
                        next
                    }
                });
            }
            acc
        };

        // Build structured SQL filter query.
        let mut sql = String::from(
            "SELECT doc_id, memory_id, kind, scope, project_id, claim_key, version, status, title, body_md, updated_at
             FROM memory_docs
             WHERE in_fts = 1 AND status != 'retracted'",
        );
        let mut sql_params: Vec<SqlValue> = Vec::new();

        append_in_clause(
            &mut sql,
            &mut sql_params,
            "status",
            allowed_statuses.iter().map(|s| s.as_str()),
        );
        if !query.kinds.is_empty() {
            append_in_clause(
                &mut sql,
                &mut sql_params,
                "kind",
                query.kinds.iter().map(|k| k.as_str()),
            );
        }
        if !query.scopes.is_empty() {
            append_in_clause(
                &mut sql,
                &mut sql_params,
                "scope",
                query.scopes.iter().map(|s| s.as_str()),
            );
        }
        if let Some(ref project_id) = query.project_id {
            sql.push_str(" AND project_id = ?");
            sql_params.push(SqlValue::Text(project_id.clone()));
        }
        if let Some(after) = query.updated_after {
            sql.push_str(" AND updated_at >= ?");
            sql_params.push(SqlValue::Text(after.to_rfc3339()));
        }
        if let Some(before) = query.updated_before {
            sql.push_str(" AND updated_at <= ?");
            sql_params.push(SqlValue::Text(before.to_rfc3339()));
        }

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| MemoryError::Index(format!("prepare search query: {e}")))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(sql_params), |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                ))
            })
            .map_err(|e| MemoryError::Index(format!("execute search query: {e}")))?;

        let mut hits = Vec::new();
        for row_res in rows {
            let (
                doc_id,
                memory_id,
                kind_raw,
                scope_raw,
                project_id,
                claim_key,
                version_i64,
                status_raw,
                title,
                body_md,
                updated_raw,
            ) = row_res.map_err(|e| MemoryError::Index(format!("read search row: {e}")))?;

            let score = match &candidate_scores {
                Some(scores) => match scores.get(&doc_id) {
                    Some(s) => *s,
                    None => continue,
                },
                None => 1.0,
            };

            let updated_at = DateTime::parse_from_rfc3339(&updated_raw)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|e| MemoryError::Index(format!("parse indexed updated_at: {e}")))?;
            let version = u64::try_from(version_i64).unwrap_or(1);
            let snippet = build_snippet(&body_md, 160);

            hits.push(FtsSearchHit {
                memory_id,
                kind: MemoryKind::parse(&kind_raw)?,
                scope: MemoryScope::parse(&scope_raw)?,
                project_id,
                claim_key,
                version,
                status: MemoryStatus::parse(&status_raw)?,
                title,
                updated_at,
                score,
                snippet,
            });
        }

        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.memory_id.cmp(&b.memory_id))
        });
        hits.truncate(limit);
        Ok(hits)
    }

    /// List all preserved audit tombstones sorted deterministically by `memory_id`.
    pub fn list_tombstones(&self) -> Result<Vec<IndexedTombstone>, MemoryError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT memory_id, claim_key, version, kind, scope, project_id,
                        retracted_at, reason, retracted_by, purge_scheduled_at, physical_purge_required
                 FROM memory_tombstones
                 ORDER BY memory_id ASC",
            )
            .map_err(|e| MemoryError::Index(format!("prepare list tombstones: {e}")))?;
        let rows = stmt
            .query_map([], map_tombstone_row)
            .map_err(|e| MemoryError::Index(format!("query tombstones: {e}")))?;
        let mut out = Vec::new();
        for r in rows {
            let raw = r.map_err(|e| MemoryError::Index(format!("read tombstone row: {e}")))?;
            out.push(decode_tombstone_row(raw)?);
        }
        Ok(out)
    }

    /// Fetch one audit tombstone by `memory_id`.
    pub fn get_tombstone(&self, memory_id: &str) -> Result<Option<IndexedTombstone>, MemoryError> {
        let conn = self.lock_conn()?;
        let raw = conn
            .query_row(
                "SELECT memory_id, claim_key, version, kind, scope, project_id,
                        retracted_at, reason, retracted_by, purge_scheduled_at, physical_purge_required
                 FROM memory_tombstones
                 WHERE memory_id = ?1",
                params![memory_id],
                map_tombstone_row,
            )
            .optional()
            .map_err(|e| MemoryError::Index(format!("get tombstone: {e}")))?;
        match raw {
            Some(r) => Ok(Some(decode_tombstone_row(r)?)),
            None => Ok(None),
        }
    }

    /// Count active rows currently indexed in FTS5 tables (diagnostic/audit helper).
    pub fn count_fts_rows(&self) -> Result<(usize, usize), MemoryError> {
        let conn = self.lock_conn()?;
        let uni: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_fts_unicode", [], |r| r.get(0))
            .map_err(|e| MemoryError::Index(format!("count unicode fts rows: {e}")))?;
        let tri: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_fts_trigram", [], |r| r.get(0))
            .map_err(|e| MemoryError::Index(format!("count trigram fts rows: {e}")))?;
        Ok((
            usize::try_from(uni).unwrap_or(0),
            usize::try_from(tri).unwrap_or(0),
        ))
    }
}

fn match_single_token_with_conn(
    conn: &Connection,
    token: &QueryToken,
) -> Result<BTreeMap<i64, f64>, MemoryError> {
    let mut results = BTreeMap::new();
    match token {
        QueryToken::Ascii(term) => {
            let expr = format!("\"{}\"*", escape_fts_phrase(term));
            let mut stmt = conn
                .prepare(
                    "SELECT rowid, bm25(memory_fts_unicode) FROM memory_fts_unicode WHERE memory_fts_unicode MATCH ?1",
                )
                .map_err(|e| MemoryError::Index(format!("prepare unicode61 match: {e}")))?;
            let rows = stmt
                .query_map(params![expr], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?))
                })
                .map_err(|e| MemoryError::Index(format!("execute unicode61 match: {e}")))?;
            for r in rows {
                let (doc_id, bm25) =
                    r.map_err(|e| MemoryError::Index(format!("read unicode61 row: {e}")))?;
                results.insert(doc_id, (-bm25).max(0.01));
            }
        }
        QueryToken::CjkTrigram(term) => {
            let expr = format!("\"{}\"", escape_fts_phrase(term));
            let mut stmt = conn
                .prepare(
                    "SELECT rowid, bm25(memory_fts_trigram) FROM memory_fts_trigram WHERE memory_fts_trigram MATCH ?1",
                )
                .map_err(|e| MemoryError::Index(format!("prepare trigram match: {e}")))?;
            let rows = stmt
                .query_map(params![expr], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?))
                })
                .map_err(|e| MemoryError::Index(format!("execute trigram match: {e}")))?;
            for r in rows {
                let (doc_id, bm25) =
                    r.map_err(|e| MemoryError::Index(format!("read trigram row: {e}")))?;
                results.insert(doc_id, (-bm25).max(0.01));
            }
        }
        QueryToken::CjkShort(term) => {
            let mut stmt = conn
                .prepare(
                    "SELECT doc_id FROM memory_docs
                     WHERE in_fts = 1 AND status != 'retracted'
                       AND instr(title || ' ' || claim_key || ' ' || tags_text || ' ' || body_md, ?1) > 0",
                )
                .map_err(|e| MemoryError::Index(format!("prepare cjk short match: {e}")))?;
            let rows = stmt
                .query_map(params![term], |row| row.get::<_, i64>(0))
                .map_err(|e| MemoryError::Index(format!("execute cjk short match: {e}")))?;
            for r in rows {
                let doc_id =
                    r.map_err(|e| MemoryError::Index(format!("read cjk short row: {e}")))?;
                results.insert(doc_id, 1.0);
            }
        }
    }
    Ok(results)
}

fn upsert_record_in_tx(
    tx: &rusqlite::Transaction<'_>,
    record: &MemoryRecord,
    file_path: &str,
    file_bytes: usize,
    content_sha256: &str,
) -> Result<(), MemoryError> {
    if let Some(existing_doc_id) = tx
        .query_row(
            "SELECT doc_id FROM memory_docs WHERE memory_id = ?1",
            params![record.memory_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(|e| MemoryError::Index(format!("lookup doc_id: {e}")))?
    {
        tx.execute(
            "DELETE FROM memory_fts_unicode WHERE rowid = ?1",
            params![existing_doc_id],
        )
        .map_err(|e| MemoryError::Index(format!("delete unicode fts row: {e}")))?;
        tx.execute(
            "DELETE FROM memory_fts_trigram WHERE rowid = ?1",
            params![existing_doc_id],
        )
        .map_err(|e| MemoryError::Index(format!("delete trigram fts row: {e}")))?;
        if record.status == MemoryStatus::Retracted {
            tx.execute(
                "DELETE FROM memory_docs WHERE doc_id = ?1",
                params![existing_doc_id],
            )
            .map_err(|e| MemoryError::Index(format!("delete retracted memory_docs row: {e}")))?;
        }
    }

    if record.status == MemoryStatus::Retracted {
        let retraction = record.retraction.as_ref().ok_or_else(|| {
            MemoryError::Validation("retracted record missing retraction metadata".into())
        })?;
        let purge_raw = retraction.purge_scheduled_at.map(|dt| dt.to_rfc3339());
        let version_i64 = i64::try_from(record.version).unwrap_or(i64::MAX);
        tx.execute(
            "INSERT INTO memory_tombstones (
                memory_id, claim_key, version, kind, scope, project_id,
                retracted_at, reason, retracted_by, purge_scheduled_at, physical_purge_required
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(memory_id) DO UPDATE SET
                claim_key = excluded.claim_key,
                version = excluded.version,
                kind = excluded.kind,
                scope = excluded.scope,
                project_id = excluded.project_id,
                retracted_at = excluded.retracted_at,
                reason = excluded.reason,
                retracted_by = excluded.retracted_by,
                purge_scheduled_at = excluded.purge_scheduled_at,
                physical_purge_required = excluded.physical_purge_required",
            params![
                record.memory_id,
                record.claim_key,
                version_i64,
                record.kind.as_str(),
                record.scope.as_str(),
                record.project_id,
                retraction.retracted_at.to_rfc3339(),
                retraction.reason,
                retraction.retracted_by,
                purge_raw,
                i64::from(retraction.physical_purge_required),
            ],
        )
        .map_err(|e| MemoryError::Index(format!("upsert memory_tombstones: {e}")))?;
        return Ok(());
    }

    let title = record.title.clone().unwrap_or_default();
    let tags_text = record.tags.join(" ");
    let version_i64 = i64::try_from(record.version).unwrap_or(i64::MAX);
    let file_bytes_i64 = i64::try_from(file_bytes).unwrap_or(i64::MAX);
    let updated_raw = record.updated_at.to_rfc3339();

    tx.execute(
        "INSERT INTO memory_docs (
            memory_id, kind, scope, project_id, claim_key, version, status,
            title, tags_text, body_md, updated_at, file_path, file_bytes, content_sha256, in_fts
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 1)
         ON CONFLICT(memory_id) DO UPDATE SET
            kind = excluded.kind,
            scope = excluded.scope,
            project_id = excluded.project_id,
            claim_key = excluded.claim_key,
            version = excluded.version,
            status = excluded.status,
            title = excluded.title,
            tags_text = excluded.tags_text,
            body_md = excluded.body_md,
            updated_at = excluded.updated_at,
            file_path = excluded.file_path,
            file_bytes = excluded.file_bytes,
            content_sha256 = excluded.content_sha256,
            in_fts = 1",
        params![
            record.memory_id,
            record.kind.as_str(),
            record.scope.as_str(),
            record.project_id,
            record.claim_key,
            version_i64,
            record.status.as_str(),
            title,
            tags_text,
            record.body_md,
            updated_raw,
            file_path,
            file_bytes_i64,
            content_sha256,
        ],
    )
    .map_err(|e| MemoryError::Index(format!("upsert memory_docs: {e}")))?;

    let doc_id: i64 = tx
        .query_row(
            "SELECT doc_id FROM memory_docs WHERE memory_id = ?1",
            params![record.memory_id],
            |r| r.get(0),
        )
        .map_err(|e| MemoryError::Index(format!("fetch doc_id after upsert: {e}")))?;

    tx.execute(
        "INSERT INTO memory_fts_unicode (rowid, memory_id, title, claim_key, tags_text, body_md)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            doc_id,
            record.memory_id,
            title,
            record.claim_key,
            tags_text,
            record.body_md
        ],
    )
    .map_err(|e| MemoryError::Index(format!("insert memory_fts_unicode: {e}")))?;

    tx.execute(
        "INSERT INTO memory_fts_trigram (rowid, memory_id, title, claim_key, tags_text, body_md)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            doc_id,
            record.memory_id,
            title,
            record.claim_key,
            tags_text,
            record.body_md
        ],
    )
    .map_err(|e| MemoryError::Index(format!("insert memory_fts_trigram: {e}")))?;

    Ok(())
}

type RawTombstoneRow = (
    String,
    String,
    i64,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    Option<String>,
    i64,
);

fn map_tombstone_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawTombstoneRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
    ))
}

fn decode_tombstone_row(raw: RawTombstoneRow) -> Result<IndexedTombstone, MemoryError> {
    let (
        memory_id,
        claim_key,
        version_i64,
        kind_raw,
        scope_raw,
        project_id,
        retracted_at_raw,
        reason,
        retracted_by,
        purge_raw,
        physical_purge_int,
    ) = raw;
    let retracted_at = DateTime::parse_from_rfc3339(&retracted_at_raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| MemoryError::Index(format!("parse tombstone retracted_at: {e}")))?;
    let purge_scheduled_at = match purge_raw {
        Some(s) => Some(
            DateTime::parse_from_rfc3339(&s)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|e| {
                    MemoryError::Index(format!("parse tombstone purge_scheduled_at: {e}"))
                })?,
        ),
        None => None,
    };
    Ok(IndexedTombstone {
        memory_id,
        claim_key,
        version: u64::try_from(version_i64).unwrap_or(1),
        kind: MemoryKind::parse(&kind_raw)?,
        scope: MemoryScope::parse(&scope_raw)?,
        project_id,
        retracted_at,
        reason,
        retracted_by,
        purge_scheduled_at,
        physical_purge_required: physical_purge_int != 0,
    })
}

fn append_in_clause<'a>(
    sql: &mut String,
    params: &mut Vec<SqlValue>,
    column: &str,
    values: impl Iterator<Item = &'a str>,
) {
    let collected: Vec<&str> = values.collect();
    if collected.is_empty() {
        return;
    }
    sql.push_str(" AND ");
    sql.push_str(column);
    sql.push_str(" IN (");
    for (idx, val) in collected.into_iter().enumerate() {
        if idx > 0 {
            sql.push_str(", ");
        }
        sql.push('?');
        params.push(SqlValue::Text(val.to_string()));
    }
    sql.push(')');
}

#[derive(Debug, PartialEq, Eq)]
enum QueryToken {
    Ascii(String),
    CjkTrigram(String),
    CjkShort(String),
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{AC00}'..='\u{D7AF}'
    )
}

fn tokenize_mixed_query(raw: &str) -> Vec<QueryToken> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut current_is_cjk: Option<bool> = None;

    let flush = |buf: &mut String, is_cjk: Option<bool>, out: &mut Vec<QueryToken>| {
        if buf.is_empty() {
            return;
        }
        let s = std::mem::take(buf);
        if is_cjk == Some(true) {
            if s.chars().count() >= 3 {
                out.push(QueryToken::CjkTrigram(s));
            } else {
                out.push(QueryToken::CjkShort(s));
            }
        } else {
            out.push(QueryToken::Ascii(s));
        }
    };

    for ch in raw.chars() {
        if is_cjk_char(ch) {
            if current_is_cjk == Some(false) {
                flush(&mut current, current_is_cjk, &mut tokens);
            }
            current.push(ch);
            current_is_cjk = Some(true);
        } else if ch.is_alphanumeric() || ch == '_' {
            if current_is_cjk == Some(true) {
                flush(&mut current, current_is_cjk, &mut tokens);
            }
            current.push(ch);
            current_is_cjk = Some(false);
        } else {
            flush(&mut current, current_is_cjk, &mut tokens);
            current_is_cjk = None;
        }
    }
    flush(&mut current, current_is_cjk, &mut tokens);
    tokens
}

fn escape_fts_phrase(term: &str) -> String {
    term.replace('"', "\"\"")
}

fn build_snippet(body: &str, max_chars: usize) -> String {
    let collapsed = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut iter = collapsed.chars();
    let taken: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{taken}...")
    } else {
        taken
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::identity::CanonicalConversationIdentity;
    use crate::record::{
        MemoryProvenance, RecordRange, RetractionMetadata, MEMORY_RECORD_SCHEMA_VERSION,
    };

    fn make_record(
        id: &str,
        kind: MemoryKind,
        scope: MemoryScope,
        project_id: Option<&str>,
        status: MemoryStatus,
        title: &str,
        body: &str,
    ) -> Result<MemoryRecord, Box<dyn std::error::Error>> {
        let ts = Utc
            .with_ymd_and_hms(2026, 12, 25, 10, 0, 0)
            .single()
            .ok_or("invalid timestamp")?;
        let retraction = if status == MemoryStatus::Retracted {
            Some(RetractionMetadata {
                retracted_at: ts,
                reason: "audit invalidation".into(),
                retracted_by: "owner".into(),
                purge_scheduled_at: None,
                physical_purge_required: true,
            })
        } else {
            None
        };
        Ok(MemoryRecord {
            schema_version: MEMORY_RECORD_SCHEMA_VERSION,
            memory_id: id.into(),
            kind,
            scope,
            project_id: project_id.map(str::to_owned),
            claim_key: format!("claim.{id}"),
            version: 1,
            supersedes: None,
            superseded_ids: Vec::new(),
            status,
            provenance: vec![MemoryProvenance {
                conversation_identity: CanonicalConversationIdentity::new(
                    "codex", "scope-1", "conv-1",
                )?,
                source_generation: 1,
                segment_seq: 0,
                record_range: RecordRange {
                    start_line: 1,
                    end_line: 5,
                },
                source_sha256: sha256_hex(b"segment"),
                extracted_at: ts,
                extractor_version: "v1".into(),
                confidence: 0.9,
                year: Some(2026),
                month: Some(12),
                shard_name: None,
            }],
            conflicts_with: if status == MemoryStatus::Contested {
                vec!["other-id".into()]
            } else {
                Vec::new()
            },
            tags: vec!["fts".into(), "检索".into()],
            title: Some(title.into()),
            created_at: ts,
            updated_at: ts,
            retraction,
            body_md: body.into(),
        })
    }

    #[test]
    fn mixed_cjk_english_search_and_retraction_exclusion() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut idx = LocalMemoryFtsIndex::open_in_memory()?;
        let r1 = make_record(
            "m1",
            MemoryKind::TechnicalDecision,
            MemoryScope::Project,
            Some("nession"),
            MemoryStatus::Active,
            "SQLite FTS5 混合检索方案",
            "使用 unicode61 和 trigram 支持中文检索与分片 rollover。refs/memory/nodes/agent-1",
        )?;
        let r2 = make_record(
            "m2",
            MemoryKind::Fact,
            MemoryScope::Global,
            None,
            MemoryStatus::Active,
            "Global Retention Fact",
            "Default hot window is 7 days.",
        )?;
        idx.upsert_record(
            &r1,
            "memory/technical_decision/project/nession/m1.md",
            200,
            "aaa",
        )?;
        idx.upsert_record(&r2, "memory/fact/global/m2.md", 120, "bbb")?;

        for q in [
            "SQLite FTS5",
            "中文检索",
            "分片",
            "分片rollover",
            "中文 FTS5 检索",
            "refs/memory/nodes",
        ] {
            let hits = idx.search(&FtsSearchQuery {
                text: q.into(),
                ..Default::default()
            })?;
            assert_eq!(hits.len(), 1, "expected 1 hit for query '{q}'");
            assert_eq!(hits.first().map(|h| h.memory_id.as_str()), Some("m1"));
        }

        let retracted = make_record(
            "m1",
            MemoryKind::TechnicalDecision,
            MemoryScope::Project,
            Some("nession"),
            MemoryStatus::Retracted,
            "SQLite FTS5 混合检索方案",
            "[RETRACTED]",
        )?;
        idx.apply_retraction(&retracted)?;
        let after = idx.search(&FtsSearchQuery {
            text: "SQLite".into(),
            ..Default::default()
        })?;
        assert!(after.is_empty());
        assert_eq!(idx.count_fts_rows()?, (1, 1));
        assert!(idx.get_tombstone("m1")?.is_some());
        Ok(())
    }
}
