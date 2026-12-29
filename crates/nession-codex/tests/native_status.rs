#![cfg(unix)]

use nession_codex::{native_activity, require_idle};
use nession_coding_agent::{Refusal, RuntimeActivity};
use serde_json::json;

#[test]
fn refuses_active_waiting_and_unknown_before_sending() {
    let active = json!({"type":"active","activeFlags":[]});
    let waiting = json!({"type":"active","activeFlags":["waitingOnApproval"]});
    assert_eq!(native_activity(&active), RuntimeActivity::Busy);
    assert_eq!(native_activity(&waiting), RuntimeActivity::Waiting);
    assert_eq!(require_idle(&active), Err(Refusal::Conflict));
    assert_eq!(require_idle(&waiting), Err(Refusal::Conflict));
    assert_eq!(
        require_idle(&json!({"type":"notLoaded"})),
        Err(Refusal::Unavailable)
    );
    assert_eq!(
        require_idle(&json!({"type":"newStatus"})),
        Err(Refusal::Unavailable)
    );
    assert_eq!(require_idle(&json!({"type":"idle"})), Ok(()));
}

#[test]
fn runtime_reference_fences_pid_reuse_and_session_recreation() {
    use nession_codex::runtime_reference;
    use nession_coding_agent::SessionRef;

    let target = SessionRef {
        agent_id: "agent".into(),
        session: "session".into(),
    };
    let observed = runtime_reference(&target, "session-instance", "%0", 42, (10, 50));
    assert_eq!(
        observed,
        runtime_reference(&target, "session-instance", "%0", 42, (10, 50))
    );
    assert_ne!(
        observed,
        runtime_reference(&target, "session-instance", "%0", 42, (10, 51))
    );
    assert_ne!(
        observed,
        runtime_reference(&target, "next-instance", "%0", 42, (10, 50))
    );
}

