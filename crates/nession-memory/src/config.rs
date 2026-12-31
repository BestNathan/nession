//! Configuration and default-quiet attribution policy for Memory P0 (`#5860`).

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::shard::ShardRolloverPolicy;

/// Default maximum uncompressed size of an immutable segment (16 MiB).
pub const DEFAULT_SEGMENT_MAX_BYTES: usize = 16 * 1024 * 1024;

/// Default hourly batch cadence (3600 seconds).
pub const DEFAULT_BATCH_INTERVAL_SECS: u64 = 3600;

/// Opt-in configuration for Memory P0 durable incremental conversation sync.
///
/// Defaults follow the converged `#5859` / `#5860` decisions:
/// - `enabled = false` (quiet & opt-in by default)
/// - `strip_telemetry = false` (lossless by default; keeps Claude `api-request*`
///   and Codex `item_completed`)
/// - `strip_encrypted_content = false` (lossless by default; keeps Codex
///   `encrypted_content`)
/// - `s3_enabled = false` (zero paid object storage required)
/// - `segment_max_bytes = 16 MiB`
/// - `batch_interval_secs = 3600` (hourly batching)
/// - Shard thresholds: 3.0 GiB soft warn / 3.5 GiB hard rollover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySyncConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub allowlisted_repos: Vec<String>,
    #[serde(default)]
    pub allowlisted_scopes: Vec<String>,
    #[serde(default)]
    pub include_unattributed_home: bool,
    #[serde(default)]
    pub include_ephemeral_tmp: bool,
    #[serde(default)]
    pub strip_telemetry: bool,
    #[serde(default)]
    pub strip_encrypted_content: bool,
    #[serde(default = "default_segment_max_bytes")]
    pub segment_max_bytes: usize,
    #[serde(default = "default_batch_interval_secs")]
    pub batch_interval_secs: u64,
    #[serde(default)]
    pub shard_policy: ShardRolloverPolicy,
    #[serde(default)]
    pub s3_enabled: bool,
}

fn default_segment_max_bytes() -> usize {
    DEFAULT_SEGMENT_MAX_BYTES
}

fn default_batch_interval_secs() -> u64 {
    DEFAULT_BATCH_INTERVAL_SECS
}

impl Default for MemorySyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            agent_id: String::new(),
            allowlisted_repos: Vec::new(),
            allowlisted_scopes: Vec::new(),
            include_unattributed_home: false,
            include_ephemeral_tmp: false,
            strip_telemetry: false,
            strip_encrypted_content: false,
            segment_max_bytes: DEFAULT_SEGMENT_MAX_BYTES,
            batch_interval_secs: DEFAULT_BATCH_INTERVAL_SECS,
            shard_policy: ShardRolloverPolicy::default(),
            s3_enabled: false,
        }
    }
}

/// Reason a discovered conversation was excluded by default attribution policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionReason {
    EphemeralTmpPath,
    NessionConfigDir,
    UnattributedHomeDir,
    MissingAttribution,
    RepoNotAllowlisted,
    ScopeNotAllowlisted,
}

/// Result of evaluating a conversation against [`AttributionPolicy`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", content = "reason", rename_all = "snake_case")]
pub enum AttributionDecision {
    Allowed,
    Excluded(ExclusionReason),
}

impl AttributionDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }
}

/// Pure, deterministic attribution filter implementing `#5860` default exclusions.
#[derive(Debug, Clone, Default)]
pub struct AttributionPolicy {
    pub home_dir: Option<PathBuf>,
    pub allowlisted_repos: Vec<String>,
    pub allowlisted_scopes: Vec<String>,
    pub include_unattributed_home: bool,
    pub include_ephemeral_tmp: bool,
}

