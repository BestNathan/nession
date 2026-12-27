//! Version-pinned sanitized provider usage adapters & incremental cursor state
//! (`#4851`, SC-08).
//!
//! Supported schema versions:
//! - Claude Code: `claude-transcript/v1`
//! - Codex: `codex-rollout/v1`
//! - Antigravity: `agy-usage/v1`
//!
//! Unsupported schema versions return explicit `ProviderCoverage::Unsupported`
//! (never fabricated zeros). No proxy or OAuth takeover is performed.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Incremental durable source cursor persisted atomically with outbox writes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SourceCursor {
    pub file_fingerprint: String,
    pub byte_offset: u64,
    pub seen_event_ids: BTreeSet<String>,
    pub fork_inherited_event_ids: BTreeSet<String>,
    /// Last cumulative totals observed for delta/reset detection (Codex).
    pub last_cumulative_input: Option<u64>,
    pub last_cumulative_output: Option<u64>,
    pub last_cumulative_cache_read: Option<u64>,
    pub last_cumulative_reasoning: Option<u64>,
}

/// Explicit provider adapter coverage classification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProviderCoverage {
    Supported {
        provider: String,
        schema_version: String,
    },
    Unsupported {
        provider: String,
        schema_version: String,
        reason: String,
    },
}

/// Normalized usage event produced by provider adapters (no prompts, code, or
/// secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedUsageEvent {
    pub source_namespace: String,
    pub event_id: String,
    pub provider: String,
    pub schema_version: String,
    pub event_time_ms: i64,
    pub model: Option<String>,
    pub client: Option<String>,
    pub session_id: Option<String>,
    pub instance_id: Option<String>,
    pub agent_id: Option<String>,
    pub project_id: Option<String>,
    pub issue_ref: Option<String>,
    pub is_subagent: bool,
    /// Total input tokens INCLUDING cache read & cache write where separately counted.
    pub total_input_tokens: Option<u64>,
    /// Total output tokens INCLUDING reasoning tokens (never double counted).
    pub total_output_tokens: Option<u64>,
    /// Subset of `total_input_tokens` served from cache (nullable if unknown).
    pub cache_read_tokens: Option<u64>,
    /// Subset of `total_input_tokens` written to cache (nullable if unknown).
    pub cache_write_tokens: Option<u64>,
    /// Subset of `total_output_tokens` spent on reasoning (nullable if unknown).
    pub reasoning_tokens: Option<u64>,
}

/// Result of parsing a version-pinned provider fixture batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterParseResult {
    pub coverage: ProviderCoverage,
    pub events: Vec<NormalizedUsageEvent>,
    pub deduplicated_count: usize,
    pub fork_excluded_count: usize,
    pub resets_detected: usize,
}

#[derive(Debug, Deserialize)]
struct ClaudeTranscriptLine {
    schema_version: String,
    #[serde(default)]
    event_id: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    message_id: Option<String>,
    timestamp_ms: i64,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    issue_ref: Option<String>,
    #[serde(default)]
    is_subagent: bool,
    #[serde(default)]
    is_fork_inherited: bool,
    #[serde(default)]
    usage: Option<ClaudeUsage>,
}

#[derive(Debug, Deserialize)]
struct ClaudeUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
}

