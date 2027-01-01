//! P1 async extraction engine, SQLite WAL monthly budget ledger, and
//! confidence/conflict promotion governance (`#5895`, Open Verification Item #6).
//!
//! Guarantees:
//! - Opt-in by default (`MemoryExtractionConfig::default().enabled == false`).
//! - Extraction is bounded to `<= 7d` redacted P0 delta segments under
//!   `post_session` or `daily` cadence.
//! - [`ExtractionBudgetLedger`] persists monthly usage in SQLite WAL keyed by
//!   UTC `YYYY-MM` and atomically fails closed when token or cost hard caps
//!   would be exceeded.
//! - Every emitted candidate passes strict schema validation, non-empty P0
//!   `provenance[]`, `< 350 KiB` cap, and fail-closed [`RedactionGate`] checks,
//!   and is **always** written to `staging/` before any promotion decision.
//! - [`PromotionPolicy::default()`] auto-promotes `staging -> main` ONLY when
//!   zero competing `(claim_key, scope, project_id)` claim exists,
//!   [`verify_provenance_anchors`] succeeds, minimum provenance confidence is
//!   `>= 0.85`, and redaction passes. Lower-confidence candidates stay in
//!   `staging/`.
//! - Competing claims deterministically transition to `contested` with
//!   bidirectional `conflicts_with[]` links and a `staging/conflicts/` proposal,
//!   never auto-promoted, resolved only via explicit `resolve_conflict()`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::adapter::MemoryStorageAdapter;
use crate::error::MemoryError;
use crate::identity::CanonicalConversationIdentity;
use crate::record::{MemoryBranch, MemoryRecord, MemoryStatus};
use crate::redaction::RedactionGate;
use crate::store::{
    verify_provenance_anchors, CuratedMemoryStore, PromoteOutcome, ResolutionOutcome,
    ResolveConflictRequest,
};

/// Default maximum lookback window (days) for P1 delta extraction.
pub const DEFAULT_EXTRACTION_MAX_DELTA_WINDOW_DAYS: u32 = 7;

/// Default low-cost fast model tier identifier for async P1 extraction.
pub const DEFAULT_EXTRACTION_MODEL_TIER: &str = "fast-low-cost";

/// Default monthly hard token budget across extraction runs (UTC `YYYY-MM`).
pub const DEFAULT_MONTHLY_TOKEN_BUDGET: u64 = 2_000_000;

/// Default monthly hard cost budget in micro-USD (UTC `YYYY-MM`, $5.00).
pub const DEFAULT_MONTHLY_COST_MICROS_BUDGET: u64 = 5_000_000;

/// Default minimum provenance confidence required for auto-promotion to `main`.
pub const DEFAULT_AUTO_PROMOTE_MIN_CONFIDENCE: f64 = 0.85;

/// Execution cadence governing when async P1 extraction may run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractionCadence {
    #[default]
    PostSession,
    Daily,
}

impl ExtractionCadence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PostSession => "post_session",
            Self::Daily => "daily",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, MemoryError> {
        match raw.trim() {
            "post_session" => Ok(Self::PostSession),
            "daily" => Ok(Self::Daily),
            other => Err(MemoryError::Validation(format!(
                "unknown extraction cadence: '{other}'"
            ))),
        }
    }
}

/// Trigger passed to [`ExtractionCoordinator::run_cycle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractionTrigger {
    PostSession,
    Daily,
}

/// Opt-in governance configuration for P1 async Memory extraction (`#5895`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryExtractionConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub cadence: ExtractionCadence,
    #[serde(default = "default_max_delta_window_days")]
    pub max_delta_window_days: u32,
    #[serde(default = "default_model_tier")]
    pub model_tier: String,
    #[serde(default = "default_monthly_token_budget")]
    pub monthly_token_budget: u64,
    #[serde(default = "default_monthly_cost_micros_budget")]
    pub monthly_cost_micros_budget: u64,
    #[serde(default = "default_auto_promote_min_confidence")]
    pub auto_promote_min_confidence: f64,
}

fn default_max_delta_window_days() -> u32 {
    DEFAULT_EXTRACTION_MAX_DELTA_WINDOW_DAYS
}

