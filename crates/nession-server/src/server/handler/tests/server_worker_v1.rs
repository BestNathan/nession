//! Tests localized to the Server Worker V1 Protocol Units (#5770).
use super::*;
use nession_protocol::contracts::coding_agent::commands::{
    CommandReceipt, ExecutionOutcome, NativeSubmitStatus, TransportAckStatus,
};
use nession_protocol::contracts::coding_agent::common::{
    CodingAgentRuntimeRef, CodingAgentSessionRef, CodingAgentTurnRef, ControlMode,
    ControlTransport, TurnRefProvenance,
};
use nession_protocol::contracts::project::v1::{ProjectLocation, ProjectSessionDefaults};
use nession_protocol::contracts::worker::v1::{
    WorkerDefinition, WorkerRunResponsePayload, WorkerWorkRef, WorkerWorkRefKind,
};
use nession_protocol::{ContractDescriptor, ContractVersion, ProtocolDescriptor};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

fn parse_reply(action: HandlerAction) -> serde_json::Value {
    let HandlerAction::Reply(Some(WsFrame::Text(raw))) = action else {
        panic!("expected text reply frame");
    };
    let env: serde_json::Value = serde_json::from_str(&raw).unwrap();
    env["payload"].clone()
}

fn manifest_with_github_and_coding_agent_v2() -> ProtocolManifest {
    let descriptors = vec![
        ProtocolDescriptor::new(
            "github.issue-detail",
            "nession-github",
            vec![ContractDescriptor::new(
                ContractVersion::V1,
                &["github.issue-detail"],
            )],
        )
        .unwrap(),
        ProtocolDescriptor::new(
            "agent.coding-agent.enter",
            "nession-coding-agent",
            vec![ContractDescriptor::new(
                ContractVersion::new(2).unwrap(),
                &["agent.coding-agent.enter"],
            )],
        )
        .unwrap(),
        ProtocolDescriptor::new(
            "agent.coding-agent.submit",
            "nession-coding-agent",
            vec![ContractDescriptor::new(
                ContractVersion::new(2).unwrap(),
                &["agent.coding-agent.submit"],
            )],
        )
        .unwrap(),
    ];
    ProtocolManifest::from_descriptors("nession-agent", &descriptors)
}

