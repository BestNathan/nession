//! SC-08: Version-pinned sanitized provider usage fixtures & business math tests
//! (`#4851`).
//!
//! Covers:
//! - Claude Code `claude-transcript/v1`: input/cache_read/cache_write/output
//!   normalization, streamed revision dedup, fork inherited exclusion, subagent
//!   isolation
//! - Codex `codex-rollout/v1`: cumulative vs delta, counter reset on compaction,
//!   cached_input & reasoning_output subsets (no double counting), unknown nulls
//! - Antigravity `agy-usage/v1`: supported structured shape & explicit
//!   `Unsupported` for unknown versions (never fabricated zero)
//! - Business aggregation math: cache hit ratio with coverage disclosure,
//!   event-time late backfill, session lifetime vs `#3800` working/idle/unknown,
//!   worker-seconds vs union wall-clock concurrency, avg/peak concurrency, and
//!   issue lead/execution/review without parent/child double count.

use nession_telemetry::{
    aggregate_usage_by_event_time, compute_work_concurrency, parse_agy_usage_v1,
    parse_claude_transcript_v1, parse_codex_rollout_v1, summarize_issue_executions,
    IssueExecutionRecord, ProviderCoverage, SourceCursor, WorkActivityState, WorkInterval,
};

#[test]
fn sc08_claude_transcript_v1_normalization_dedup_fork_and_subagent() {
    let fixture = r##"
{"schema_version":"claude-transcript/v1","request_id":"req-fork-0","timestamp_ms":1000,"model":"claude-sonnet-4","session_id":"s1","instance_id":"i1","is_fork_inherited":true,"usage":{"input_tokens":500,"cache_read_input_tokens":1000,"cache_creation_input_tokens":200,"output_tokens":300}}
{"schema_version":"claude-transcript/v1","request_id":"req-1","timestamp_ms":2000,"model":"claude-sonnet-4","session_id":"s1","instance_id":"i1","project_id":"p1","issue_ref":"#4851","usage":{"input_tokens":100,"cache_read_input_tokens":400,"cache_creation_input_tokens":50,"output_tokens":80}}
{"schema_version":"claude-transcript/v1","request_id":"req-1","timestamp_ms":2100,"model":"claude-sonnet-4","session_id":"s1","instance_id":"i1","project_id":"p1","issue_ref":"#4851","usage":{"input_tokens":100,"cache_read_input_tokens":400,"cache_creation_input_tokens":50,"output_tokens":80}}
{"schema_version":"claude-transcript/v1","request_id":"req-sub-1","timestamp_ms":2500,"model":"claude-haiku-4","session_id":"s1","instance_id":"i1","is_subagent":true,"usage":{"input_tokens":20,"output_tokens":10}}
{"schema_version":"claude-transcript/v1","request_id":"req-unknown","timestamp_ms":3000,"model":"claude-sonnet-4","session_id":"s1","instance_id":"i1"}
"##;

    let mut cursor = SourceCursor::default();
    let res = parse_claude_transcript_v1("claude:test", fixture, &mut cursor);

    assert!(matches!(
        res.coverage,
        ProviderCoverage::Supported { ref schema_version, .. } if schema_version == "claude-transcript/v1"
    ));
    assert_eq!(res.fork_excluded_count, 1);
    assert_eq!(res.deduplicated_count, 1);
    assert_eq!(res.events.len(), 3);

    // req-1: total_input = 100 + 400 + 50 = 550 (never double counts).
    let req1 = &res.events[0];
    assert_eq!(req1.event_id, "req-1");
    assert_eq!(req1.total_input_tokens, Some(550));
    assert_eq!(req1.cache_read_tokens, Some(400));
    assert_eq!(req1.cache_write_tokens, Some(50));
    assert_eq!(req1.total_output_tokens, Some(80));
    assert_eq!(req1.issue_ref.as_deref(), Some("#4851"));

    // Subagent record is explicitly flagged.
    assert!(res.events[1].is_subagent);

    // Unknown usage stays None (never fabricated zero).
    assert_eq!(res.events[2].total_input_tokens, None);
    assert_eq!(res.events[2].total_output_tokens, None);
    assert_eq!(res.events[2].cache_read_tokens, None);
    assert_eq!(res.events[2].issue_ref, None);
}