/// Parse sanitized `claude-transcript/v1` JSONL lines.
///
/// Semantics:
/// - `total_input = input_tokens + cache_read_input_tokens + cache_creation_input_tokens`
/// - Streamed revisions with identical `request_id`/`message_id` are deduplicated
///   (latest entry wins when replacing via unique event ID caller strategy; here
///   we keep one authoritative observation per request ID).
/// - Fork-inherited baseline entries are excluded and recorded in cursor.
pub fn parse_claude_transcript_v1(
    source_namespace: &str,
    jsonl: &str,
    cursor: &mut SourceCursor,
) -> AdapterParseResult {
    let mut events = Vec::new();
    let mut deduped = 0usize;
    let mut fork_excluded = 0usize;
    let mut seen_version: Option<String> = None;

    for raw in jsonl.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<ClaudeTranscriptLine>(line) else {
            continue;
        };
        seen_version = Some(rec.schema_version.clone());
        if rec.schema_version != "claude-transcript/v1" {
            return AdapterParseResult {
                coverage: ProviderCoverage::Unsupported {
                    provider: "claude_code".to_owned(),
                    schema_version: rec.schema_version,
                    reason: "only claude-transcript/v1 is supported".to_owned(),
                },
                events: Vec::new(),
                deduplicated_count: 0,
                fork_excluded_count: 0,
                resets_detected: 0,
            };
        }

        let stable_id = rec
            .request_id
            .or(rec.message_id)
            .or(rec.event_id)
            .unwrap_or_else(|| format!("claude:{}", rec.timestamp_ms));

        if rec.is_fork_inherited {
            cursor.fork_inherited_event_ids.insert(stable_id);
            fork_excluded += 1;
            continue;
        }
        if cursor.fork_inherited_event_ids.contains(&stable_id) {
            fork_excluded += 1;
            continue;
        }
        if !cursor.seen_event_ids.insert(stable_id.clone()) {
            deduped += 1;
            continue;
        }

        let (total_in, total_out, cache_read, cache_write) = match rec.usage {
            Some(u) => {
                let cache_r = u.cache_read_input_tokens;
                let cache_w = u.cache_creation_input_tokens;
                let total_input = match (u.input_tokens, cache_r, cache_w) {
                    (None, None, None) => None,
                    (i, r, w) => Some(i.unwrap_or(0) + r.unwrap_or(0) + w.unwrap_or(0)),
                };
                (total_input, u.output_tokens, cache_r, cache_w)
            }
            None => (None, None, None, None),
        };

        events.push(NormalizedUsageEvent {
            source_namespace: source_namespace.to_owned(),
            event_id: stable_id,
            provider: "claude_code".to_owned(),
            schema_version: rec.schema_version,
            event_time_ms: rec.timestamp_ms,
            model: rec.model,
            client: Some("claude".to_owned()),
            session_id: rec.session_id,
            instance_id: rec.instance_id,
            agent_id: None,
            project_id: rec.project_id,
            issue_ref: rec.issue_ref,
            is_subagent: rec.is_subagent,
            total_input_tokens: total_in,
            total_output_tokens: total_out,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            reasoning_tokens: None,
        });
    }

    cursor.byte_offset = cursor.byte_offset.saturating_add(jsonl.len() as u64);
    AdapterParseResult {
        coverage: ProviderCoverage::Supported {
            provider: "claude_code".to_owned(),
            schema_version: seen_version.unwrap_or_else(|| "claude-transcript/v1".to_owned()),
        },
        events,
        deduplicated_count: deduped,
        fork_excluded_count: fork_excluded,
        resets_detected: 0,
    }
}

#[derive(Debug, Deserialize)]
struct CodexRolloutLine {
    schema_version: String,
    event_id: String,
    timestamp_ms: i64,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    issue_ref: Option<String>,
    #[serde(default)]
    is_subagent: bool,
    /// `"cumulative"` or `"delta"`.
    #[serde(default = "default_delta")]
    mode: String,
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    cached_input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    reasoning_output_tokens: Option<u64>,
}

fn default_delta() -> String {
    "delta".to_owned()
}

/// Parse sanitized `codex-rollout/v1` JSONL lines.
///
/// Semantics:
/// - `cached_input_tokens` is already included in `input_tokens` (never double counted).
/// - `reasoning_output_tokens` is already included in `output_tokens` (never double counted).
/// - Cumulative mode computes safe non-negative deltas and detects counter resets
///   after compaction/restart (taking the new cumulative value as the post-reset delta).
pub fn parse_codex_rollout_v1(
    source_namespace: &str,
    jsonl: &str,
    cursor: &mut SourceCursor,
) -> AdapterParseResult {
    let mut events = Vec::new();
    let mut deduped = 0usize;
    let mut resets = 0usize;
    let mut seen_version: Option<String> = None;

    for raw in jsonl.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<CodexRolloutLine>(line) else {
            continue;
        };
        seen_version = Some(rec.schema_version.clone());
        if rec.schema_version != "codex-rollout/v1" {
            return AdapterParseResult {
                coverage: ProviderCoverage::Unsupported {
                    provider: "codex".to_owned(),
                    schema_version: rec.schema_version,
                    reason: "only codex-rollout/v1 is supported".to_owned(),
                },
                events: Vec::new(),
                deduplicated_count: 0,
                fork_excluded_count: 0,
                resets_detected: 0,
            };
        }
        if !cursor.seen_event_ids.insert(rec.event_id.clone()) {
            deduped += 1;
            continue;
        }

        let (total_in, total_out, cache_r, reasoning) = if rec.mode == "cumulative" {
            let d_in = cumulative_delta(
                rec.input_tokens,
                &mut cursor.last_cumulative_input,
                &mut resets,
            );
            let d_out = cumulative_delta(
                rec.output_tokens,
                &mut cursor.last_cumulative_output,
                &mut resets,
            );
            let d_cache = cumulative_delta(
                rec.cached_input_tokens,
                &mut cursor.last_cumulative_cache_read,
                &mut resets,
            );
            let d_reason = cumulative_delta(
                rec.reasoning_output_tokens,
                &mut cursor.last_cumulative_reasoning,
                &mut resets,
            );
            (d_in, d_out, d_cache, d_reason)
        } else {
            (
                rec.input_tokens,
                rec.output_tokens,
                rec.cached_input_tokens,
                rec.reasoning_output_tokens,
            )
        };

        events.push(NormalizedUsageEvent {
            source_namespace: source_namespace.to_owned(),
            event_id: rec.event_id,
            provider: "codex".to_owned(),
            schema_version: rec.schema_version,
            event_time_ms: rec.timestamp_ms,
            model: rec.model,
            client: Some("codex".to_owned()),
            session_id: rec.session_id,
            instance_id: rec.instance_id,
            agent_id: None,
            project_id: rec.project_id,
            issue_ref: rec.issue_ref,
            is_subagent: rec.is_subagent,
            total_input_tokens: total_in,
            total_output_tokens: total_out,
            cache_read_tokens: cache_r,
            cache_write_tokens: None,
            reasoning_tokens: reasoning,
        });
    }

    cursor.byte_offset = cursor.byte_offset.saturating_add(jsonl.len() as u64);
    AdapterParseResult {
        coverage: ProviderCoverage::Supported {
            provider: "codex".to_owned(),
            schema_version: seen_version.unwrap_or_else(|| "codex-rollout/v1".to_owned()),
        },
        events,
        deduplicated_count: deduped,
        fork_excluded_count: 0,
        resets_detected: resets,
    }
}

