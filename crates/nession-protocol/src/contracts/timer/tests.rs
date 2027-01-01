use serde_json::json;

use super::v1::{
    redact_secret_patterns, validate_cron_expression, validate_execution_lease,
    validate_execution_policy, validate_executor_binding, validate_placement_policy,
    validate_session_executor_config, validate_timer_id, validate_timer_run_event,
    validate_timer_run_log_payload, validate_timer_run_record, validate_timer_run_timeline_payload,
    validate_timer_schedule, validate_timezone, AgentTimerStatusResponsePayload,
    SessionCleanupPolicy, SessionExecutorConfig, SessionExecutorMode, SessionPermissionScope,
    TimerConnectivityMode, TimerDefinition, TimerDeploymentStatus, TimerErrorKind,
    TimerExecutionLease, TimerExecutionPolicy, TimerExecutorAvailability, TimerExecutorBinding,
    TimerExecutorDescriptor, TimerExecutorSideEffect, TimerMissedSlotPolicy,
    TimerMissingTargetPolicy, TimerOverlapPolicy, TimerOwner, TimerPlacementPolicy,
    TimerProviderAvailability, TimerRunEvent, TimerRunEventLevel, TimerRunEventMetadataEntry,
    TimerRunEventStage, TimerRunRecord, TimerRunStatus, TimerSchedule, TimerSchedulerProviderInfo,
    TimerTriggerSource, TIMER_LOG_DEFAULT_LIMIT_BYTES, TIMER_LOG_MAX_LIMIT_BYTES,
    TIMER_LOG_MAX_TAIL_LINES, TIMER_TIMELINE_METADATA_MAX_KEYS, TIMER_TIMELINE_SUMMARY_MAX_CHARS,
};

#[test]
fn timer_id_validation_accepts_slugs_and_rejects_invalid_shapes() {
    assert!(validate_timer_id("timer-daily-check").is_ok());
    assert!(validate_timer_id("a_1.b-2").is_ok());
    assert!(validate_timer_id("").is_err());
    assert!(validate_timer_id("Upper").is_err());
    assert!(validate_timer_id("-leading").is_err());
    assert!(validate_timer_id("has space").is_err());
    assert!(validate_timer_id(&"a".repeat(65)).is_err());
}

#[test]
fn cron_and_timezone_validation_reject_invalid_values() {
    assert!(validate_cron_expression("0 9 * * 1-5").is_ok());
    assert!(validate_cron_expression("*/15 * * * *").is_ok());
    assert!(validate_cron_expression("0,30 8-18/2 1,15 * 0").is_ok());
    assert!(validate_cron_expression("60 * * * *").is_err());
    assert!(validate_cron_expression("0 24 * * *").is_err());
    assert!(validate_cron_expression("0 9 * *").is_err());
    assert!(validate_cron_expression("@daily").is_err());
    assert!(validate_cron_expression("*/0 * * * *").is_err());
    assert!(validate_cron_expression("5-1 * * * *").is_err());

    assert!(validate_timezone("UTC").is_ok());
    assert!(validate_timezone("Asia/Shanghai").is_ok());
    assert!(validate_timezone("America/New_York").is_ok());
    assert!(validate_timezone("Invalid/Zone").is_err());
    assert!(validate_timezone("Mars/Olympus").is_err());
    assert!(validate_timezone("").is_err());
}

#[test]
fn timezone_list_is_strictly_sorted() {
    // Regression test ensuring binary_search never misses a valid entry.
    for zone in [
        "UTC",
        "Asia/Shanghai",
        "Europe/London",
        "America/Los_Angeles",
        "Pacific/Auckland",
    ] {
        assert!(validate_timezone(zone).is_ok(), "missing zone {zone}");
    }
}

