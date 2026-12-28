//! Business aggregation math (`#4851`, SC-08):
//! - Usage grouping & cache hit ratio with explicit coverage disclosure
//! - Work-time vs Session-lifetime vs Issue lead/execution/review separation
//! - Worker-seconds vs union wall-clock concurrency, average & peak concurrency
//! - Event-time bucketing for late backfill correctness
//! - Parent/child rollup double-count prevention

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::adapters::NormalizedUsageEvent;

/// Grouping key for usage aggregation. Missing associations stay `None`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct UsageBucketKey {
    pub bucket_start_ms: i64,
    pub provider: String,
    pub model: Option<String>,
    pub client: Option<String>,
    pub agent_id: Option<String>,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub issue_ref: Option<String>,
}

/// Aggregated usage metrics for one event-time bucket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageBucketTotals {
    pub key: UsageBucketKey,
    pub record_count: u64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub known_cache_read_tokens: u64,
    pub corresponding_total_input_for_cache: u64,
    pub cache_hit_ratio: Option<f64>,
    pub coverage_known_records: u64,
    pub coverage_total_records: u64,
}

/// Aggregate normalized usage events by event-time bucket (`bucket_ms`),
/// excluding subagent rows from parent rollup totals to avoid double counting.
pub fn aggregate_usage_by_event_time(
    events: &[NormalizedUsageEvent],
    bucket_ms: i64,
    include_subagents: bool,
) -> Vec<UsageBucketTotals> {
    let step = bucket_ms.max(1);
    let mut map: BTreeMap<UsageBucketKey, UsageBucketTotals> = BTreeMap::new();

    for ev in events {
        if ev.is_subagent && !include_subagents {
            continue;
        }
        let bucket_start_ms = ev.event_time_ms.div_euclid(step) * step;
        let key = UsageBucketKey {
            bucket_start_ms,
            provider: ev.provider.clone(),
            model: ev.model.clone(),
            client: ev.client.clone(),
            agent_id: ev.agent_id.clone(),
            project_id: ev.project_id.clone(),
            session_id: ev.session_id.clone(),
            issue_ref: ev.issue_ref.clone(),
        };
        let entry = map.entry(key.clone()).or_insert_with(|| UsageBucketTotals {
            key,
            record_count: 0,
            total_input_tokens: 0,
            total_output_tokens: 0,
            known_cache_read_tokens: 0,
            corresponding_total_input_for_cache: 0,
            cache_hit_ratio: None,
            coverage_known_records: 0,
            coverage_total_records: 0,
        });
        entry.record_count += 1;
        entry.coverage_total_records += 1;
        if let Some(inp) = ev.total_input_tokens {
            entry.total_input_tokens = entry.total_input_tokens.saturating_add(inp);
        }
        if let Some(out) = ev.total_output_tokens {
            entry.total_output_tokens = entry.total_output_tokens.saturating_add(out);
        }
        if let (Some(cache_r), Some(inp)) = (ev.cache_read_tokens, ev.total_input_tokens) {
            entry.known_cache_read_tokens = entry.known_cache_read_tokens.saturating_add(cache_r);
            entry.corresponding_total_input_for_cache = entry
                .corresponding_total_input_for_cache
                .saturating_add(inp);
            entry.coverage_known_records += 1;
        }
    }

    for totals in map.values_mut() {
        totals.cache_hit_ratio = if totals.corresponding_total_input_for_cache > 0 {
            Some(
                totals.known_cache_read_tokens as f64
                    / totals.corresponding_total_input_for_cache as f64,
            )
        } else {
            None
        };
    }

    map.into_values().collect()
}

/// Activity interval state aligned with `#3800` activity owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkActivityState {
    Working,
    Idle,
    Unknown,
}

/// One typed time interval observed for a Session or worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkInterval {
    pub worker_id: String,
    pub state: WorkActivityState,
    pub start_ms: i64,
    pub end_ms: i64,
    pub session_lifetime: bool,
}

/// Computed concurrency and duration totals separating lifetime from work.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkConcurrencySummary {
    pub session_lifetime_ms: i64,
    pub working_ms: i64,
    pub idle_ms: i64,
    pub unknown_ms: i64,
    pub worker_seconds: f64,
    pub union_wall_clock_seconds: f64,
    pub average_concurrency: f64,
    pub peak_concurrency: usize,
}

