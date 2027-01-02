use super::v1::*;
use crate::{decode_extension_command_response, encode_extension_command_response};

#[test]
fn status_round_trips_through_extension_envelope() {
    let reply = AgentMemoryStatusResponse {
        enabled: false,
        agent_id: "agent-test".into(),
        target_ref: "refs/memory/nodes/agent-test".into(),
        background_task_running: false,
        sqlite_opened: false,
        batch_interval_secs: 3600,
        storage_root: "/tmp/nession/agent/memory".into(),
        checkpoints_db_path: "/tmp/nession/agent/memory/checkpoints.sqlite".into(),
        fts_db_path: "/tmp/nession/agent/memory/fts.sqlite".into(),
        total_sync_runs: 0,
        last_sync_at: None,
        last_batch_outcome: None,
        last_commit_oid: None,
        last_fts_rebuild: None,
        last_error: None,
    };

    let wire = encode_extension_command_response("req-1", AGENT_MEMORY_STATUS_WIRE, &reply)
        .expect("encode status");
    let decoded: AgentMemoryStatusResponse =
        decode_extension_command_response(AGENT_MEMORY_STATUS_WIRE, wire).expect("decode status");
    assert_eq!(decoded, reply);
}

#[test]
fn sync_preserves_structured_error_inside_extension_envelope() {
    let reply = AgentMemorySyncResponse {
        ok: false,
        enabled: true,
        batch_outcome: MemoryBatchOutcomeKind::SkippedNoOp,
        target_ref: "refs/memory/nodes/agent-test".into(),
        commit_oid: None,
        entries_written: 0,
        stats: MemorySyncStatsSummary::default(),
        fts_rebuild: None,
        error: Some(AgentMemoryError::new(
            "credential_denied",
            "remote credentials are disabled",
        )),
    };

    let wire = encode_extension_command_response("req-2", AGENT_MEMORY_SYNC_WIRE, &reply)
        .expect("encode sync");
    let decoded: AgentMemorySyncResponse =
        decode_extension_command_response(AGENT_MEMORY_SYNC_WIRE, wire)
            .expect("structured error object must survive envelope unwrap");
    assert_eq!(decoded, reply);
}

#[test]
fn search_round_trips_through_extension_envelope() {
    let req = AgentMemorySearchPayload {
        text: "中文 SQLite".into(),
        kinds: vec![MemoryRecordKind::TechnicalDecision],
        scopes: vec![MemoryRecordScope::Project],
        statuses: vec![MemoryRecordStatus::Active],
        project_id: Some("nession".into()),
        updated_after: None,
        updated_before: None,
        limit: Some(10),
        rebuild_index: true,
    };
    let req_json = serde_json::to_value(&req).expect("serialize search request");
    let req_back: AgentMemorySearchPayload =
        serde_json::from_value(req_json).expect("deserialize search request");
    assert_eq!(req_back, req);

    let reply = AgentMemorySearchResponse {
        ok: true,
        enabled: true,
        hits: vec![MemorySearchHitDto {
            memory_id: "mem-1".into(),
            kind: MemoryRecordKind::TechnicalDecision,
            scope: MemoryRecordScope::Project,
            project_id: Some("nession".into()),
            claim_key: "memory.fts".into(),
            version: 1,
            status: MemoryRecordStatus::Active,
            title: "SQLite FTS5".into(),
            updated_at: "2027-01-01T00:00:00Z".into(),
            score: 1.5,
            snippet: "unicode61 + trigram".into(),
        }],
        rebuild: Some(MemoryFtsRebuildSummary {
            files_scanned: 1,
            active_indexed: 1,
            other_status_indexed: 0,
            retracted_tombstones: 0,
            max_file_bytes: 512,
            index_digest: "abc123".into(),
            elapsed_ms: 4,
        }),
        error: None,
    };
    let wire = encode_extension_command_response("req-3", AGENT_MEMORY_SEARCH_WIRE, &reply)
        .expect("encode search");
    let decoded: AgentMemorySearchResponse =
        decode_extension_command_response(AGENT_MEMORY_SEARCH_WIRE, wire).expect("decode search");
    assert_eq!(decoded, reply);
}

#[test]
fn retrieve_round_trips_through_extension_envelope() {
    let req = AgentMemoryRetrievePayload {
        query_text: Some("WAL".into()),
        kinds: vec![MemoryRecordKind::Fact],
        scopes: vec![MemoryRecordScope::Global],
        project_id: None,
        provider_id: Some("codex".into()),
        storage_scope_id: None,
        conversation_id: None,
        hot_window_days: Some(7),
        max_hot_bytes: Some(262_144),
        max_hot_tokens: Some(64_000),
        max_curated_records: Some(25),
        cold_fetch: None,
    };
    let req_json = serde_json::to_value(&req).expect("serialize retrieve request");
    let req_back: AgentMemoryRetrievePayload =
        serde_json::from_value(req_json).expect("deserialize retrieve request");
    assert_eq!(req_back, req);

    let reply = AgentMemoryRetrieveResponse {
        ok: true,
        enabled: true,
        curated_records: vec![MemoryCuratedRecordDto {
            memory_id: "mem-2".into(),
            kind: MemoryRecordKind::Fact,
            scope: MemoryRecordScope::Global,
            project_id: None,
            claim_key: "memory.wal".into(),
            version: 1,
            status: MemoryRecordStatus::Active,
            title: Some("WAL mode".into()),
            tags: vec!["sqlite".into()],
            body_md: "Checkpoints use WAL.".into(),
            updated_at: "2027-01-01T00:00:00Z".into(),
            provenance_count: 1,
        }],
        hot_conversations: Vec::new(),
        cold_archive_omitted: vec![MemoryColdArchivePointerDto {
            provider_id: "codex".into(),
            storage_scope_id: "local".into(),
            conversation_id: "conv-old".into(),
            last_activity_at: "2026-11-01T00:00:00Z".into(),
            source_generation: 1,
            year: 2026,
            month: 11,
            resolved_shard: Some("nession-memory-raw-2026H2".into()),
        }],
        coverage: MemoryRetrievalCoverageDto {
            hot_included: 0,
            hot_budget_truncated: 0,
            cold_filtered: 1,
            pruned_or_unavailable: 0,
            absent_or_empty: 0,
            cold_segments_fetched: 0,
        },
        cold_fetch_result: None,
        error: None,
    };
    let wire = encode_extension_command_response("req-4", AGENT_MEMORY_RETRIEVE_WIRE, &reply)
        .expect("encode retrieve");
    let decoded: AgentMemoryRetrieveResponse =
        decode_extension_command_response(AGENT_MEMORY_RETRIEVE_WIRE, wire)
            .expect("decode retrieve");
    assert_eq!(decoded, reply);
}