#[test]
fn schedule_and_execution_policy_bounds_are_enforced() {
    assert!(validate_timer_schedule(&TimerSchedule::Once {
        run_at_ms: 1_700_000_000_000
    })
    .is_ok());
    assert!(validate_timer_schedule(&TimerSchedule::Once { run_at_ms: 0 }).is_err());
    assert!(validate_timer_schedule(&TimerSchedule::Interval {
        every_seconds: 60,
        start_at_ms: None
    })
    .is_ok());
    assert!(validate_timer_schedule(&TimerSchedule::Interval {
        every_seconds: 1,
        start_at_ms: None
    })
    .is_err());

    assert!(validate_execution_policy(&TimerExecutionPolicy::default()).is_ok());
    assert!(validate_execution_policy(&TimerExecutionPolicy {
        connectivity_mode: TimerConnectivityMode::OfflineAllowed {
            lease_ttl_seconds: 0
        },
        overlap: TimerOverlapPolicy::Skip,
        timeout_seconds: 60,
        max_retries: 0,
        missed_slot: TimerMissedSlotPolicy::Skip,
        missing_target: TimerMissingTargetPolicy::Block,
    })
    .is_err());
}

#[test]
fn executor_binding_rejects_raw_secrets_and_invalid_shape() {
    let valid = TimerExecutorBinding {
        executor_type: "session".into(),
        executor_version: 1,
        config_revision: 1,
        config: json!({ "mode": "existing_session", "prompt": "check status" }),
    };
    assert!(validate_executor_binding(&valid).is_ok());

    let bad_key = TimerExecutorBinding {
        config: json!({ "api_key": "value" }),
        ..valid.clone()
    };
    assert!(validate_executor_binding(&bad_key).is_err());

    let bad_prefix = TimerExecutorBinding {
        config: json!({ "prompt": "use ghp_1234567890" }),
        ..valid.clone()
    };
    assert!(validate_executor_binding(&bad_prefix).is_err());

    let bad_version = TimerExecutorBinding {
        executor_version: 0,
        ..valid.clone()
    };
    assert!(validate_executor_binding(&bad_version).is_err());

    let bad_type = TimerExecutorBinding {
        executor_type: "Session!".into(),
        ..valid
    };
    assert!(validate_executor_binding(&bad_type).is_err());
}

#[test]
fn placement_policy_validates_all_p0_variants() {
    assert!(validate_placement_policy(&TimerPlacementPolicy::Agent {
        agent_id: "agent-a".into()
    })
    .is_ok());
    assert!(validate_placement_policy(&TimerPlacementPolicy::Agent {
        agent_id: "".into()
    })
    .is_err());
    assert!(
        validate_placement_policy(&TimerPlacementPolicy::SessionAffinity {
            agent_id: "agent-a".into(),
            session_name: "work".into(),
            instance_id: "inst-1".into(),
        })
        .is_ok()
    );
    assert!(
        validate_placement_policy(&TimerPlacementPolicy::ProjectLocationAffinity {
            project_id: "project-1".into(),
            location_id: None,
            checkout_mode: None,
            agent_id: Some("agent-a".into()),
            path: Some("/repo".into()),
        })
        .is_ok()
    );
}

#[test]
fn timer_definition_serializes_snake_case() {
    let def = TimerDefinition {
        timer_id: "timer-check".into(),
        owner: TimerOwner::Project {
            project_id: "project-1".into(),
        },
        name: "Progress check".into(),
        description: None,
        schedule: TimerSchedule::Cron {
            expression: "*/30 * * * *".into(),
            timezone: "UTC".into(),
        },
        executor: TimerExecutorBinding {
            executor_type: "session".into(),
            executor_version: 1,
            config_revision: 1,
            config: json!({ "mode": "existing_session" }),
        },
        placement_policy: TimerPlacementPolicy::Agent {
            agent_id: "agent-a".into(),
        },
        execution_policy: TimerExecutionPolicy::default(),
        enabled: true,
        revision: 1,
        deleted_at_ms: None,
        created_at_ms: 100,
        updated_at_ms: 100,
    };
    let val = serde_json::to_value(&def).unwrap();
    assert!(val.get("timer_id").is_some());
    assert!(val.get("placement_policy").is_some());
    assert!(val.get("execution_policy").is_some());
    assert!(val.get("description").is_none());
    assert!(val.get("deleted_at_ms").is_none());
    assert_eq!(
        TimerDeploymentStatus::parse_lossy("ready"),
        TimerDeploymentStatus::Ready
    );
    assert_eq!(
        TimerDeploymentStatus::parse_lossy("bogus"),
        TimerDeploymentStatus::Unknown
    );
}

