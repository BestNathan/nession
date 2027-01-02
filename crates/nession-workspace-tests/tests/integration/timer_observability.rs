//! Cross-crate integration tests for `#5773` Timer Agent-local Run Timeline
//! and on-demand Execution Logs (`SC-02`, `SC-03`, `SC-04`, `SC-05`).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nession_agent::timer::executor::{ExecutorCancelOutcome, ExecutorRegistryBuilder};
use nession_agent::timer::executors_v2::WorkerExecutionHandler;
use nession_agent::timer::run_manager::{TimerRunManager, UnwiredSessionInstanceChecker};
use nession_agent::timer::session_executor::{
    AdapterSubmitResult, ManagedSessionCreateRequest, ObservedSessionEvent, SessionEventPollResult,
    SessionInspection, SessionRuntimeAdapter, SessionSnapshotState,
};
use nession_agent::timer::trigger::TimerTriggerRecord;
use nession_agent::timer::AgentTimerStore;
use nession_coding_agent::RuntimeControlTransport;
use nession_protocol::contracts::env::v1::{EnvSnapshot, EnvSource};
use nession_protocol::contracts::timer::v1::{
    AgentTimerApplyPayload, AgentTimerRunLogPayload, MaterializedExecution,
    MaterializedWorkerExecution, TimerConnectivityMode, TimerDefinition, TimerDesiredItem,
    TimerExecutionLease, TimerExecutionPolicy, TimerExecutorBinding, TimerOwner,
    TimerPlacementPolicy, TimerRunEventStage, TimerRunStatus, TimerSchedule,
    TimerSessionCleanupStatus, WORKER_EXECUTOR_PERMISSION, WORKER_EXECUTOR_TYPE,
    WORKER_EXECUTOR_VERSION,
};
use nession_protocol::contracts::worker::v1::{
    WorkerCleanupPolicy, WorkerLaunchMode, WorkerPermissionScope, WorkerProviderId,
};
use serde_json::json;

struct ObsMockAdapter {
    poll_queue: Mutex<Vec<SessionEventPollResult>>,
}

#[async_trait]
impl SessionRuntimeAdapter for ObsMockAdapter {
    async fn inspect_session(
        &self,
        _agent_id: &str,
        _session_name: &str,
    ) -> Result<SessionInspection, String> {
        Ok(SessionInspection {
            instance_id: "inst-obs".into(),
            runtime_instance_id: Some("rt-obs".into()),
            provider_id: Some("claude-code".into()),
            conversation_ref: Some(nession_coding_agent::ConversationRef {
                scope: nession_coding_agent::HistoryScope {
                    agent_id: "agent-obs".into(),
                    provider_id: "claude".into(),
                    storage_scope_id: "scope-obs".into(),
                },
                provider_conversation_id: "conv-obs".into(),
            }),
            busy: false,
            manually_controlled: false,
            open_attention_reason: None,
            active_dependent_work: false,
            history_persisted: true,
        })
    }

    async fn check_read_only_enforcement(
        &self,
        _provider_id: &str,
        _sandbox_profile: Option<&str>,
    ) -> Result<(), String> {
        Ok(())
    }

    async fn create_managed_session(
        &self,
        _req: &ManagedSessionCreateRequest,
    ) -> Result<String, String> {
        Ok("inst-obs".into())
    }

    async fn enter_provider(
        &self,
        agent_id: &str,
        _session_name: &str,
        _instance_id: &str,
        provider_id: &str,
        _operation_request_id: &str,
        _control_transport: Option<RuntimeControlTransport>,
    ) -> Result<(String, Option<nession_coding_agent::ConversationRef>), String> {
        Ok((
            "rt-obs".into(),
            Some(nession_coding_agent::ConversationRef {
                scope: nession_coding_agent::HistoryScope {
                    agent_id: agent_id.into(),
                    provider_id: provider_id.into(),
                    storage_scope_id: "scope-obs".into(),
                },
                provider_conversation_id: "conv-obs".into(),
            }),
        ))
    }

    async fn submit_prompt(
        &self,
        _agent_id: &str,
        _session_name: &str,
        _instance_id: &str,
        _runtime_instance_id: &str,
        _provider_id: &str,
        _expected_conversation_ref: Option<&nession_coding_agent::ConversationRef>,
        _prompt: &str,
        _operation_request_id: &str,
    ) -> Result<AdapterSubmitResult, String> {
        Ok(AdapterSubmitResult::Accepted {
            submission_receipt: "rcpt-obs-1".into(),
            native_turn_ref: Some("turn-obs-1".into()),
            conversation_id: Some("conv-obs".into()),
        })
    }

