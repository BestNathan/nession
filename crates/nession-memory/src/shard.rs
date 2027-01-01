//! Rolling shard naming and capacity-budget catalog (`catalog/shards.json`).
//!
//! Converged `#5859` / `#5860` defaults:
//! - Naming: `<base>-raw-YYYYH1` / `<base>-raw-YYYYH2` (overflow `-partN`)
//! - Soft warning threshold: **3.0 GiB**
//! - Hard rollover threshold: **3.5 GiB** (strictly below GitHub's 5 GiB soft cap).

use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::MemoryError;

/// Default soft warning threshold: 3.0 GiB.
pub const DEFAULT_SHARD_SOFT_WARN_BYTES: u64 = 3 * 1024 * 1024 * 1024;

/// Default hard rollover threshold: 3.5 GiB.
pub const DEFAULT_SHARD_HARD_ROLLOVER_BYTES: u64 = 3_758_096_384;

/// Shard rollover thresholds and naming prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShardRolloverPolicy {
    #[serde(default = "default_repo_prefix")]
    pub repo_prefix: String,
    #[serde(default = "default_soft_warn_bytes")]
    pub soft_warn_bytes: u64,
    #[serde(default = "default_hard_rollover_bytes")]
    pub hard_rollover_bytes: u64,
}

fn default_repo_prefix() -> String {
    "nession-memory".to_string()
}

fn default_soft_warn_bytes() -> u64 {
    DEFAULT_SHARD_SOFT_WARN_BYTES
}

fn default_hard_rollover_bytes() -> u64 {
    DEFAULT_SHARD_HARD_ROLLOVER_BYTES
}

impl Default for ShardRolloverPolicy {
    fn default() -> Self {
        Self {
            repo_prefix: default_repo_prefix(),
            soft_warn_bytes: DEFAULT_SHARD_SOFT_WARN_BYTES,
            hard_rollover_bytes: DEFAULT_SHARD_HARD_ROLLOVER_BYTES,
        }
    }
}

impl ShardRolloverPolicy {
    pub fn validate(&self) -> Result<(), MemoryError> {
        if self.repo_prefix.trim().is_empty() {
            return Err(MemoryError::InvalidInput(
                "shard repo_prefix must not be empty".into(),
            ));
        }
        if self.soft_warn_bytes == 0 || self.hard_rollover_bytes == 0 {
            return Err(MemoryError::InvalidInput(
                "shard thresholds must be positive".into(),
            ));
        }
        if self.soft_warn_bytes >= self.hard_rollover_bytes {
            return Err(MemoryError::InvalidInput(
                "shard soft_warn_bytes must be strictly less than hard_rollover_bytes".into(),
            ));
        }
        Ok(())
    }

    /// Format shard repository name:
    /// - `part == 1` -> `<repo_prefix>-raw-YYYYH1` / `<repo_prefix>-raw-YYYYH2`
    /// - `part >= 2` -> `<repo_prefix>-raw-YYYYH1-part<part>` / `<repo_prefix>-raw-YYYYH2-part<part>`
    pub fn shard_name(&self, year: i32, month: u32, part: u32) -> Result<String, MemoryError> {
        if !(1..=12).contains(&month) {
            return Err(MemoryError::InvalidInput(format!(
                "month must be 1..=12, got {month}"
            )));
        }
        let half = if month <= 6 { "H1" } else { "H2" };
        let part_num = part.max(1);
        if part_num == 1 {
            Ok(format!("{}-raw-{year:04}{half}", self.repo_prefix))
        } else {
            Ok(format!(
                "{}-raw-{year:04}{half}-part{part_num}",
                self.repo_prefix
            ))
        }
    }

    pub fn half_year_bucket(year: i32, month: u32) -> Result<String, MemoryError> {
        if !(1..=12).contains(&month) {
            return Err(MemoryError::InvalidInput(format!(
                "month must be 1..=12, got {month}"
            )));
        }
        let half = if month <= 6 { "H1" } else { "H2" };
        Ok(format!("{year:04}{half}"))
    }
}

/// One shard record in `catalog/shards.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShardEntry {
    pub name: String,
    pub period: String,
    pub part: u32,
    pub packed_bytes: u64,
    pub sealed: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Action decided when projecting incoming packed bytes against active shard budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShardAction {
    Continue,
    ContinueWithSoftWarn,
    Rollover { new_shard: ShardEntry },
}

/// Decision returned by [`ShardCatalog::plan_write`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardDecision {
    pub target_shard: String,
    pub projected_bytes: u64,
    pub action: ShardAction,
}

/// Persistent catalog serialized to `catalog/shards.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShardCatalog {
    pub schema_version: u32,
    pub policy: ShardRolloverPolicy,
    pub active_shard: String,
    pub shards: Vec<ShardEntry>,
}

impl ShardCatalog {
    pub fn new(
        policy: ShardRolloverPolicy,
        year: i32,
        month: u32,
        now: DateTime<Utc>,
    ) -> Result<Self, MemoryError> {
        policy.validate()?;
        let period = ShardRolloverPolicy::half_year_bucket(year, month)?;
        let name = policy.shard_name(year, month, 1)?;
        let entry = ShardEntry {
            name: name.clone(),
            period,
            part: 1,
            packed_bytes: 0,
            sealed: false,
            created_at: now,
            updated_at: now,
        };
        Ok(Self {
            schema_version: 1,
            policy,
            active_shard: name,
            shards: vec![entry],
        })
    }