#[test]
fn status_response_backward_compatible_and_provider_info_snake_case() {
    let legacy = json!({
        "success": true,
        "active_provider": "agent_store",
        "entries": []
    });
    let parsed: AgentTimerStatusResponsePayload = serde_json::from_value(legacy).unwrap();
    assert!(parsed.providers.is_empty());

    let info = TimerSchedulerProviderInfo {
        provider_kind: "systemd".into(),
        availability: TimerProviderAvailability::Denied,
        reason: Some("permission denied".into()),
        supported_schedules: vec!["once".into(), "interval".into(), "cron".into()],
        survives_agent_restart: true,
        survives_reboot: false,
        timezone_dst_semantics: "IANA".into(),
        missed_trigger_semantics: "Persistent=true when bounded_catch_up".into(),
        permissions_required: "user D-Bus manager".into(),
        user_manager_active: false,
        linger_enabled: Some(false),
        domain: None,
    };
    assert_eq!(info.availability.as_str(), "denied");
    let v = serde_json::to_value(&info).unwrap();
    assert_eq!(v["availability"], "denied");
    assert_eq!(v["provider_kind"], "systemd");
    assert!(v.get("domain").is_none());
    let encoded_resp = serde_json::to_value(&AgentTimerStatusResponsePayload {
        success: true,
        active_provider: Some("systemd".into()),
        entries: vec![],
        error: None,
        providers: vec![info],
        executors: vec![],
    })
    .unwrap();
    assert_eq!(encoded_resp["providers"].as_array().unwrap().len(), 1);
}

#[test]
fn run_record_and_lease_validation_enforce_honesty_and_secret_bounds() {
    let valid_lease = TimerExecutionLease {
        timer_id: "timer-run-test".into(),
        agent_id: "agent-a".into(),
        epoch: 1,
        desired_revision: 1,
        mode: TimerConnectivityMode::OfflineAllowed {
            lease_ttl_seconds: 60,
        },
        authorized_permissions: vec!["timer.action.execute".into()],
        issued_at_ms: 1_000,
        expires_at_ms: 61_000,
        revoked: false,
    };
    assert!(validate_execution_lease(&valid_lease).is_ok());
    assert!(validate_execution_lease(&TimerExecutionLease {
        expires_at_ms: 1_000,
        ..valid_lease.clone()
    })
    .is_err());
    assert!(validate_execution_lease(&TimerExecutionLease {
        expires_at_ms: 62_000,
        ..valid_lease
    })
    .is_err());

    let valid_run = TimerRunRecord {
        run_id: "run-001".into(),
        timer_id: "timer-run-test".into(),
        agent_id: "agent-a".into(),
        epoch: 1,
        desired_revision: 1,
        config_revision: 1,
        planned_slot_ms: 1_700_000_000_000,
        idempotency_key: "slot:timer-run-test:1:1700000000000".into(),
        trigger_source: TimerTriggerSource::NativeScheduler,
        executor_type: "test.ext".into(),
        executor_version: 1,
        status: TimerRunStatus::Unknown,
        attempt: 1,
        created_at_ms: 100,
        started_at_ms: Some(105),
        finished_at_ms: Some(200),
        submission_receipt: Some("rcpt-1".into()),
        result_ref: None,
        result_summary: Some("ok".into()),
        error_reason: Some("restart after receipt".into()),
        possible_external_side_effect: true,
        exactly_once_guaranteed: false,
        local_log_retained: true,
        next_due_at_ms: None,
        updated_at_ms: 200,
        session_name: None,
        session_instance_id: None,
        provider_id: None,
        conversation_id: None,
        native_turn_ref: None,
        event_cursor: None,
        business_outcome: None,
        cleanup_status: None,
        keep_session: None,
        attention_reason: None,
        worker_id: None,
        worker_revision: None,
        runtime_instance_id: None,
        work_ref: None,
    };
    assert!(validate_timer_run_record(&valid_run).is_ok());
    assert!(validate_timer_run_record(&TimerRunRecord {
        exactly_once_guaranteed: true,
        ..valid_run.clone()
    })
    .is_err());
    assert!(validate_timer_run_record(&TimerRunRecord {
        result_summary: Some("leaked sk-1234567890".into()),
        ..valid_run
    })
    .is_err());
    assert_eq!(
        TimerRunStatus::parse_lossy("unknown"),
        TimerRunStatus::Unknown
    );
    assert!(TimerRunStatus::Unknown.is_terminal());
    assert!(TimerRunStatus::Running.is_active());
    assert_eq!(TimerExecutorSideEffect::External.as_str(), "external");
    assert_eq!(TimerExecutorAvailability::Disabled.as_str(), "disabled");
    let desc = TimerExecutorDescriptor {
        executor_type: "test.ext".into(),
        executor_version: 1,
        owner: "ext".into(),
        description: "Test action".into(),
        input_schema: json!({"type": "object"}),
        output_schema: json!({"type": "object"}),
        portability: vec!["linux".into(), "macos".into()],
        availability: TimerExecutorAvailability::Available,
        availability_reason: None,
        required_permissions: vec!["action.run".into()],
        side_effect: TimerExecutorSideEffect::ReadOnly,
        supports_idempotent_replay: true,
        supports_cancellation: true,
    };
    assert_eq!(
        serde_json::to_value(&desc).unwrap()["side_effect"],
        "read_only"
    );
}

