use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use axum::{body::Bytes, extract::State, http::header, routing::post, Router};
use nession_coding_agent::{
    Binding, Discovery, Endpoint, EnterMode, EnterOutcome, ExitOutcome, GuardedRuntime,
    MessageBlock, RuntimeActivity, SessionRef, SubmitOutcome,
};
use serde_json::{json, Value};
use tokio::{net::TcpListener, sync::Notify};

use super::*;
use crate::{coding_agent::CodingAgentEndpoint, execution::mutation_scheduler, tmux::cmd::TmuxCmd};
use nession_coding_agent::protocol::submit::v1::SubmitArguments;

#[derive(Default)]
struct Model {
    hold_tui: AtomicBool,
    received_tui: Notify,
    release_tui: Notify,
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

#[tokio::test]
#[ignore = "requires a digest-verified Codex 0.173.0 binary in NESSION_TEST_CODEX_BIN"]
async fn native_codex_tui_rpc_roundtrip_refuses_busy_and_resumes() {
    let binary = PathBuf::from(std::env::var_os("NESSION_TEST_CODEX_BIN").expect("pinned binary"));
    let root = tempfile::Builder::new()
        .prefix("nession-test-tmux.codex-")
        .tempdir_in("/tmp")
        .unwrap();
    let codex_home = root.path().join("codex");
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
            ("HOME".into(), root.path().display().to_string()),
        ],
    )
    .await
    .unwrap();
    let instance = tmux.session_instance_id(&target.session).await.unwrap();
    let host = Arc::new(CodexSessionHost {
        tmux: tmux.clone(),
        binary: Some(binary),
    });
    let provider = Arc::new(CodexProvider::new(host, true));
    let endpoint = CodingAgentEndpoint::new(
        &target.agent_id,
        tmux.clone(),
        mutation_scheduler(),
        [provider.clone() as Arc<dyn Provider>],
    )
    .unwrap();
    let mut enter = EnterTarget {
        session: target.clone(),
        expected_session_instance_id: instance.clone(),
        provider_id: "codex".into(),
        mode: EnterMode::New,
    };
    let started = provider.enter(&enter).await.unwrap();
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
    let active = observation(provider.as_ref(), &target).await;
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
    model.release_tui.notify_one();

    let idle = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if observation(provider.as_ref(), &target).await.activity == RuntimeActivity::Idle {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    if idle.is_err() {
        let snapshot = observation(provider.as_ref(), &target).await;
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

    let inventory = provider.conversations(&conversation.scope).await.unwrap();
    assert_eq!(inventory.items.len(), 1);
    assert_eq!(inventory.items[0].conversation_ref, conversation);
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
    assert_eq!(provider.exit(&guard).await.unwrap(), ExitOutcome::Exited);
    assert_eq!(
        tmux.session_instance_id(&target.session).await.unwrap(),
        instance
    );
    let panes = tmux.list_panes().await.unwrap();
    assert!(panes.iter().any(|pane| pane.session_name == target.session
        && pane.window_active
        && pane.pane_active
        && !pane.window_name.starts_with("nession-codex")));
    assert!(
        provider.messages(&conversation).await.is_ok(),
        "history survives TUI exit"
    );
    enter.mode = EnterMode::Resume {
        conversation_ref: conversation.clone(),
    };
    assert!(matches!(
        provider.enter(&enter).await.unwrap(),
        EnterOutcome::Entered { .. }
    ));
    let resumed = observation(provider.as_ref(), &target).await;
    assert_eq!(resumed.runtime_ref, guard.runtime_ref);
    assert_eq!(
        resumed.binding,
        Binding::Verified {
            conversation_ref: conversation
        }
    );
    server.abort();
}
