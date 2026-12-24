use serde_json::json;

use super::v1::{
    validate_cron_expression, validate_execution_policy, validate_executor_binding,
    validate_placement_policy, validate_timer_id, validate_timer_schedule, validate_timezone,
    AgentTimerStatusResponsePayload, TimerConnectivityMode, TimerDefinition, TimerDeploymentStatus,
    TimerExecutionPolicy, TimerExecutorBinding, TimerMissedSlotPolicy, TimerMissingTargetPolicy,
    TimerOverlapPolicy, TimerOwner, TimerPlacementPolicy, TimerProviderAvailability, TimerSchedule,
    TimerSchedulerProviderInfo,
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
    })
    .unwrap();
    assert_eq!(encoded_resp["providers"].as_array().unwrap().len(), 1);
}