async fn register_online_agent_with_manifest(
    h: &ConnectionHandler,
    agent_id: &str,
    manifest: ProtocolManifest,
) -> crate::server::outbound::OutboundReceiver {
    let (sender, rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker
        .claim_agent(agent_id, generation, sender)
        .await;
    register_agent_id(h, agent_id, Some(manifest)).await;
    rx
}

async fn seed_project(
    deps: &TestDeps,
    project_id: &str,
    agent_id: &str,
    path: &str,
    env_profile_ids: Vec<String>,
    sandbox_policy_ref: Option<String>,
) {
    let now = chrono::Utc::now().timestamp();
    let row = crate::db::ProjectRow {
        project_id: project_id.to_string(),
        revision: 1,
        name: "nession".to_string(),
        description: None,
        source: None,
        locations: vec![ProjectLocation::from_legacy(
            project_id,
            agent_id,
            path,
            true,
            now.cast_unsigned(),
            now.cast_unsigned(),
        )],
        session_defaults: Some(ProjectSessionDefaults {
            shell: None,
            env_profile_ids,
            sandbox_policy_ref,
        }),
        image_digest: None,
        created_at: now,
        updated_at: now,
    };
    deps.db.insert_project(&row).await.unwrap();
}

#[tokio::test]
async fn worker_units_require_authentication() {
    let mut h = test_handler("tok").await;
    for (wire, payload) in [
        ("server.worker.create", json!({ "name": "W" })),
        ("server.worker.get", json!({ "worker_id": "worker-1" })),
        ("server.worker.list", json!({})),
        ("server.worker.update", json!({ "worker_id": "worker-1" })),
        (
            "server.worker.delete",
            json!({ "worker_id": "worker-1", "expected_revision": 1 }),
        ),
        ("server.worker.run", json!({ "worker_id": "worker-1" })),
    ] {
        // not-protocol: iterates over declared server.worker.* wire literals above
        let reply = parse_reply(h.handle_message(proto_msg(wire, payload)).await.unwrap());
        assert_eq!(reply["success"], false, "wire {wire} must refuse unauth");
        assert_eq!(reply["error_kind"], "unauthorized");
    }
}

#[tokio::test]
async fn worker_crud_cas_forbidden_fields_and_non_cascading_delete() {
    let deps = TestDeps::new().await;
    let project_id = "project-123e4567-e89b-42d3-a456-426614174000";
    seed_project(
        &deps,
        project_id,
        "agent-a",
        "/srv/repo",
        vec!["claude.env".to_string()],
        None,
    )
    .await;

    let mut h = deps.handler("tok");
    h.authenticated_client = true;

    // Reject duplicate model / account_ref fields (#170 ENV owns them).
    for forbidden_key in ["model", "account_ref"] {
        let mut bad = json!({
            "name": "Bad Worker",
            "target": { "kind": "project", "project_id": project_id },
            "env_selection": { "kind": "inherit_project" },
            "provider_id": "claude-code",
            "base_prompt": "Hello"
        });
        bad[forbidden_key] = json!("should-be-rejected");
        let reply = parse_reply(
            h.handle_message(proto_msg("server.worker.create", bad))
                .await
                .unwrap(),
        );
        assert_eq!(reply["success"], false);
        assert_eq!(reply["error_kind"], "forbidden_field");
        assert!(reply["error"].as_str().unwrap().contains("#170"));
    }

    // Reject InheritProject on Direct target.
    let direct_inherit = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.create",
            json!({
                "name": "Bad Direct",
                "target": { "kind": "direct", "agent_id": "agent-a", "working_dir": "/srv/ops" },
                "env_selection": { "kind": "inherit_project" },
                "provider_id": "codex",
                "base_prompt": "Inspect"
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(direct_inherit["success"], false);
    assert_eq!(direct_inherit["error_kind"], "invalid");

    // Create valid Project Worker.
    let created = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.create",
            json!({
                "worker_id": "worker-crud-1",
                "name": "PR Reviewer",
                "description": "Review PRs",
                "target": { "kind": "project", "project_id": project_id },
                "env_selection": { "kind": "inherit_project" },
                "permission_scope": "read_only",
                "provider_id": "claude-code",
                "launch_mode": "managed_acp",
                "base_prompt": "Review:\n{{work}}",
                "cleanup_policy": "reclaim_on_success",
                "default_timeout_seconds": 600
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(created["success"], true);
    let worker: WorkerDefinition = serde_json::from_value(created["worker"].clone()).unwrap();
    assert_eq!(worker.revision, 1);

    // Record provenance + work binding against this Worker so delete can prove zero cascade.
    let prov = nession_protocol::contracts::worker::v1::SessionWorkerProvenance {
        origin: "worker".to_string(),
        worker_id: worker.worker_id.clone(),
        worker_revision: 1,
        work_ref: Some(WorkerWorkRef {
            kind: WorkerWorkRefKind::GithubIssue,
            ref_key: "BestNathan/nession#5770".to_string(),
        }),
    };
    deps.db
        .record_worker_session_provenance("agent-a:wrk-old", "inst-old", &prov, 100)
        .await
        .unwrap();
    deps.db
        .upsert_work_session_binding(
            prov.work_ref.as_ref().unwrap(),
            "agent-a",
            "agent-a:wrk-old",
            "inst-old",
            "active",
            100,
        )
        .await
        .unwrap();

    // Update succeeds with matching expected_revision, then stale CAS conflicts.
    let updated = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.update",
            json!({
                "worker_id": "worker-crud-1",
                "expected_revision": 1,
                "name": "PR Reviewer v2",
                "description": "Updated",
                "target": { "kind": "project", "project_id": project_id },
                "env_selection": { "kind": "inherit_project" },
                "permission_scope": "workspace_write",
                "provider_id": "claude-code",
                "launch_mode": "managed_acp",
                "base_prompt": "Review carefully:\n{{work}}",
                "cleanup_policy": "retain_always",
                "default_timeout_seconds": 900
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(updated["success"], true);
    assert_eq!(updated["worker"]["revision"], 2);

    let stale = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.update",
            json!({
                "worker_id": "worker-crud-1",
                "expected_revision": 1,
                "name": "Stale",
                "description": "",
                "target": { "kind": "project", "project_id": project_id },
                "env_selection": { "kind": "inherit_project" },
                "permission_scope": "read_only",
                "provider_id": "claude-code",
                "launch_mode": "managed_acp",
                "base_prompt": "Stale",
                "cleanup_policy": "reclaim_on_success",
                "default_timeout_seconds": 900
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(stale["success"], false);
    assert_eq!(stale["error_kind"], "revision_conflict");
    assert_eq!(stale["current_revision"], 2);

    // Delete with stale revision fails; delete with revision 2 succeeds.
    let del_stale = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.delete",
            json!({ "worker_id": "worker-crud-1", "expected_revision": 1 }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(del_stale["error_kind"], "revision_conflict");

    let del_ok = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.delete",
            json!({ "worker_id": "worker-crud-1", "expected_revision": 2 }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(del_ok["success"], true);

    // Existing Project, provenance, and Work <-> Session binding remain intact.
    assert!(deps.db.get_project(project_id).await.unwrap().is_some());
    let prov_map = deps
        .db
        .get_worker_session_provenance_batch(&[("agent-a:wrk-old".into(), "inst-old".into())])
        .await
        .unwrap();
    assert_eq!(
        prov_map
            .get(&("agent-a:wrk-old".into(), "inst-old".into()))
            .unwrap()
            .worker_id,
        "worker-crud-1"
    );
    let bindings = deps
        .db
        .list_work_session_bindings_for_work(prov.work_ref.as_ref().unwrap())
        .await
        .unwrap();
    assert_eq!(bindings.len(), 1);
}

#[tokio::test]
async fn worker_run_project_mode_resolves_live_github_issue_without_caching_body() {
    let deps = TestDeps::new().await;
    let project_id = "project-123e4567-e89b-42d3-a456-426614174001";
    seed_project(
        &deps,
        project_id,
        "agent-gh",
        "/srv/nession",
        vec!["claude-default.env".to_string()],
        None,
    )
    .await;
    deps.env_service
        .store
        .write("claude-default.env", "ANTHROPIC_MODEL=test-model\n", false)
        .await
        .unwrap();

    let mut h = deps.handler("tok");
    h.authenticated_client = true;

    let mut agent_rx = register_online_agent_with_manifest(
        &h,
        "agent-gh",
        manifest_with_github_and_coding_agent_v2(),
    )
    .await;

    // Seed an existing live session so `github.issue-detail` can query live.
    deps.session_registry
        .update_session(crate::registry::SessionInfo {
            session_id: "agent-gh:dev".to_string(),
            agent_id: "agent-gh".to_string(),
            session_name: "dev".to_string(),
            status: SessionStatus::Active,
            window_count: 1,
            attached_clients: 0,
            foreground_command: None,
            working_dir: Some("/srv/nession".to_string()),
            created_at: chrono::Utc::now(),
            last_activity: chrono::Utc::now(),
            instance_id: Some("inst-dev".to_string()),
            server_instance_id: None,
            native_session_id: None,
            parent: None,
            metadata: None,
            activity: None,
            activity_epoch: None,
            activity_generation: 0,
        })
        .await;

    let created = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.create",
            json!({
                "worker_id": "worker-gh-run",
                "name": "GH Runner",
                "target": { "kind": "project", "project_id": project_id },
                "env_selection": { "kind": "inherit_project" },
                "provider_id": "claude-code",
                "launch_mode": "managed_acp",
                "base_prompt": "Investigate issue:\n{{work}}\nSummarize findings."
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(created["success"], true);

    let broker = Arc::clone(&deps.command_broker);
    let captured = Arc::new(tokio::sync::Mutex::new(
        Vec::<(String, serde_json::Value)>::new(),
    ));
    let captured_task = Arc::clone(&captured);

    let agent_task = tokio::spawn(async move {
        let mut created_session_name = String::new();
        while let Some(frame) = agent_rx.recv().await {
            let WsFrame::Text(raw) = frame.message else {
                continue;
            };
            let env: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let msg_type = env["msg_type"].as_str().unwrap().to_string();
            let payload = env["payload"].clone();
            let req_id = payload["request_id"]
                .as_str()
                .or_else(|| payload["envelope"]["request_id"].as_str())
                .unwrap_or("")
                .to_string();
            captured_task
                .lock()
                .await
                .push((msg_type.clone(), payload.clone()));

            let reply = match msg_type.as_str() {
                "github.issue-detail" => json!({
                    "state": "ok",
                    "repository": {
                        "host": "github.com",
                        "owner": "BestNathan",
                        "repo": "nession",
                        "remote_name": "origin",
                        "source_url": "https://github.com/BestNathan/nession"
                    },
                    "issue": {
                        "number": 5770,
                        "title": "Worker V1 Live Title",
                        "state": "open",
                        "author": { "login": "BestNathan" },
                        "labels": [{ "name": "requirement" }],
                        "assignees": [],
                        "created_at": "2026-12-29T00:00:00Z",
                        "updated_at": "2026-12-29T00:00:00Z",
                        "url": "https://github.com/BestNathan/nession/issues/5770",
                        "body": "EPHEMERAL_SECRET_BODY_DO_NOT_CACHE_5770"
                    }
                }),
                "agent.session.create" => {
                    created_session_name = payload["name"].as_str().unwrap().to_string();
                    json!({
                        "request_id": req_id,
                        "command": "agent.session.create",
                        "success": true,
                        "session_name": created_session_name,
                        "instance_id": "inst-worker-1",
                        "metadata": {
                            "revision": 1,
                            "title": payload["initial_metadata"]["title"],
                            "description": payload["initial_metadata"]["description"],
                            "tags": payload["initial_metadata"]["tags"]
                        }
                    })
                }
                "agent.coding-agent.enter" => nession_protocol::encode_extension_command_response(
                    &req_id,
                    "agent.coding-agent.enter",
                    nession_protocol::contracts::coding_agent::commands::EnterResponseV2 {
                        contract_version: 2,
                        receipt: CommandReceipt {
                            request_id: req_id.clone(),
                            idempotency_key: "enter-1".into(),
                            payload_fingerprint: "fp".into(),
                            operation: nession_protocol::contracts::coding_agent::capabilities::CodingAgentOperation::EnterNew,
                            session_ref: CodingAgentSessionRef {
                                agent_id: "agent-gh".into(),
                                session: created_session_name.clone(),
                                session_instance_id: Some("inst-worker-1".into()),
                            },
                            session_instance_id: "inst-worker-1".into(),
                            runtime_generation: Some(7),
                            conversation_ref: None,
                            transport_ack: TransportAckStatus::Admitted,
                            native_submit: NativeSubmitStatus::NotApplicable,
                            execution_outcome: ExecutionOutcome::Succeeded,
                            replayed: false,
                            reconciled: false,
                            recorded_at_ms: 1,
                            error: None,
                        },
                        runtime_ref: Some(CodingAgentRuntimeRef {
                            session_ref: CodingAgentSessionRef {
                                agent_id: "agent-gh".into(),
                                session: created_session_name.clone(),
                                session_instance_id: Some("inst-worker-1".into()),
                            },
                            session_instance_id: "inst-worker-1".into(),
                            runtime_instance_id: "rt-1".into(),
                            runtime_generation: 7,
                            provider_id: nession_protocol::contracts::coding_agent::CodingAgentProviderId::Claude.as_str().into(),
                        }),
                        binding: None,
                        control_mode: Some(ControlMode::NativeManaged),
                        control_transport: Some(ControlTransport::NativeStreamJson),
                        error: None,
                    },
                )
                .unwrap(),
                "agent.coding-agent.submit" => {
                    let submit_resp = nession_protocol::encode_extension_command_response(
                        &req_id,
                        "agent.coding-agent.submit",
                        nession_protocol::contracts::coding_agent::commands::SubmitResponseV2 {
                                contract_version: 2,
                                receipt: CommandReceipt {
                                    request_id: req_id.clone(),
                                    idempotency_key: "submit-1".into(),
                                    payload_fingerprint: "fp".into(),
                                    operation: nession_protocol::contracts::coding_agent::capabilities::CodingAgentOperation::SubmitText,
                                    session_ref: CodingAgentSessionRef {
                                        agent_id: "agent-gh".into(),
                                        session: created_session_name.clone(),
                                        session_instance_id: Some("inst-worker-1".into()),
                                    },
                                    session_instance_id: "inst-worker-1".into(),
                                    runtime_generation: Some(7),
                                    conversation_ref: None,
                                    transport_ack: TransportAckStatus::Admitted,
                                    native_submit: NativeSubmitStatus::Accepted,
                                    execution_outcome: ExecutionOutcome::Pending,
                                    replayed: false,
                                    reconciled: false,
                                    recorded_at_ms: 2,
                                    error: None,
                                },
                                conversation_ref: None,
                                turn_ref: Some(CodingAgentTurnRef {
                                    turn_id: "turn-5770".into(),
                                    provenance: TurnRefProvenance::Native,
                                }),
                                error: None,
                        },
                    )
                    .unwrap();
                    let _ = broker.resolve_command("agent-gh", &req_id, submit_resp).await;
                    break;
                }
                _ => continue,
            };
            let _ = broker.resolve_command("agent-gh", &req_id, reply).await;
        }
    });

    let run_reply = parse_reply(
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            h.handle_message(proto_msg(
                "server.worker.run",
                json!({
                    "worker_id": "worker-gh-run",
                    "work_ref": { "kind": "github_issue", "ref_key": "BestNathan/nession#5770" },
                    "extra_prompt": "Check ENV isolation last.",
                    "source_session_id": "agent-gh:dev"
                }),
            )),
        )
        .await
        .expect("worker run timed out")
        .unwrap(),
    );
    if run_reply["success"] != true {
        agent_task.abort();
        let seen = captured.lock().await;
        panic!("worker run failed: {run_reply}; captured commands: {seen:?}");
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), agent_task)
        .await
        .expect("mock agent task timed out")
        .unwrap();

    let resp: WorkerRunResponsePayload = serde_json::from_value(run_reply).unwrap();
    assert!(resp.success, "expected run success: {resp:?}");
    assert!(resp.provider_entered);
    assert!(resp.prompt_submitted);
    assert_eq!(resp.submission_receipt.as_deref(), Some("turn-5770"));
    assert_eq!(resp.provenance.as_ref().unwrap().worker_id, "worker-gh-run");
    assert!(resp.work_binding.is_some());

    let commands = captured.lock().await;
    let create_cmd = commands
        .iter()
        .find(|(t, _)| t == "agent.session.create")
        .map(|(_, p)| p)
        .unwrap();
    assert_eq!(create_cmd["working_dir"], "/srv/nession");
    assert_eq!(create_cmd["env_snapshots"].as_array().unwrap().len(), 1);

    let enter_cmd = commands
        .iter()
        .find(|(t, _)| t == "agent.coding-agent.enter")
        .map(|(_, p)| p)
        .unwrap();
    assert_eq!(enter_cmd["control_transport"], "native_stream_json");
    assert_eq!(enter_cmd["envelope"]["provider_id"], "claude");

    let submit_cmd = commands
        .iter()
        .find(|(t, _)| t == "agent.coding-agent.submit")
        .map(|(_, p)| p)
        .unwrap();
    assert_eq!(submit_cmd["envelope"]["provider_id"], "claude");
    let submitted_text = submit_cmd["blocks"][0]["text"].as_str().unwrap();
    assert!(submitted_text.contains("GitHub Issue: BestNathan/nession#5770"));
    assert!(!submitted_text.contains("EPHEMERAL_SECRET_BODY_DO_NOT_CACHE_5770"));
    assert!(submitted_text.contains(
        "Fetch full details and comments via: gh issue view 5770 --repo BestNathan/nession --comments"
    ));
    assert!(submitted_text.ends_with("## Additional Instructions\nCheck ENV isolation last."));

    // Verify zero local caching of external issue body in SQLite.
    let cached_rows = deps
        .db
        .connection()
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT binding_id, work_ref_kind, work_ref_key FROM work_session_bindings",
            vec![],
        ))
        .await
        .unwrap();
    assert_eq!(cached_rows.len(), 1);
    let cols = deps
        .db
        .connection()
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "PRAGMA table_info(work_session_bindings)",
            vec![],
        ))
        .await
        .unwrap();
    let col_names: Vec<String> = cols
        .iter()
        .map(|r| r.try_get("", "name").unwrap())
        .collect();
    assert!(!col_names
        .iter()
        .any(|c| c == "body" || c == "title" || c == "url"));

    // Verify `server.session.list` exposes durable `worker_provenance`.
    let list_reply = parse_reply(
        h.handle_message(proto_msg("server.session.list", json!({})))
            .await
            .unwrap(),
    );
    let launched_row = list_reply["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == resp.session_id.as_deref().unwrap())
        .expect("launched session in list");
    assert_eq!(
        launched_row["worker_provenance"]["worker_id"],
        "worker-gh-run"
    );
}

#[tokio::test]
async fn worker_run_direct_mode_fails_closed_when_github_source_unavailable() {
    let deps = TestDeps::new().await;
    let mut h = deps.handler("tok");
    h.authenticated_client = true;

    let created = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.create",
            json!({
                "worker_id": "worker-direct-fail",
                "name": "Direct Ops",
                "target": { "kind": "direct", "agent_id": "agent-offline", "working_dir": "/srv/ops" },
                "env_selection": { "kind": "replace", "env_files": [] },
                "provider_id": "codex",
                "launch_mode": "interactive_tui",
                "base_prompt": "Run ops checks."
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(created["success"], true);

    let run_reply = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.run",
            json!({
                "worker_id": "worker-direct-fail",
                "work_ref": { "kind": "github_issue", "ref_key": "BestNathan/nession#5770" }
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(run_reply["success"], false);
    assert_eq!(run_reply["error_kind"], "work_unresolvable");
    assert!(deps.session_registry.list().await.is_empty());
}

#[tokio::test]
async fn worker_run_direct_mode_with_native_work_and_interactive_tui() {
    let deps = TestDeps::new().await;
    deps.db
        .connection()
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "INSERT INTO native_works (work_id, title, description, status, project_id, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                "work-native-1".into(),
                "Triage Alerts".into(),
                "Inspect error spikes".into(),
                "open".into(),
                sea_orm::Value::String(None),
                1_i64.into(),
                1_i64.into(),
            ],
        ))
        .await
        .unwrap();

    deps.env_service
        .store
        .write("ops.env", "OPENAI_API_KEY=test-key\n", false)
        .await
        .unwrap();

    let mut h = deps.handler("tok");
    h.authenticated_client = true;

    let mut agent_rx = register_online_agent_with_manifest(
        &h,
        "agent-direct",
        manifest_with_github_and_coding_agent_v2(),
    )
    .await;

    let created = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.create",
            json!({
                "worker_id": "worker-direct-native",
                "name": "Direct Triage",
                "target": {
                    "kind": "direct",
                    "agent_id": "agent-direct",
                    "working_dir": "/srv/ops"
                },
                "env_selection": {
                    "kind": "replace",
                    "env_files": ["ops.env"]
                },
                "provider_id": "codex",
                "launch_mode": "interactive_tui",
                "base_prompt": "Run ops triage."
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(created["success"], true);

    let broker = Arc::clone(&deps.command_broker);
    let captured = Arc::new(tokio::sync::Mutex::new(
        Vec::<(String, serde_json::Value)>::new(),
    ));
    let captured_task = Arc::clone(&captured);

    let agent_task = tokio::spawn(async move {
        let mut created_session_name = String::new();
        while let Some(frame) = agent_rx.recv().await {
            let WsFrame::Text(raw) = frame.message else {
                continue;
            };
            let env: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let msg_type = env["msg_type"].as_str().unwrap().to_string();
            let payload = env["payload"].clone();
            let req_id = payload["request_id"]
                .as_str()
                .or_else(|| payload["envelope"]["request_id"].as_str())
                .unwrap_or("")
                .to_string();
            captured_task
                .lock()
                .await
                .push((msg_type.clone(), payload.clone()));

            let reply = match msg_type.as_str() {
                "agent.session.create" => {
                    created_session_name = payload["name"].as_str().unwrap().to_string();
                    json!({
                        "request_id": req_id,
                        "command": "agent.session.create",
                        "success": true,
                        "session_name": created_session_name,
                        "instance_id": "inst-direct-1",
                        "metadata": {
                            "revision": 1,
                            "title": payload["initial_metadata"]["title"],
                            "description": payload["initial_metadata"]["description"],
                            "tags": payload["initial_metadata"]["tags"]
                        }
                    })
                }
                "agent.coding-agent.enter" => nession_protocol::encode_extension_command_response(
                    &req_id,
                    "agent.coding-agent.enter",
                    nession_protocol::contracts::coding_agent::commands::EnterResponseV2 {
                            contract_version: 2,
                            receipt: CommandReceipt {
                                request_id: req_id.clone(),
                                idempotency_key: "enter-direct-1".into(),
                                payload_fingerprint: "fp-direct".into(),
                                operation: nession_protocol::contracts::coding_agent::capabilities::CodingAgentOperation::EnterNew,
                                session_ref: CodingAgentSessionRef {
                                    agent_id: "agent-direct".into(),
                                    session: created_session_name.clone(),
                                    session_instance_id: Some("inst-direct-1".into()),
                                },
                                session_instance_id: "inst-direct-1".into(),
                                runtime_generation: Some(11),
                                conversation_ref: None,
                                transport_ack: TransportAckStatus::Admitted,
                                native_submit: NativeSubmitStatus::NotApplicable,
                                execution_outcome: ExecutionOutcome::Succeeded,
                                replayed: false,
                                reconciled: false,
                                recorded_at_ms: 1,
                                error: None,
                            },
                            runtime_ref: Some(CodingAgentRuntimeRef {
                                session_ref: CodingAgentSessionRef {
                                    agent_id: "agent-direct".into(),
                                    session: created_session_name.clone(),
                                    session_instance_id: Some("inst-direct-1".into()),
                                },
                                session_instance_id: "inst-direct-1".into(),
                                runtime_instance_id: "rt-direct-1".into(),
                                runtime_generation: 11,
                                provider_id: "codex".into(),
                            }),
                            binding: None,
                            control_mode: Some(ControlMode::NativeManaged),
                            control_transport: Some(ControlTransport::ManagedPty),
                            error: None,
                    },
                )
                .unwrap(),
                "agent.coding-agent.submit" => {
                    let submit_resp = nession_protocol::encode_extension_command_response(
                        &req_id,
                        "agent.coding-agent.submit",
                        nession_protocol::contracts::coding_agent::commands::SubmitResponseV2 {
                                contract_version: 2,
                                receipt: CommandReceipt {
                                    request_id: req_id.clone(),
                                    idempotency_key: "submit-direct-1".into(),
                                    payload_fingerprint: "fp-direct".into(),
                                    operation: nession_protocol::contracts::coding_agent::capabilities::CodingAgentOperation::SubmitText,
                                    session_ref: CodingAgentSessionRef {
                                        agent_id: "agent-direct".into(),
                                        session: created_session_name.clone(),
                                        session_instance_id: Some("inst-direct-1".into()),
                                    },
                                    session_instance_id: "inst-direct-1".into(),
                                    runtime_generation: Some(11),
                                    conversation_ref: None,
                                    transport_ack: TransportAckStatus::Admitted,
                                    // Realistic InteractiveTui (`InputDispatched`) receipt:
                                    // `unified.rs` maps InputDispatched to Unknown + Pending + no error.
                                    native_submit: NativeSubmitStatus::Unknown,
                                    execution_outcome: ExecutionOutcome::Pending,
                                    replayed: false,
                                    reconciled: false,
                                    recorded_at_ms: 2,
                                    error: None,
                                },
                                conversation_ref: None,
                                turn_ref: None,
                                error: None,
                        },
                    )
                    .unwrap();
                    let _ = broker.resolve_command("agent-direct", &req_id, submit_resp).await;
                    break;
                }
                _ => continue,
            };
            let _ = broker.resolve_command("agent-direct", &req_id, reply).await;
        }
    });

    let run_reply = parse_reply(
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            h.handle_message(proto_msg(
                "server.worker.run",
                json!({
                    "worker_id": "worker-direct-native",
                    "work_ref": { "kind": "native", "ref_key": "work-native-1" }
                }),
            )),
        )
        .await
        .expect("worker run timed out")
        .unwrap(),
    );
    if run_reply["success"] != true {
        agent_task.abort();
        let seen = captured.lock().await;
        panic!("worker run failed: {run_reply}; captured commands: {seen:?}");
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), agent_task)
        .await
        .expect("mock agent task timed out")
        .unwrap();

    let resp: WorkerRunResponsePayload = serde_json::from_value(run_reply).unwrap();
    assert!(resp.success);
    assert!(resp.provider_entered);
    assert!(resp.prompt_submitted);
    assert!(resp.submission_receipt.is_some());

    let commands = captured.lock().await;
    let create_cmd = commands
        .iter()
        .find(|(t, _)| t == "agent.session.create")
        .map(|(_, p)| p)
        .unwrap();
    assert_eq!(create_cmd["working_dir"], "/srv/ops");
    assert_eq!(create_cmd["env_snapshots"].as_array().unwrap().len(), 1);
    assert_eq!(create_cmd["env_snapshots"][0]["name"], "ops.env");

    let enter_cmd = commands
        .iter()
        .find(|(t, _)| t == "agent.coding-agent.enter")
        .map(|(_, p)| p)
        .unwrap();
    assert_eq!(enter_cmd["control_transport"], "managed_pty");
    assert_eq!(enter_cmd["envelope"]["provider_id"], "codex");

    let submit_cmd = commands
        .iter()
        .find(|(t, _)| t == "agent.coding-agent.submit")
        .map(|(_, p)| p)
        .unwrap();
    assert_eq!(submit_cmd["envelope"]["provider_id"], "codex");
    let submitted_text = submit_cmd["blocks"][0]["text"].as_str().unwrap();
    assert!(submitted_text.contains("Run ops triage.\n\nWork: native:work-"));
    assert!(!submitted_text.contains("Inspect error spikes"));
    assert!(submitted_text.contains("Fetch full details via MCP tool nession_server_work_get"));

    let sid = resp.session_id.as_deref().unwrap();
    let inst_id = resp.instance_id.as_deref().unwrap();
    let prov_map = deps
        .db
        .get_worker_session_provenance_batch(&[(sid.to_string(), inst_id.to_string())])
        .await
        .unwrap();
    assert_eq!(
        prov_map
            .get(&(sid.to_string(), inst_id.to_string()))
            .unwrap()
            .worker_id,
        "worker-direct-native"
    );
    let bindings = deps
        .db
        .list_work_session_bindings_for_session(sid, inst_id)
        .await
        .unwrap();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].work_ref.ref_key, "work-native-1");
}

#[tokio::test]
async fn worker_run_fails_closed_when_sandbox_policy_unresolvable() {
    let deps = TestDeps::new().await;
    let mut h = deps.handler("tok");
    h.authenticated_client = true;

    let created = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.create",
            json!({
                "worker_id": "worker-sandbox-fail",
                "name": "Sandboxed Direct",
                "target": { "kind": "direct", "agent_id": "agent-sbx", "working_dir": "/srv/ops" },
                "env_selection": { "kind": "replace", "env_files": [] },
                "sandbox_profile": "nonexistent-policy",
                "provider_id": "codex",
                "launch_mode": "interactive_tui",
                "base_prompt": "Run safely."
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(created["success"], true);

    let run_reply = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.run",
            json!({
                "worker_id": "worker-sandbox-fail"
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(run_reply["success"], false);
    assert_eq!(run_reply["error_kind"], "sandbox_refused");
    assert!(deps.session_registry.list().await.is_empty());
}

#[tokio::test]
async fn worker_run_rolls_back_blank_session_on_enter_top_level_and_extension_error() {
    for (case_name, enter_reply_fn) in [
        (
            "top_level_refusal",
            (|req_id: &str| {
                json!({
                    "request_id": req_id,
                    "command": "agent.coding-agent.enter",
                    "success": false,
                    "error": "overloaded",
                    "message": "at execution bound",
                    "result": {
                        "error": "overloaded",
                        "available": false
                    }
                })
            }) as fn(&str) -> serde_json::Value,
        ),
        (
            "extension_error_in_result",
            (|req_id: &str| {
                nession_protocol::encode_extension_command_response(
                    req_id,
                    "agent.coding-agent.enter",
                    nession_protocol::encode_extension_error_result("not_found"),
                )
                .unwrap()
            }) as fn(&str) -> serde_json::Value,
        ),
    ] {
        let deps = TestDeps::new().await;
        deps.db
            .connection()
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO native_works (work_id, title, description, status, project_id, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
                vec![
                    "work-rb-1".into(),
                    "Rollback Test".into(),
                    "Verify binding cleanup".into(),
                    "open".into(),
                    sea_orm::Value::String(None),
                    1_i64.into(),
                    1_i64.into(),
                ],
            ))
            .await
            .unwrap();

        let mut h = deps.handler("tok");
        h.authenticated_client = true;

        let mut agent_rx = register_online_agent_with_manifest(
            &h,
            "agent-rb",
            manifest_with_github_and_coding_agent_v2(),
        )
        .await;

        let worker_id = format!("worker-rb-{case_name}").replace('_', "-");
        let created = parse_reply(
            h.handle_message(proto_msg(
                "server.worker.create",
                json!({
                    "worker_id": worker_id,
                    "name": "Rollback Worker",
                    "target": {
                        "kind": "direct",
                        "agent_id": "agent-rb",
                        "working_dir": "/srv/ops"
                    },
                    "env_selection": { "kind": "replace", "env_files": [] },
                    "provider_id": "claude-code",
                    "launch_mode": "managed_acp",
                    "base_prompt": "Run checks."
                }),
            ))
            .await
            .unwrap(),
        );
        assert_eq!(created["success"], true, "{case_name}");

        let broker = Arc::clone(&deps.command_broker);
        let captured = Arc::new(tokio::sync::Mutex::new(
            Vec::<(String, serde_json::Value)>::new(),
        ));
        let captured_task = Arc::clone(&captured);

        let agent_task = tokio::spawn(async move {
            while let Some(frame) = agent_rx.recv().await {
                let WsFrame::Text(raw) = frame.message else {
                    continue;
                };
                let env: serde_json::Value = serde_json::from_str(&raw).unwrap();
                let msg_type = env["msg_type"].as_str().unwrap().to_string();
                let payload = env["payload"].clone();
                let req_id = payload["request_id"]
                    .as_str()
                    .or_else(|| payload["envelope"]["request_id"].as_str())
                    .unwrap_or("")
                    .to_string();
                captured_task
                    .lock()
                    .await
                    .push((msg_type.clone(), payload.clone()));

                let reply = match msg_type.as_str() {
                    "agent.session.create" => {
                        let created_session_name = payload["name"].as_str().unwrap().to_string();
                        json!({
                            "request_id": req_id,
                            "command": "agent.session.create",
                            "success": true,
                            "session_name": created_session_name,
                            "instance_id": "inst-rollback-1",
                            "metadata": {
                                "revision": 1,
                                "title": payload["initial_metadata"]["title"],
                                "description": payload["initial_metadata"]["description"],
                                "tags": payload["initial_metadata"]["tags"]
                            }
                        })
                    }
                    "agent.coding-agent.enter" => enter_reply_fn(&req_id),
                    "agent.session.kill" => {
                        let kill_reply = json!({
                            "request_id": req_id,
                            "command": "agent.session.kill",
                            "success": true
                        });
                        let _ = broker
                            .resolve_command("agent-rb", &req_id, kill_reply)
                            .await;
                        break;
                    }
                    _ => continue,
                };
                let _ = broker.resolve_command("agent-rb", &req_id, reply).await;
            }
        });

        let run_reply = parse_reply(
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                h.handle_message(proto_msg(
                    "server.worker.run",
                    json!({
                        "worker_id": worker_id,
                        "work_ref": { "kind": "native", "ref_key": "work-rb-1" }
                    }),
                )),
            )
            .await
            .expect("worker run timed out")
            .unwrap(),
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), agent_task)
            .await
            .expect("mock agent task timed out")
            .unwrap();

        let resp: WorkerRunResponsePayload = serde_json::from_value(run_reply).unwrap();
        assert!(!resp.success, "{case_name}");
        assert!(!resp.provider_entered, "{case_name}");
        assert!(!resp.prompt_submitted, "{case_name}");
        assert!(resp.session_id.is_none(), "{case_name}: {resp:?}");
        assert!(resp.session_name.is_none(), "{case_name}: {resp:?}");
        assert!(resp.instance_id.is_none(), "{case_name}: {resp:?}");
        let err = resp.error.as_deref().unwrap_or("");
        match case_name {
            "top_level_refusal" => {
                assert!(err.contains("overloaded"), "{err}");
                assert!(err.contains("at execution bound"), "{err}");
            }
            "extension_error_in_result" => {
                assert!(err.contains("not_found"), "{err}");
            }
            _ => unreachable!(),
        }

        let commands = captured.lock().await;
        let kill_cmd = commands
            .iter()
            .find(|(t, _)| t == "agent.session.kill")
            .map(|(_, p)| p)
            .expect("expected rollback agent.session.kill");
        assert_eq!(kill_cmd["expected_instance_id"], "inst-rollback-1");
        assert!(deps.session_registry.list().await.is_empty(), "{case_name}");

        let bindings = deps
            .db
            .list_work_session_bindings_for_work(&WorkerWorkRef {
                kind: WorkerWorkRefKind::Native,
                ref_key: "work-rb-1".to_string(),
            })
            .await
            .unwrap();
        assert!(bindings.is_empty(), "{case_name}: {bindings:?}");
    }
}

#[tokio::test]
async fn worker_run_returns_session_handle_and_warning_when_enter_rollback_kill_fails() {
    let deps = TestDeps::new().await;
    let mut h = deps.handler("tok");
    h.authenticated_client = true;

    let mut agent_rx = register_online_agent_with_manifest(
        &h,
        "agent-orphan",
        manifest_with_github_and_coding_agent_v2(),
    )
    .await;

    let created = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.create",
            json!({
                "worker_id": "worker-orphan-warn",
                "name": "Orphan Warn",
                "target": {
                    "kind": "direct",
                    "agent_id": "agent-orphan",
                    "working_dir": "/srv/ops"
                },
                "env_selection": { "kind": "replace", "env_files": [] },
                "provider_id": "claude-code",
                "launch_mode": "managed_acp",
                "base_prompt": "Run checks."
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(created["success"], true);

    let broker = Arc::clone(&deps.command_broker);
    let agent_task = tokio::spawn(async move {
        while let Some(frame) = agent_rx.recv().await {
            let WsFrame::Text(raw) = frame.message else {
                continue;
            };
            let env: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let msg_type = env["msg_type"].as_str().unwrap().to_string();
            let payload = env["payload"].clone();
            let req_id = payload["request_id"]
                .as_str()
                .or_else(|| payload["envelope"]["request_id"].as_str())
                .unwrap_or("")
                .to_string();

            let reply = match msg_type.as_str() {
                "agent.session.create" => {
                    let created_session_name = payload["name"].as_str().unwrap().to_string();
                    json!({
                        "request_id": req_id,
                        "command": "agent.session.create",
                        "success": true,
                        "session_name": created_session_name,
                        "instance_id": "inst-orphan-1",
                        "metadata": {
                            "revision": 1,
                            "title": payload["initial_metadata"]["title"],
                            "description": payload["initial_metadata"]["description"],
                            "tags": payload["initial_metadata"]["tags"]
                        }
                    })
                }
                "agent.coding-agent.enter" => nession_protocol::encode_extension_command_response(
                    &req_id,
                    "agent.coding-agent.enter",
                    nession_protocol::encode_extension_error_result("not_found"),
                )
                .unwrap(),
                "agent.session.kill" => {
                    let kill_reply = json!({
                        "request_id": req_id,
                        "command": "agent.session.kill",
                        "success": false,
                        "error": "tmux kill-session failed"
                    });
                    let _ = broker
                        .resolve_command("agent-orphan", &req_id, kill_reply)
                        .await;
                    break;
                }
                _ => continue,
            };
            let _ = broker.resolve_command("agent-orphan", &req_id, reply).await;
        }
    });

    let run_reply = parse_reply(
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            h.handle_message(proto_msg(
                "server.worker.run",
                json!({ "worker_id": "worker-orphan-warn" }),
            )),
        )
        .await
        .expect("worker run timed out")
        .unwrap(),
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), agent_task)
        .await
        .expect("mock agent task timed out")
        .unwrap();

    let resp: WorkerRunResponsePayload = serde_json::from_value(run_reply).unwrap();
    assert!(!resp.success);
    assert!(!resp.provider_entered);
    assert!(!resp.prompt_submitted);
    let sid = resp.session_id.as_deref().expect("must return session_id");
    assert!(resp.session_name.is_some());
    assert_eq!(resp.instance_id.as_deref(), Some("inst-orphan-1"));
    let err = resp.error.as_deref().unwrap_or("");
    assert!(err.contains("not_found"), "{err}");
    assert!(err.contains("warning: failed to roll back"), "{err}");
    assert!(err.contains(sid), "{err}");
    assert!(err.contains("inst-orphan-1"), "{err}");
    assert!(err.contains("tmux kill-session failed"), "{err}");
}

#[tokio::test]
async fn worker_run_does_not_rollback_session_when_submit_fails_after_enter() {
    let deps = TestDeps::new().await;
    let mut h = deps.handler("tok");
    h.authenticated_client = true;

    let mut agent_rx = register_online_agent_with_manifest(
        &h,
        "agent-submit-fail",
        manifest_with_github_and_coding_agent_v2(),
    )
    .await;

    let created = parse_reply(
        h.handle_message(proto_msg(
            "server.worker.create",
            json!({
                "worker_id": "worker-submit-fail",
                "name": "Submit Fail",
                "target": {
                    "kind": "direct",
                    "agent_id": "agent-submit-fail",
                    "working_dir": "/srv/ops"
                },
                "env_selection": { "kind": "replace", "env_files": [] },
                "provider_id": "claude-code",
                "launch_mode": "managed_acp",
                "base_prompt": "Run checks."
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(created["success"], true);

    let broker = Arc::clone(&deps.command_broker);
    let captured = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let captured_task = Arc::clone(&captured);

    let agent_task = tokio::spawn(async move {
        let mut created_session_name = String::new();
        while let Some(frame) = agent_rx.recv().await {
            let WsFrame::Text(raw) = frame.message else {
                continue;
            };
            let env: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let msg_type = env["msg_type"].as_str().unwrap().to_string();
            let payload = env["payload"].clone();
            let req_id = payload["request_id"]
                .as_str()
                .or_else(|| payload["envelope"]["request_id"].as_str())
                .unwrap_or("")
                .to_string();
            captured_task.lock().await.push(msg_type.clone());

            let reply = match msg_type.as_str() {
                "agent.session.create" => {
                    created_session_name = payload["name"].as_str().unwrap().to_string();
                    json!({
                        "request_id": req_id,
                        "command": "agent.session.create",
                        "success": true,
                        "session_name": created_session_name,
                        "instance_id": "inst-sf-1",
                        "metadata": {
                            "revision": 1,
                            "title": payload["initial_metadata"]["title"],
                            "description": payload["initial_metadata"]["description"],
                            "tags": payload["initial_metadata"]["tags"]
                        }
                    })
                }
                "agent.coding-agent.enter" => nession_protocol::encode_extension_command_response(
                    &req_id,
                    "agent.coding-agent.enter",
                    nession_protocol::contracts::coding_agent::commands::EnterResponseV2 {
                            contract_version: 2,
                            receipt: CommandReceipt {
                                request_id: req_id.clone(),
                                idempotency_key: "enter-sf-1".into(),
                                payload_fingerprint: "fp".into(),
                                operation: nession_protocol::contracts::coding_agent::capabilities::CodingAgentOperation::EnterNew,
                                session_ref: CodingAgentSessionRef {
                                    agent_id: "agent-submit-fail".into(),
                                    session: created_session_name.clone(),
                                    session_instance_id: Some("inst-sf-1".into()),
                                },
                                session_instance_id: "inst-sf-1".into(),
                                runtime_generation: Some(3),
                                conversation_ref: None,
                                transport_ack: TransportAckStatus::Admitted,
                                native_submit: NativeSubmitStatus::Accepted,
                                execution_outcome: ExecutionOutcome::Succeeded,
                                replayed: false,
                                reconciled: false,
                                recorded_at_ms: 1,
                                error: None,
                            },
                            runtime_ref: Some(CodingAgentRuntimeRef {
                                session_ref: CodingAgentSessionRef {
                                    agent_id: "agent-submit-fail".into(),
                                    session: created_session_name.clone(),
                                    session_instance_id: Some("inst-sf-1".into()),
                                },
                                session_instance_id: "inst-sf-1".into(),
                                runtime_instance_id: "rt-sf-1".into(),
                                runtime_generation: 3,
                                provider_id: "claude".into(),
                            }),
                            binding: None,
                            control_mode: Some(ControlMode::NativeManaged),
                            control_transport: Some(ControlTransport::NativeStreamJson),
                            error: None,
                    },
                )
                .unwrap(),
                "agent.coding-agent.submit" => {
                    let submit_err =
                        nession_protocol::contracts::coding_agent::common::CodingAgentError::new(
                            nession_protocol::contracts::coding_agent::common::CodingAgentErrorCode::Unavailable,
                            "provider rejected prompt",
                            true,
                        );
                    let submit_resp = nession_protocol::encode_extension_command_response(
                        &req_id,
                        "agent.coding-agent.submit",
                        nession_protocol::contracts::coding_agent::commands::SubmitResponseV2 {
                                contract_version: 2,
                                receipt: CommandReceipt {
                                    request_id: req_id.clone(),
                                    idempotency_key: "submit-sf-1".into(),
                                    payload_fingerprint: "fp".into(),
                                    operation: nession_protocol::contracts::coding_agent::capabilities::CodingAgentOperation::SubmitText,
                                    session_ref: CodingAgentSessionRef {
                                        agent_id: "agent-submit-fail".into(),
                                        session: created_session_name.clone(),
                                        session_instance_id: Some("inst-sf-1".into()),
                                    },
                                    session_instance_id: "inst-sf-1".into(),
                                    runtime_generation: Some(3),
                                    conversation_ref: None,
                                    transport_ack: TransportAckStatus::Rejected,
                                    native_submit: NativeSubmitStatus::NotSent,
                                    execution_outcome: ExecutionOutcome::Failed,
                                    replayed: false,
                                    reconciled: true,
                                    recorded_at_ms: 2,
                                    error: Some(submit_err.clone()),
                                },
                                conversation_ref: None,
                                turn_ref: None,
                                error: Some(submit_err),
                        },
                    )
                    .unwrap();
                    let _ = broker
                        .resolve_command("agent-submit-fail", &req_id, submit_resp)
                        .await;
                    break;
                }
                _ => continue,
            };
            let _ = broker
                .resolve_command("agent-submit-fail", &req_id, reply)
                .await;
        }
    });

    let run_reply = parse_reply(
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            h.handle_message(proto_msg(
                "server.worker.run",
                json!({ "worker_id": "worker-submit-fail" }),
            )),
        )
        .await
        .expect("worker run timed out")
        .unwrap(),
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), agent_task)
        .await
        .expect("mock agent task timed out")
        .unwrap();

    let resp: WorkerRunResponsePayload = serde_json::from_value(run_reply).unwrap();
    assert!(!resp.success);
    assert!(resp.provider_entered);
    assert!(!resp.prompt_submitted);
    assert!(resp.session_id.is_some());
    assert!(resp
        .error
        .as_deref()
        .unwrap_or("")
        .contains("provider rejected prompt"));
    let commands = captured.lock().await;
    assert!(
        !commands.iter().any(|t| t == "agent.session.kill"),
        "must not rollback session once provider_entered == true: {commands:?}"
    );
}