#[test]
fn policy_isolation_validators_fail_closed() {
    assert!(is_forbidden_memory_repo(
        "https://github.com/BestNathan/nession.git"
    ));
    assert!(is_forbidden_memory_repo(
        "git@github.com:bestnathan/nession"
    ));
    assert!(is_forbidden_memory_repo("/tmp/BestNathan/nession/"));
    assert!(is_forbidden_memory_repo("BestNathan/nession"));
    assert!(!is_forbidden_memory_repo(
        "https://github.com/BestNathan/nession-memory.git"
    ));

    assert!(is_forbidden_memory_branch("knowledge"));
    assert!(is_forbidden_memory_branch("refs/heads/knowledge"));
    assert!(is_forbidden_memory_branch("origin/KNOWLEDGE"));
    assert!(is_forbidden_memory_branch("main/../evil"));
    assert!(is_forbidden_memory_branch(""));
    assert!(!is_forbidden_memory_branch("main"));
    assert!(!is_forbidden_memory_branch("staging"));
    assert!(!is_forbidden_memory_branch("archive"));

    assert!(contains_embedded_url_credentials(
        "https://user:pass@github.com/BestNathan/nession-memory.git"
    ));
    assert!(contains_embedded_url_credentials(
        "https://ghp_1234567890abcdef@github.com/org/repo.git"
    ));
    assert!(contains_embedded_url_credentials(
        "https://github.com/org/repo?token=github_pat_abc"
    ));
    assert!(!contains_embedded_url_credentials(
        "https://github.com/BestNathan/nession-memory.git"
    ));
}

#[test]
fn record_mutation_and_server_policy_dtos_round_trip() {
    let prov = MemoryProvenanceDto {
        provider_id: "codex".into(),
        storage_scope_id: "local".into(),
        conversation_id: "conv-1".into(),
        source_generation: 1,
        segment_seq: 0,
        start_line: 1,
        end_line: 2,
        source_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
        extracted_at: "2027-01-01T00:00:00Z".into(),
        extractor_version: "manual-v1".into(),
        confidence: 0.95,
        year: Some(2027),
        month: Some(1),
        shard_name: Some("nession-memory-raw-2027H1".into()),
    };
    let promote_req = AgentMemoryRecordPromotePayload {
        record: MemoryRecordInputDto {
            memory_id: "mem-1".into(),
            kind: MemoryRecordKind::TechnicalDecision,
            scope: MemoryRecordScope::Project,
            project_id: Some("project-123e4567-e89b-42d3-a456-426614174000".into()),
            claim_key: "memory.wal".into(),
            version: 1,
            title: Some("WAL".into()),
            tags: vec!["sqlite".into()],
            provenance: vec![prov],
            body_md: "Use WAL.".into(),
        },
        verify_provenance: true,
    };
    let encoded = serde_json::to_value(&promote_req).expect("serialize promote");
    let decoded: AgentMemoryRecordPromotePayload =
        serde_json::from_value(encoded).expect("deserialize promote");
    assert_eq!(decoded, promote_req);

    let default_policy = ServerMemoryProjectPolicy::default_for_project(
        "project-123e4567-e89b-42d3-a456-426614174000",
    );
    assert!(!default_policy.enabled);
    assert_eq!(default_policy.revision, 0);
    assert_eq!(default_policy.hot_window_days, 7);

    let retract_reply = AgentMemoryRecordRetractResponse {
        ok: true,
        enabled: true,
        memory_id: Some("mem-1".into()),
        status: Some(MemoryRecordStatus::Retracted),
        retracted_at: Some("2027-01-01T00:00:00Z".into()),
        retracted_by: Some("operator".into()),
        reason: Some("obsolete".into()),
        fts_removed: true,
        error: None,
    };
    let wire = encode_extension_command_response(
        "req-ret",
        AGENT_MEMORY_RECORD_RETRACT_WIRE,
        &retract_reply,
    )
    .expect("encode retract");
    let back: AgentMemoryRecordRetractResponse =
        decode_extension_command_response(AGENT_MEMORY_RECORD_RETRACT_WIRE, wire)
            .expect("decode retract");
    assert_eq!(back, retract_reply);
}