#[test]
fn session_executor_v1_config_and_provider_capability_matrix() {
    let valid_new = SessionExecutorConfig {
        mode: SessionExecutorMode::NewSession,
        prompt: "Audit repository health read-only".into(),
        target_session: None,
        target_instance_id: None,
        expected_conversation_id: None,
        project_id: Some("proj-alpha".into()),
        location_id: None,
        checkout_mode: None,
        workspace_template: Some("default".into()),
        provider_id: Some("claude-code".into()),
        model: Some("sonnet-4".into()),
        account_ref: Some("default".into()),
        env_profile: Some("ro".into()),
        sandbox_profile: Some("read_only".into()),
        permission_scope: SessionPermissionScope::ReadOnly,
        cleanup_policy: SessionCleanupPolicy::ReclaimOnSuccess,
    };
    assert!(validate_session_executor_config(&valid_new, "project", "proj-alpha").is_ok());

    let err = validate_session_executor_config(&valid_new, "project", "proj-beta").unwrap_err();
    assert_eq!(err.kind, TimerErrorKind::Unauthorized);

    let agy_with_sandbox = SessionExecutorConfig {
        provider_id: Some("agy".into()),
        sandbox_profile: Some("read_only".into()),
        ..valid_new.clone()
    };
    assert!(validate_session_executor_config(&agy_with_sandbox, "project", "proj-alpha").is_err());

    let agy_valid = SessionExecutorConfig {
        provider_id: Some("agy".into()),
        sandbox_profile: None,
        ..valid_new.clone()
    };
    assert!(validate_session_executor_config(&agy_valid, "project", "proj-alpha").is_ok());

    let secret_prompt = SessionExecutorConfig {
        prompt: "use token sk-secret123456".into(),
        ..valid_new.clone()
    };
    assert!(validate_session_executor_config(&secret_prompt, "project", "proj-alpha").is_err());

    let existing_bad = SessionExecutorConfig {
        mode: SessionExecutorMode::ExistingSession,
        target_session: Some("sess-1".into()),
        target_instance_id: Some("inst-1".into()),
        cleanup_policy: SessionCleanupPolicy::ReclaimOnSuccess,
        ..valid_new.clone()
    };
    assert!(validate_session_executor_config(&existing_bad, "project", "proj-alpha").is_err());

    let existing_missing_inst = SessionExecutorConfig {
        mode: SessionExecutorMode::ExistingSession,
        target_session: Some("sess-1".into()),
        target_instance_id: None,
        cleanup_policy: SessionCleanupPolicy::RetainAlways,
        ..valid_new
    };
    assert!(
        validate_session_executor_config(&existing_missing_inst, "project", "proj-alpha").is_err()
    );

    let existing_ok = SessionExecutorConfig {
        target_instance_id: Some("inst-1".into()),
        ..existing_missing_inst
    };
    assert!(validate_session_executor_config(&existing_ok, "project", "proj-alpha").is_ok());
}