#[tokio::test]
async fn manual_codex_tui_refuses_unsupported_while_mismatched_refuses_conflict() {
    use std::path::PathBuf;
    use std::sync::Arc;

    use async_trait::async_trait;
    use nession_codex::{runtime_reference, CodexProvider, Host, LaunchContext, Window};
    use nession_coding_agent::{
        CancelTarget, CodingAgentService, ConversationRef, EnterTarget, GuardedRuntime,
        HistoryScope, HistoryScopeResolver, HistorySelector, MutationAuthority, Provider,
        RuntimeRef, SessionRef,
    };

    struct ManualCodexHost {
        observed: RuntimeRef,
    }

    #[async_trait]
    impl HistoryScopeResolver for ManualCodexHost {
        async fn resolve(
            &self,
            agent_id: &str,
            provider_id: &str,
            _: HistorySelector<'_>,
        ) -> Result<HistoryScope, Refusal> {
            Ok(HistoryScope {
                agent_id: agent_id.into(),
                provider_id: provider_id.into(),
                storage_scope_id: "codex-home".into(),
            })
        }
    }

    #[async_trait]
    impl Host for ManualCodexHost {
        async fn context(&self, _: &EnterTarget) -> Result<LaunchContext, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn discover(&self, _: &SessionRef) -> Result<Vec<RuntimeRef>, Refusal> {
            Ok(vec![self.observed.clone()])
        }
        async fn history_root(&self, _: &HistoryScope) -> Result<PathBuf, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn verify_unowned(&self, _: &ConversationRef) -> Result<(), Refusal> {
            Ok(())
        }
        async fn verify_writer(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }
        async fn claim_thread(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }
        async fn launch(
            &self,
            _: &LaunchContext,
            _: &str,
            _: Vec<String>,
        ) -> Result<Window, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn exists(&self, _: &LaunchContext, _: &Window) -> Result<bool, Refusal> {
            Ok(false)
        }
        async fn startup_screen(&self, _: &LaunchContext, _: &Window) -> Result<String, Refusal> {
            Ok(String::new())
        }
        async fn focus(&self, _: &LaunchContext, _: &Window) -> Result<(), Refusal> {
            Ok(())
        }
        async fn close(&self, _: &LaunchContext, _: &Window) -> Result<(), Refusal> {
            Ok(())
        }
    }

    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "dev".into(),
    };
    let manual_ref = runtime_reference(&session, "inst-1", "%1", 77, (100, 1));
    let host = Arc::new(ManualCodexHost {
        observed: manual_ref.clone(),
    });
    let provider = Arc::new(CodexProvider::new(host.clone()));
    let service =
        CodingAgentService::new("agent-1", [provider as Arc<dyn Provider>], host).unwrap();
    let authority = MutationAuthority {
        caller: "operator",
        session: &session,
        instance: "inst-1",
    };

    let matching = GuardedRuntime {
        runtime_ref: manual_ref.clone(),
        expected_conversation_ref: None,
    };
    assert_eq!(
        service
            .submit(&authority, &matching, "codex-sub", "hi")
            .await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(
        service
            .cancel(
                &authority,
                &CancelTarget {
                    target: matching.clone(),
                    expected_native_turn_ref: None,
                },
                "codex-cancel",
            )
            .await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(
        service.exit(&authority, &matching, "codex-exit").await,
        Err(Refusal::Unsupported)
    );

    let mut mismatched = matching;
    mismatched.runtime_ref.runtime_instance_id = "stale-ref".into();
    assert_eq!(
        service
            .submit(&authority, &mismatched, "codex-stale", "hi")
            .await,
        Err(Refusal::Conflict)
    );
}

#[tokio::test]
async fn newly_entered_empty_live_conversation_returns_empty_baseline_and_preserves_fail_closed_not_found(
) {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    use async_trait::async_trait;
    use futures_util::{SinkExt, StreamExt};
    use nession_codex::{CodexProvider, Host, LaunchContext, Window};
    use nession_coding_agent::{
        Completeness, ConversationRef, Discovery, EnterMode, EnterOutcome, EnterTarget,
        HistoryScope, MessageBlock, MessageKind, Provider, RuntimeRef, SessionRef,
    };
    use tokio::net::UnixListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    const LIVE_THREAD_ID: &str = "01a2a1ec-fb78-77f0-bd87-9173eade338c";
    const UNKNOWN_THREAD_ID: &str = "01a2a1ec-fb78-77f0-bd87-9173eade338d";

    struct LiveCodexHost {
        scope: HistoryScope,
        history_root: PathBuf,
        server_alive: AtomicBool,
        tui_alive: AtomicBool,
    }

    #[async_trait]
    impl Host for LiveCodexHost {
        async fn context(&self, target: &EnterTarget) -> Result<LaunchContext, Refusal> {
            Ok(LaunchContext {
                session: target.session.clone(),
                instance: target.expected_session_instance_id.clone(),
                native_session_id: "$1".into(),
                anchor: Window {
                    id: "@0".into(),
                    pane: "%0".into(),
                    pid: 100,
                    start: (1, 1),
                },
                cwd: "/workspace".into(),
                binary: PathBuf::from("codex"),
                scope: self.scope.clone(),
            })
        }

        async fn discover(&self, session: &SessionRef) -> Result<Vec<RuntimeRef>, Refusal> {
            if self.tui_alive.load(Ordering::Acquire) {
                Ok(vec![nession_codex::runtime_reference(
                    session,
                    "inst-1",
                    "%2",
                    202,
                    (10, 2),
                )])
            } else {
                Ok(Vec::new())
            }
        }

        async fn history_root(&self, _: &HistoryScope) -> Result<PathBuf, Refusal> {
            Ok(self.history_root.clone())
        }

        async fn verify_unowned(&self, _: &ConversationRef) -> Result<(), Refusal> {
            Ok(())
        }

        async fn verify_writer(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }

        async fn claim_thread(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }

        async fn launch(
            &self,
            _: &LaunchContext,
            name: &str,
            args: Vec<String>,
        ) -> Result<Window, Refusal> {
            if name == "nession-codex-runtime" {
                let listen = args
                    .iter()
                    .find_map(|arg| arg.strip_prefix("unix://"))
                    .expect("app-server unix socket arg")
                    .to_string();
                let listener = UnixListener::bind(&listen).expect("bind mock app-server socket");
                tokio::spawn(async move {
                    while let Ok((stream, _)) = listener.accept().await {
                        tokio::spawn(async move {
                            let Ok(mut ws) = accept_async(stream).await else {
                                return;
                            };
                            while let Some(Ok(Message::Text(text))) = ws.next().await {
                                let Ok(req) = serde_json::from_str::<serde_json::Value>(&text)
                                else {
                                    continue;
                                };
                                let Some(id) = req.get("id").and_then(serde_json::Value::as_u64)
                                else {
                                    continue;
                                };
                                let method = req.get("method").and_then(serde_json::Value::as_str);
                                let result = match method {
                                    Some("initialize") => json!({"serverInfo": {"name": "mock"}}),
                                    Some("thread/loaded/list") => {
                                        json!({"data": [LIVE_THREAD_ID], "nextCursor": null})
                                    }
                                    Some("thread/read") => json!({
                                        "thread": {
                                            "id": LIVE_THREAD_ID,
                                            "ephemeral": false,
                                            "status": {"type": "idle"}
                                        }
                                    }),
                                    _ => json!({}),
                                };
                                let _ = ws
                                    .send(Message::Text(
                                        json!({"id": id, "result": result}).to_string(),
                                    ))
                                    .await;
                            }
                        });
                    }
                });
                self.server_alive.store(true, Ordering::Release);
                Ok(Window {
                    id: "@1".into(),
                    pane: "%1".into(),
                    pid: 201,
                    start: (10, 1),
                })
            } else {
                self.tui_alive.store(true, Ordering::Release);
                Ok(Window {
                    id: "@2".into(),
                    pane: "%2".into(),
                    pid: 202,
                    start: (10, 2),
                })
            }
        }

        async fn exists(&self, _: &LaunchContext, window: &Window) -> Result<bool, Refusal> {
            Ok(match window.id.as_str() {
                "@1" => self.server_alive.load(Ordering::Acquire),
                "@2" => self.tui_alive.load(Ordering::Acquire),
                _ => false,
            })
        }

        async fn startup_screen(&self, _: &LaunchContext, _: &Window) -> Result<String, Refusal> {
            Ok(String::new())
        }

        async fn focus(&self, _: &LaunchContext, _: &Window) -> Result<(), Refusal> {
            Ok(())
        }

        async fn close(&self, _: &LaunchContext, window: &Window) -> Result<(), Refusal> {
            match window.id.as_str() {
                "@1" => self.server_alive.store(false, Ordering::Release),
                "@2" => self.tui_alive.store(false, Ordering::Release),
                _ => {}
            }
            Ok(())
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let history_root = tmp.path().canonicalize().unwrap();
    let scope = HistoryScope {
        agent_id: "agent-1".into(),
        provider_id: "codex".into(),
        storage_scope_id: "scope-live".into(),
    };
    let host = Arc::new(LiveCodexHost {
        scope: scope.clone(),
        history_root: history_root.clone(),
        server_alive: AtomicBool::new(false),
        tui_alive: AtomicBool::new(false),
    });
    let provider = CodexProvider::new(host.clone());
    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "live-empty".into(),
    };

    let outcome = provider
        .enter(&EnterTarget {
            session,
            expected_session_instance_id: "inst-1".into(),
            provider_id: "codex".into(),
            mode: EnterMode::New,
            control_transport: None,
        })
        .await
        .unwrap();
    let conv = match outcome {
        EnterOutcome::Entered {
            conversation_ref: Some(conv),
            ..
        } => conv,
        other => panic!("expected Entered with conversation_ref, got {other:?}"),
    };
    assert_eq!(conv.provider_conversation_id, LIVE_THREAD_ID);

    // Managed status reports control_mode = native_managed once verified.
    let live_session = SessionRef {
        agent_id: "agent-1".into(),
        session: "live-empty".into(),
    };
    match provider.status(&live_session).await.unwrap() {
        Discovery::Present { observation } => {
            assert_eq!(
                observation.control_mode,
                Some(nession_coding_agent::RuntimeControlMode::NativeManaged)
            );
            assert_eq!(
                observation.recovery_hint,
                Some(nession_coding_agent::RecoveryHint::None)
            );
        }
        other => panic!("expected Present managed observation, got {other:?}"),
    }

    // SC-01: Verified live conversation with no rollout file on disk yet returns empty baseline.
    let baseline = provider
        .messages(&conv)
        .await
        .unwrap_or_else(|err| panic!("expected empty baseline snapshot, got {err:?}"));
    assert!(baseline.items.is_empty());
    assert_eq!(baseline.completeness, Completeness::Pending);
    assert_eq!(baseline.conversation.conversation_ref, conv);
    assert_eq!(baseline.conversation.cwd.as_deref(), Some("/workspace"));

    // SC-02: Unknown UUID, cross-scope ref, and malformed ID still fail closed.
    let unknown_conv = ConversationRef {
        scope: scope.clone(),
        provider_conversation_id: UNKNOWN_THREAD_ID.into(),
    };
    assert_eq!(
        provider.messages(&unknown_conv).await.err(),
        Some(Refusal::NotFound)
    );

    let cross_scope_conv = ConversationRef {
        scope: HistoryScope {
            agent_id: "agent-1".into(),
            provider_id: "codex".into(),
            storage_scope_id: "other-scope".into(),
        },
        provider_conversation_id: LIVE_THREAD_ID.into(),
    };
    assert_eq!(
        provider.messages(&cross_scope_conv).await.err(),
        Some(Refusal::NotFound)
    );

    let invalid_conv = ConversationRef {
        scope: scope.clone(),
        provider_conversation_id: "not-a-uuid".into(),
    };
    assert_eq!(
        provider.messages(&invalid_conv).await.err(),
        Some(Refusal::InvalidArgument)
    );

    // SC-01: Once the first turn is persisted to disk, messages() transitions seamlessly to full history.
    let sessions_dir = history_root.join("sessions/2026/12/23");
    fs::create_dir_all(&sessions_dir).unwrap();
    let rollout = [
        json!({"type":"session_meta","payload":{"id":LIVE_THREAD_ID,"cwd":"/workspace","timestamp":"2026-12-23T08:00:00Z"}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Reply with OK"}]}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}}),
    ]
    .iter()
    .map(|row| format!("{row}\n"))
    .collect::<String>();
    fs::write(
        sessions_dir.join(format!(
            "rollout-2026-12-23T08-00-00-{LIVE_THREAD_ID}.jsonl"
        )),
        rollout,
    )
    .unwrap();

    let persisted = provider
        .messages(&conv)
        .await
        .unwrap_or_else(|err| panic!("expected persisted snapshot, got {err:?}"));
    assert_eq!(persisted.completeness, Completeness::Complete);
    assert_ne!(persisted.generation, baseline.generation);
    assert_eq!(persisted.items.len(), 2);
    assert_eq!(persisted.items[0].kind, MessageKind::User);
    assert_eq!(
        persisted.items[0].blocks,
        vec![MessageBlock::Text {
            text: "Reply with OK".into()
        }]
    );
    assert_eq!(persisted.items[1].kind, MessageKind::Assistant);
    assert_eq!(
        persisted.items[1].blocks,
        vec![MessageBlock::Text { text: "OK".into() }]
    );

    // SC-02: Once live runtime is gone and rollout file is absent, fails closed with NotFound.
    fs::remove_file(sessions_dir.join(format!(
        "rollout-2026-12-23T08-00-00-{LIVE_THREAD_ID}.jsonl"
    )))
    .unwrap();
    host.server_alive.store(false, Ordering::Release);
    host.tui_alive.store(false, Ordering::Release);
    assert_eq!(
        provider.messages(&conv).await.err(),
        Some(Refusal::NotFound)
    );
}

#[tokio::test]
async fn codex_capability_probe_refuses_unsupported_rpc_and_cleans_up_window() {
    use async_trait::async_trait;
    use futures_util::{SinkExt, StreamExt};
    use nession_codex::{runtime_reference, CodexProvider, Host, LaunchContext, Window};
    use nession_coding_agent::{
        ConversationRef, Discovery, EnterMode, EnterTarget, HistoryScope, Provider, RecoveryHint,
        RuntimeControlMode, RuntimeRef, SessionRef,
    };
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    };
    use tokio::net::UnixListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    struct ProbeHost {
        scope: HistoryScope,
        mode: &'static str,
        server_alive: AtomicBool,
        closed_windows: AtomicUsize,
    }

    #[async_trait]
    impl Host for ProbeHost {
        async fn context(&self, target: &EnterTarget) -> Result<LaunchContext, Refusal> {
            Ok(LaunchContext {
                session: target.session.clone(),
                instance: target.expected_session_instance_id.clone(),
                native_session_id: "$1".into(),
                anchor: Window {
                    id: "@0".into(),
                    pane: "%0".into(),
                    pid: 100,
                    start: (10, 0),
                },
                cwd: "/workspace".into(),
                binary: "/usr/bin/codex".into(),
                scope: self.scope.clone(),
            })
        }

        async fn discover(&self, _: &SessionRef) -> Result<Vec<RuntimeRef>, Refusal> {
            Ok(Vec::new())
        }

        async fn history_root(&self, _: &HistoryScope) -> Result<PathBuf, Refusal> {
            Err(Refusal::Unavailable)
        }

        async fn verify_unowned(&self, _: &ConversationRef) -> Result<(), Refusal> {
            Ok(())
        }

        async fn verify_writer(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }

        async fn claim_thread(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }

        async fn launch(
            &self,
            _: &LaunchContext,
            name: &str,
            args: Vec<String>,
        ) -> Result<Window, Refusal> {
            assert_eq!(name, "nession-codex-runtime");
            let listen = args
                .iter()
                .find_map(|arg| arg.strip_prefix("unix://"))
                .expect("app-server unix socket arg")
                .to_string();
            let listener = UnixListener::bind(&listen).expect("bind mock socket");
            let mode = self.mode;
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let Ok(mut ws) = accept_async(stream).await else {
                            return;
                        };
                        while let Some(Ok(Message::Text(text))) = ws.next().await {
                            let Ok(req) = serde_json::from_str::<serde_json::Value>(&text) else {
                                continue;
                            };
                            let Some(id) = req.get("id").and_then(serde_json::Value::as_u64) else {
                                continue;
                            };
                            let method = req.get("method").and_then(serde_json::Value::as_str);
                            let reply = match (method, mode) {
                                (Some("initialize"), _) => {
                                    json!({"id": id, "result": {"serverInfo": {"name": "mock"}}})
                                }
                                (Some("thread/loaded/list"), "missing_method") => {
                                    json!({"id": id, "error": {"code": -32601, "message": "method not found"}})
                                }
                                (Some("thread/loaded/list"), "bad_shape") => {
                                    json!({"id": id, "result": {"data": "not-an-array"}})
                                }
                                _ => json!({"id": id, "result": {}}),
                            };
                            let _ = ws.send(Message::Text(reply.to_string())).await;
                        }
                    });
                }
            });
            self.server_alive.store(true, Ordering::Release);
            Ok(Window {
                id: "@1".into(),
                pane: "%1".into(),
                pid: 201,
                start: (10, 1),
            })
        }

        async fn exists(&self, _: &LaunchContext, window: &Window) -> Result<bool, Refusal> {
            Ok(window.id == "@1" && self.server_alive.load(Ordering::Acquire))
        }

        async fn startup_screen(&self, _: &LaunchContext, _: &Window) -> Result<String, Refusal> {
            Ok(String::new())
        }

        async fn focus(&self, _: &LaunchContext, _: &Window) -> Result<(), Refusal> {
            Ok(())
        }

        async fn close(&self, _: &LaunchContext, window: &Window) -> Result<(), Refusal> {
            if window.id == "@1" {
                self.server_alive.store(false, Ordering::Release);
                self.closed_windows.fetch_add(1, Ordering::AcqRel);
            }
            Ok(())
        }
    }

    for mode in ["missing_method", "bad_shape"] {
        let host = Arc::new(ProbeHost {
            scope: HistoryScope {
                agent_id: "agent-1".into(),
                provider_id: "codex".into(),
                storage_scope_id: "scope-probe".into(),
            },
            mode,
            server_alive: AtomicBool::new(false),
            closed_windows: AtomicUsize::new(0),
        });
        let provider = CodexProvider::new(host.clone());
        let session = SessionRef {
            agent_id: "agent-1".into(),
            session: format!("probe-{mode}"),
        };
        let err = provider
            .enter(&EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".into(),
                provider_id: "codex".into(),
                mode: EnterMode::New,
                control_transport: None,
            })
            .await
            .expect_err("incompatible server must fail with Unsupported");
        assert_eq!(err, Refusal::Unsupported, "mode={mode}");
        assert_eq!(
            host.closed_windows.load(Ordering::Acquire),
            1,
            "owned server window must be closed on Unsupported (mode={mode})"
        );
        assert!(
            !host.server_alive.load(Ordering::Acquire),
            "server must not remain alive (mode={mode})"
        );
        assert_eq!(
            provider.status(&session).await.unwrap(),
            Discovery::Absent,
            "runtime must be forgotten on Unsupported (mode={mode})"
        );
    }

    // Manual TUI observation exposes control_mode=observation_only and recovery_hint=none.
    let manual_ref = runtime_reference(
        &SessionRef {
            agent_id: "agent-1".into(),
            session: "manual-only".into(),
        },
        "inst-m",
        "%9",
        999,
        (1, 2),
    );
    struct ManualOnlyHost(RuntimeRef);
    #[async_trait]
    impl Host for ManualOnlyHost {
        async fn context(&self, _: &EnterTarget) -> Result<LaunchContext, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn discover(&self, _: &SessionRef) -> Result<Vec<RuntimeRef>, Refusal> {
            Ok(vec![self.0.clone()])
        }
        async fn history_root(&self, _: &HistoryScope) -> Result<PathBuf, Refusal> {
            Err(Refusal::Unavailable)
        }
        async fn verify_unowned(&self, _: &ConversationRef) -> Result<(), Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn verify_writer(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn claim_thread(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn launch(
            &self,
            _: &LaunchContext,
            _: &str,
            _: Vec<String>,
        ) -> Result<Window, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn exists(&self, _: &LaunchContext, _: &Window) -> Result<bool, Refusal> {
            Ok(false)
        }
        async fn startup_screen(&self, _: &LaunchContext, _: &Window) -> Result<String, Refusal> {
            Ok(String::new())
        }
        async fn focus(&self, _: &LaunchContext, _: &Window) -> Result<(), Refusal> {
            Ok(())
        }
        async fn close(&self, _: &LaunchContext, _: &Window) -> Result<(), Refusal> {
            Ok(())
        }
    }
    let manual_provider = CodexProvider::new(Arc::new(ManualOnlyHost(manual_ref)));
    match manual_provider
        .status(&SessionRef {
            agent_id: "agent-1".into(),
            session: "manual-only".into(),
        })
        .await
        .unwrap()
    {
        Discovery::Present { observation } => {
            assert_eq!(
                observation.control_mode,
                Some(RuntimeControlMode::ObservationOnly)
            );
            assert_eq!(observation.recovery_hint, Some(RecoveryHint::None));
        }
        other => panic!("expected Present manual observation, got {other:?}"),
    }
}

#[tokio::test]
async fn durable_codex_runtime_reattaches_after_provider_restart_and_cleans_socket_on_exit() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    };

    use async_trait::async_trait;
    use futures_util::{SinkExt, StreamExt};
    use nession_codex::{
        runtime_state, CodexProvider, CodexRuntimeRecord, Host, LaunchContext, Window,
    };
    use nession_coding_agent::{
        Binding, Discovery, EnterMode, EnterOutcome, EnterTarget, ExitOutcome, GuardedRuntime,
        HistoryScope, ObservationSource, Provider, RecoveryHint, RuntimeActivity,
        RuntimeControlMode, RuntimeRef, SessionRef, SubmitOutcome,
    };
    use tokio::net::UnixListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    const THREAD_ID: &str = "01a2a1ec-fb78-77f0-bd87-9173eade9999";

    struct DurableRestartHost {
        runtime_dir: PathBuf,
        scope: HistoryScope,
        server_alive: AtomicBool,
        tui_alive: AtomicBool,
        verified_override: AtomicBool,
        turn_starts: Arc<AtomicUsize>,
        server_task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
        socket_path: tokio::sync::Mutex<Option<PathBuf>>,
    }

    #[async_trait]
    impl Host for DurableRestartHost {
        async fn context(&self, target: &EnterTarget) -> Result<LaunchContext, Refusal> {
            Ok(LaunchContext {
                session: target.session.clone(),
                instance: target.expected_session_instance_id.clone(),
                native_session_id: "$1".into(),
                anchor: Window {
                    id: "@0".into(),
                    pane: "%0".into(),
                    pid: 100,
                    start: (1, 1),
                },
                cwd: "/workspace".into(),
                binary: PathBuf::from("codex"),
                scope: self.scope.clone(),
            })
        }
        async fn discover(&self, session: &SessionRef) -> Result<Vec<RuntimeRef>, Refusal> {
            if self.tui_alive.load(Ordering::Acquire) {
                Ok(vec![nession_codex::runtime_reference(
                    session,
                    "inst-1",
                    "%2",
                    202,
                    (10, 2),
                )])
            } else {
                Ok(Vec::new())
            }
        }
        async fn history_root(&self, _: &HistoryScope) -> Result<PathBuf, Refusal> {
            Ok(self.runtime_dir.clone())
        }
        async fn verify_unowned(
            &self,
            _: &nession_coding_agent::ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }
        async fn verify_writer(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &nession_coding_agent::ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }
        async fn claim_thread(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &nession_coding_agent::ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }
        async fn launch(
            &self,
            _: &LaunchContext,
            name: &str,
            args: Vec<String>,
        ) -> Result<Window, Refusal> {
            if name == "nession-codex-runtime" {
                let listen = args
                    .iter()
                    .find_map(|arg| arg.strip_prefix("unix://"))
                    .expect("unix:// listen arg");
                let socket = PathBuf::from(listen);
                let listener = UnixListener::bind(&socket).expect("bind durable socket");
                let turn_starts = Arc::clone(&self.turn_starts);
                let task = tokio::spawn(async move {
                    while let Ok((stream, _)) = listener.accept().await {
                        let turn_starts = Arc::clone(&turn_starts);
                        tokio::spawn(async move {
                            let Ok(mut ws) = accept_async(stream).await else {
                                return;
                            };
                            while let Some(Ok(Message::Text(text))) = ws.next().await {
                                let req: serde_json::Value = serde_json::from_str(&text).unwrap();
                                let Some(id) = req.get("id").cloned() else {
                                    continue;
                                };
                                let method = req.get("method").and_then(|m| m.as_str()).unwrap();
                                let result = match method {
                                    "initialize" => json!({"serverInfo": {"name": "mock"}}),
                                    "thread/loaded/list" => json!({"data": [THREAD_ID]}),
                                    "thread/read" => json!({
                                        "thread": {
                                            "id": THREAD_ID,
                                            "status": {"type": "idle"},
                                            "ephemeral": false
                                        }
                                    }),
                                    "turn/start" => {
                                        let n = turn_starts.fetch_add(1, Ordering::SeqCst) + 1;
                                        json!({"turn": {"id": format!("turn-{n}")}})
                                    }
                                    other => panic!("unexpected rpc method: {other}"),
                                };
                                let _ = ws
                                    .send(Message::Text(
                                        json!({"id": id, "result": result}).to_string(),
                                    ))
                                    .await;
                            }
                        });
                    }
                });
                *self.socket_path.lock().await = Some(socket);
                *self.server_task.lock().await = Some(task);
                self.server_alive.store(true, Ordering::Release);
                Ok(Window {
                    id: "@1".into(),
                    pane: "%1".into(),
                    pid: 101,
                    start: (10, 1),
                })
            } else {
                self.tui_alive.store(true, Ordering::Release);
                Ok(Window {
                    id: "@2".into(),
                    pane: "%2".into(),
                    pid: 202,
                    start: (10, 2),
                })
            }
        }
        async fn exists(&self, _: &LaunchContext, window: &Window) -> Result<bool, Refusal> {
            Ok(match window.id.as_str() {
                "@1" => self.server_alive.load(Ordering::Acquire),
                "@2" => self.tui_alive.load(Ordering::Acquire),
                _ => false,
            })
        }
        async fn startup_screen(&self, _: &LaunchContext, _: &Window) -> Result<String, Refusal> {
            Ok(String::new())
        }
        async fn focus(&self, _: &LaunchContext, _: &Window) -> Result<(), Refusal> {
            Ok(())
        }
        async fn close(&self, _: &LaunchContext, window: &Window) -> Result<(), Refusal> {
            match window.id.as_str() {
                "@1" => {
                    self.server_alive.store(false, Ordering::Release);
                    if let Some(task) = self.server_task.lock().await.take() {
                        task.abort();
                    }
                }
                "@2" => self.tui_alive.store(false, Ordering::Release),
                _ => {}
            }
            Ok(())
        }
        fn runtime_storage_dir(&self) -> Option<PathBuf> {
            Some(self.runtime_dir.clone())
        }
        async fn session_instance_id(&self, _: &SessionRef) -> Result<Option<String>, Refusal> {
            Ok(Some("inst-1".into()))
        }
        async fn verify_persisted_runtime(
            &self,
            record: &CodexRuntimeRecord,
        ) -> Result<bool, Refusal> {
            if !self.verified_override.load(Ordering::Acquire) {
                return Ok(false);
            }
            Ok(self.server_alive.load(Ordering::Acquire)
                && runtime_state::verify_socket_file(&self.runtime_dir, &record.socket_path))
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let runtime_dir = tmp.path().join("codex-runtimes");
    let turn_starts = Arc::new(AtomicUsize::new(0));
    let host = Arc::new(DurableRestartHost {
        runtime_dir: runtime_dir.clone(),
        scope: HistoryScope {
            agent_id: "agent-1".into(),
            provider_id: "codex".into(),
            storage_scope_id: "scope-1".into(),
        },
        server_alive: AtomicBool::new(false),
        tui_alive: AtomicBool::new(false),
        verified_override: AtomicBool::new(true),
        turn_starts: Arc::clone(&turn_starts),
        server_task: tokio::sync::Mutex::new(None),
        socket_path: tokio::sync::Mutex::new(None),
    });
    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "dev-reattach".into(),
    };

    // First provider enters and persists durable socket (0600) + metadata (0600).
    let (guard, socket_path) = {
        let provider1 = CodexProvider::new(host.clone());
        let outcome = provider1
            .enter(&EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".into(),
                provider_id: "codex".into(),
                mode: EnterMode::New,
                control_transport: None,
            })
            .await
            .expect("enter");
        let (runtime_ref, conversation_ref) = match outcome {
            EnterOutcome::Entered {
                runtime_ref,
                conversation_ref: Some(conv),
            } => (*runtime_ref, conv),
            other => panic!("expected Entered, got {other:?}"),
        };
        let sock = host.socket_path.lock().await.clone().expect("socket path");
        assert!(sock.starts_with(runtime_dir.canonicalize().unwrap()));
        assert_eq!(
            std::fs::symlink_metadata(&sock)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(runtime_state::read_record(&runtime_dir, &session, "inst-1").is_some());
        (
            GuardedRuntime {
                runtime_ref,
                expected_conversation_ref: Some(conversation_ref),
            },
            sock,
        )
    };

    // Simulated Agent restart: brand-new CodexProvider reattaches over surviving socket.
    let provider2 = CodexProvider::new(host.clone());
    match provider2.status(&session).await.unwrap() {
        Discovery::Present { observation } => {
            assert_eq!(observation.source, ObservationSource::Provider);
            assert_eq!(
                observation.control_mode,
                Some(RuntimeControlMode::NativeManaged)
            );
            assert_eq!(observation.activity, RuntimeActivity::Idle);
            assert_eq!(observation.recovery_hint, Some(RecoveryHint::None));
            assert!(matches!(observation.binding, Binding::Verified { .. }));
        }
        other => panic!("expected reattached NativeManaged observation, got {other:?}"),
    }

    assert!(matches!(
        provider2.submit(&guard, "after restart").await,
        SubmitOutcome::Accepted {
            native_turn_ref: Some(ref turn),
            ..
        } if turn == "turn-1"
    ));
    assert_eq!(turn_starts.load(Ordering::SeqCst), 1);

    // Clean exit removes both socket and metadata file.
    assert_eq!(provider2.exit(&guard).await.unwrap(), ExitOutcome::Exited);
    assert!(!socket_path.exists());
    assert!(runtime_state::read_record(&runtime_dir, &session, "inst-1").is_none());

    // Dead persisted record is swept by cleanup_stale_runtimes.
    let dead_sock = runtime_state::socket_path_in(&runtime_dir, "stale", "inst-dead").unwrap();
    let dead_listener = std::os::unix::net::UnixListener::bind(&dead_sock).unwrap();
    std::fs::set_permissions(&dead_sock, std::fs::Permissions::from_mode(0o600)).unwrap();
    drop(dead_listener);
    runtime_state::write_record(
        &runtime_dir,
        &CodexRuntimeRecord {
            schema_version: runtime_state::SCHEMA_VERSION,
            session: SessionRef {
                agent_id: "agent-1".into(),
                session: "stale".into(),
            },
            session_instance_id: "inst-dead".into(),
            native_session_id: "$9".into(),
            anchor: Window {
                id: "@9".into(),
                pane: "%9".into(),
                pid: 999,
                start: (9, 9),
            },
            cwd: "/tmp".into(),
            binary: PathBuf::from("codex"),
            scope: host.scope.clone(),
            socket_path: dead_sock.clone(),
            server: Window {
                id: "@8".into(),
                pane: "%8".into(),
                pid: 888,
                start: (8, 8),
            },
            tui: None,
            thread_id: None,
            claimed: false,
            recorded_at_ms: 1,
        },
    )
    .unwrap();
    host.verified_override.store(false, Ordering::Release);
    assert_eq!(provider2.cleanup_stale_runtimes().await, 1);
    assert!(!dead_sock.exists());
    assert!(runtime_state::list_records_in(&runtime_dir).is_empty());
}