fn cumulative_delta(
    current: Option<u64>,
    prev: &mut Option<u64>,
    resets: &mut usize,
) -> Option<u64> {
    let cur = current?;
    let delta = match *prev {
        None => cur,
        Some(p) if cur >= p => cur - p,
        Some(_) => {
            // Counter reset detected (restart/compaction); never emit negative delta.
            *resets = resets.saturating_add(1);
            cur
        }
    };
    *prev = Some(cur);
    Some(delta)
}

#[derive(Debug, Deserialize)]
struct AgyUsageLine {
    schema_version: String,
    event_id: String,
    timestamp_ms: i64,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    issue_ref: Option<String>,
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    cached_tokens: Option<u64>,
}

/// Parse sanitized `agy-usage/v1` JSONL lines.
///
/// Any unknown schema version returns `ProviderCoverage::Unsupported` rather
/// than fabricating zero usage.
pub fn parse_agy_usage_v1(
    source_namespace: &str,
    jsonl: &str,
    cursor: &mut SourceCursor,
) -> AdapterParseResult {
    let mut events = Vec::new();
    let mut deduped = 0usize;
    let mut seen_version: Option<String> = None;

    for raw in jsonl.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<AgyUsageLine>(line) else {
            continue;
        };
        seen_version = Some(rec.schema_version.clone());
        if rec.schema_version != "agy-usage/v1" {
            return AdapterParseResult {
                coverage: ProviderCoverage::Unsupported {
                    provider: "antigravity".to_owned(),
                    schema_version: rec.schema_version,
                    reason: "only agy-usage/v1 is supported; unknown version reported unavailable"
                        .to_owned(),
                },
                events: Vec::new(),
                deduplicated_count: 0,
                fork_excluded_count: 0,
                resets_detected: 0,
            };
        }
        if !cursor.seen_event_ids.insert(rec.event_id.clone()) {
            deduped += 1;
            continue;
        }
        events.push(NormalizedUsageEvent {
            source_namespace: source_namespace.to_owned(),
            event_id: rec.event_id,
            provider: "antigravity".to_owned(),
            schema_version: rec.schema_version,
            event_time_ms: rec.timestamp_ms,
            model: rec.model,
            client: Some("antigravity".to_owned()),
            session_id: rec.session_id,
            instance_id: None,
            agent_id: None,
            project_id: rec.project_id,
            issue_ref: rec.issue_ref,
            is_subagent: false,
            total_input_tokens: rec.input_tokens,
            total_output_tokens: rec.output_tokens,
            cache_read_tokens: rec.cached_tokens,
            cache_write_tokens: None,
            reasoning_tokens: None,
        });
    }

    cursor.byte_offset = cursor.byte_offset.saturating_add(jsonl.len() as u64);
    AdapterParseResult {
        coverage: ProviderCoverage::Supported {
            provider: "antigravity".to_owned(),
            schema_version: seen_version.unwrap_or_else(|| "agy-usage/v1".to_owned()),
        },
        events,
        deduplicated_count: deduped,
        fork_excluded_count: 0,
        resets_detected: 0,
    }
}