fn default_model_tier() -> String {
    DEFAULT_EXTRACTION_MODEL_TIER.to_string()
}

fn default_monthly_token_budget() -> u64 {
    DEFAULT_MONTHLY_TOKEN_BUDGET
}

fn default_monthly_cost_micros_budget() -> u64 {
    DEFAULT_MONTHLY_COST_MICROS_BUDGET
}

fn default_auto_promote_min_confidence() -> f64 {
    DEFAULT_AUTO_PROMOTE_MIN_CONFIDENCE
}

impl Default for MemoryExtractionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            cadence: ExtractionCadence::PostSession,
            max_delta_window_days: DEFAULT_EXTRACTION_MAX_DELTA_WINDOW_DAYS,
            model_tier: DEFAULT_EXTRACTION_MODEL_TIER.to_string(),
            monthly_token_budget: DEFAULT_MONTHLY_TOKEN_BUDGET,
            monthly_cost_micros_budget: DEFAULT_MONTHLY_COST_MICROS_BUDGET,
            auto_promote_min_confidence: DEFAULT_AUTO_PROMOTE_MIN_CONFIDENCE,
        }
    }
}

impl MemoryExtractionConfig {
    /// Validate governance bounds before constructing an extraction coordinator.
    pub fn validate(&self) -> Result<(), MemoryError> {
        if self.max_delta_window_days == 0
            || self.max_delta_window_days > DEFAULT_EXTRACTION_MAX_DELTA_WINDOW_DAYS
        {
            return Err(MemoryError::Validation(format!(
                "max_delta_window_days must be within 1..={DEFAULT_EXTRACTION_MAX_DELTA_WINDOW_DAYS}, got {}",
                self.max_delta_window_days
            )));
        }
        if self.model_tier.trim().is_empty() {
            return Err(MemoryError::Validation(
                "model_tier must not be empty".into(),
            ));
        }
        validate_confidence_threshold(
            "auto_promote_min_confidence",
            self.auto_promote_min_confidence,
        )?;
        Ok(())
    }

    /// Derive the [`PromotionPolicy`] matching this configuration.
    pub fn promotion_policy(&self) -> PromotionPolicy {
        PromotionPolicy {
            auto_promote_min_confidence: self.auto_promote_min_confidence,
        }
    }
}

fn validate_confidence_threshold(label: &str, value: f64) -> Result<(), MemoryError> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(MemoryError::Validation(format!(
            "{label} must be finite and within 0.0..=1.0"
        )));
    }
    Ok(())
}

/// Format a UTC timestamp into the canonical budget ledger key `YYYY-MM`.
pub fn utc_month_key(at: DateTime<Utc>) -> String {
    format!("{:04}-{:02}", at.year(), at.month())
}

/// Token and cost usage for a single extraction estimate or completed run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionUsage {
    pub tokens: u64,
    pub cost_micros: u64,
}

/// Cumulative usage recorded for one UTC `YYYY-MM` budget period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthlyBudgetUsage {
    pub month_utc: String,
    pub tokens_used: u64,
    pub cost_micros_used: u64,
    pub runs_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

/// SQLite WAL monthly extraction budget ledger that fails closed when token or
/// cost hard caps would be exceeded.
pub struct ExtractionBudgetLedger {
    conn: Mutex<Connection>,
}