#[test]
fn sc08_codex_rollout_v1_cumulative_reset_and_subset_semantics() {
    let fixture = r#"
{"schema_version":"codex-rollout/v1","event_id":"cx-1","timestamp_ms":1000,"mode":"cumulative","model":"gpt-5","input_tokens":1000,"cached_input_tokens":600,"output_tokens":200,"reasoning_output_tokens":80}
{"schema_version":"codex-rollout/v1","event_id":"cx-2","timestamp_ms":2000,"mode":"cumulative","model":"gpt-5","input_tokens":1500,"cached_input_tokens":900,"output_tokens":320,"reasoning_output_tokens":100}
{"schema_version":"codex-rollout/v1","event_id":"cx-3","timestamp_ms":3000,"mode":"cumulative","model":"gpt-5","input_tokens":400,"cached_input_tokens":100,"output_tokens":90,"reasoning_output_tokens":20}
{"schema_version":"codex-rollout/v1","event_id":"cx-3","timestamp_ms":3000,"mode":"cumulative","model":"gpt-5","input_tokens":400,"cached_input_tokens":100,"output_tokens":90,"reasoning_output_tokens":20}
"#;

    let mut cursor = SourceCursor::default();
    let res = parse_codex_rollout_v1("codex:test", fixture, &mut cursor);
    assert_eq!(res.deduplicated_count, 1);
    assert_eq!(res.resets_detected, 4); // all 4 counters reset cleanly at cx-3
    assert_eq!(res.events.len(), 3);

    // cx-1: initial cumulative sample (cached & reasoning remain subsets).
    assert_eq!(res.events[0].total_input_tokens, Some(1000));
    assert_eq!(res.events[0].cache_read_tokens, Some(600));
    assert_eq!(res.events[0].total_output_tokens, Some(200));
    assert_eq!(res.events[0].reasoning_tokens, Some(80));

    // cx-2: delta = 1500-1000 = 500 input, 900-600 = 300 cached, 320-200 = 120 output, 20 reasoning.
    assert_eq!(res.events[1].total_input_tokens, Some(500));
    assert_eq!(res.events[1].cache_read_tokens, Some(300));
    assert_eq!(res.events[1].total_output_tokens, Some(120));
    assert_eq!(res.events[1].reasoning_tokens, Some(20));

    // cx-3: reset detected -> takes post-reset value, never negative.
    assert_eq!(res.events[2].total_input_tokens, Some(400));
    assert_eq!(res.events[2].cache_read_tokens, Some(100));
    assert_eq!(res.events[2].total_output_tokens, Some(90));
    assert_eq!(res.events[2].reasoning_tokens, Some(20));
}

#[test]
fn sc08_agy_supported_and_unsupported_versions_explicit() {
    let valid = r#"{"schema_version":"agy-usage/v1","event_id":"ag-1","timestamp_ms":5000,"model":"gemini-3","input_tokens":300,"output_tokens":120,"cached_tokens":150}"#;
    let mut cursor = SourceCursor::default();
    let ok = parse_agy_usage_v1("agy:test", valid, &mut cursor);
    assert!(matches!(ok.coverage, ProviderCoverage::Supported { .. }));
    assert_eq!(ok.events.len(), 1);
    assert_eq!(ok.events[0].cache_read_tokens, Some(150));

    let unsupported = r#"{"schema_version":"agy-usage/v99","event_id":"ag-2","timestamp_ms":6000}"#;
    let mut cursor2 = SourceCursor::default();
    let bad = parse_agy_usage_v1("agy:test", unsupported, &mut cursor2);
    assert!(matches!(
        bad.coverage,
        ProviderCoverage::Unsupported { ref provider, ref schema_version, .. }
            if provider == "antigravity" && schema_version == "agy-usage/v99"
    ));
    assert!(bad.events.is_empty());
}

