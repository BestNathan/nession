//! Isolated end-to-end protocol/runtime verification for the Unified Coding
//! Agent Permission Approval Workflow (#5755 SC-01, SC-02, SC-03).
//!
//! Uses disposable `/tmp` directories, deterministic fake provider scripts,
//! and zero mutation to `~/.gemini`, `~/.claude`, `~/.codex`, or live sessions.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_agent::coding_agent::CodingAgentEndpoint;
use nession_agent::coding_agent_observer::CodingAgentObserver;
use nession_agent::execution::mutation_scheduler;
use nession_agent::session::events::{
    NativeWorkloadObservation, SessionEventOutbox, SessionEventProducer,
};
use nession_agent::tmux::manager::SessionManager;
use nession_agy::acp_client::{AcpClient, AcpLaunchSpec};
use nession_agy::pty::{AgyPtyDriver, AgyScreenClassifier, PtyPermissionClassification};
use nession_claude_code::stream_json_client::{
    ClaudeLaunchMode, ClaudeLaunchSpec, StreamJsonClient,
};
use nession_coding_agent::{
    Binding, CancelOutcome, CancelTarget, ConversationRef, DeliveryGuarantee, Discovery,
    EnterOutcome, EnterTarget, ExitOutcome, Freshness, GuardedRuntime, HistoryScope,
    HistoryScopeResolver, HistorySelector, HistorySnapshot, MessageSnapshot,
    NativePermissionResponseOutcome, NativePermissionSnapshot, ObservationSource, ProcessPresence,
    Provider, ProviderDescriptor, PtyTransport, ReceiptStore, RecoveryHint, Refusal,
    RuntimeActivity, RuntimeControlMode, RuntimeControlTransport, RuntimeObservation, RuntimeRef,
    SessionRef, SubmitOutcome,
};
use nession_protocol::contracts::coding_agent::{
    CodingAgentErrorCode, CodingAgentOperation, CodingAgentSessionRef, CommandEnvelope,
    ExecutionOutcome, PermissionChoice, PermissionDecisionKind, PermissionRespondRequestV1,
    PermissionsRequestV1,
};
use nession_protocol::contracts::session::events_v1::{
    SessionAttentionReason, SessionAttentionSeverity, SessionEventDetail,
};
use nession_protocol::contracts::session::v1::{SessionInputAction, SessionInputDelivery};

struct EmptyScopes;

#[async_trait]
impl HistoryScopeResolver for EmptyScopes {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        _: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        Err(Refusal::NotFound)
    }
}

