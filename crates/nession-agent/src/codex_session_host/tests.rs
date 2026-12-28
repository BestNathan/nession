use std::{
    os::unix::fs::symlink,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use axum::{body::Bytes, extract::State, http::header, routing::post, Router};
use nession_coding_agent::{
    Binding, CancelOutcome, Discovery, Endpoint, EnterOutcome, ExitOutcome, GuardedRuntime,
    MessageBlock, RuntimeActivity, SessionRef, SubmitOutcome,
};
use serde_json::{json, Value};
use tokio::{net::TcpListener, sync::Notify};

use super::*;
use crate::{coding_agent::CodingAgentEndpoint, execution::mutation_scheduler, tmux::cmd::TmuxCmd};
use nession_coding_agent::protocol::{
    cancel::v1::CancelArguments,
    conversations::v2::ConversationsArguments,
    enter::v1::{EnterAction, EnterArguments},
    exit::v1::ExitArguments,
    messages::v2::MessagesArguments,
    providers::v2::ProvidersArguments,
    status::v1::StatusArguments,
    submit::v1::SubmitArguments,
};

#[derive(Default)]
struct Model {
    hold_tui: AtomicBool,
    received_tui: Notify,
    release_tui: Notify,
    received_cancel: Notify,
    release_cancel: Notify,
}

async fn responses(
    State(model): State<Arc<Model>>,
    body: Bytes,
) -> ([(header::HeaderName, &'static str); 1], String) {
    let body: Value = serde_json::from_slice(&body).expect("Responses API input");
    let user = body
        .get("input")
        .and_then(Value::as_array)
        .and_then(|inputs| {
            inputs
                .iter()
                .rev()
                .find(|item| item.get("role").and_then(Value::as_str) == Some("user"))
        });
    let user = user.map_or_else(String::new, Value::to_string);
    let marker = if user.contains("TUI-4950") {
        if !model.hold_tui.swap(true, Ordering::SeqCst) {
            model.received_tui.notify_one();
            model.release_tui.notified().await;
        }
        "TUI-4950-REPLY"
    } else if user.contains("CANCEL-4950") {
        model.received_cancel.notify_one();
        model.release_cancel.notified().await;
        "CANCEL-4950-REPLY"
    } else {
        "RPC-4950-REPLY"
    };
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let response_id = format!("resp_{suffix}");
    let item_id = format!("msg_{suffix}");
    let output = json!({"id": item_id, "type":"message", "role":"assistant",
        "status":"completed", "content":[{"type":"output_text","text":marker,"annotations":[]}]});
    let events = [
        (
            "response.created",
            json!({"response":{"id":response_id,"object":"response","status":"in_progress","output":[]}}),
        ),
        (
            "response.output_item.added",
            json!({"output_index":0,"item":{"id":item_id,"type":"message","role":"assistant","status":"in_progress","content":[]}}),
        ),
        (
            "response.content_part.added",
            json!({"item_id":item_id,"output_index":0,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}),
        ),
        (
            "response.output_text.delta",
            json!({"item_id":item_id,"output_index":0,"content_index":0,"delta":marker}),
        ),
        (
            "response.output_item.done",
            json!({"output_index":0,"item":output}),
        ),
        (
            "response.completed",
            json!({"response":{"id":response_id,"object":"response","status":"completed","output":[],"usage":{"input_tokens":10,"output_tokens":5,"total_tokens":15}}}),
        ),
    ];
    let mut stream = String::new();
    for (sequence, (kind, mut payload)) in events.into_iter().enumerate() {
        let object = payload.as_object_mut().expect("Responses API event object");
        object.insert("sequence_number".into(), json!(sequence));
        object.insert("type".into(), json!(kind));
        use std::fmt::Write;
        write!(stream, "event: {kind}\ndata: {payload}\n\n").unwrap();
    }
    ([(header::CONTENT_TYPE, "text/event-stream")], stream)
}

struct KillServer(TmuxCmd);

impl Drop for KillServer {
    fn drop(&mut self) {
        let _ = self.0.std().arg("kill-server").output();
    }
}

async fn observation(
    provider: &dyn Provider,
    target: &SessionRef,
) -> nession_coding_agent::RuntimeObservation {
    match provider.status(target).await.unwrap() {
        Discovery::Present { observation } => *observation,
        other => panic!("expected the verified runtime, got {other:?}"),
    }
}

async fn wait_for_idle(provider: &dyn Provider, target: &SessionRef) -> bool {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if observation(provider, target).await.activity == RuntimeActivity::Idle {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .is_ok()
}

async fn native_fixture() -> NativeFixture {
    let binary = PathBuf::from(std::env::var_os("NESSION_TEST_CODEX_BIN").expect("pinned binary"));
    let root = tempfile::Builder::new()
        .prefix("nession-test-tmux.codex-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = root.path().canonicalize().unwrap();
    let bin_dir = home.join("bin");
    std::fs::create_dir(&bin_dir).unwrap();
    symlink(&binary, bin_dir.join("codex")).unwrap();
    let path =
        std::env::join_paths([bin_dir, PathBuf::from("/usr/bin"), PathBuf::from("/bin")]).unwrap();
    let codex_home = home.join("codex");
    std::fs::create_dir(&codex_home).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let model = Arc::new(Model::default());
    let router = Router::new()
        .route("/v1/responses", post(responses))
        .with_state(model.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    std::fs::write(
        codex_home.join("config.toml"),
        format!(
            r#"
model = "gpt-5"
check_for_update_on_startup = false
model_provider = "fixture"
[model_providers.fixture]
name = "Nession loopback acceptance"
base_url = "http://{address}/v1"
wire_api = "responses"
"#
        ),
    )
    .unwrap();

    let cmd = TmuxCmd::new("tmux", root.path().join("t.sock"));
    let _cleanup = KillServer(cmd.clone());
    let mut tmux = SessionManager::new();
    tmux.with_tmux_cmd(cmd);
    let tmux = Arc::new(tmux);
    let target = SessionRef {
        agent_id: "codex-case-agent".into(),
        session: "nession-test-codex".into(),
    };
    tmux.create_session(
        &target.session,
        116,
        36,
        root.path().to_str().unwrap(),
        &[
            ("CODEX_HOME".into(), codex_home.display().to_string()),
            ("HOME".into(), home.display().to_string()),
            ("PATH".into(), path.into_string().unwrap()),
        ],
    )
    .await
    .unwrap();
    let instance = tmux.session_instance_id(&target.session).await.unwrap();
    let scope_key = home.join("scope-key");
    NativeFixture {
        tmux,
        target,
        instance,
        model,
        home,
        scope_key,
        _cleanup,
        _root: root,
        server,
    }
}

struct NativeFixture {
    tmux: Arc<SessionManager>,
    target: SessionRef,
    instance: String,
    model: Arc<Model>,
    home: PathBuf,
    scope_key: PathBuf,
    _cleanup: KillServer,
    _root: tempfile::TempDir,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for NativeFixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl NativeFixture {
    fn service(&self) -> (Arc<CodexProvider>, CodingAgentEndpoint) {
        self.service_with_version(None)
    }

    fn service_with_version(
        &self,
        version: Option<String>,
    ) -> (Arc<CodexProvider>, CodingAgentEndpoint) {
        let host = Arc::new(
            CodexSessionHost {
                tmux: self.tmux.clone(),
                scope_key: Some(load_or_create_scope_key(&self.scope_key).unwrap()),
                version,
                runtimes_dir: None,
                event_producer: None,
            }
            .with_runtimes_dir(self.home.join("codex-runtimes")),
        );
        let provider = Arc::new(CodexProvider::new(host.clone()));
        let endpoint = CodingAgentEndpoint::new(
            &self.target.agent_id,
            self.tmux.clone(),
            mutation_scheduler(),
            [provider.clone() as Arc<dyn Provider>],
            host,
        )
        .unwrap();
        (provider, endpoint)
    }

    async fn manual_window(&self) -> nession_tmux::ops::NewWindowOutcome {
        let ops = self.tmux.tmux_dep().ops();
        let window = ops
            .new_window(&NewWindow {
                session_name: self.target.session.clone(),
                name: "manual-codex".into(),
                working_dir: self.home.display().to_string(),
                env: vec![],
                command: vec![],
            })
            .await
            .unwrap();
        ops.select_window(&window.window_id).await.unwrap();
        // The official standalone archive lacks the separate daemon package.
        ops.send_literal_line(
            &self.target.session,
            "./bin/codex --no-daemon --no-alt-screen",
        )
        .await
        .unwrap();
        window
    }
}

#[tokio::test]
#[ignore = "requires a digest-verified official Codex binary in NESSION_TEST_CODEX_BIN"]
async fn native_codex_manual_discovery_survives_service_recreation() {
    let fixture = native_fixture().await;
    let ops = fixture.tmux.tmux_dep().ops();
    let status = |endpoint: CodingAgentEndpoint| {
        let ops = fixture.tmux.tmux_dep().ops();
        let session = fixture.target.session.clone();
        let args = StatusArguments {
            agent_id: fixture.target.agent_id.clone(),
            session: fixture.target.session.clone(),
            provider_id: Some("codex".into()),
        };
        async move {
            let observed = tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    let result = endpoint.status(args.clone()).await.unwrap();
                    if let Discovery::Present { observation } = &result[0].discovery {
                        return (**observation).clone();
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await;
            if observed.is_err() {
                // The screen belongs only to the credential-free fixture.
                let screen = ops
                    .capture_pane(&session, 15)
                    .await
                    .unwrap()
                    .unwrap_or_default();
                let text = String::from_utf8_lossy(&screen);
                let bounded: String = text.chars().take(1000).collect();
                panic!("manual Codex process evidence missing: {bounded}");
            }
            observed.unwrap()
        }
    };
    let first = fixture.manual_window().await;
    let before = status(fixture.service().1).await;
    let after = status(fixture.service().1).await;
    assert_eq!(before.runtime_ref, after.runtime_ref);
    assert_eq!(
        after.process,
        nession_coding_agent::ProcessPresence::Running
    );
    assert_eq!(
        after.source,
        nession_coding_agent::ObservationSource::ProcessProbe
    );
    assert_eq!(after.activity, RuntimeActivity::Unknown);
    assert_eq!(after.binding, Binding::Unbound);
    let (_, endpoint) = fixture.service();
    let submit = |runtime: &RuntimeRef, request: &str| SubmitArguments {
        agent_id: fixture.target.agent_id.clone(),
        session: fixture.target.session.clone(),
        expected_session_instance_id: fixture.instance.clone(),
        provider_id: "codex".into(),
        runtime_instance_id: runtime.runtime_instance_id.clone(),
        expected_conversation_ref: None,
        operation_request_id: request.into(),
        prompt: "MUST-REFUSE".into(),
    };
    // Exit through the common endpoint reaches the adapter's specific
    // refusal. Submit is also fenced by the common unknown-activity guard.
    assert_eq!(
        endpoint
            .exit(ExitArguments {
                agent_id: fixture.target.agent_id.clone(),
                session: fixture.target.session.clone(),
                expected_session_instance_id: fixture.instance.clone(),
                provider_id: "codex".into(),
                runtime_instance_id: after.runtime_ref.runtime_instance_id.clone(),
                expected_conversation_ref: None,
                operation_request_id: "manual-exit".into(),
            })
            .await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(fixture.tmux.list_panes().await.unwrap().len(), 2);
    let native_pid = |root, pane: &str, runtime: &RuntimeRef| {
        ProcessTable::observe()
            .unwrap()
            .pane_executables(root)
            .unwrap()
            .into_iter()
            .find(|process| {
                runtime_reference(
                    &fixture.target,
                    &fixture.instance,
                    pane,
                    process.pid,
                    process.start,
                ) == *runtime
            })
            .unwrap()
            .pid
    };
    let old_pid = native_pid(first.pane_pid.unwrap(), &first.pane_id, &before.runtime_ref);
    ops.kill_window(&first.window_id).await.unwrap();
    let replacement = fixture.manual_window().await;
    let current = status(fixture.service().1).await;
    assert_ne!(current.runtime_ref, before.runtime_ref);
    assert_eq!(
        endpoint.submit(submit(&before.runtime_ref, "stale")).await,
        Err(Refusal::Conflict)
    );
    assert_eq!(fixture.tmux.list_panes().await.unwrap().len(), 2);
    let replacement_pid = native_pid(
        replacement.pane_pid.unwrap(),
        &replacement.pane_id,
        &current.runtime_ref,
    );
    println!("native-process os={} session_instance={} old_pane={} old_pid={} old_ref={} replacement_pane={} replacement_pid={} replacement_ref={}",
        std::env::consts::OS, fixture.instance, first.pane_id, old_pid, before.runtime_ref.runtime_instance_id,
        replacement.pane_id, replacement_pid, current.runtime_ref.runtime_instance_id);
}

#[tokio::test]
#[ignore = "requires a digest-verified official Codex binary in NESSION_TEST_CODEX_BIN"]
async fn native_codex_pending_enter_reconciles_writer_claim() {
    let fixture = native_fixture().await;
    let config_path = fixture.home.join("codex/config.toml");
    let config = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(
        &config_path,
        config.replace(
            "check_for_update_on_startup = false",
            "check_for_update_on_startup = true",
        ),
    )
    .unwrap();
    // Delay only the isolated fixture's Remote TUI startup beyond Enter's
    // handshake budget. Both the server and TUI still run real Codex.
    let binary = fixture.home.join("bin/codex");
    std::fs::rename(&binary, fixture.home.join("bin/real-codex")).unwrap();
    std::fs::write(
        &binary,
        "#!/bin/sh\nfixture_bin=$(dirname \"$0\")\nif [ \"$1\" = -c ]; then\n  while [ ! -f \"$fixture_bin/release-tui\" ]; do sleep 0.1; done\nfi\nexec \"$fixture_bin/real-codex\" \"$@\"\n",
    ).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let target = &fixture.target;
    let (_, wrong_version) = fixture.service_with_version(Some("0.0.0".into()));
    let arguments = EnterArguments {
        agent_id: target.agent_id.clone(),
        session: target.session.clone(),
        expected_session_instance_id: fixture.instance.clone(),
        provider_id: "codex".into(),
        operation_request_id: "wrong-version".into(),
        mode: EnterAction::New,
        conversation_ref: None,
        control_transport: None,
    };
    assert_eq!(
        wrong_version.enter(arguments).await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(fixture.tmux.list_panes().await.unwrap().len(), 1);
    let (_, endpoint) = fixture.service();
    let enter = endpoint
        .enter(EnterArguments {
            agent_id: target.agent_id.clone(),
            session: target.session.clone(),
            expected_session_instance_id: fixture.instance.clone(),
            provider_id: "codex".into(),
            operation_request_id: "delayed-enter".into(),
            mode: EnterAction::New,
            conversation_ref: None,
            control_transport: None,
        })
        .await
        .unwrap();
    assert_eq!(enter, EnterOutcome::Pending);
    std::fs::write(fixture.home.join("bin/release-tui"), b"").unwrap();
    let observed = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let status = endpoint
                .status(StatusArguments {
                    agent_id: target.agent_id.clone(),
                    session: target.session.clone(),
                    provider_id: Some("codex".into()),
                })
                .await
                .unwrap();
            if let Discovery::Present { observation } = &status[0].discovery {
                if matches!(observation.binding, Binding::Verified { .. })
                    && observation.activity == RuntimeActivity::Idle
                {
                    break (**observation).clone();
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("delayed native binding");
    let Binding::Verified { conversation_ref } = observed.binding else {
        unreachable!()
    };
    let observed_runtime = observed.runtime_ref;
    let submit = SubmitArguments {
        agent_id: target.agent_id.clone(),
        session: target.session.clone(),
        expected_session_instance_id: fixture.instance.clone(),
        provider_id: "codex".into(),
        runtime_instance_id: observed_runtime.runtime_instance_id.clone(),
        expected_conversation_ref: Some(conversation_ref.clone()),
        operation_request_id: "delayed-submit".into(),
        prompt: "RPC-5543".into(),
    };
    let mut wrong = submit.clone();
    wrong.operation_request_id = "wrong-thread".into();
    wrong
        .expected_conversation_ref
        .as_mut()
        .unwrap()
        .provider_conversation_id = "wrong".into();
    assert_eq!(endpoint.submit(wrong).await, Err(Refusal::Conflict));
    let mut stale = submit.clone();
    stale.operation_request_id = "stale-runtime".into();
    stale.runtime_instance_id = "superseded".into();
    assert_eq!(endpoint.submit(stale).await, Err(Refusal::Conflict));
    assert!(matches!(
        endpoint.submit(submit).await.unwrap(),
        SubmitOutcome::Accepted { .. }
    ));
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let page = endpoint.messages(MessagesArguments {
                agent_id: target.agent_id.clone(),
                conversation_ref: conversation_ref.clone(),
                cursor: None,
                limit: None,
            }).await;
            match page {
                Ok(page) if page.items.iter().flat_map(|item| &item.blocks).any(
                    |block| matches!(block, MessageBlock::Text { text } if text == "RPC-4950-REPLY"),
                ) => break,
                Ok(_) | Err(Refusal::NotFound | Refusal::BackendError) => {}
                Err(error) => panic!("native readback refused: {error}"),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("native reply readback");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let status = endpoint
                .status(StatusArguments {
                    agent_id: target.agent_id.clone(),
                    session: target.session.clone(),
                    provider_id: Some("codex".into()),
                })
                .await
                .unwrap();
            if let Discovery::Present { observation } = &status[0].discovery {
                if observation.runtime_ref == observed_runtime
                    && observation.activity == RuntimeActivity::Idle
                    && observation.binding
                        == (Binding::Verified {
                            conversation_ref: conversation_ref.clone(),
                        })
                {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("native status returns to idle with the same conversation");
    println!(
        "native-process os={} session_instance={} runtime_instance={} conversation={} enter=pending binding=verified submit=accepted reply=RPC-4950-REPLY activity=idle",
        std::env::consts::OS,
        fixture.instance,
        observed_runtime.runtime_instance_id,
        conversation_ref.provider_conversation_id,
    );
}

#[tokio::test]
#[ignore = "requires a digest-verified official Codex binary in NESSION_TEST_CODEX_BIN"]
async fn native_codex_tui_rpc_roundtrip_refuses_busy_and_resumes() {
    let fixture = native_fixture().await;
    let NativeFixture {
        tmux,
        target,
        instance,
        model,
        ..
    } = &fixture;
    let (provider, endpoint) = fixture.service();
    let providers = endpoint
        .providers(ProvidersArguments {
            agent_id: target.agent_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].provider_id, "codex");
    let status_args = |provider_id: &str| StatusArguments {
        agent_id: target.agent_id.clone(),
        session: target.session.clone(),
        provider_id: Some(provider_id.into()),
    };
    let discovered = endpoint.status(status_args("codex")).await.unwrap();
    assert!(matches!(discovered.as_slice(), [status] if status.discovery == Discovery::Absent));
    assert!(matches!(
        endpoint.status(status_args("unknown-provider")).await,
        Err(Refusal::NotFound)
    ));
    let enter_arguments =
        |request: &str, conversation_ref: Option<nession_coding_agent::ConversationRef>| {
            EnterArguments {
                agent_id: target.agent_id.clone(),
                session: target.session.clone(),
                expected_session_instance_id: instance.clone(),
                provider_id: "codex".into(),
                operation_request_id: request.into(),
                mode: if conversation_ref.is_some() {
                    EnterAction::Resume
                } else {
                    EnterAction::New
                },
                conversation_ref,
                control_transport: None,
            }
        };
    let exit_arguments = |request: &str, guard: &GuardedRuntime| ExitArguments {
        agent_id: target.agent_id.clone(),
        session: target.session.clone(),
        expected_session_instance_id: instance.clone(),
        provider_id: "codex".into(),
        runtime_instance_id: guard.runtime_ref.runtime_instance_id.clone(),
        expected_conversation_ref: guard.expected_conversation_ref.clone(),
        operation_request_id: request.into(),
    };
    let started = endpoint
        .enter(enter_arguments("first", None))
        .await
        .unwrap();
    let (runtime, conversation) = match started {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(conversation),
        } => (runtime_ref, conversation),
        other => panic!("expected a bound Codex Remote TUI, got {other:?}"),
    };
    let guard = GuardedRuntime {
        runtime_ref: *runtime,
        expected_conversation_ref: Some(conversation.clone()),
    };
    let ops = tmux.tmux_dep().ops();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if ops
                .capture_pane(&target.session, 40)
                .await
                .unwrap()
                .is_some_and(|bytes| String::from_utf8_lossy(&bytes).contains("gpt-5"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("native composer ready");
    ops.send_literal_line(&target.session, "TUI-4950")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), model.received_tui.notified())
        .await
        .expect("TUI prompt reached the loopback model");
    let active = observation(provider.as_ref(), target).await;
    assert_eq!(active.activity, RuntimeActivity::Busy, "{active:?}");
    assert_eq!(
        provider.submit(&guard, "MUST-REFUSE").await,
        SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Conflict
        }
    );
    let submit_args = |request_id: &str, prompt: &str| SubmitArguments {
        agent_id: target.agent_id.clone(),
        session: target.session.clone(),
        expected_session_instance_id: instance.clone(),
        provider_id: "codex".into(),
        runtime_instance_id: guard.runtime_ref.runtime_instance_id.clone(),
        expected_conversation_ref: Some(conversation.clone()),
        operation_request_id: request_id.into(),
        prompt: prompt.into(),
    };
    assert_eq!(
        endpoint
            .submit(submit_args("busy-test", "MUST-REFUSE"))
            .await,
        Err(Refusal::Conflict)
    );
    assert_eq!(
        endpoint.exit(exit_arguments("busy-exit", &guard)).await,
        Err(Refusal::Conflict)
    );
    model.release_tui.notify_one();

    if !wait_for_idle(provider.as_ref(), target).await {
        let snapshot = observation(provider.as_ref(), target).await;
        let screen = ops
            .capture_pane(&target.session, 40)
            .await
            .unwrap()
            .unwrap_or_default();
        panic!(
            "Turn did not finish ({:?}): {}",
            snapshot.activity,
            String::from_utf8_lossy(&screen)
        );
    }
    let mut foreign = submit_args("foreign-agent", "MUST-REFUSE");
    foreign.agent_id = "foreign-agent".into();
    assert_eq!(endpoint.submit(foreign).await, Err(Refusal::Forbidden));
    let mut stale = submit_args("stale-session", "MUST-REFUSE");
    stale.expected_session_instance_id = "previous-incarnation".into();
    assert_eq!(endpoint.submit(stale).await, Err(Refusal::Conflict));
    let mut wrong_thread = submit_args("wrong-thread", "MUST-REFUSE");
    wrong_thread
        .expected_conversation_ref
        .as_mut()
        .unwrap()
        .provider_conversation_id = "different-thread".into();
    assert_eq!(endpoint.submit(wrong_thread).await, Err(Refusal::Conflict));
    assert!(matches!(
        endpoint.submit(submit_args("idle-test", "RPC-4950")).await,
        Ok(SubmitOutcome::Accepted {
            native_turn_ref: Some(_),
            ..
        })
    ));
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let screen = ops
                .capture_pane(&target.session, 40)
                .await
                .unwrap()
                .unwrap_or_default();
            if String::from_utf8_lossy(&screen).contains("RPC-4950-REPLY") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("RPC reply visible in the same native TUI");

    let recreated_host = CodexSessionHost::new(
        fixture.tmux.clone(),
        Some(load_or_create_scope_key(&fixture.scope_key).unwrap()),
    );
    assert_eq!(
        recreated_host.verify_unowned(&conversation).await,
        Err(Refusal::Conflict)
    );
    let messages = provider.messages(&conversation).await.unwrap();
    let text: Vec<_> = messages
        .items
        .iter()
        .flat_map(|item| item.blocks.iter())
        .filter_map(|block| match block {
            MessageBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.contains(&"TUI-4950-REPLY"), "{text:?}");
    assert!(text.contains(&"RPC-4950-REPLY"), "{text:?}");
    assert!(!text.contains(&"MUST-REFUSE"), "{text:?}");

    assert!(wait_for_idle(provider.as_ref(), target).await);
    let cancel_id = match endpoint
        .submit(submit_args("cancel-start", "CANCEL-4950"))
        .await
        .unwrap()
    {
        SubmitOutcome::Accepted {
            native_turn_ref: Some(id),
            ..
        } => id,
        outcome => panic!("expected the cancellable native turn, got {outcome:?}"),
    };
    tokio::time::timeout(Duration::from_secs(8), model.received_cancel.notified())
        .await
        .expect("cancellable prompt reached the loopback model");
    let cancel_args = |request_id: &str, turn_id: String| CancelArguments {
        agent_id: target.agent_id.clone(),
        session: target.session.clone(),
        expected_session_instance_id: instance.clone(),
        provider_id: "codex".into(),
        runtime_instance_id: guard.runtime_ref.runtime_instance_id.clone(),
        expected_conversation_ref: Some(conversation.clone()),
        operation_request_id: request_id.into(),
        expected_native_turn_ref: Some(turn_id),
    };
    assert_eq!(
        endpoint
            .cancel(cancel_args("wrong-turn", "different-turn".into()))
            .await,
        Err(Refusal::Conflict)
    );
    assert_eq!(
        endpoint.cancel(cancel_args("cancel-turn", cancel_id)).await,
        Ok(CancelOutcome::Requested)
    );
    assert!(wait_for_idle(provider.as_ref(), target).await);
    model.release_cancel.notify_one();
    assert_eq!(
        endpoint
            .exit(exit_arguments("exit-first", &guard))
            .await
            .unwrap(),
        ExitOutcome::Exited
    );
    assert_eq!(
        tmux.session_instance_id(&target.session).await.unwrap(),
        *instance
    );
    let panes = tmux.list_panes().await.unwrap();
    assert!(panes.iter().any(|pane| pane.session_name == target.session
        && pane.window_active
        && pane.pane_active
        && !pane.window_name.starts_with("nession-codex")));
    assert!(panes
        .iter()
        .all(|pane| !pane.window_name.starts_with("nession-codex")));
    let (recreated, endpoint) = fixture.service();
    let inventory_args = |cursor| ConversationsArguments {
        agent_id: target.agent_id.clone(),
        provider_id: "codex".into(),
        session: None,
        storage_scope_id: Some(conversation.scope.storage_scope_id.clone()),
        cwd: None,
        cursor,
        limit: Some(1),
    };
    assert_eq!(
        endpoint
            .conversations(inventory_args(None))
            .await
            .unwrap()
            .items[0]
            .conversation_ref,
        conversation
    );
    let historical = endpoint
        .messages(MessagesArguments {
            agent_id: target.agent_id.clone(),
            conversation_ref: conversation.clone(),
            cursor: None,
            limit: Some(1),
        })
        .await
        .unwrap();
    assert_eq!(historical.conversation.conversation_ref, conversation);
    assert!(historical.next_cursor.is_some());
    let saved_cli = fixture.home.join("bin/disabled-codex");
    let cli = fixture.home.join("bin/codex");
    std::fs::rename(&cli, &saved_cli).unwrap();
    let original_path = ops
        .inherited_environment(&target.session, "PATH")
        .await
        .unwrap()
        .unwrap();
    ops.set_environment(
        &target.session,
        "PATH",
        fixture.home.join("bin").to_str().unwrap(),
    )
    .await
    .unwrap();
    assert!(matches!(
        endpoint
            .enter(enter_arguments("binary-missing", None))
            .await,
        Err(Refusal::NotFound)
    ));
    assert!(endpoint
        .messages(MessagesArguments {
            agent_id: target.agent_id.clone(),
            conversation_ref: conversation.clone(),
            cursor: None,
            limit: Some(1),
        })
        .await
        .is_ok());
    std::fs::rename(saved_cli, cli).unwrap();
    ops.set_environment(&target.session, "PATH", &original_path)
        .await
        .unwrap();

    let second = match endpoint
        .enter(enter_arguments("second", None))
        .await
        .unwrap()
    {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(reference),
        } => GuardedRuntime {
            runtime_ref: *runtime_ref,
            expected_conversation_ref: Some(reference),
        },
        result => panic!("second native conversation missing: {result:?}"),
    };
    assert_ne!(
        second.expected_conversation_ref.as_ref(),
        Some(&conversation)
    );
    assert!(wait_for_idle(recreated.as_ref(), target).await);
    assert!(matches!(
        recreated.submit(&second, "SECOND-CONVERSATION").await,
        SubmitOutcome::Accepted { .. }
    ));
    assert!(wait_for_idle(recreated.as_ref(), target).await);
    assert_eq!(
        endpoint
            .exit(exit_arguments("exit-second", &second))
            .await
            .unwrap(),
        ExitOutcome::Exited
    );
    let first_page = endpoint.conversations(inventory_args(None)).await.unwrap();
    let second_page = endpoint
        .conversations(inventory_args(first_page.next_cursor))
        .await
        .unwrap();
    assert_eq!(first_page.items.len(), 1);
    assert_eq!(second_page.items.len(), 1);
    assert_ne!(
        first_page.items[0].conversation_ref,
        second_page.items[0].conversation_ref
    );
    assert!(second_page.next_cursor.is_none());

    assert!(matches!(
        endpoint
            .enter(enter_arguments("resume-first", Some(conversation.clone())))
            .await
            .unwrap(),
        EnterOutcome::Entered { .. }
    ));
    let resumed = observation(recreated.as_ref(), target).await;
    assert_ne!(resumed.runtime_ref, guard.runtime_ref);
    assert_eq!(
        resumed.binding,
        Binding::Verified {
            conversation_ref: conversation
        }
    );
}

#[tokio::test]
async fn codex_scope_is_stable_after_recreation_and_rejects_cross_agent_replay() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let key_path = root.join("scope-key");
    let host = || {
        CodexSessionHost::new(
            Arc::new(SessionManager::new()),
            Some(load_or_create_scope_key(&key_path).unwrap()),
        )
    };
    let scope = host().scope_for("agent-one", &root).unwrap();
    assert_eq!(scope, host().scope_for("agent-one", &root).unwrap());
    assert_eq!(host().history_root(&scope).await, Ok(root));
    let mut foreign = scope.clone();
    foreign.agent_id = "agent-two".into();
    assert_eq!(host().history_root(&foreign).await, Err(Refusal::Forbidden));
    let mut tampered = scope;
    tampered.storage_scope_id.push('a');
    assert_eq!(
        host().history_root(&tampered).await,
        Err(Refusal::Forbidden)
    );
}

#[test]
fn codex_lookup_uses_supplied_path_without_running_version_probe() {
    use std::os::unix::fs::PermissionsExt;
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let binary = root.join("codex");
    assert!(resolve_codex(OsStr::new("."), &root).is_none());
    std::fs::write(&binary, "#!/bin/sh\nprintf 'codex-cli 99.9.9\\n'\n").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(resolve_codex(OsStr::new("."), &root), Some(binary));
}

#[test]
fn codex_executable_classifier_accepts_known_names_and_rejects_helpers() {
    for allowed in [
        "/opt/homebrew/bin/codex",
        "/usr/local/bin/codex.exe",
        "/opt/codex/codex-real",
        "/opt/codex/codex-cli",
        "/vendor/codex-x86_64-unknown-linux-musl",
        "/vendor/codex-aarch64-unknown-linux-musl",
        "/vendor/codex-aarch64-apple-darwin",
        "/vendor/codex-x86_64-apple-darwin",
    ] {
        assert!(
            is_codex_executable(Path::new(allowed)),
            "expected allowed: {allowed}"
        );
    }
    for rejected in [
        "/vendor/codex-code-mode-host",
        "/vendor/rg",
        "/vendor/codex-helper",
        "/vendor/codex-sandbox",
        "/usr/bin/node",
    ] {
        assert!(
            !is_codex_executable(Path::new(rejected)),
            "expected rejected: {rejected}"
        );
    }
}

#[tokio::test]
async fn codex_persisted_runtime_verification_and_stale_socket_cleanup() {
    let tmp = tempfile::Builder::new()
        .prefix("nession-codex-persist-")
        .tempdir_in("/tmp")
        .unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let home = base.join("home");
    let codex_home = base.join("codex");
    let runtimes_dir = base.join("runtimes");
    for d in [&home, &codex_home, &runtimes_dir] {
        std::fs::create_dir_all(d).unwrap();
    }

    let cmd = TmuxCmd::new("tmux", base.join("t.sock"));
    let _cleanup = KillServer(cmd.clone());
    let mut tmux = SessionManager::new();
    tmux.with_tmux_cmd(cmd);
    let tmux = Arc::new(tmux);
    let session = SessionRef {
        agent_id: "agent-persist".into(),
        session: "codex-persist".into(),
    };
    tmux.create_session(
        &session.session,
        100,
        30,
        base.to_str().unwrap(),
        &[
            ("HOME".into(), home.display().to_string()),
            ("CODEX_HOME".into(), codex_home.display().to_string()),
        ],
    )
    .await
    .unwrap();
    let instance = tmux.session_instance_id(&session.session).await.unwrap();
    let scope_key = load_or_create_scope_key(&base.join("scope-key")).unwrap();
    let host = Arc::new(
        CodexSessionHost::new(tmux.clone(), Some(scope_key))
            .with_runtimes_dir(runtimes_dir.clone()),
    );
    let (native_id, _, panes) = host.native_session(&session).await.unwrap();
    let anchor = window_of(&panes[0]).unwrap();
    let scope = host.scope_for(&session.agent_id, &codex_home).unwrap();
    let sock = runtime_state::socket_path_in(&runtimes_dir, &session.session, &instance).unwrap();
    let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    runtime_state::tighten_socket_permissions(&runtimes_dir, &sock).unwrap();

    // Launch a harmless live tmux window to stand in for the App Server window.
    let launched = tmux
        .tmux_dep()
        .ops()
        .new_window(&NewWindow {
            session_name: native_id.clone(),
            name: "stub-server".into(),
            working_dir: base.display().to_string(),
            env: vec![],
            command: vec!["sleep".into(), "60".into()],
        })
        .await
        .unwrap();
    let server = Window {
        id: launched.window_id,
        pane: launched.pane_id,
        pid: launched.pane_pid.unwrap(),
        start: process_start(launched.pane_pid.unwrap()).unwrap(),
    };
    tmux.tmux_dep()
        .ops()
        .set_option(&native_id, RUNTIME_OPTION, &window_marker(&server))
        .await
        .unwrap();

    let mut rec = CodexRuntimeRecord {
        schema_version: runtime_state::SCHEMA_VERSION,
        session: session.clone(),
        session_instance_id: instance.clone(),
        native_session_id: native_id.clone(),
        anchor,
        cwd: base.display().to_string(),
        binary: PathBuf::from("/usr/bin/codex"),
        scope,
        socket_path: sock.clone(),
        server: server.clone(),
        tui: None,
        thread_id: Some("thread-1".into()),
        claimed: false,
        recorded_at_ms: 1,
    };
    runtime_state::write_record(&runtimes_dir, &rec).unwrap();

    // Valid live record verifies true.
    assert!(host.verify_persisted_runtime(&rec).await.unwrap());

    // Wrong start time fails closed.
    let mut bad_start = rec.clone();
    bad_start.server.start.1 += 1;
    assert!(!host.verify_persisted_runtime(&bad_start).await.unwrap());

    // Wrong marker fails closed.
    tmux.tmux_dep()
        .ops()
        .set_option(&native_id, RUNTIME_OPTION, "released")
        .await
        .unwrap();
    assert!(!host.verify_persisted_runtime(&rec).await.unwrap());

    // Restore marker, kill window, verify false and cleanup removes record + dead socket.
    tmux.tmux_dep()
        .ops()
        .set_option(&native_id, RUNTIME_OPTION, &window_marker(&server))
        .await
        .unwrap();
    drop(_listener);
    tmux.tmux_dep().ops().kill_window(&server.id).await.unwrap();
    rec.server = server;
    runtime_state::write_record(&runtimes_dir, &rec).unwrap();
    let provider = CodexProvider::new(host);
    assert_eq!(provider.cleanup_stale_runtimes().await, 1);
    assert!(!sock.exists());
    assert!(runtime_state::list_records_in(&runtimes_dir).is_empty());

    let _ = tmux.kill_session(&session.session).await;
}

#[tokio::test]
#[ignore = "requires a digest-verified official Codex binary in NESSION_TEST_CODEX_BIN"]
async fn native_codex_reattaches_after_service_recreation_and_cleans_socket_on_exit() {
    use nession_coding_agent::RuntimeControlMode;

    let fixture = native_fixture().await;
    let target = &fixture.target;
    let instance = &fixture.instance;
    let runtimes_dir = fixture.home.join("codex-runtimes");

    let (provider1, endpoint1) = fixture.service();
    let entered = endpoint1
        .enter(EnterArguments {
            agent_id: target.agent_id.clone(),
            session: target.session.clone(),
            expected_session_instance_id: instance.clone(),
            provider_id: "codex".into(),
            mode: EnterAction::New,
            conversation_ref: None,
            operation_request_id: "reattach-enter".into(),
            control_transport: None,
        })
        .await
        .expect("enter native codex");
    let (runtime_ref, conversation) = match entered {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(conv),
        } => (*runtime_ref, conv),
        other => panic!("expected Entered, got {other:?}"),
    };
    let record = runtime_state::read_record(&runtimes_dir, target, instance)
        .expect("persisted codex runtime record");
    assert!(
        runtime_state::verify_socket_file(&runtimes_dir, &record.socket_path),
        "persisted Codex socket (or verified single-hop daemon symlink target) must be owner-only 0600 inside 0700 dir"
    );
    assert!(wait_for_idle(provider1.as_ref(), target).await);

    // Drop the original provider/endpoint to simulate an Agent restart.
    drop(endpoint1);
    drop(provider1);

    let (provider2, endpoint2) = fixture.service();
    let obs = observation(provider2.as_ref(), target).await;
    assert_eq!(
        obs.control_mode,
        Some(RuntimeControlMode::NativeManaged),
        "restarted Agent must reattach to surviving Codex App Server"
    );
    assert_eq!(obs.runtime_ref, runtime_ref);
    assert_eq!(
        obs.binding,
        Binding::Verified {
            conversation_ref: conversation.clone()
        }
    );

    assert!(matches!(
        endpoint2
            .submit(SubmitArguments {
                agent_id: target.agent_id.clone(),
                session: target.session.clone(),
                expected_session_instance_id: instance.clone(),
                provider_id: "codex".into(),
                runtime_instance_id: runtime_ref.runtime_instance_id.clone(),
                expected_conversation_ref: Some(conversation.clone()),
                operation_request_id: "reattach-submit".into(),
                prompt: "AFTER-RESTART-4950".into(),
            })
            .await
            .expect("submit after restart"),
        SubmitOutcome::Accepted { .. }
    ));
    assert!(wait_for_idle(provider2.as_ref(), target).await);
    assert_eq!(
        endpoint2
            .exit(ExitArguments {
                agent_id: target.agent_id.clone(),
                session: target.session.clone(),
                expected_session_instance_id: instance.clone(),
                provider_id: "codex".into(),
                runtime_instance_id: runtime_ref.runtime_instance_id.clone(),
                expected_conversation_ref: Some(conversation),
                operation_request_id: "reattach-exit".into(),
            })
            .await
            .expect("exit after restart"),
        ExitOutcome::Exited
    );
    assert!(!record.socket_path.exists());
    assert!(runtime_state::read_record(&runtimes_dir, target, instance).is_none());
}
