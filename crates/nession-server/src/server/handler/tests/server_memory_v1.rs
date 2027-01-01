//! Server handler integration tests for Memory Runtime P2b (`#5894`):
//! - SC-01: `server.memory.config.{get,update}` & `server.memory.status` persist
//!   per-Project opt-in policy (`enabled = false` default) and shard catalog
//!   metadata while rejecting `BestNathan/nession`, `knowledge` branch, and
//!   embedded URL credentials fail-closed.
//! - SC-02: `server.memory.search`, `server.memory.retrieve`, and
//!   `server.memory.record.{stage,promote,resolve,retract}` orchestrate across
//!   Agents via typed `AgentCommandSpec` / `ExtensionCommandResponse<T>`,
//!   enforcing `<= 7d` hot window, `<= 256 KiB` non-bulk relay cap, and
//!   explicit `cold_fetch` trigger.
//! - SC-04: fail-closed `RedactionGate`, `< 350 KiB` cap, mandatory P0
//!   `provenance[]` on `main`, `contested` conflict refusal, and immediate
//!   retraction exclusion.
use super::*;
use crate::server::outbound::WsMessageSender;
use nession_protocol::contracts::memory::v1::{
    AgentMemoryRecordMutationResponse, AgentMemoryRecordRetractResponse,
    AgentMemoryRetrieveResponse, AgentMemorySearchResponse, AgentMemoryStatusResponse,
    MemoryColdFetchResultDto, MemoryColdFetchTriggerDto, MemoryColdFetchTriggerKind,
    MemoryCuratedRecordDto, MemoryRecordKind, MemoryRecordMutationOutcome, MemoryRecordScope,
    MemoryRecordStatus, MemoryRetrievalCoverageDto, MemorySearchHitDto,
    AGENT_MEMORY_RECORD_PROMOTE_WIRE, AGENT_MEMORY_RECORD_RETRACT_WIRE, AGENT_MEMORY_RETRIEVE_WIRE,
    AGENT_MEMORY_SEARCH_WIRE, AGENT_MEMORY_STATUS_WIRE, MEMORY_CURATED_FILE_MAX_BYTES,
    SERVER_MEMORY_CONFIG_GET_WIRE, SERVER_MEMORY_CONFIG_UPDATE_WIRE,
    SERVER_MEMORY_RECORD_PROMOTE_WIRE, SERVER_MEMORY_RECORD_RETRACT_WIRE,
    SERVER_MEMORY_RETRIEVE_WIRE, SERVER_MEMORY_SEARCH_WIRE, SERVER_MEMORY_STATUS_WIRE,
};
use nession_protocol::encode_extension_command_response;

fn reply_payload(action: HandlerAction) -> serde_json::Value {
    parse_reply(action)["payload"].clone()
}