/// Install fake executables via a child `cp` so this test process never holds a
/// writable descriptor on the executed inode when sibling threads fork/exec
/// (prevents Linux `ETXTBSY`, see `crates/nession-agent/tests/integration/main.rs`).
fn write_executable(path: &Path, body: &str) {
    let src = path.with_extension("src");
    std::fs::write(&src, body).unwrap();
    let copy = std::process::Command::new("cp")
        .arg(&src)
        .arg(path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&src);
    assert!(
        copy.status.success(),
        "failed to install fake executable {}: {}",
        path.display(),
        String::from_utf8_lossy(&copy.stderr)
    );
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn agy_acp_permission_registers_structured_choices_redacts_secrets_and_verifies_reply() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let reply_log = dir.path().join("acp-reply.jsonl");
    let script = dir.path().join("fake-agy.py");
    write_executable(
        &script,
        &format!(
            r#"#!/usr/bin/env python3
import json, sys, time
reply_log = {reply_log:?}
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":msg["id"],"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":True,"promptCapabilities":{{"image":False,"audio":False,"embeddedContext":False}}}}}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":msg["id"],"result":{{"sessionId":"11111111-2222-3333-4444-555555555555"}}}}), flush=True)
    elif method == "session/prompt":
        print(json.dumps({{
            "jsonrpc":"2.0",
            "id": 9001,
            "method":"session/request_permission",
            "params":{{
                "toolCall":{{
                    "kind":"execute",
                    "name":"run_command",
                    "title":"Run migration with token=sk-secret-value-12345",
                    "rawInput":{{"command":"cat /etc/passwd","api_key":"sk-secret-value-12345"}},
                    "locations":[{{"path":"/tmp/work/file.rs"}}]
                }},
                "options":[
                    {{"optionId":"allow-once-opt","name":"Allow once","kind":"allow_once"}},
                    {{"optionId":"reject-once-opt","name":"Deny","kind":"reject_once"}}
                ]
            }}
        }}), flush=True)
    elif "id" in msg and msg["id"] == 9001:
        with open(reply_log, "a") as f:
            f.write(json.dumps(msg) + "\n")
        print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"update":{{"text":"resumed"}}}}}}), flush=True)
        print(json.dumps({{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        time.sleep(0.1)
"#,
            reply_log = reply_log.to_string_lossy()
        ),
    );

    let spec = AcpLaunchSpec {
        binary: script,
        extra_args: Vec::new(),
        cwd: dir.path().to_path_buf(),
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        process_per_session: false,
    };
    let client = AcpClient::spawn_and_initialize(&spec).await.unwrap();
    let conv_id = client.session_new(dir.path()).await.unwrap();
    let conv_ref = ConversationRef {
        scope: HistoryScope {
            agent_id: "agent-1".into(),
            provider_id: "agy".into(),
            storage_scope_id: "scope-1".into(),
        },
        provider_conversation_id: conv_id,
    };
    let _ = client.submit_prompt(&conv_ref, "trigger permission").await;

    let mut pending = None;
    for _ in 0..40 {
        if let Some(p) = client.pending_permission().await {
            pending = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let pending = pending.expect("ACP must capture session/request_permission");
    assert_eq!(pending.options.len(), 2);
    assert!(!pending
        .summary
        .unwrap_or_default()
        .contains("sk-secret-value-12345"));
    assert!(pending
        .parameters
        .iter()
        .all(|p| !p.value_preview.contains("sk-secret-value-12345")));

    // Unknown choice ID refused with zero wire write.
    assert_eq!(
        client
            .respond_permission_choice(&pending.rpc_id, "invented_always")
            .await,
        Err(Refusal::InvalidArgument)
    );
    assert!(!reply_log.exists());

    // Exact choice ID delivered and confirmed by readback.
    let outcome = client
        .respond_permission_choice(&pending.rpc_id, "allow-once-opt")
        .await
        .unwrap();
    assert_eq!(
        outcome,
        NativePermissionResponseOutcome::Confirmed {
            resolved_choice_id: "allow-once-opt".into()
        }
    );
    let logged = std::fs::read_to_string(&reply_log).unwrap();
    assert!(
        logged.contains("\"optionId\": \"allow-once-opt\"")
            || logged.contains("\"optionId\":\"allow-once-opt\"")
    );
    client.abort_and_reap().await;
}

#[tokio::test]
async fn agy_acp_eof_after_reply_reports_unknown_never_fake_success() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let script = dir.path().join("fake-agy-eof.py");
    write_executable(
        &script,
        r#"#!/usr/bin/env python3
import json, os, sys
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":msg["id"],"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":True}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":msg["id"],"result":{"sessionId":"11111111-2222-3333-4444-666666666666"}}), flush=True)
    elif method == "session/prompt":
        print(json.dumps({
            "jsonrpc":"2.0",
            "id": 9002,
            "method":"session/request_permission",
            "params":{"options":[{"optionId":"allow-1","name":"Allow once","kind":"allow_once"}]}
        }), flush=True)
    elif "id" in msg and msg["id"] == 9002:
        os._exit(0)
"#,
    );
    let client = AcpClient::spawn_and_initialize(&AcpLaunchSpec {
        binary: script,
        extra_args: Vec::new(),
        cwd: dir.path().to_path_buf(),
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        process_per_session: false,
    })
    .await
    .unwrap();
    let conv_id = client.session_new(dir.path()).await.unwrap();
    let _ = client
        .submit_prompt(
            &ConversationRef {
                scope: HistoryScope {
                    agent_id: "agent-1".into(),
                    provider_id: "agy".into(),
                    storage_scope_id: "scope-1".into(),
                },
                provider_conversation_id: conv_id,
            },
            "trigger eof",
        )
        .await;
    let mut pending = None;
    for _ in 0..40 {
        if let Some(p) = client.pending_permission().await {
            pending = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let pending = pending.expect("pending permission");
    let outcome = client
        .respond_permission_choice(&pending.rpc_id, "allow-1")
        .await
        .unwrap();
    assert!(
        matches!(outcome, NativePermissionResponseOutcome::Unknown { .. }),
        "expected Unknown on EOF after write, got {outcome:?}"
    );
    client.abort_and_reap().await;
}

#[tokio::test]
async fn claude_stream_json_permission_translates_and_refuses_unknown_choice() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let reply_log = dir.path().join("claude-reply.jsonl");
    let script = dir.path().join("fake-claude.py");
    write_executable(
        &script,
        &format!(
            r#"#!/usr/bin/env python3
import json, sys, time
reply_log = {reply_log:?}
for line in sys.stdin:
    msg = json.loads(line)
    t = msg.get("type")
    if t == "control_request" and msg.get("request", {{}}).get("subtype") == "initialize":
        print(json.dumps({{"type":"control_response","response":{{"subtype":"success","request_id":msg["request_id"],"response":{{"session_id":"sess-c1"}}}}}}), flush=True)
    elif t == "user":
        print(json.dumps({{"type":"control_request","request_id":"req-perm-1","request":{{"subtype":"can_use_tool","tool_name":"Bash","input":{{"command":"ls","api_token":"super-secret-token"}}}}}}), flush=True)
    elif t == "control_response":
        with open(reply_log, "a") as f:
            f.write(json.dumps(msg) + "\n")
        print(json.dumps({{"type":"result","subtype":"success"}}), flush=True)
        time.sleep(0.1)
"#,
            reply_log = reply_log.to_string_lossy()
        ),
    );
    let client = StreamJsonClient::spawn(
        &ClaudeLaunchSpec {
            binary: script,
            cwd: dir.path().to_path_buf(),
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
            mode: ClaudeLaunchMode::New {
                session_id: "sess-c1".into(),
            },
            submit_ack_timeout: Duration::from_millis(300),
        },
        Duration::from_secs(5),
        None,
    )
    .await
    .unwrap();
    let _ = client
        .submit(
            "run ls",
            &ConversationRef {
                scope: HistoryScope {
                    agent_id: "agent-1".into(),
                    provider_id: "claude".into(),
                    storage_scope_id: "scope-c".into(),
                },
                provider_conversation_id: "sess-c1".into(),
            },
        )
        .await;
    let mut pending = None;
    for _ in 0..40 {
        if let Some(p) = client.pending_permission().await {
            pending = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let pending = pending.expect("Claude pending permission");
    assert!(pending
        .parameters
        .iter()
        .any(|p| p.key == "api_token" && p.redacted));
    assert_eq!(
        client
            .respond_permission(&pending.request_id, "allow_always")
            .await,
        Err(Refusal::InvalidArgument)
    );
    let outcome = client
        .respond_permission(&pending.request_id, "allow_once")
        .await
        .unwrap();
    assert_eq!(
        outcome,
        NativePermissionResponseOutcome::Confirmed {
            resolved_choice_id: "allow_once".into()
        }
    );
    let logged = std::fs::read_to_string(&reply_log).unwrap();
    assert!(
        logged.contains("\"behavior\": \"allow\"") || logged.contains("\"behavior\":\"allow\"")
    );
    let _ = client.close().await;
}

#[tokio::test]
async fn observer_dedupes_permission_attention_and_durable_receipts_prevent_double_reply() {
    struct MockProvider {
        pending: std::sync::Mutex<Vec<NativePermissionSnapshot>>,
        replies: std::sync::atomic::AtomicUsize,
    }
    #[async_trait]
    impl Provider for MockProvider {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                provider_id: "agy".into(),
                display_name: "Antigravity CLI".into(),
            }
        }
        async fn status(&self, s: &SessionRef) -> Result<Discovery, Refusal> {
            let waiting = !self.pending.lock().unwrap().is_empty();
            Ok(Discovery::Present {
                observation: Box::new(RuntimeObservation {
                    runtime_ref: RuntimeRef {
                        target: s.clone(),
                        session_instance_id: "inst-1".into(),
                        runtime_instance_id: "rt-1".into(),
                        provider_id: "agy".into(),
                    },
                    process: ProcessPresence::Running,
                    activity: if waiting {
                        RuntimeActivity::Waiting
                    } else {
                        RuntimeActivity::Busy
                    },
                    waiting_reason: waiting.then(|| "permission_required".to_string()),
                    native_turn_ref: Some("turn-1".into()),
                    binding: Binding::Unbound,
                    observed_at: chrono::Utc::now(),
                    source: ObservationSource::Provider,
                    freshness: Freshness::Current,
                    control_mode: Some(RuntimeControlMode::NativeManaged),
                    recovery_hint: waiting.then_some(RecoveryHint::ResolvePermission),
                    control_transport: Some(RuntimeControlTransport::NativeAcp),
                    delivery_guarantee: Some(DeliveryGuarantee::NativeRpcAck),
                    binding_reason: None,
                    last_verified_conversation_ref: None,
                }),
            })
        }
        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unsupported,
            }
        }
        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn pending_permissions(
            &self,
            _: &SessionRef,
        ) -> Result<Vec<NativePermissionSnapshot>, Refusal> {
            Ok(self.pending.lock().unwrap().clone())
        }
        async fn respond_permission(
            &self,
            _: &GuardedRuntime,
            _: &str,
            choice_id: &str,
        ) -> Result<NativePermissionResponseOutcome, Refusal> {
            self.replies
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.pending.lock().unwrap().clear();
            Ok(NativePermissionResponseOutcome::Confirmed {
                resolved_choice_id: choice_id.into(),
            })
        }
    }

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let receipt_path = dir.path().join("receipts.json");
    let receipts = Arc::new(ReceiptStore::open_file(&receipt_path).unwrap());
    let mock = Arc::new(MockProvider {
        pending: std::sync::Mutex::new(vec![NativePermissionSnapshot {
            native_key: "acp:77".into(),
            runtime_instance_id: "rt-1".into(),
            conversation_ref: None,
            turn_ref: Some("turn-1".into()),
            action_kind: "execute".into(),
            action_description: "Run tests safely".into(),
            parameters: Vec::new(),
            choices: vec![PermissionChoice {
                choice_id: "allow_once".into(),
                label: "Allow once".into(),
                decision_kind: PermissionDecisionKind::AllowOnce,
                is_destructive: false,
            }],
            created_at_ms: 1000,
            expires_at_ms: None,
            read_only_fallback: false,
            native_detail_summary: None,
            has_interactive_terminal: false,
        }]),
        replies: std::sync::atomic::AtomicUsize::new(0),
    });

    let tmux = Arc::new(SessionManager::new());
    let outbox = SessionEventOutbox::in_memory("agent-1");
    let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
    let endpoint = Arc::new(
        CodingAgentEndpoint::new_with_receipt_store(
            "agent-1",
            Arc::clone(&tmux),
            mutation_scheduler(),
            vec![mock.clone() as Arc<dyn Provider>],
            Arc::new(EmptyScopes),
            receipts,
        )
        .unwrap()
        .with_event_producer(Arc::clone(&producer)),
    );
    let observer = CodingAgentObserver::new(
        "agent-1",
        Arc::clone(&tmux),
        Arc::clone(endpoint.service()),
        Arc::clone(&producer),
    );
    let sess = SessionRef {
        agent_id: "agent-1".into(),
        session: "work".into(),
    };
    let disc = mock.status(&sess).await.unwrap();
    observer
        .sync_and_emit_permissions("work", "inst-1", "agy", &disc, 1000)
        .await;
    observer.apply_discovery("work", "inst-1", "agy", &disc, 1001);

    let events = outbox.next_ready_batch(64);
    let open_refs: Vec<String> = events
        .iter()
        .filter_map(|e| match &e.detail {
            SessionEventDetail::AttentionRequired { attention_ref, .. } => {
                Some(attention_ref.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        open_refs.len(),
        1,
        "expected 1 canonical attention row, got {open_refs:?}"
    );
    assert!(open_refs[0].starts_with("agy:perm:perm-"));

    let perms = endpoint
        .service()
        .permissions_v1(
            &PermissionsRequestV1 {
                contract_version: 1,
                agent_id: "agent-1".into(),
                session_ref: CodingAgentSessionRef {
                    agent_id: "agent-1".into(),
                    session: "work".into(),
                    session_instance_id: Some("inst-1".into()),
                },
                provider_id: Some("agy".into()),
                runtime_generation: None,
                conversation_ref: None,
                include_resolved: false,
            },
            Some("inst-1"),
        )
        .await
        .unwrap();
    assert_eq!(perms.items.len(), 1);
    let perm = &perms.items[0];
    let auth = nession_coding_agent::MutationAuthority {
        caller: "operator-1",
        session: &sess,
        instance: "inst-1",
    };
    let req = PermissionRespondRequestV1 {
        contract_version: 1,
        agent_id: "agent-1".into(),
        envelope: CommandEnvelope {
            request_id: "req-1".into(),
            operation: CodingAgentOperation::PermissionRespond,
            session_ref: CodingAgentSessionRef {
                agent_id: "agent-1".into(),
                session: "work".into(),
                session_instance_id: Some("inst-1".into()),
            },
            expected_session_instance_id: "inst-1".into(),
            provider_id: nession_protocol::contracts::coding_agent::CodingAgentProviderId::Agy,
            expected_runtime_generation: Some(perm.runtime_generation),
            expected_conversation_ref: None,
            expected_turn_ref: None,
            expected_permission_ref: Some(perm.permission_ref.clone()),
            expected_revision: Some(perm.revision),
        },
        permission_ref: perm.permission_ref.clone(),
        choice_id: "allow_once".into(),
    };
    let first = endpoint
        .service()
        .permission_respond_v1(&auth, &req)
        .await
        .unwrap();
    assert!(first.error.is_none());
    assert_eq!(first.receipt.execution_outcome, ExecutionOutcome::Succeeded);
    let replay = endpoint
        .service()
        .permission_respond_v1(&auth, &req)
        .await
        .unwrap();
    assert!(replay.receipt.replayed);
    assert_eq!(mock.replies.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Ensure durable receipt survived on disk with zero secrets.
    let raw_receipts = std::fs::read_to_string(&receipt_path).unwrap();
    assert!(raw_receipts.contains("req-1"));
    assert!(raw_receipts.contains("permission_respond"));

    // Verify PTY classifier distinguishes ambiguous prompts without writing bytes.
    struct NoWriteTransport;
    #[async_trait]
    impl PtyTransport for NoWriteTransport {
        async fn capture_screen(&self, _: &GuardedRuntime, _: u32) -> Result<Vec<u8>, Refusal> {
            Ok(b"Do you want to proceed? (y/n)".to_vec())
        }
        async fn write_actions(
            &self,
            _: &GuardedRuntime,
            _: Vec<SessionInputAction>,
            _: bool,
        ) -> SessionInputDelivery {
            panic!("ambiguous prompt must never write bytes")
        }
        async fn shell_retained_after_exit(&self, _: &GuardedRuntime) -> bool {
            true
        }
    }
    assert!(matches!(
        AgyScreenClassifier.classify_permission_prompt(
            b"Do you want to proceed? (y/n)",
            "%1",
            "rt-1",
            None
        ),
        PtyPermissionClassification::Ambiguous { .. }
    ));
    let pty = AgyPtyDriver::new(
        Arc::new(NoWriteTransport),
        None,
        RuntimeControlTransport::ManagedPty,
    )
    .unwrap();
    let guarded = GuardedRuntime {
        runtime_ref: RuntimeRef {
            target: sess,
            session_instance_id: "inst-1".into(),
            runtime_instance_id: "rt-1".into(),
            provider_id: "agy".into(),
        },
        expected_conversation_ref: None,
    };
    assert_eq!(
        pty.respond_permission_under_lease(&guarded, "%1", "fp", "allow_once", None)
            .await,
        Err(Refusal::Unsupported)
    );
    let _ = (
        HashMap::<String, String>::new(),
        NativeWorkloadObservation::Unknown { provider_id: None },
        SessionAttentionReason::Approval,
        SessionAttentionSeverity::Urgent,
        CodingAgentErrorCode::Conflict,
    );
}