impl ExtractionBudgetLedger {
    pub fn open(path: &Path) -> Result<Self, MemoryError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| MemoryError::io("create extraction budget parent dir", e))?;
        }
        let conn = Connection::open(path)
            .map_err(|e| MemoryError::Storage(format!("open sqlite budget ledger db: {e}")))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, MemoryError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| MemoryError::Storage(format!("open in-memory budget ledger db: {e}")))?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, MemoryError> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = FULL;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS monthly_extraction_budget (
                month_utc TEXT PRIMARY KEY,
                tokens_used INTEGER NOT NULL DEFAULT 0,
                cost_micros_used INTEGER NOT NULL DEFAULT 0,
                runs_count INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS extraction_usage_events (
                event_id TEXT PRIMARY KEY,
                month_utc TEXT NOT NULL,
                tokens INTEGER NOT NULL,
                cost_micros INTEGER NOT NULL,
                model_tier TEXT NOT NULL,
                recorded_at TEXT NOT NULL
            );
            ",
        )
        .map_err(|e| MemoryError::Storage(format!("initialize budget ledger schema: {e}")))?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, MemoryError> {
        self.conn
            .lock()
            .map_err(|_| MemoryError::Storage("extraction budget ledger mutex poisoned".into()))
    }

    pub fn journal_mode(&self) -> Result<String, MemoryError> {
        let conn = self.lock_conn()?;
        conn.query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .map_err(|e| MemoryError::Storage(format!("query budget ledger journal_mode: {e}")))
    }

    pub fn usage_for_month(&self, at: DateTime<Utc>) -> Result<MonthlyBudgetUsage, MemoryError> {
        let month_utc = utc_month_key(at);
        let conn = self.lock_conn()?;
        read_monthly_usage(&conn, &month_utc)
    }

    /// Preflight fail-closed budget check before invoking an extractor.
    pub fn ensure_budget_available(
        &self,
        at: DateTime<Utc>,
        estimated: ExtractionUsage,
        token_budget: u64,
        cost_micros_budget: u64,
    ) -> Result<(), MemoryError> {
        let month_utc = utc_month_key(at);
        let conn = self.lock_conn()?;
        let current = read_monthly_usage(&conn, &month_utc)?;
        check_budget_limits(
            &month_utc,
            current.tokens_used,
            current.cost_micros_used,
            estimated,
            token_budget,
            cost_micros_budget,
        )?;
        Ok(())
    }

    /// Atomically verify hard caps and record usage in a single `IMMEDIATE`
    /// SQLite transaction. Leaves ledger state unchanged on `BudgetExceeded`.
    pub fn try_consume(
        &self,
        at: DateTime<Utc>,
        usage: ExtractionUsage,
        token_budget: u64,
        cost_micros_budget: u64,
        model_tier: &str,
    ) -> Result<MonthlyBudgetUsage, MemoryError> {
        let month_utc = utc_month_key(at);
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| MemoryError::Storage(format!("begin budget ledger transaction: {e}")))?;

        let current = read_monthly_usage(&tx, &month_utc)?;
        let (next_tokens, next_cost) = check_budget_limits(
            &month_utc,
            current.tokens_used,
            current.cost_micros_used,
            usage,
            token_budget,
            cost_micros_budget,
        )?;
        let next_runs =
            current
                .runs_count
                .checked_add(1)
                .ok_or_else(|| MemoryError::BudgetExceeded {
                    month: month_utc.clone(),
                    reason: "runs_count overflow".into(),
                })?;

        let next_tokens_i64 =
            i64::try_from(next_tokens).map_err(|_| MemoryError::BudgetExceeded {
                month: month_utc.clone(),
                reason: "token usage exceeds sqlite integer range".into(),
            })?;
        let next_cost_i64 = i64::try_from(next_cost).map_err(|_| MemoryError::BudgetExceeded {
            month: month_utc.clone(),
            reason: "cost_micros usage exceeds sqlite integer range".into(),
        })?;
        let next_runs_i64 = i64::try_from(next_runs).map_err(|_| MemoryError::BudgetExceeded {
            month: month_utc.clone(),
            reason: "runs_count exceeds sqlite integer range".into(),
        })?;
        let event_tokens_i64 =
            i64::try_from(usage.tokens).map_err(|_| MemoryError::BudgetExceeded {
                month: month_utc.clone(),
                reason: "event tokens exceed sqlite integer range".into(),
            })?;
        let event_cost_i64 =
            i64::try_from(usage.cost_micros).map_err(|_| MemoryError::BudgetExceeded {
                month: month_utc.clone(),
                reason: "event cost_micros exceeds sqlite integer range".into(),
            })?;

        let recorded_at_raw = at.to_rfc3339();
        tx.execute(
            "INSERT INTO monthly_extraction_budget (
                month_utc, tokens_used, cost_micros_used, runs_count, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(month_utc) DO UPDATE SET
                tokens_used = excluded.tokens_used,
                cost_micros_used = excluded.cost_micros_used,
                runs_count = excluded.runs_count,
                updated_at = excluded.updated_at",
            params![
                month_utc,
                next_tokens_i64,
                next_cost_i64,
                next_runs_i64,
                recorded_at_raw
            ],
        )
        .map_err(|e| MemoryError::Storage(format!("upsert monthly extraction budget: {e}")))?;

        let event_id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO extraction_usage_events (
                event_id, month_utc, tokens, cost_micros, model_tier, recorded_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                event_id,
                month_utc,
                event_tokens_i64,
                event_cost_i64,
                model_tier,
                recorded_at_raw
            ],
        )
        .map_err(|e| MemoryError::Storage(format!("insert extraction usage event: {e}")))?;

        tx.commit()
            .map_err(|e| MemoryError::Storage(format!("commit budget ledger transaction: {e}")))?;

        Ok(MonthlyBudgetUsage {
            month_utc,
            tokens_used: next_tokens,
            cost_micros_used: next_cost,
            runs_count: next_runs,
            updated_at: Some(at),
        })
    }
}

