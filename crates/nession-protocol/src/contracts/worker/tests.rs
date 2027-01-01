use serde_json::json;

use super::v1::*;

fn sample_project_id() -> String {
    "project-123e4567-e89b-42d3-a456-426614174000".to_string()
}

fn valid_project_create() -> WorkerCreatePayload {
    WorkerCreatePayload {
        worker_id: None,
        name: "PR Reviewer".to_string(),
        description: "Review pull requests carefully".to_string(),
        target: WorkerTarget::Project {
            project_id: sample_project_id(),
            location_id: None,
            checkout_mode: None,
            agent_id: None,
            path: None,
        },
        env_selection: WorkerEnvSelection::InheritProject,
        sandbox_profile: None,
        permission_scope: WorkerPermissionScope::ReadOnly,
        provider_id: WorkerProviderId::ClaudeCode,
        launch_mode: WorkerLaunchMode::ManagedAcp,
        base_prompt: "Review:\n{{work}}".to_string(),
        cleanup_policy: WorkerCleanupPolicy::ReclaimOnSuccess,
        default_timeout_seconds: 900,
    }
}

#[test]
fn valid_project_and_direct_workers_pass_validation() {
    let project_payload = valid_project_create();
    assert!(validate_worker_create(&project_payload).is_ok());

    let direct_payload = WorkerCreatePayload {
        target: WorkerTarget::Direct {
            agent_id: "agent-linux-01".to_string(),
            working_dir: "/srv/ops".to_string(),
        },
        env_selection: WorkerEnvSelection::Replace {
            env_files: vec!["codex-default.env".to_string()],
        },
        provider_id: WorkerProviderId::Codex,
        launch_mode: WorkerLaunchMode::InteractiveTui,
        ..valid_project_create()
    };
    assert!(validate_worker_create(&direct_payload).is_ok());
}

#[test]
fn inherit_project_on_direct_target_fails_closed() {
    let payload = WorkerCreatePayload {
        target: WorkerTarget::Direct {
            agent_id: "agent-mbp".to_string(),
            working_dir: "/srv/ops".to_string(),
        },
        env_selection: WorkerEnvSelection::InheritProject,
        ..valid_project_create()
    };
    let err = validate_worker_create(&payload).expect_err("must reject inherit_project on direct");
    assert_eq!(err.kind, WorkerErrorKind::Invalid);
    assert!(err.message.contains("inherit_project"));
}

#[test]
fn rejects_duplicate_model_and_account_ref_fields() {
    let with_model = json!({
        "name": "Bad",
        "target": { "kind": "project", "project_id": sample_project_id() },
        "env_selection": { "kind": "inherit_project" },
        "provider_id": "claude-code",
        "base_prompt": "hi",
        "model": "claude-opus"
    });
    let err = reject_forbidden_worker_fields(&with_model).expect_err("model must be rejected");
    assert_eq!(err.kind, WorkerErrorKind::ForbiddenField);
    assert!(err.message.contains("#170"));
    assert!(serde_json::from_value::<WorkerCreatePayload>(with_model).is_err());

    let with_account = json!({
        "name": "Bad",
        "target": { "kind": "project", "project_id": sample_project_id() },
        "env_selection": { "kind": "inherit_project" },
        "provider_id": "codex",
        "base_prompt": "hi",
        "account_ref": "acct-prod"
    });
    let err =
        reject_forbidden_worker_fields(&with_account).expect_err("account_ref must be rejected");
    assert_eq!(err.kind, WorkerErrorKind::ForbiddenField);
    assert!(serde_json::from_value::<WorkerCreatePayload>(with_account).is_err());
}

#[test]
fn target_is_mutually_exclusive_and_denies_unknown_fields() {
    let mixed = json!({
        "kind": "direct",
        "agent_id": "agent-1",
        "working_dir": "/tmp/work",
        "project_id": sample_project_id()
    });
    assert!(serde_json::from_value::<WorkerTarget>(mixed).is_err());

    let relative_direct = WorkerCreatePayload {
        target: WorkerTarget::Direct {
            agent_id: "agent-1".to_string(),
            working_dir: "relative/dir".to_string(),
        },
        env_selection: WorkerEnvSelection::Replace { env_files: vec![] },
        ..valid_project_create()
    };
    assert!(validate_worker_create(&relative_direct).is_err());
}