    async fn poll_session_events(
        &self,
        _session_name: &str,
        _instance_id: &str,
        _cursor: Option<&str>,
    ) -> Result<SessionEventPollResult, String> {
        let mut q = self
            .poll_queue
            .lock()
            .map_err(|_| "poll_queue mutex poisoned".to_string())?;
        if q.is_empty() {
            Ok(SessionEventPollResult::Events {
                events: vec![],
                next_cursor: "99".into(),
            })
        } else {
            Ok(q.remove(0))
        }
    }

    async fn snapshot_session_state(
        &self,
        _agent_id: &str,
        _session_name: &str,
        _instance_id: &str,
        _native_turn_ref: Option<&str>,
    ) -> Result<SessionSnapshotState, String> {
        Ok(SessionSnapshotState::Running)
    }

    async fn cancel_turn(
        &self,
        _agent_id: &str,
        _session_name: &str,
        _instance_id: &str,
        _runtime_instance_id: &str,
        _provider_id: &str,
        _native_turn_ref: Option<&str>,
        _operation_request_id: &str,
    ) -> Result<ExecutorCancelOutcome, String> {
        Ok(ExecutorCancelOutcome::Stopped {
            reason: Some("stopped".into()),
        })
    }

    async fn terminate_managed_session(
        &self,
        _session_name: &str,
        _expected_instance_id: &str,
    ) -> Result<(), String> {
        Ok(())
    }
}