fn read_monthly_usage(
    conn: &Connection,
    month_utc: &str,
) -> Result<MonthlyBudgetUsage, MemoryError> {
    let row = conn
        .query_row(
            "SELECT tokens_used, cost_micros_used, runs_count, updated_at
             FROM monthly_extraction_budget
             WHERE month_utc = ?1",
            params![month_utc],
            |row| {
                let tokens_i64: i64 = row.get(0)?;
                let cost_i64: i64 = row.get(1)?;
                let runs_i64: i64 = row.get(2)?;
                let updated_raw: String = row.get(3)?;
                let updated_at = DateTime::parse_from_rfc3339(&updated_raw)
                    .ok()
                    .map(|dt| dt.with_timezone(&Utc));
                Ok(MonthlyBudgetUsage {
                    month_utc: month_utc.to_string(),
                    tokens_used: u64::try_from(tokens_i64).unwrap_or(u64::MAX),
                    cost_micros_used: u64::try_from(cost_i64).unwrap_or(u64::MAX),
                    runs_count: u64::try_from(runs_i64).unwrap_or(0),
                    updated_at,
                })
            },
        )
        .optional()
        .map_err(|e| MemoryError::Storage(format!("read monthly extraction budget: {e}")))?;

    Ok(row.unwrap_or(MonthlyBudgetUsage {
        month_utc: month_utc.to_string(),
        tokens_used: 0,
        cost_micros_used: 0,
        runs_count: 0,
        updated_at: None,
    }))
}

fn check_budget_limits(
    month_utc: &str,
    tokens_used: u64,
    cost_micros_used: u64,
    delta: ExtractionUsage,
    token_budget: u64,
    cost_micros_budget: u64,
) -> Result<(u64, u64), MemoryError> {
    if token_budget == 0 {
        return Err(MemoryError::BudgetExceeded {
            month: month_utc.to_string(),
            reason: "monthly token budget is 0 (fail-closed)".into(),
        });
    }
    if cost_micros_budget == 0 {
        return Err(MemoryError::BudgetExceeded {
            month: month_utc.to_string(),
            reason: "monthly cost_micros budget is 0 (fail-closed)".into(),
        });
    }
    if tokens_used >= token_budget {
        return Err(MemoryError::BudgetExceeded {
            month: month_utc.to_string(),
            reason: format!("monthly token cap reached ({tokens_used}/{token_budget})"),
        });
    }
    if cost_micros_used >= cost_micros_budget {
        return Err(MemoryError::BudgetExceeded {
            month: month_utc.to_string(),
            reason: format!("monthly cost cap reached ({cost_micros_used}/{cost_micros_budget})"),
        });
    }
    let next_tokens =
        tokens_used
            .checked_add(delta.tokens)
            .ok_or_else(|| MemoryError::BudgetExceeded {
                month: month_utc.to_string(),
                reason: "projected token usage overflow".into(),
            })?;
    if next_tokens > token_budget {
        return Err(MemoryError::BudgetExceeded {
            month: month_utc.to_string(),
            reason: format!("projected tokens {next_tokens} exceed monthly cap {token_budget}"),
        });
    }
    let next_cost = cost_micros_used
        .checked_add(delta.cost_micros)
        .ok_or_else(|| MemoryError::BudgetExceeded {
            month: month_utc.to_string(),
            reason: "projected cost_micros overflow".into(),
        })?;
    if next_cost > cost_micros_budget {
        return Err(MemoryError::BudgetExceeded {
            month: month_utc.to_string(),
            reason: format!(
                "projected cost_micros {next_cost} exceeds monthly cap {cost_micros_budget}"
            ),
        });
    }
    Ok((next_tokens, next_cost))
}