    pub fn plan_write(
        &mut self,
        year: i32,
        month: u32,
        incoming_estimate_bytes: u64,
        now: DateTime<Utc>,
    ) -> Result<ShardDecision, MemoryError> {
        self.policy.validate()?;
        if incoming_estimate_bytes >= self.policy.hard_rollover_bytes {
            return Err(MemoryError::ShardBudgetExceeded {
                shard: self.active_shard.clone(),
                projected_bytes: incoming_estimate_bytes,
                hard_limit_bytes: self.policy.hard_rollover_bytes,
            });
        }
        let target_period = ShardRolloverPolicy::half_year_bucket(year, month)?;
        let active_matches_period = self
            .shards
            .iter()
            .find(|s| s.name == self.active_shard)
            .is_some_and(|s| s.period == target_period && !s.sealed);

        if !active_matches_period {
            let new_shard = self.open_next_shard(year, month, &target_period, now)?;
            return Ok(ShardDecision {
                target_shard: new_shard.name.clone(),
                projected_bytes: incoming_estimate_bytes,
                action: ShardAction::Rollover { new_shard },
            });
        }

        let current_bytes = self
            .shards
            .iter()
            .find(|s| s.name == self.active_shard)
            .map_or(0, |s| s.packed_bytes);
        let projected = current_bytes.saturating_add(incoming_estimate_bytes);

        if projected >= self.policy.hard_rollover_bytes {
            let new_shard = self.open_next_shard(year, month, &target_period, now)?;
            return Ok(ShardDecision {
                target_shard: new_shard.name.clone(),
                projected_bytes: incoming_estimate_bytes,
                action: ShardAction::Rollover { new_shard },
            });
        }

        let action = if projected >= self.policy.soft_warn_bytes {
            ShardAction::ContinueWithSoftWarn
        } else {
            ShardAction::Continue
        };
        Ok(ShardDecision {
            target_shard: self.active_shard.clone(),
            projected_bytes: projected,
            action,
        })
    }

    pub fn record_packed_size(
        &mut self,
        shard_name: &str,
        packed_bytes: u64,
        now: DateTime<Utc>,
    ) -> Result<(), MemoryError> {
        let Some(entry) = self.shards.iter_mut().find(|s| s.name == shard_name) else {
            return Err(MemoryError::InvalidInput(format!(
                "unknown shard in catalog: {shard_name}"
            )));
        };
        entry.packed_bytes = packed_bytes;
        entry.updated_at = now;
        Ok(())
    }

    fn open_next_shard(
        &mut self,
        year: i32,
        month: u32,
        target_period: &str,
        now: DateTime<Utc>,
    ) -> Result<ShardEntry, MemoryError> {
        if let Some(prev) = self.shards.iter_mut().find(|s| s.name == self.active_shard) {
            prev.sealed = true;
            prev.updated_at = now;
        }
        let next_part = self
            .shards
            .iter()
            .filter(|s| s.period == target_period)
            .map(|s| s.part)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let name = self.policy.shard_name(year, month, next_part)?;
        let entry = ShardEntry {
            name: name.clone(),
            period: target_period.to_string(),
            part: next_part,
            packed_bytes: 0,
            sealed: false,
            created_at: now,
            updated_at: now,
        };
        self.active_shard = name;
        self.shards.push(entry.clone());
        Ok(entry)
    }

    /// True if every active (unsealed) shard stays strictly below `hard_rollover_bytes`.
    pub fn all_shards_within_hard_limit(&self) -> bool {
        self.shards
            .iter()
            .all(|s| s.packed_bytes < self.policy.hard_rollover_bytes)
    }

    /// Resolve all shards belonging to the half-year period containing `(year, month)`,
    /// ordered deterministically by `part ASC`.
    pub fn resolve_shards_for_date(
        &self,
        year: i32,
        month: u32,
    ) -> Result<Vec<&ShardEntry>, MemoryError> {
        let period = ShardRolloverPolicy::half_year_bucket(year, month)?;
        let mut entries: Vec<&ShardEntry> =
            self.shards.iter().filter(|s| s.period == period).collect();
        entries.sort_by_key(|s| s.part);
        Ok(entries)
    }

    /// Look up one shard entry by exact repository/shard name.
    pub fn resolve_shard_by_name(&self, name: &str) -> Option<&ShardEntry> {
        self.shards.iter().find(|s| s.name == name)
    }

    /// Load a `ShardCatalog` from `catalog/shards.json`.
    pub fn load_json(path: &Path) -> Result<Self, MemoryError> {
        let bytes = fs::read(path).map_err(|e| MemoryError::io("read shard catalog", e))?;
        let catalog: Self = serde_json::from_slice(&bytes)
            .map_err(|e| MemoryError::Validation(format!("decode shard catalog: {e}")))?;
        catalog.policy.validate()?;
        Ok(catalog)
    }

    /// Atomically persist this `ShardCatalog` to `catalog/shards.json`.
    pub fn save_json(&self, path: &Path) -> Result<(), MemoryError> {
        self.policy.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| MemoryError::io("create shard catalog parent dir", e))?;
        }
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| MemoryError::Storage(format!("serialize shard catalog: {e}")))?;
        let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
        fs::write(&tmp, bytes).map_err(|e| MemoryError::io("write shard catalog temp file", e))?;
        fs::rename(&tmp, path).map_err(|e| MemoryError::io("rename shard catalog temp file", e))?;
        Ok(())
    }
}