#[tokio::test]
async fn worker_run_records_full_8_stage_timeline_env_keys_only_and_collapsed_quiet_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(AgentTimerStore::in_memory());
    let adapter = Arc::new(ObsMockAdapter {
        poll_queue: Mutex::new(vec![
            SessionEventPollResult::Events {
                events: vec![
                    ObservedSessionEvent::QuietTerminal,
                    ObservedSessionEvent::QuietTerminal,
                ],
                next_cursor: "2".into(),
            },
            SessionEventPollResult::Events {
                events: vec![
                    ObservedSessionEvent::QuietTerminal,
                    ObservedSessionEvent::ExecutionCompleted {
                        result_ref: Some("res-obs-1".into()),
                        business_outcome: Some("All checks passed".into()),
                    },
                ],
                next_cursor: "3".into(),
            },
        ]),
    });

    let mut builder = ExecutorRegistryBuilder::new();
    builder
        .register(Arc::new(WorkerExecutionHandler::new(adapter)))
        .unwrap();
    let mgr = TimerRunManager::open(
        "agent-obs".into(),
        Arc::clone(&store),
        Arc::new(builder.build()),
        Arc::new(UnwiredSessionInstanceChecker),
        None,
        Some(dir.path().join("journal.json")),
        Some(dir.path().join("logs")),
    );
    mgr.set_server_connected(true);

    let secret_env_val = "sk-SUPER_SECRET_ENV_VALUE_MUST_NEVER_LEAK";
    let item = TimerDesiredItem {
        definition: TimerDefinition {
            timer_id: "timer-obs-e2e".into(),
            owner: TimerOwner::User {
                owner_id: "u1".into(),
            },
            name: "Obs Worker".into(),
            description: None,
            schedule: TimerSchedule::Interval {
                every_seconds: 60,
                start_at_ms: None,
            },
            executor: TimerExecutorBinding {
                executor_type: WORKER_EXECUTOR_TYPE.into(),
                executor_version: WORKER_EXECUTOR_VERSION,
                config_revision: 1,
                config: json!({
                    "worker_id": "worker-obs",
                    "version_mode": "follow_latest"
                }),
            },
            placement_policy: TimerPlacementPolicy::Agent {
                agent_id: "agent-obs".into(),
            },
            execution_policy: TimerExecutionPolicy::default(),
            enabled: true,
            revision: 1,
            deleted_at_ms: None,
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        },
        agent_id: "agent-obs".into(),
        epoch: 1,
        lease: Some(TimerExecutionLease {
            timer_id: "timer-obs-e2e".into(),
            agent_id: "agent-obs".into(),
            epoch: 1,
            desired_revision: 1,
            mode: TimerConnectivityMode::OnlineRequired,
            authorized_permissions: vec![WORKER_EXECUTOR_PERMISSION.into()],
            issued_at_ms: 1_000,
            expires_at_ms: 999_999_999,
            revoked: false,
        }),
        materialized: Some(MaterializedExecution::Worker(MaterializedWorkerExecution {
            worker_id: "worker-obs".into(),
            worker_name: "Obs".into(),
            worker_revision: 3,
            project_id: Some("p1".into()),
            location_id: None,
            checkout_mode: None,
            agent_id: "agent-obs".into(),
            working_dir: "/srv/obs".into(),
            env_files: vec!["obs.env".into()],
            env_snapshots: vec![EnvSnapshot {
                name: "obs.env".into(),
                source: EnvSource::Server,
                agent_id: None,
                vars: vec![("ANTHROPIC_API_KEY".into(), secret_env_val.into())],
                warnings: vec![],
            }],
            sandbox_profile: Some("read_only".into()),
            sandbox_policy: None,
            permission_scope: WorkerPermissionScope::ReadOnly,
            provider_id: WorkerProviderId::ClaudeCode,
            launch_mode: WorkerLaunchMode::ManagedAcp,
            base_prompt: "Check status".into(),
            extra_prompt: None,
            work_ref: None,
            cleanup_policy: WorkerCleanupPolicy::ReclaimOnSuccess,
            default_timeout_seconds: 300,
            materialized_at_ms: 1_000,
        })),
    };
    assert!(
        store
            .apply(AgentTimerApplyPayload {
                desired: Some(item),
                tombstone: None,
            })
            .accepted
    );

    let started = mgr
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "trig-obs".into(),
                agent_id: "agent-obs".into(),
                timer_id: "timer-obs-e2e".into(),
                epoch: 1,
                revision: 1,
                planned_slot_ms: 10_000,
                enqueued_at_ms: 10_120,
                provider_kind: "internal".into(),
            },
            10_120,
        )
        .await;
    assert_eq!(
        started.status,
        TimerRunStatus::Running,
        "unexpected status with error_reason={:?}",
        started.error_reason
    );

    // First observe tick sees 2 quiet_terminal events -> stays Running!
    let obs1 = mgr
        .observe_run("timer-obs-e2e", &started.run_id, 15_000)
        .await
        .unwrap();
    assert_eq!(obs1.status, TimerRunStatus::Running);

    // Second observe tick sees 1 more quiet_terminal + ExecutionCompleted -> Reclaimed!
    let obs2 = mgr
        .observe_run("timer-obs-e2e", &started.run_id, 20_000)
        .await
        .unwrap();
    assert_eq!(obs2.status, TimerRunStatus::Completed);
    assert_eq!(
        obs2.cleanup_status,
        Some(TimerSessionCleanupStatus::Reclaimed)
    );

    // Timeline has all lifecycle stages, collapsed quiet_terminal_count == 3, ENV key name only.
    let tl = mgr.run_timeline("timer-obs-e2e", &started.run_id);
    assert!(tl.available);
    assert_eq!(tl.quiet_terminal_count, Some(3));
    let stages: Vec<TimerRunEventStage> = tl.events.iter().map(|e| e.stage).collect();
    for required in [
        TimerRunEventStage::TriggerReceived,
        TimerRunEventStage::PolicyChecked,
        TimerRunEventStage::Prepared,
        TimerRunEventStage::SessionReady,
        TimerRunEventStage::PromptSubmitted,
        TimerRunEventStage::EventObserved,
        TimerRunEventStage::Finalized,
    ] {
        assert!(
            stages.contains(&required),
            "missing stage {required:?} in {stages:?}"
        );
    }
    let tl_json = serde_json::to_string(&tl).unwrap();
    assert!(tl_json.contains("ANTHROPIC_API_KEY"));
    assert!(!tl_json.contains(secret_env_val));

    // Execution log contains structured lines, ENV key name only, never secret value, 0600 mode.
    let log = mgr.run_log(&AgentTimerRunLogPayload {
        timer_id: "timer-obs-e2e".into(),
        run_id: started.run_id.clone(),
        cursor_offset: None,
        limit_bytes: Some(32 * 1024),
        tail_lines: Some(50),
    });
    assert!(log.available);
    let joined_log: String = log
        .chunks
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined_log.contains("ANTHROPIC_API_KEY"));
    assert!(!joined_log.contains(secret_env_val));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = mgr.local_log_path(&started.run_id).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