/// Redacted P0 delta segment supplied to a [`MemoryExtractor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionDeltaSegment {
    pub identity: CanonicalConversationIdentity,
    pub source_generation: u64,
    pub segment_seq: u32,
    pub source_sha256: String,
    pub year: i32,
    pub month: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard_name: Option<String>,
    pub activity_at: DateTime<Utc>,
    pub line_count: u64,
    pub redacted_jsonl: String,
}

/// Deterministic extraction request passed to a pluggable [`MemoryExtractor`].
#[derive(Debug, Clone)]
pub struct ExtractionRequest {
    pub model_tier: String,
    pub cadence: ExtractionCadence,
    pub now: DateTime<Utc>,
    pub deltas: Vec<ExtractionDeltaSegment>,
}

/// Candidate records and measured usage returned by a [`MemoryExtractor`].
#[derive(Debug, Clone)]
pub struct ExtractionOutput {
    pub candidates: Vec<MemoryRecord>,
    pub usage: ExtractionUsage,
}

/// Pluggable async P1 extraction backend.
///
/// Implementations convert redacted P0 delta segments into structured
/// [`MemoryRecord`] candidates with mandatory provenance anchors.
#[async_trait]
pub trait MemoryExtractor: Send + Sync {
    /// Conservative preflight usage estimate checked before calling `extract`.
    fn estimate_usage(&self, req: &ExtractionRequest) -> ExtractionUsage;

    /// Extract candidate [`MemoryRecord`] entries from redacted deltas.
    async fn extract(&self, req: &ExtractionRequest) -> Result<ExtractionOutput, MemoryError>;
}

/// Per-candidate outcome after staging to `staging/` and evaluating
/// [`PromotionPolicy`].
#[derive(Debug, Clone, PartialEq)]
pub enum PromotionDecision {
    AutoPromoted {
        memory_id: String,
        staging_path: PathBuf,
        main_path: PathBuf,
        min_confidence: f64,
    },
    AlreadyOnMain {
        memory_id: String,
        staging_path: PathBuf,
        main_path: PathBuf,
    },
    StagedLowConfidence {
        memory_id: String,
        staging_path: PathBuf,
        min_confidence: f64,
        threshold: f64,
    },
    StagedUnverifiedProvenance {
        memory_id: String,
        staging_path: PathBuf,
        reason: String,
    },
    ContestedAwaitingHumanReview {
        memory_id: String,
        staging_path: PathBuf,
        conflicted_ids: Vec<String>,
        conflict_proposal_path: PathBuf,
    },
}

/// Confidence- and conflict-gated promotion policy for `staging -> main`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PromotionPolicy {
    pub auto_promote_min_confidence: f64,
}

impl Default for PromotionPolicy {
    fn default() -> Self {
        Self {
            auto_promote_min_confidence: DEFAULT_AUTO_PROMOTE_MIN_CONFIDENCE,
        }
    }
}

impl PromotionPolicy {
    pub fn validate(&self) -> Result<(), MemoryError> {
        validate_confidence_threshold(
            "auto_promote_min_confidence",
            self.auto_promote_min_confidence,
        )
    }

    /// Return the minimum finite provenance confidence across all anchors.
    pub fn candidate_min_confidence(record: &MemoryRecord) -> Result<f64, MemoryError> {
        if record.provenance.is_empty() {
            return Err(MemoryError::Validation(
                "ungrounded record: provenance[] must not be empty".into(),
            ));
        }
        let mut min_conf = f64::INFINITY;
        for prov in &record.provenance {
            prov.validate()?;
            if prov.confidence < min_conf {
                min_conf = prov.confidence;
            }
        }
        Ok(min_conf)
    }