#[test]
fn sc08_business_math_event_time_backfill_concurrency_and_issue_rollup() {
    // Late backfill at t=1000 lands in bucket 0, NOT bucket 60_000.
    let claude = r#"
{"schema_version":"claude-transcript/v1","request_id":"r-late","timestamp_ms":1000,"model":"claude-sonnet-4","project_id":"p1","usage":{"input_tokens":100,"cache_read_input_tokens":100,"output_tokens":50}}
{"schema_version":"claude-transcript/v1","request_id":"r-new","timestamp_ms":65000,"model":"claude-sonnet-4","project_id":"p1","usage":{"input_tokens":200,"output_tokens":40}}
{"schema_version":"claude-transcript/v1","request_id":"r-sub","timestamp_ms":2000,"model":"claude-sonnet-4","project_id":"p1","is_subagent":true,"usage":{"input_tokens":999,"output_tokens":999}}
"#;
    let mut cursor = SourceCursor::default();
    let parsed = parse_claude_transcript_v1("claude:math", claude, &mut cursor);

    let buckets = aggregate_usage_by_event_time(&parsed.events, 60_000, false);
    assert_eq!(buckets.len(), 2);
    assert_eq!(buckets[0].key.bucket_start_ms, 0);
    assert_eq!(buckets[0].total_input_tokens, 200);
    assert_eq!(buckets[0].known_cache_read_tokens, 100);
    assert_eq!(buckets[0].cache_hit_ratio, Some(0.5));
    assert_eq!(buckets[0].coverage_known_records, 1);
    assert_eq!(buckets[0].coverage_total_records, 1);
    // Bucket 60_000 has unknown cache read -> ratio is None, coverage 0/1.
    assert_eq!(buckets[1].key.bucket_start_ms, 60_000);
    assert_eq!(buckets[1].cache_hit_ratio, None);
    assert_eq!(buckets[1].coverage_known_records, 0);
    assert_eq!(buckets[1].coverage_total_records, 1);

    // Work vs session lifetime vs unknown (disconnect does not auto-end work).
    let intervals = vec![
        WorkInterval {
            worker_id: "s1".to_owned(),
            state: WorkActivityState::Idle,
            start_ms: 0,
            end_ms: 20_000,
            session_lifetime: true,
        },
        WorkInterval {
            worker_id: "w1".to_owned(),
            state: WorkActivityState::Working,
            start_ms: 0,
            end_ms: 10_000,
            session_lifetime: false,
        },
        WorkInterval {
            worker_id: "w2".to_owned(),
            state: WorkActivityState::Working,
            start_ms: 5_000,
            end_ms: 15_000,
            session_lifetime: false,
        },
        WorkInterval {
            worker_id: "w1".to_owned(),
            state: WorkActivityState::Idle,
            start_ms: 10_000,
            end_ms: 12_000,
            session_lifetime: false,
        },
        WorkInterval {
            worker_id: "w1".to_owned(),
            state: WorkActivityState::Unknown,
            start_ms: 12_000,
            end_ms: 16_000,
            session_lifetime: false,
        },
    ];
    let wc = compute_work_concurrency(&intervals);
    assert_eq!(wc.session_lifetime_ms, 20_000);
    assert_eq!(wc.working_ms, 20_000); // 10s + 10s
    assert_eq!(wc.idle_ms, 2_000);
    assert_eq!(wc.unknown_ms, 4_000);
    assert!((wc.worker_seconds - 20.0).abs() < 1e-6);
    assert!((wc.union_wall_clock_seconds - 15.0).abs() < 1e-6);
    assert_eq!(wc.peak_concurrency, 2);
    assert!((wc.average_concurrency - (20.0 / 15.0)).abs() < 1e-6);

    // Issue execution summary: child attempt does not double count durations.
    let issues = vec![
        IssueExecutionRecord {
            issue_ref: "#4851".to_owned(),
            attempt_id: "att-1".to_owned(),
            parent_attempt_id: None,
            lead_start_ms: Some(0),
            execution_start_ms: Some(1_000),
            execution_end_ms: Some(5_000),
            review_start_ms: Some(5_000),
            review_end_ms: Some(8_000),
            accepted: true,
        },
        IssueExecutionRecord {
            issue_ref: "#4851".to_owned(),
            attempt_id: "att-1-child".to_owned(),
            parent_attempt_id: Some("att-1".to_owned()),
            lead_start_ms: Some(2_000),
            execution_start_ms: Some(2_000),
            execution_end_ms: Some(4_000),
            review_start_ms: None,
            review_end_ms: None,
            accepted: true,
        },
    ];
    let sum = summarize_issue_executions(&issues);
    assert_eq!(sum.dispatch_attempts, 2);
    assert_eq!(sum.accepted_issue_count, 1);
    assert_eq!(sum.total_lead_ms, 8_000);
    assert_eq!(sum.total_execution_ms, 4_000);
    assert_eq!(sum.total_review_ms, 3_000);
}