#[tokio::test]
async fn loaded_thread_not_loaded_status_verifies_idle_via_turns_list_and_fails_closed() {
    use std::path::PathBuf;
    use std::sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc,
    };

    use async_trait::async_trait;
    use futures_util::{SinkExt, StreamExt};
    use nession_codex::{CodexProvider, Host, LaunchContext, Window};
    use nession_coding_agent::{
        ConversationRef, Discovery, EnterMode, EnterOutcome, EnterTarget, HistoryScope, Provider,
        RuntimeRef, SessionRef,
    };
    use tokio::net::UnixListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    const THREAD_ID: &str = "01a2a1ec-fb78-77f0-bd87-9173eade3399";
    // 0 = unmaterialized (-32600 "not materialized yet") -> Idle
    // 1 = completed turn only -> Idle
    // 2 = inProgress turn -> Unknown (fail closed)
    // 3 = different -32600 error -> Unknown (fail closed)
    struct ModeCodexHost {
        scope: HistoryScope,
        history_root: PathBuf,
        server_alive: AtomicBool,
        tui_alive: AtomicBool,
        mode: Arc<AtomicU8>,
    }

    #[async_trait]
    impl Host for ModeCodexHost {
        async fn context(&self, target: &EnterTarget) -> Result<LaunchContext, Refusal> {
            Ok(LaunchContext {
                session: target.session.clone(),
                instance: target.expected_session_instance_id.clone(),
                native_session_id: "$1".into(),
                anchor: Window {
                    id: "@0".into(),
                    pane: "%0".into(),
                    pid: 100,
                    start: (1, 1),
                },
                cwd: "/workspace".into(),
                binary: PathBuf::from("codex"),
                scope: self.scope.clone(),
            })
        }

        async fn discover(&self, session: &SessionRef) -> Result<Vec<RuntimeRef>, Refusal> {
            if self.tui_alive.load(Ordering::Acquire) {
                Ok(vec![nession_codex::runtime_reference(
                    session,
                    "inst-1",
                    "%2",
                    202,
                    (10, 2),
                )])
            } else {
                Ok(Vec::new())
            }
        }

        async fn history_root(&self, _: &HistoryScope) -> Result<PathBuf, Refusal> {
            Ok(self.history_root.clone())
        }

        async fn verify_unowned(&self, _: &ConversationRef) -> Result<(), Refusal> {
            Ok(())
        }

        async fn verify_writer(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }

        async fn claim_thread(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }

        async fn launch(
            &self,
            _: &LaunchContext,
            name: &str,
            args: Vec<String>,
        ) -> Result<Window, Refusal> {
            if name == "nession-codex-runtime" {
                let listen = args
                    .iter()
                    .find_map(|arg| arg.strip_prefix("unix://"))
                    .expect("app-server unix socket arg")
                    .to_string();
                let listener = UnixListener::bind(&listen).expect("bind mock app-server socket");
                let mode = self.mode.clone();
                tokio::spawn(async move {
                    while let Ok((stream, _)) = listener.accept().await {
                        let mode = mode.clone();
                        tokio::spawn(async move {
                            let Ok(mut ws) = accept_async(stream).await else {
                                return;
                            };
                            while let Some(Ok(Message::Text(text))) = ws.next().await {
                                let Ok(req) = serde_json::from_str::<serde_json::Value>(&text)
                                else {
                                    continue;
                                };
                                let Some(id) = req.get("id").and_then(serde_json::Value::as_u64)
                                else {
                                    continue;
                                };
                                let method = req.get("method").and_then(serde_json::Value::as_str);
                                let reply = match method {
                                    Some("initialize") => json!({
                                        "id": id,
                                        "result": {"serverInfo": {"name": "mock"}}
                                    }),
                                    Some("thread/loaded/list") => json!({
                                        "id": id,
                                        "result": {"data": [THREAD_ID], "nextCursor": null}
                                    }),
                                    Some("thread/read") => json!({
                                        "id": id,
                                        "result": {
                                            "thread": {
                                                "id": THREAD_ID,
                                                "ephemeral": false,
                                                "status": {"type": "notLoaded"}
                                            }
                                        }
                                    }),
                                    Some("thread/turns/list") => match mode.load(Ordering::Acquire)
                                    {
                                        0 => json!({
                                            "id": id,
                                            "error": {
                                                "code": -32600,
                                                "message": format!("thread {THREAD_ID} is not materialized yet; thread/turns/list is unavailable before first user message")
                                            }
                                        }),
                                        1 => json!({
                                            "id": id,
                                            "result": {
                                                "data": [{"id": "turn-1", "status": "completed"}]
                                            }
                                        }),
                                        2 => json!({
                                            "id": id,
                                            "result": {
                                                "data": [{"id": "turn-2", "status": "inProgress"}]
                                            }
                                        }),
                                        _ => json!({
                                            "id": id,
                                            "error": {
                                                "code": -32600,
                                                "message": "unexpected invalid request"
                                            }
                                        }),
                                    },
                                    _ => json!({"id": id, "result": {}}),
                                };
                                let _ = ws.send(Message::Text(reply.to_string())).await;
                            }
                        });
                    }
                });
                self.server_alive.store(true, Ordering::Release);
                Ok(Window {
                    id: "@1".into(),
                    pane: "%1".into(),
                    pid: 201,
                    start: (10, 1),
                })
            } else {
                self.tui_alive.store(true, Ordering::Release);
                Ok(Window {
                    id: "@2".into(),
                    pane: "%2".into(),
                    pid: 202,
                    start: (10, 2),
                })
            }
        }

        async fn exists(&self, _: &LaunchContext, window: &Window) -> Result<bool, Refusal> {
            Ok(match window.id.as_str() {
                "@1" => self.server_alive.load(Ordering::Acquire),
                "@2" => self.tui_alive.load(Ordering::Acquire),
                _ => false,
            })
        }

        async fn startup_screen(&self, _: &LaunchContext, _: &Window) -> Result<String, Refusal> {
            Ok(String::new())
        }

        async fn focus(&self, _: &LaunchContext, _: &Window) -> Result<(), Refusal> {
            Ok(())
        }

        async fn close(&self, _: &LaunchContext, window: &Window) -> Result<(), Refusal> {
            match window.id.as_str() {
                "@1" => self.server_alive.store(false, Ordering::Release),
                "@2" => self.tui_alive.store(false, Ordering::Release),
                _ => {}
            }
            Ok(())
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let mode = Arc::new(AtomicU8::new(0));
    let host = Arc::new(ModeCodexHost {
        scope: HistoryScope {
            agent_id: "agent-1".into(),
            provider_id: "codex".into(),
            storage_scope_id: "scope-not-loaded".into(),
        },
        history_root: tmp.path().canonicalize().unwrap(),
        server_alive: AtomicBool::new(false),
        tui_alive: AtomicBool::new(false),
        mode: mode.clone(),
    });
    let provider = CodexProvider::new(host);
    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "not-loaded-mode".into(),
    };

    assert!(matches!(
        provider
            .enter(&EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".into(),
                provider_id: "codex".into(),
                mode: EnterMode::New,
                control_transport: None,
            })
            .await
            .unwrap(),
        EnterOutcome::Entered { .. }
    ));

    for (test_mode, expected) in [
        (0u8, RuntimeActivity::Idle),
        (1u8, RuntimeActivity::Idle),
        (2u8, RuntimeActivity::Unknown),
        (3u8, RuntimeActivity::Unknown),
    ] {
        mode.store(test_mode, Ordering::Release);
        match provider.status(&session).await.unwrap() {
            Discovery::Present { observation } => {
                assert_eq!(
                    observation.activity, expected,
                    "unexpected activity for mode {test_mode}"
                );
            }
            other => panic!("expected Present for mode {test_mode}, got {other:?}"),
        }
    }
}