impl AttributionPolicy {
    pub fn from_config(config: &MemorySyncConfig, home_dir: Option<PathBuf>) -> Self {
        Self {
            home_dir,
            allowlisted_repos: config.allowlisted_repos.clone(),
            allowlisted_scopes: config.allowlisted_scopes.clone(),
            include_unattributed_home: config.include_unattributed_home,
            include_ephemeral_tmp: config.include_ephemeral_tmp,
        }
    }

    pub fn evaluate(
        &self,
        storage_scope_id: &str,
        cwd: Option<&str>,
        git_origin_url: Option<&str>,
    ) -> AttributionDecision {
        if !self.allowlisted_scopes.is_empty()
            && !self
                .allowlisted_scopes
                .iter()
                .any(|allowed| allowed == storage_scope_id)
        {
            return AttributionDecision::Excluded(ExclusionReason::ScopeNotAllowlisted);
        }

        let normalized_cwd = cwd.map(str::trim).filter(|s| !s.is_empty());
        let normalized_origin = git_origin_url.map(str::trim).filter(|s| !s.is_empty());

        if let Some(raw_cwd) = normalized_cwd {
            let path = Path::new(raw_cwd);
            if !self.include_ephemeral_tmp && is_ephemeral_tmp_path(path) {
                return AttributionDecision::Excluded(ExclusionReason::EphemeralTmpPath);
            }
            if is_nession_config_path(path, self.home_dir.as_deref()) {
                return AttributionDecision::Excluded(ExclusionReason::NessionConfigDir);
            }
            if !self.include_unattributed_home
                && self
                    .home_dir
                    .as_deref()
                    .is_some_and(|home| paths_equal_normalized(path, home))
            {
                return AttributionDecision::Excluded(ExclusionReason::UnattributedHomeDir);
            }
        }

        if normalized_cwd.is_none() && normalized_origin.is_none() {
            return AttributionDecision::Excluded(ExclusionReason::MissingAttribution);
        }

        if !self.allowlisted_repos.is_empty() {
            let repo_matches = self.allowlisted_repos.iter().any(|rule| {
                let norm_rule = normalize_repo_match_token(rule);
                if norm_rule.is_empty() {
                    return false;
                }
                let origin_hit = normalized_origin
                    .is_some_and(|origin| normalize_repo_match_token(origin).contains(&norm_rule));
                let cwd_hit = normalized_cwd.is_some_and(|dir| {
                    normalize_path_for_compare(Path::new(dir)).contains(&norm_rule)
                        || dir.trim_end_matches('/') == rule.trim_end_matches('/')
                        || Path::new(dir).starts_with(Path::new(rule))
                });
                origin_hit || cwd_hit
            });
            if !repo_matches {
                return AttributionDecision::Excluded(ExclusionReason::RepoNotAllowlisted);
            }
        }

        AttributionDecision::Allowed
    }
}

fn is_ephemeral_tmp_path(path: &Path) -> bool {
    let mut components = path.components();
    matches!(components.next(), Some(Component::RootDir))
        && match components.next() {
            Some(Component::Normal(first)) if first == "tmp" => true,
            Some(Component::Normal(first)) if first == "private" => {
                matches!(components.next(), Some(Component::Normal(second)) if second == "tmp")
            }
            Some(Component::Normal(first)) if first == "var" => {
                matches!(components.next(), Some(Component::Normal(second)) if second == "tmp")
            }
            _ => false,
        }
}

fn is_nession_config_path(path: &Path, home_dir: Option<&Path>) -> bool {
    if let Some(home) = home_dir {
        let nession_dir = home.join(".nession");
        if path.starts_with(&nession_dir) {
            return true;
        }
    }
    path.components()
        .any(|component| matches!(component, Component::Normal(name) if name == ".nession"))
}

fn paths_equal_normalized(a: &Path, b: &Path) -> bool {
    normalize_path_for_compare(a) == normalize_path_for_compare(b)
}

fn normalize_path_for_compare(path: &Path) -> String {
    let s = path.to_string_lossy();
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn normalize_repo_match_token(raw: &str) -> String {
    raw.trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_ascii_lowercase()
}