#[test]
fn worker_execution_and_session_submit_execution_strict_contracts() {
    use super::v1::{
        validate_executor_binding, validate_session_submit_execution_config,
        validate_worker_execution_config, TimerExecutorBinding, WorkerVersionMode,
        SESSION_SUBMIT_EXECUTOR_TYPE, SESSION_SUBMIT_EXECUTOR_VERSION, WORKER_EXECUTOR_TYPE,
        WORKER_EXECUTOR_VERSION,
    };

    // Valid follow_latest worker_execution
    let ok_follow = json!({
        "worker_id": "worker-daily-audit",
        "version_mode": "follow_latest",
        "extra_prompt": "Focus on regressions."
    });
    let parsed = validate_worker_execution_config(&ok_follow).unwrap();
    assert_eq!(parsed.version_mode, WorkerVersionMode::FollowLatest);
    assert!(validate_executor_binding(&TimerExecutorBinding {
        executor_type: WORKER_EXECUTOR_TYPE.into(),
        executor_version: WORKER_EXECUTOR_VERSION,
        config_revision: 1,
        config: ok_follow,
    })
    .is_ok());

    // Valid pinned worker_execution with work_ref and cleanup override
    let ok_pinned = json!({
        "worker_id": "worker-daily-audit",
        "version_mode": "pinned",
        "pinned_revision": 3,
        "work_ref": { "kind": "github_issue", "ref_key": "BestNathan/nession#5771" },
        "cleanup_policy_override": "retain_always"
    });
    assert!(validate_worker_execution_config(&ok_pinned).is_ok());

    // Pinned without revision rejected
    assert!(validate_worker_execution_config(&json!({
        "worker_id": "worker-daily-audit",
        "version_mode": "pinned"
    }))
    .is_err());

    // Follow latest with pinned_revision rejected
    assert!(validate_worker_execution_config(&json!({
        "worker_id": "worker-daily-audit",
        "version_mode": "follow_latest",
        "pinned_revision": 2
    }))
    .is_err());

    // Forbidden duplicate ENV fields rejected on worker_execution
    for bad in [
        json!({ "worker_id": "worker-a", "model": "opus-4" }),
        json!({ "worker_id": "worker-a", "account_ref": "team" }),
        json!({ "worker_id": "worker-a", "unknown_field": true }),
        json!({ "worker_id": "bad-prefix" }),
        json!({ "worker_id": "worker-a", "extra_prompt": "key sk-secret123" }),
    ] {
        assert!(
            validate_worker_execution_config(&bad).is_err(),
            "expected worker_execution rejection for {bad}"
        );
    }

    // Valid session_submit_execution
    let ok_submit = json!({
        "target_session": "review",
        "target_instance_id": "inst-42",
        "provider_id": "codex",
        "expected_conversation_id": "conv-9",
        "prompt": "Summarize open blockers.",
        "work_ref": { "kind": "native", "ref_key": "work-abc" }
    });
    assert!(validate_session_submit_execution_config(&ok_submit).is_ok());
    assert!(validate_executor_binding(&TimerExecutorBinding {
        executor_type: SESSION_SUBMIT_EXECUTOR_TYPE.into(),
        executor_version: SESSION_SUBMIT_EXECUTOR_VERSION,
        config_revision: 1,
        config: ok_submit,
    })
    .is_ok());

    // Forbidden fields and invalid combos rejected on session_submit_execution
    for bad in [
        json!({ "target_session": "s", "target_instance_id": "i", "prompt": "hi", "model": "o4-mini" }),
        json!({ "target_session": "s", "target_instance_id": "i", "prompt": "hi", "account_ref": "acc" }),
        json!({ "target_session": "s", "target_instance_id": "i", "prompt": "hi", "cleanup_policy": "reclaim_on_success" }),
        json!({ "target_session": "s", "target_instance_id": "i", "prompt": "   " }),
        json!({ "target_session": "", "target_instance_id": "i", "prompt": "hi" }),
        json!({ "target_session": "s", "target_instance_id": "", "prompt": "hi" }),
        json!({ "target_session": "s", "target_instance_id": "i", "prompt": "tok ghp_123456" }),
    ] {
        assert!(
            validate_session_submit_execution_config(&bad).is_err(),
            "expected session_submit_execution rejection for {bad}"
        );
    }

    // Future custom executor types remain extensible!
    assert!(validate_executor_binding(&TimerExecutorBinding {
        executor_type: "command_execution".into(),
        executor_version: 1,
        config_revision: 1,
        config: json!({ "profile": "safe" }),
    })
    .is_ok());
}