    /// Evaluate a candidate already written to `staging/` and either keep it in
    /// `staging/` or promote/contest it on `main`.
    pub async fn evaluate_staged_candidate(
        &self,
        candidate: MemoryRecord,
        staging_path: PathBuf,
        store: &CuratedMemoryStore,
        p0_adapter: &dyn MemoryStorageAdapter,
        redaction_gate: &RedactionGate,
        now: DateTime<Utc>,
    ) -> Result<PromotionDecision, MemoryError> {
        self.validate()?;
        validate_candidate_for_staging_and_promotion(&candidate, redaction_gate)?;

        if let Err(err) =
            verify_provenance_anchors(&candidate, p0_adapter, now.year(), now.month()).await
        {
            return Ok(PromotionDecision::StagedUnverifiedProvenance {
                memory_id: candidate.memory_id,
                staging_path,
                reason: err.to_string(),
            });
        }

        let min_confidence = Self::candidate_min_confidence(&candidate)?;
        if min_confidence < self.auto_promote_min_confidence {
            return Ok(PromotionDecision::StagedLowConfidence {
                memory_id: candidate.memory_id,
                staging_path,
                min_confidence,
                threshold: self.auto_promote_min_confidence,
            });
        }

        match store.promote_to_main(candidate, now)? {
            PromoteOutcome::Activated { record, path } => Ok(PromotionDecision::AutoPromoted {
                memory_id: record.memory_id,
                staging_path,
                main_path: path,
                min_confidence,
            }),
            PromoteOutcome::Unchanged { record, path } => Ok(PromotionDecision::AlreadyOnMain {
                memory_id: record.memory_id,
                staging_path,
                main_path: path,
            }),
            PromoteOutcome::Contested {
                incoming,
                conflicted_ids,
                conflict_proposal_path,
                ..
            } => Ok(PromotionDecision::ContestedAwaitingHumanReview {
                memory_id: incoming.memory_id,
                staging_path,
                conflicted_ids,
                conflict_proposal_path,
            }),
        }
    }
}

/// Strictly validate a candidate against schema, `active` initial state,
/// empty `conflicts_with`, non-empty P0 `provenance[]`, `< 350 KiB` cap, and
/// fail-closed secret redaction before writing to `staging/` or `main/`.
fn validate_candidate_for_staging_and_promotion(
    candidate: &MemoryRecord,
    redaction_gate: &RedactionGate,
) -> Result<(), MemoryError> {
    candidate.validate_schema()?;
    if candidate.status != MemoryStatus::Active {
        return Err(MemoryError::BranchPolicyViolation(format!(
            "extracted candidate must have status 'active', got '{}'",
            candidate.status.as_str()
        )));
    }
    if !candidate.conflicts_with.is_empty() {
        return Err(MemoryError::BranchPolicyViolation(
            "extracted candidate must not pre-declare conflicts_with".into(),
        ));
    }
    // Use Main branch rules here so empty provenance[] and < 350 KiB caps are
    // strictly enforced before any candidate is written to staging/.
    let _ = candidate.render_and_validate_for_branch(MemoryBranch::Main, redaction_gate)?;
    Ok(())
}

/// Input parameters for a single deterministic extraction cycle.
#[derive(Debug, Clone)]
pub struct ExtractionCycleRequest {
    pub trigger: ExtractionTrigger,
    pub now: DateTime<Utc>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub deltas: Vec<ExtractionDeltaSegment>,
}

/// Status returned by [`ExtractionCoordinator::run_cycle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractionCycleStatus {
    Disabled,
    SkippedCadenceNotDue,
    SkippedNoEligibleDeltas,
    SkippedBudgetExceeded { month_utc: String, reason: String },
    Completed,
}

/// Deterministic report emitted by [`ExtractionCoordinator::run_cycle`].
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractionCycleReport {
    pub status: ExtractionCycleStatus,
    pub deltas_considered: usize,
    pub deltas_filtered_out_of_window: usize,
    pub deltas_processed: usize,
    pub usage_recorded: Option<ExtractionUsage>,
    pub monthly_usage: Option<MonthlyBudgetUsage>,
    pub staged_paths: Vec<PathBuf>,
    pub decisions: Vec<PromotionDecision>,
}