#[test]
fn enforces_timeout_prompt_env_and_secret_bounds() {
    let bad_timeout = WorkerCreatePayload {
        default_timeout_seconds: 10,
        ..valid_project_create()
    };
    assert!(validate_worker_create(&bad_timeout).is_err());

    let empty_prompt = WorkerCreatePayload {
        base_prompt: "   ".to_string(),
        ..valid_project_create()
    };
    assert!(validate_worker_create(&empty_prompt).is_err());

    let traversal_env = WorkerCreatePayload {
        env_selection: WorkerEnvSelection::Replace {
            env_files: vec!["../secret.env".to_string()],
        },
        ..valid_project_create()
    };
    assert!(validate_worker_create(&traversal_env).is_err());

    let dup_env = WorkerCreatePayload {
        env_selection: WorkerEnvSelection::Replace {
            env_files: vec!["a.env".to_string(), "a.env".to_string()],
        },
        ..valid_project_create()
    };
    assert!(validate_worker_create(&dup_env).is_err());

    let leaked_secret = WorkerCreatePayload {
        base_prompt: "use token ghp_abc123456".to_string(),
        ..valid_project_create()
    };
    assert!(validate_worker_create(&leaked_secret).is_err());
}

#[test]
fn validates_work_refs_and_github_issue_parser() {
    assert!(validate_worker_work_ref(&WorkerWorkRef {
        kind: WorkerWorkRefKind::Native,
        ref_key: "work-123e4567".to_string(),
    })
    .is_ok());
    assert!(validate_worker_work_ref(&WorkerWorkRef {
        kind: WorkerWorkRefKind::Native,
        ref_key: "bad-123".to_string(),
    })
    .is_err());
    assert!(validate_worker_work_ref(&WorkerWorkRef {
        kind: WorkerWorkRefKind::GithubIssue,
        ref_key: "BestNathan/nession#5770".to_string(),
    })
    .is_ok());
    assert_eq!(
        parse_github_issue_ref("BestNathan/nession#5770"),
        Some(("BestNathan".to_string(), "nession".to_string(), 5770))
    );
    assert_eq!(
        parse_github_issue_ref("github.com/BestNathan/nession#5770"),
        Some(("bestnathan".to_string(), "nession".to_string(), 5770))
    );
    assert!(parse_github_issue_ref("BestNathan/nession#0").is_none());
    assert!(parse_github_issue_ref("BestNathan/nession/extra#1").is_none());
    assert!(parse_github_issue_ref("github.com/a/b/c#1").is_none());
    assert!(parse_github_issue_ref("not-a-ref").is_none());
}

#[test]
fn worker_update_requires_positive_expected_revision() {
    let payload = WorkerUpdatePayload {
        worker_id: "worker-abc-123".to_string(),
        expected_revision: 0,
        name: "Updated".to_string(),
        description: String::new(),
        target: WorkerTarget::Project {
            project_id: sample_project_id(),
            location_id: None,
            checkout_mode: None,
            agent_id: None,
            path: None,
        },
        env_selection: WorkerEnvSelection::InheritProject,
        sandbox_profile: None,
        permission_scope: WorkerPermissionScope::WorkspaceWrite,
        provider_id: WorkerProviderId::Agy,
        launch_mode: WorkerLaunchMode::ManagedAcp,
        base_prompt: "Fix it".to_string(),
        cleanup_policy: WorkerCleanupPolicy::RetainAlways,
        default_timeout_seconds: 600,
    };
    assert!(validate_worker_update(&payload).is_err());
    let ok_payload = WorkerUpdatePayload {
        expected_revision: 2,
        ..payload
    };
    assert!(validate_worker_update(&ok_payload).is_ok());
}

#[cfg(feature = "schema")]
#[test]
fn json_schema_forbids_additional_properties_and_omits_model_and_account_ref() {
    let schema = schemars::schema_for!(WorkerDefinition);
    let value = serde_json::to_value(&schema).expect("serialize schema");
    assert_eq!(
        value.get("additionalProperties"),
        Some(&serde_json::json!(false))
    );
    let props = value
        .get("properties")
        .and_then(|v| v.as_object())
        .expect("properties map");
    assert!(!props.contains_key("model"));
    assert!(!props.contains_key("account_ref"));
}

#[test]
fn worker_provider_id_delegates_to_canonical_coding_agent_provider_id() {
    use crate::contracts::coding_agent::CodingAgentProviderId;

    let legacy: WorkerProviderId = serde_json::from_str("\"claude-code\"").unwrap();
    let canonical: WorkerProviderId = serde_json::from_str("\"claude\"").unwrap();
    assert_eq!(legacy, WorkerProviderId::ClaudeCode);
    assert_eq!(canonical, WorkerProviderId::ClaudeCode);
    // Worker v1 wire/DB serialization remains backward-compatible.
    assert_eq!(legacy.as_str(), "claude-code");
    assert_eq!(serde_json::to_string(&legacy).unwrap(), "\"claude-code\"");
    // Runtime/routing projection is always canonical.
    assert_eq!(legacy.canonical(), CodingAgentProviderId::Claude);
    assert_eq!(legacy.coding_agent_provider_id(), "claude");
    assert_eq!(WorkerProviderId::Codex.coding_agent_provider_id(), "codex");
    assert_eq!(WorkerProviderId::Agy.coding_agent_provider_id(), "agy");
    assert!(serde_json::from_str::<WorkerProviderId>("\"unknown-agent\"").is_err());
}