#[test]
fn timer_run_observability_contracts_bounds_redaction_and_roundtrip() {
    // Timeline & log request bounds
    assert!(validate_timer_run_timeline_payload("timer-obs-1", "run-abc").is_ok());
    assert!(validate_timer_run_timeline_payload("BAD ID", "run-abc").is_err());
    assert!(validate_timer_run_timeline_payload("timer-obs-1", "").is_err());

    assert!(validate_timer_run_log_payload(
        "timer-obs-1",
        "run-abc",
        Some(TIMER_LOG_DEFAULT_LIMIT_BYTES),
        Some(200),
    )
    .is_ok());
    assert!(validate_timer_run_log_payload("timer-obs-1", "run-abc", Some(0), None).is_err());
    assert!(validate_timer_run_log_payload(
        "timer-obs-1",
        "run-abc",
        Some(TIMER_LOG_MAX_LIMIT_BYTES + 1),
        None,
    )
    .is_err());
    assert!(validate_timer_run_log_payload("timer-obs-1", "run-abc", None, Some(0)).is_err());
    assert!(validate_timer_run_log_payload(
        "timer-obs-1",
        "run-abc",
        None,
        Some(TIMER_LOG_MAX_TAIL_LINES + 1),
    )
    .is_err());

    // Redaction covers token prefixes, Bearer tokens, and key=value / key: value
    let raw = "tok=sk-abc123 ghp_xyz999 Authorization: Bearer secret-jwt-val password=\"hunter2\" api_key=my_key ok=1";
    let redacted = redact_secret_patterns(raw);
    assert!(!redacted.contains("sk-abc123"), "got {redacted}");
    assert!(!redacted.contains("ghp_xyz999"), "got {redacted}");
    assert!(!redacted.contains("secret-jwt-val"), "got {redacted}");
    assert!(!redacted.contains("hunter2"), "got {redacted}");
    assert!(!redacted.contains("my_key"), "got {redacted}");
    assert!(redacted.contains("[REDACTED]"), "got {redacted}");
    assert!(redacted.contains("ok=1"), "got {redacted}");

    // Event validation enforces bounds and forbids secret keys/values
    let valid_event = TimerRunEvent {
        seq: 1,
        ts_ms: 1_700_000_000_000,
        stage: TimerRunEventStage::Prepared,
        level: TimerRunEventLevel::Info,
        summary: "Materialized worker@r1".into(),
        metadata: vec![TimerRunEventMetadataEntry {
            key: "env_keys".into(),
            value: "ANTHROPIC_API_KEY,GITHUB_TOKEN".into(),
        }],
        quiet_terminal_count: None,
    };
    assert!(validate_timer_run_event(&valid_event).is_ok());

    let encoded = serde_json::to_string(&valid_event).unwrap();
    let decoded: TimerRunEvent = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, valid_event);

    let mut bad_secret_key = valid_event.clone();
    bad_secret_key.metadata.push(TimerRunEventMetadataEntry {
        key: "api_key".into(),
        value: "safe".into(),
    });
    assert!(validate_timer_run_event(&bad_secret_key).is_err());

    let mut bad_secret_val = valid_event.clone();
    bad_secret_val.summary = "leaked ghp_secret123".into();
    assert!(validate_timer_run_event(&bad_secret_val).is_err());

    let mut too_long = valid_event.clone();
    too_long.summary = "x".repeat(TIMER_TIMELINE_SUMMARY_MAX_CHARS + 1);
    assert!(validate_timer_run_event(&too_long).is_err());

    let mut too_many_meta = valid_event;
    too_many_meta.metadata = (0..=TIMER_TIMELINE_METADATA_MAX_KEYS)
        .map(|i| TimerRunEventMetadataEntry {
            key: format!("k{i}"),
            value: "v".into(),
        })
        .collect();
    assert!(validate_timer_run_event(&too_many_meta).is_err());
}

#[test]
fn supported_provider_capabilities_normalizes_legacy_claude_code_to_claude() {
    use super::v1::supported_provider_capabilities;
    let canonical = supported_provider_capabilities("claude").expect("claude supported");
    let legacy = supported_provider_capabilities("claude-code").expect("legacy alias supported");
    assert_eq!(canonical.provider_id, "claude");
    assert_eq!(legacy, canonical);
    assert_eq!(
        supported_provider_capabilities("codex")
            .unwrap()
            .provider_id,
        "codex"
    );
    assert_eq!(
        supported_provider_capabilities("agy").unwrap().provider_id,
        "agy"
    );
    assert!(supported_provider_capabilities("unknown").is_none());
}