/// Compute work-time vs session-lifetime, sum worker-seconds vs union wall-clock
/// duration, average concurrency, and peak concurrency (sweep-line).
pub fn compute_work_concurrency(intervals: &[WorkInterval]) -> WorkConcurrencySummary {
    let mut session_lifetime_ms = 0i64;
    let mut working_ms = 0i64;
    let mut idle_ms = 0i64;
    let mut unknown_ms = 0i64;
    let mut working_spans: Vec<(i64, i64)> = Vec::new();
    let mut sweep_events: Vec<(i64, i32)> = Vec::new();

    for iv in intervals {
        if iv.end_ms <= iv.start_ms {
            continue;
        }
        let dur = iv.end_ms - iv.start_ms;
        if iv.session_lifetime {
            session_lifetime_ms = session_lifetime_ms.saturating_add(dur);
            continue;
        }
        match iv.state {
            WorkActivityState::Working => {
                working_ms = working_ms.saturating_add(dur);
                working_spans.push((iv.start_ms, iv.end_ms));
                sweep_events.push((iv.start_ms, 1));
                sweep_events.push((iv.end_ms, -1));
            }
            WorkActivityState::Idle => {
                idle_ms = idle_ms.saturating_add(dur);
            }
            WorkActivityState::Unknown => {
                unknown_ms = unknown_ms.saturating_add(dur);
            }
        }
    }

    // Union of working spans -> wall-clock duration.
    working_spans.sort_by_key(|&(s, e)| (s, e));
    let mut union_ms = 0i64;
    let mut cur_span: Option<(i64, i64)> = None;
    for (s, e) in working_spans {
        cur_span = match cur_span {
            None => Some((s, e)),
            Some((cs, ce)) if s <= ce => Some((cs, ce.max(e))),
            Some((cs, ce)) => {
                union_ms = union_ms.saturating_add(ce - cs);
                Some((s, e))
            }
        };
    }
    if let Some((cs, ce)) = cur_span {
        union_ms = union_ms.saturating_add(ce - cs);
    }

    // Sort sweep-line: end (-1) before start (+1) at identical timestamps.
    sweep_events.sort_by_key(|&(t, delta)| (t, delta));
    let mut active = 0i32;
    let mut peak = 0usize;
    for (_, delta) in sweep_events {
        active += delta;
        if let Ok(active_usize) = usize::try_from(active) {
            peak = peak.max(active_usize);
        }
    }

    let worker_seconds = working_ms as f64 / 1_000.0;
    let union_wall_clock_seconds = union_ms as f64 / 1_000.0;
    let average_concurrency = if union_ms > 0 {
        working_ms as f64 / union_ms as f64
    } else {
        0.0
    };

    WorkConcurrencySummary {
        session_lifetime_ms,
        working_ms,
        idle_ms,
        unknown_ms,
        worker_seconds,
        union_wall_clock_seconds,
        average_concurrency,
        peak_concurrency: peak,
    }
}

/// One Issue execution / dispatch attempt record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueExecutionRecord {
    pub issue_ref: String,
    pub attempt_id: String,
    pub parent_attempt_id: Option<String>,
    pub lead_start_ms: Option<i64>,
    pub execution_start_ms: Option<i64>,
    pub execution_end_ms: Option<i64>,
    pub review_start_ms: Option<i64>,
    pub review_end_ms: Option<i64>,
    pub accepted: bool,
}

/// Aggregated Issue metrics avoiding parent/child double counting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueExecutionSummary {
    pub dispatch_attempts: usize,
    pub accepted_issue_count: usize,
    pub total_lead_ms: i64,
    pub total_execution_ms: i64,
    pub total_review_ms: i64,
}

/// Compute Issue lead vs execution vs review times and unique accepted issue
/// count without double counting child attempts under a parent attempt.
pub fn summarize_issue_executions(records: &[IssueExecutionRecord]) -> IssueExecutionSummary {
    let mut seen_attempts = BTreeSet::new();
    let mut accepted_issues = BTreeSet::new();
    let mut total_lead_ms = 0i64;
    let mut total_execution_ms = 0i64;
    let mut total_review_ms = 0i64;

    for rec in records {
        if !seen_attempts.insert(&rec.attempt_id) {
            continue;
        }
        // Only top-level attempts contribute to rollup durations (no parent/child double count).
        if rec.parent_attempt_id.is_none() {
            if let (Some(ls), Some(end)) = (
                rec.lead_start_ms,
                rec.review_end_ms.or(rec.execution_end_ms),
            ) {
                if end > ls {
                    total_lead_ms = total_lead_ms.saturating_add(end - ls);
                }
            }
            if let (Some(es), Some(ee)) = (rec.execution_start_ms, rec.execution_end_ms) {
                if ee > es {
                    total_execution_ms = total_execution_ms.saturating_add(ee - es);
                }
            }
            if let (Some(rs), Some(re)) = (rec.review_start_ms, rec.review_end_ms) {
                if re > rs {
                    total_review_ms = total_review_ms.saturating_add(re - rs);
                }
            }
        }
        if rec.accepted {
            accepted_issues.insert(&rec.issue_ref);
        }
    }

    IssueExecutionSummary {
        dispatch_attempts: seen_attempts.len(),
        accepted_issue_count: accepted_issues.len(),
        total_lead_ms,
        total_execution_ms,
        total_review_ms,
    }
}