async fn claim_agent(
    h: &ConnectionHandler,
    agent_id: &str,
) -> (
    Arc<crate::server::command_broker::CommandBroker>,
    crate::server::outbound::OutboundReceiver,
) {
    let (sender, rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker
        .claim_agent(agent_id, generation, sender)
        .await;
    (Arc::clone(&h.command_broker), rx)
}

async fn auth(h: &mut ConnectionHandler) {
    let _ = h
        .handle_message(proto_msg("server.auth", json!({ "auth_token": "tok" })))
        .await
        .unwrap();
}

async fn next_request(
    rx: &mut crate::server::outbound::OutboundReceiver,
    expected_wire: &str,
) -> (String, serde_json::Value) {
    let frame = rx.recv().await.expect("expected outbound frame");
    let WsFrame::Text(raw) = frame.message else {
        panic!("expected text frame");
    };
    let msg: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(msg["msg_type"], expected_wire);
    let req_id = msg["payload"]["request_id"].as_str().unwrap().to_string();
    (req_id, msg["payload"].clone())
}

#[tokio::test]
async fn sc01_memory_config_defaults_disabled_persists_catalog_and_fails_closed() {
    let deps = TestDeps::new().await;
    let mut h = deps.handler("tok");
    auth(&mut h).await;
    let project_id = "project-123e4567-e89b-42d3-a456-426614174000";

    // Default policy is disabled (enabled = false, revision = 0).
    let get_default = reply_payload(
        h.handle_message(proto_msg(
            SERVER_MEMORY_CONFIG_GET_WIRE,
            json!({ "project_id": project_id }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(get_default["success"], true);
    assert_eq!(get_default["policy"]["enabled"], false);
    assert_eq!(get_default["policy"]["revision"], 0);

    // Reject BestNathan/nession target repo fail-closed.
    let bad_repo = reply_payload(
        h.handle_message(proto_msg(
            SERVER_MEMORY_CONFIG_UPDATE_WIRE,
            json!({
                "project_id": project_id,
                "target_repo_url": "https://github.com/BestNathan/nession.git"
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(bad_repo["success"], false);
    assert_eq!(bad_repo["error_kind"], "forbidden_target_repo");

    // Reject public knowledge branch fail-closed.
    let bad_branch = reply_payload(
        h.handle_message(proto_msg(
            SERVER_MEMORY_CONFIG_UPDATE_WIRE,
            json!({
                "project_id": project_id,
                "main_branch": "refs/heads/knowledge"
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(bad_branch["success"], false);
    assert_eq!(bad_branch["error_kind"], "forbidden_branch_knowledge");

    // Reject embedded URL credentials fail-closed.
    let bad_cred = reply_payload(
        h.handle_message(proto_msg(
            SERVER_MEMORY_CONFIG_UPDATE_WIRE,
            json!({
                "project_id": project_id,
                "target_repo_url": "https://user:secret@github.com/BestNathan/nession-memory.git"
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(bad_cred["success"], false);
    assert_eq!(bad_cred["error_kind"], "credentials_forbidden");

    // Valid opt-in update persists policy + shard catalog metadata with revision = 1.
    let updated = reply_payload(
        h.handle_message(proto_msg(
            SERVER_MEMORY_CONFIG_UPDATE_WIRE,
            json!({
                "project_id": project_id,
                "expected_revision": 0,
                "enabled": true,
                "target_repo_url": "https://github.com/BestNathan/nession-memory.git",
                "shard_catalog": {
                    "schema_version": 1,
                    "policy": {
                        "repo_prefix": "nession-memory",
                        "soft_warn_bytes": 3221225472u64,
                        "hard_rollover_bytes": 3758096384u64
                    },
                    "active_shard": "nession-memory-raw-2027H1",
                    "shards": [{
                        "name": "nession-memory-raw-2027H1",
                        "period": "2027H1",
                        "part": 1,
                        "packed_bytes": 1024,
                        "sealed": false,
                        "created_at": "2027-01-01T00:00:00Z",
                        "updated_at": "2027-01-01T00:00:00Z"
                    }]
                }
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(updated["success"], true, "{updated}");
    assert_eq!(updated["policy"]["enabled"], true);
    assert_eq!(updated["policy"]["revision"], 1);
    assert_eq!(
        updated["shard_catalog"]["active_shard"],
        "nession-memory-raw-2027H1"
    );

    // Stale CAS revision fails closed with conflict.
    let stale = reply_payload(
        h.handle_message(proto_msg(
            SERVER_MEMORY_CONFIG_UPDATE_WIRE,
            json!({
                "project_id": project_id,
                "expected_revision": 0,
                "enabled": false
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(stale["success"], false);
    assert_eq!(stale["error_kind"], "conflict");
    assert_eq!(stale["current_revision"], 1);
}

#[tokio::test]
async fn sc02_and_sc04_typed_agent_orchestration_non_bulk_and_curate_retract() {
    let deps = TestDeps::new().await;
    let mut h = deps.handler("tok");
    auth(&mut h).await;
    register_agent_id(&h, "a1", None).await;
    let (broker, mut rx) = claim_agent(&h, "a1").await;

    // 1. Status aggregates via typed AgentMemoryStatusSpec.
    let mut h_status = h.clone();
    let status_fut = h_status.handle_message(proto_msg(
        SERVER_MEMORY_STATUS_WIRE,
        json!({ "agent_id": "a1" }),
    ));
    let broker_c = Arc::clone(&broker);
    let reply_task = tokio::spawn(async move {
        let (req_id, _) = next_request(&mut rx, AGENT_MEMORY_STATUS_WIRE).await;
        let payload = encode_extension_command_response(
            &req_id,
            AGENT_MEMORY_STATUS_WIRE,
            AgentMemoryStatusResponse {
                enabled: true,
                agent_id: "a1".into(),
                target_ref: "refs/memory/nodes/a1".into(),
                background_task_running: false,
                sqlite_opened: true,
                batch_interval_secs: 3600,
                storage_root: "/var/nession/agent/memory".into(),
                checkpoints_db_path: "/var/nession/agent/memory/checkpoints.sqlite".into(),
                fts_db_path: "/var/nession/agent/memory/fts.sqlite".into(),
                total_sync_runs: 1,
                last_sync_at: None,
                last_batch_outcome: None,
                last_commit_oid: None,
                last_fts_rebuild: None,
                last_error: None,
            },
        )
        .unwrap();
        broker_c.resolve_command("a1", &req_id, payload).await;
        rx
    });
    let status_resp = reply_payload(status_fut.await.unwrap());
    let mut rx = reply_task.await.unwrap();
    assert_eq!(status_resp["success"], true);
    assert_eq!(status_resp["agents"][0]["reachable"], true);

    // 2. Reject hot_window_days > 7 and max_hot_bytes > 256 KiB at Server boundary.
    let wide = reply_payload(
        h.handle_message(proto_msg(
            SERVER_MEMORY_RETRIEVE_WIRE,
            json!({ "agent_id": "a1", "hot_window_days": 14 }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(wide["success"], false);
    assert_eq!(wide["error_kind"], "invalid_argument");

    let bulk = reply_payload(
        h.handle_message(proto_msg(
            SERVER_MEMORY_RETRIEVE_WIRE,
            json!({ "agent_id": "a1", "max_hot_bytes": 524288 }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(bulk["success"], false);
    assert_eq!(bulk["error_kind"], "invalid_argument");

    // 3. Explicit cold_fetch trigger forwards over typed AgentMemoryRetrieveSpec.
    let mut h_ret = h.clone();
    let ret_fut = h_ret.handle_message(proto_msg(
        SERVER_MEMORY_RETRIEVE_WIRE,
        json!({
            "agent_id": "a1",
            "query_text": "WAL",
            "cold_fetch": {
                "trigger": {
                    "kind": "provenance_drill_down",
                    "memory_id": "mem-1",
                    "provenance_index": 0
                }
            }
        }),
    ));
    let broker_c = Arc::clone(&broker);
    let reply_task = tokio::spawn(async move {
        let (req_id, req_payload) = next_request(&mut rx, AGENT_MEMORY_RETRIEVE_WIRE).await;
        assert_eq!(req_payload["hot_window_days"], 7);
        assert_eq!(
            req_payload["cold_fetch"]["trigger"]["kind"],
            "provenance_drill_down"
        );
        let payload = encode_extension_command_response(
            &req_id,
            AGENT_MEMORY_RETRIEVE_WIRE,
            AgentMemoryRetrieveResponse {
                ok: true,
                enabled: true,
                curated_records: Vec::new(),
                hot_conversations: Vec::new(),
                cold_archive_omitted: Vec::new(),
                coverage: MemoryRetrievalCoverageDto {
                    cold_segments_fetched: 1,
                    ..Default::default()
                },
                cold_fetch_result: Some(MemoryColdFetchResultDto {
                    trigger: MemoryColdFetchTriggerDto {
                        kind: MemoryColdFetchTriggerKind::ProvenanceDrillDown,
                        reason: None,
                        memory_id: Some("mem-1".into()),
                        provenance_index: Some(0),
                    },
                    provider_id: "codex".into(),
                    storage_scope_id: "local".into(),
                    conversation_id: "conv-1".into(),
                    resolved_shard: Some("nession-memory-raw-2026H2".into()),
                    source_generation: 1,
                    segment_seq: 0,
                    verified_sha256: Some("abc".into()),
                    coverage_state: "available".into(),
                    bytes_returned: 12,
                    truncated: false,
                    lines: vec!["line 1".into()],
                }),
                error: None,
            },
        )
        .unwrap();
        broker_c.resolve_command("a1", &req_id, payload).await;
        rx
    });
    let ret_resp = reply_payload(ret_fut.await.unwrap());
    let mut rx = reply_task.await.unwrap();
    assert_eq!(ret_resp["success"], true);
    assert_eq!(ret_resp["coverage"]["cold_segments_fetched"], 1);
    assert_eq!(ret_resp["cold_fetch_results"][0]["lines"][0], "line 1");

    // 4. Promote preflight rejects missing provenance and >= 350 KiB body before hitting Agent.
    let no_prov = reply_payload(
        h.handle_message(proto_msg(
            SERVER_MEMORY_RECORD_PROMOTE_WIRE,
            json!({
                "agent_id": "a1",
                "record": {
                    "memory_id": "mem-1",
                    "kind": "fact",
                    "scope": "global",
                    "claim_key": "k",
                    "body_md": "no prov"
                }
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(no_prov["success"], false);
    assert_eq!(no_prov["error_kind"], "missing_provenance");

    let oversized = reply_payload(
        h.handle_message(proto_msg(
            SERVER_MEMORY_RECORD_PROMOTE_WIRE,
            json!({
                "agent_id": "a1",
                "record": {
                    "memory_id": "mem-big",
                    "kind": "fact",
                    "scope": "global",
                    "claim_key": "k",
                    "body_md": "x".repeat(MEMORY_CURATED_FILE_MAX_BYTES),
                    "provenance": [{
                        "provider_id": "codex",
                        "storage_scope_id": "local",
                        "conversation_id": "conv-1",
                        "source_generation": 1,
                        "segment_seq": 0,
                        "start_line": 1,
                        "end_line": 1,
                        "source_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                        "extracted_at": "2027-01-01T00:00:00Z",
                        "extractor_version": "v1",
                        "confidence": 0.9
                    }]
                }
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(oversized["success"], false);
    assert_eq!(oversized["error_kind"], "curated_file_too_large");

    // 5. Contested claim returned by Agent propagates conflict error_kind.
    let mut h_prom = h.clone();
    let prom_fut = h_prom.handle_message(proto_msg(
        SERVER_MEMORY_RECORD_PROMOTE_WIRE,
        json!({
            "agent_id": "a1",
            "record": {
                "memory_id": "mem-conflict",
                "kind": "fact",
                "scope": "global",
                "claim_key": "memory.wal",
                "body_md": "conflicting",
                "provenance": [{
                    "provider_id": "codex",
                    "storage_scope_id": "local",
                    "conversation_id": "conv-1",
                    "source_generation": 1,
                    "segment_seq": 0,
                    "start_line": 1,
                    "end_line": 1,
                    "source_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "extracted_at": "2027-01-01T00:00:00Z",
                    "extractor_version": "v1",
                    "confidence": 0.9
                }]
            }
        }),
    ));
    let broker_c = Arc::clone(&broker);
    let reply_task = tokio::spawn(async move {
        let (req_id, _) = next_request(&mut rx, AGENT_MEMORY_RECORD_PROMOTE_WIRE).await;
        let payload = encode_extension_command_response(
            &req_id,
            AGENT_MEMORY_RECORD_PROMOTE_WIRE,
            AgentMemoryRecordMutationResponse {
                ok: false,
                enabled: true,
                outcome: Some(MemoryRecordMutationOutcome::Contested),
                record: Some(MemoryCuratedRecordDto {
                    memory_id: "mem-conflict".into(),
                    kind: MemoryRecordKind::Fact,
                    scope: MemoryRecordScope::Global,
                    project_id: None,
                    claim_key: "memory.wal".into(),
                    version: 1,
                    status: MemoryRecordStatus::Contested,
                    title: None,
                    tags: vec![],
                    body_md: "conflicting".into(),
                    updated_at: "2027-01-01T00:00:00Z".into(),
                    provenance_count: 1,
                }),
                conflicted_ids: vec!["mem-existing".into()],
                superseded_ids: vec![],
                conflict_proposal_path: Some("staging/conflicts/mem-conflict.md".into()),
                fts_rebuilt: true,
                error: Some(
                    nession_protocol::contracts::memory::v1::AgentMemoryError::new(
                        "contested_claim",
                        "claim is contested",
                    ),
                ),
            },
        )
        .unwrap();
        broker_c.resolve_command("a1", &req_id, payload).await;
        rx
    });
    let prom_resp = reply_payload(prom_fut.await.unwrap());
    let mut rx = reply_task.await.unwrap();
    assert_eq!(prom_resp["success"], false);
    assert_eq!(prom_resp["error_kind"], "conflict");
    assert_eq!(prom_resp["outcome"], "contested");

    // 6. Retract + search delegation.
    let mut h_ret_rec = h.clone();
    let retract_fut = h_ret_rec.handle_message(proto_msg(
        SERVER_MEMORY_RECORD_RETRACT_WIRE,
        json!({
            "agent_id": "a1",
            "memory_id": "mem-1",
            "reason": "obsolete",
            "retracted_by": "operator"
        }),
    ));
    let broker_c = Arc::clone(&broker);
    let reply_task = tokio::spawn(async move {
        let (req_id, _) = next_request(&mut rx, AGENT_MEMORY_RECORD_RETRACT_WIRE).await;
        let payload = encode_extension_command_response(
            &req_id,
            AGENT_MEMORY_RECORD_RETRACT_WIRE,
            AgentMemoryRecordRetractResponse {
                ok: true,
                enabled: true,
                memory_id: Some("mem-1".into()),
                status: Some(MemoryRecordStatus::Retracted),
                retracted_at: Some("2027-01-01T00:00:00Z".into()),
                retracted_by: Some("operator".into()),
                reason: Some("obsolete".into()),
                fts_removed: true,
                error: None,
            },
        )
        .unwrap();
        broker_c.resolve_command("a1", &req_id, payload).await;
        rx
    });
    let retract_resp = reply_payload(retract_fut.await.unwrap());
    let mut rx = reply_task.await.unwrap();
    assert_eq!(retract_resp["success"], true);
    assert_eq!(retract_resp["fts_removed"], true);

    let mut h_search = h.clone();
    let search_fut = h_search.handle_message(proto_msg(
        SERVER_MEMORY_SEARCH_WIRE,
        json!({ "agent_id": "a1", "text": "WAL" }),
    ));
    let reply_task = tokio::spawn(async move {
        let (req_id, _) = next_request(&mut rx, AGENT_MEMORY_SEARCH_WIRE).await;
        let payload = encode_extension_command_response(
            &req_id,
            AGENT_MEMORY_SEARCH_WIRE,
            AgentMemorySearchResponse {
                ok: true,
                enabled: true,
                hits: vec![MemorySearchHitDto {
                    memory_id: "mem-2".into(),
                    kind: MemoryRecordKind::Fact,
                    scope: MemoryRecordScope::Global,
                    project_id: None,
                    claim_key: "other".into(),
                    version: 1,
                    status: MemoryRecordStatus::Active,
                    title: "Other".into(),
                    updated_at: "2027-01-01T00:00:00Z".into(),
                    score: 1.0,
                    snippet: "active".into(),
                }],
                rebuild: None,
                error: None,
            },
        )
        .unwrap();
        broker.resolve_command("a1", &req_id, payload).await;
    });
    let search_resp = reply_payload(search_fut.await.unwrap());
    reply_task.await.unwrap();
    assert_eq!(search_resp["success"], true);
    assert_eq!(search_resp["complete"], true);
    assert_eq!(search_resp["hits"][0]["memory_id"], "mem-2");
}