impl ExtractionCycleReport {
    fn skipped(status: ExtractionCycleStatus, deltas_considered: usize) -> Self {
        Self {
            status,
            deltas_considered,
            deltas_filtered_out_of_window: 0,
            deltas_processed: 0,
            usage_recorded: None,
            monthly_usage: None,
            staged_paths: Vec::new(),
            decisions: Vec::new(),
        }
    }
}

/// Deterministic orchestrator for P1 async Memory extraction and promotion governance.
pub struct ExtractionCoordinator {
    config: MemoryExtractionConfig,
    promotion_policy: PromotionPolicy,
    redaction_gate: RedactionGate,
    extractor: Arc<dyn MemoryExtractor>,
    p0_adapter: Arc<dyn MemoryStorageAdapter>,
}

impl ExtractionCoordinator {
    pub fn new(
        config: MemoryExtractionConfig,
        redaction_gate: RedactionGate,
        extractor: Arc<dyn MemoryExtractor>,
        p0_adapter: Arc<dyn MemoryStorageAdapter>,
    ) -> Result<Self, MemoryError> {
        config.validate()?;
        let promotion_policy = config.promotion_policy();
        Ok(Self {
            config,
            promotion_policy,
            redaction_gate,
            extractor,
            p0_adapter,
        })
    }

    pub fn with_promotion_policy(mut self, policy: PromotionPolicy) -> Result<Self, MemoryError> {
        policy.validate()?;
        self.promotion_policy = policy;
        Ok(self)
    }

    pub fn config(&self) -> &MemoryExtractionConfig {
        &self.config
    }

    pub fn promotion_policy(&self) -> &PromotionPolicy {
        &self.promotion_policy
    }

    /// Validate a candidate before staging/promotion.
    pub fn validate_candidate(&self, candidate: &MemoryRecord) -> Result<(), MemoryError> {
        validate_candidate_for_staging_and_promotion(candidate, &self.redaction_gate)
    }

    /// Run one deterministic, fail-closed extraction and promotion cycle.
    pub async fn run_cycle(
        &self,
        store: &CuratedMemoryStore,
        ledger: &ExtractionBudgetLedger,
        req: ExtractionCycleRequest,
    ) -> Result<ExtractionCycleReport, MemoryError> {
        let deltas_considered = req.deltas.len();
        if !self.config.enabled {
            return Ok(ExtractionCycleReport::skipped(
                ExtractionCycleStatus::Disabled,
                deltas_considered,
            ));
        }

        if !self.cadence_due(req.trigger, req.now, req.last_run_at) {
            return Ok(ExtractionCycleReport::skipped(
                ExtractionCycleStatus::SkippedCadenceNotDue,
                deltas_considered,
            ));
        }

        let cutoff = req.now - Duration::days(i64::from(self.config.max_delta_window_days));
        let mut eligible_deltas: Vec<ExtractionDeltaSegment> = Vec::new();
        let mut filtered_out = 0usize;
        for delta in req.deltas {
            if delta.activity_at >= cutoff {
                eligible_deltas.push(delta);
            } else {
                filtered_out = filtered_out.saturating_add(1);
            }
        }
        eligible_deltas.sort_by(|a, b| {
            a.activity_at
                .cmp(&b.activity_at)
                .then_with(|| a.identity.cmp(&b.identity))
                .then_with(|| a.source_generation.cmp(&b.source_generation))
                .then_with(|| a.segment_seq.cmp(&b.segment_seq))
        });

        if eligible_deltas.is_empty() {
            let mut report = ExtractionCycleReport::skipped(
                ExtractionCycleStatus::SkippedNoEligibleDeltas,
                deltas_considered,
            );
            report.deltas_filtered_out_of_window = filtered_out;
            return Ok(report);
        }

        // Fail closed on unredacted secret material in any input delta before
        // invoking the extractor.
        for delta in &eligible_deltas {
            let scanned = self
                .redaction_gate
                .sanitize_segment(delta.redacted_jsonl.as_bytes())?;
            if scanned.report.total_redactions > 0 {
                return Err(MemoryError::RedactionBlocked {
                    reason: "unredacted secret material rejected before memory extraction".into(),
                });
            }
        }

        let extract_req = ExtractionRequest {
            model_tier: self.config.model_tier.clone(),
            cadence: self.config.cadence,
            now: req.now,
            deltas: eligible_deltas,
        };
        let deltas_processed = extract_req.deltas.len();

        let estimated = self.extractor.estimate_usage(&extract_req);
        if let Err(err) = ledger.ensure_budget_available(
            req.now,
            estimated,
            self.config.monthly_token_budget,
            self.config.monthly_cost_micros_budget,
        ) {
            return match err {
                MemoryError::BudgetExceeded { month, reason } => Ok(ExtractionCycleReport {
                    status: ExtractionCycleStatus::SkippedBudgetExceeded {
                        month_utc: month,
                        reason,
                    },
                    deltas_considered,
                    deltas_filtered_out_of_window: filtered_out,
                    deltas_processed: 0,
                    usage_recorded: None,
                    monthly_usage: Some(ledger.usage_for_month(req.now)?),
                    staged_paths: Vec::new(),
                    decisions: Vec::new(),
                }),
                other => Err(other),
            };
        }

        let output = self.extractor.extract(&extract_req).await?;

        let monthly_usage = match ledger.try_consume(
            req.now,
            output.usage,
            self.config.monthly_token_budget,
            self.config.monthly_cost_micros_budget,
            &self.config.model_tier,
        ) {
            Ok(usage) => usage,
            Err(MemoryError::BudgetExceeded { month, reason }) => {
                return Ok(ExtractionCycleReport {
                    status: ExtractionCycleStatus::SkippedBudgetExceeded {
                        month_utc: month,
                        reason,
                    },
                    deltas_considered,
                    deltas_filtered_out_of_window: filtered_out,
                    deltas_processed: 0,
                    usage_recorded: None,
                    monthly_usage: Some(ledger.usage_for_month(req.now)?),
                    staged_paths: Vec::new(),
                    decisions: Vec::new(),
                });
            }
            Err(other) => return Err(other),
        };

        // Validate every emitted candidate before any filesystem write so an
        // invalid, oversized, ungrounded, or unredacted record fails closed.
        for candidate in &output.candidates {
            self.validate_candidate(candidate)?;
        }

        let mut staged_paths = Vec::with_capacity(output.candidates.len());
        let mut decisions = Vec::with_capacity(output.candidates.len());
        for candidate in output.candidates {
            let staging_path = store.stage_candidate(&candidate)?;
            staged_paths.push(staging_path.clone());
            let decision = self
                .promotion_policy
                .evaluate_staged_candidate(
                    candidate,
                    staging_path,
                    store,
                    self.p0_adapter.as_ref(),
                    &self.redaction_gate,
                    req.now,
                )
                .await?;
            decisions.push(decision);
        }

        Ok(ExtractionCycleReport {
            status: ExtractionCycleStatus::Completed,
            deltas_considered,
            deltas_filtered_out_of_window: filtered_out,
            deltas_processed,
            usage_recorded: Some(output.usage),
            monthly_usage: Some(monthly_usage),
            staged_paths,
            decisions,
        })
    }

    /// Explicit human/owner conflict resolution delegating to the single
    /// canonical owner [`CuratedMemoryStore::resolve_conflict`].
    pub fn resolve_conflict(
        &self,
        store: &CuratedMemoryStore,
        req: ResolveConflictRequest,
    ) -> Result<ResolutionOutcome, MemoryError> {
        store.resolve_conflict(req)
    }

    fn cadence_due(
        &self,
        trigger: ExtractionTrigger,
        now: DateTime<Utc>,
        last_run_at: Option<DateTime<Utc>>,
    ) -> bool {
        match self.config.cadence {
            ExtractionCadence::PostSession => trigger == ExtractionTrigger::PostSession,
            ExtractionCadence::Daily => {
                if trigger != ExtractionTrigger::Daily {
                    return false;
                }
                last_run_at
                    .is_none_or(|prev| now.signed_duration_since(prev) >= Duration::hours(24))
            }
        }
    }
}
