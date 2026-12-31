//! Contract and validation tests for `project` v1 (#3021, #5787).

use super::v1::*;
use crate::contracts::session::v1::ManagedToolchainRequest;

fn location(agent_id: &str, path: &str) -> ProjectLocationInput {
    ProjectLocationInput::legacy(agent_id, path)
}

fn source(repository_url: &str, reference: &str) -> ProjectSource {
    ProjectSource {
        repository_url: repository_url.to_string(),
        reference: reference.to_string(),
    }
}

#[test]
fn a_name_only_project_is_valid() {
    let normalized = validate_project_draft("  Notes  ", None, None, &[], None, None).unwrap();
    assert_eq!(normalized.name, "Notes");
    assert!(normalized.description.is_none());
    assert!(normalized.source.is_none());
    assert!(normalized.locations.is_empty());
    assert!(normalized.session_defaults.is_none());
    assert!(normalized.image_digest.is_none());
}

#[test]
fn a_create_payload_with_only_a_name_deserializes() {
    let payload: ProjectCreatePayload =
        serde_json::from_value(serde_json::json!({ "name": "Notes" })).unwrap();
    assert_eq!(payload.name, "Notes");
    assert!(payload.description.is_none());
    assert!(payload.source.is_none());
    assert!(payload.locations.is_empty());
    assert!(payload.session_defaults.is_none());
    assert!(payload.image_digest.is_none());
}

#[test]
fn legacy_and_unified_location_inputs_deserialize_and_migrate_deterministically() {
    let legacy_json = serde_json::json!({
        "agent_id": "agent-a",
        "path": "/Users/nathan/code/nession"
    });
    let parsed: ProjectLocationInput = serde_json::from_value(legacy_json).unwrap();
    assert!(matches!(parsed, ProjectLocationInput::Legacy(_)));

    let id1 = deterministic_legacy_location_id(
        "project-123e4567-e89b-42d3-a456-426614174000",
        "agent-a",
        "/srv/app",
    );
    let id2 = deterministic_legacy_location_id(
        "project-123e4567-e89b-42d3-a456-426614174000",
        "agent-a",
        "/srv/app",
    );
    let id3 = deterministic_legacy_location_id(
        "project-123e4567-e89b-42d3-a456-426614174000",
        "agent-b",
        "/srv/app",
    );
    assert_eq!(id1, id2);
    assert_ne!(id1, id3);
    assert!(is_valid_location_id(&id1));
    assert!(!is_valid_location_id("project_location:agent-a:/srv/app"));
    assert!(!is_valid_location_id("loc-not-a-uuid"));
}

#[test]
fn managed_location_validates_without_host_path() {
    let ws = "ws_12345678-1234-4234-8234-123456789abc";
    let digest = format!("sha256:{}", "a".repeat(64));
    let draft = ProjectLocationInput::Unified(ProjectLocationDraft {
        location_id: None,
        name: Some("Cloud Sandbox".to_string()),
        is_default: true,
        kind: LocationKind::Managed {
            agent_id: "agent-linux".to_string(),
            workspace_id: ws.to_string(),
            lower_digests: vec![digest.clone()],
            base_digest: Some(digest.clone()),
            toolchains: vec![ManagedToolchainRequest {
                digest,
                target: Some("/opt/rust".to_string()),
            }],
        },
        checkout_policy: LocationCheckoutPolicy::default(),
    });
    let normalized = validate_project_draft("Cloud", None, None, &[draft], None, None).unwrap();
    assert_eq!(normalized.locations.len(), 1);
    assert!(normalized.locations[0].is_default);
    let json = serde_json::to_value(&normalized.locations[0].kind).unwrap();
    assert_eq!(json["type"], "managed");
    assert!(json.get("path").is_none());

    // Reject a forged `path` field inside Managed kind (deny_unknown_fields).
    let forged = serde_json::json!({
        "type": "managed",
        "agent_id": "agent-linux",
        "workspace_id": ws,
        "path": "/var/lib/nession/secret-cache"
    });
    assert!(serde_json::from_value::<LocationKind>(forged).is_err());

    // Reject forged `path` inside LocationManagedTelemetry.
    let bad_telemetry = serde_json::json!({
        "workspace_id": ws,
        "status": "available",
        "path": "/var/lib/nession/secret-cache"
    });
    assert!(serde_json::from_value::<LocationManagedTelemetry>(bad_telemetry).is_err());
}

#[test]
fn checkout_policy_and_worktree_validators_enforce_bounds() {
    let ok = validate_checkout_policy(&LocationCheckoutPolicy {
        default_mode: LocationCheckoutMode::Worktree,
        root_protection: RootProtection::ForbidDirect,
        worktree_base_dir: Some(".claude/worktrees".to_string()),
        default_base_ref: Some("origin/main".to_string()),
        fetch_before_worktree: true,
    })
    .unwrap();
    assert_eq!(ok.root_protection, RootProtection::ForbidDirect);
    assert!(ok.fetch_before_worktree);

    assert_eq!(
        validate_checkout_policy(&LocationCheckoutPolicy {
            worktree_base_dir: Some("/tmp/../escape".to_string()),
            ..LocationCheckoutPolicy::default()
        }),
        Err(ProjectValidationError::InvalidWorktreeBaseDir)
    );
    assert_eq!(
        validate_checkout_policy(&LocationCheckoutPolicy {
            default_base_ref: Some("--upload-pack=bad".to_string()),
            ..LocationCheckoutPolicy::default()
        }),
        Err(ProjectValidationError::InvalidDefaultBaseRef)
    );
    assert_eq!(
        validate_worktree_slug("Feat_5787-A").unwrap(),
        "feat_5787-a"
    );
    assert_eq!(
        validate_worktree_slug("../escape"),
        Err(ProjectValidationError::InvalidWorktreeSlug)
    );
    assert_eq!(validate_worktree_branch("feat/5787").unwrap(), "feat/5787");
    assert_eq!(
        validate_worktree_branch("bad..branch"),
        Err(ProjectValidationError::InvalidWorktreeBranch)
    );
}

#[test]
fn source_locations_defaults_and_digest_round_trip() {
    let draft = ProjectCreatePayload {
        name: "Nession".to_string(),
        description: Some("Workspace for Nession".to_string()),
        source: Some(source("git@github.com:BestNathan/nession.git", "main")),
        locations: vec![
            location("agent-a", "/Users/nathan/code/nession"),
            location("agent-b", "/workspace/nession"),
        ],
        session_defaults: Some(ProjectSessionDefaults {
            shell: Some("/bin/zsh".to_string()),
            env_profile_ids: vec!["dev".to_string(), "prod".to_string()],
            sandbox_policy_ref: Some("sandbox/default".to_string()),
        }),
        image_digest: Some(format!("sha256:{}", "a".repeat(64))),
        request_id: None,
    };

    let normalized = validate_project_draft(
        &draft.name,
        draft.description.as_deref(),
        draft.source.as_ref(),
        &draft.locations,
        draft.session_defaults.as_ref(),
        draft.image_digest.as_deref(),
    )
    .unwrap();
    assert_eq!(normalized.source, draft.source);
    assert_eq!(normalized.locations.len(), 2);
    assert_eq!(normalized.session_defaults, draft.session_defaults);

    let loc = ProjectLocation::from_legacy(
        "project-123e4567-e89b-42d3-a456-426614174000",
        "agent-a",
        "/Users/nathan/code/nession",
        true,
        10,
        20,
    );
    let project = Project {
        project_id: "project-123e4567-e89b-42d3-a456-426614174000".to_string(),
        revision: 1,
        name: normalized.name,
        description: normalized.description,
        source: normalized.source,
        locations: vec![loc],
        session_defaults: normalized.session_defaults,
        image_digest: normalized.image_digest,
        created_at: 10,
        updated_at: 20,
    };
    let json = serde_json::to_value(&project).unwrap();
    assert_eq!(json["source"]["ref"], "main");
    assert_eq!(json["locations"][0]["kind"]["type"], "existing");
    assert_eq!(json["locations"][0]["kind"]["agent_id"], "agent-a");
    let decoded: Project = serde_json::from_value(json).unwrap();
    assert_eq!(decoded, project);
}

#[test]
fn names_descriptions_and_locations_are_trimmed() {
    let normalized = validate_project_draft(
        "  Spaced  ",
        Some("  Description  "),
        None,
        &[location("  agent-a  ", "/srv/work")],
        None,
        None,
    )
    .unwrap();
    assert_eq!(normalized.name, "Spaced");
    assert_eq!(normalized.description.as_deref(), Some("Description"));
    assert_eq!(normalized.locations[0].kind.agent_id(), "agent-a");
}

#[test]
fn multiple_default_locations_are_rejected() {
    let a = ProjectLocationInput::Unified(ProjectLocationDraft {
        location_id: None,
        name: Some("A".to_string()),
        is_default: true,
        kind: LocationKind::Existing {
            agent_id: "agent-a".to_string(),
            path: "/srv/a".to_string(),
        },
        checkout_policy: LocationCheckoutPolicy::default(),
    });
    let b = ProjectLocationInput::Unified(ProjectLocationDraft {
        location_id: None,
        name: Some("B".to_string()),
        is_default: true,
        kind: LocationKind::Existing {
            agent_id: "agent-b".to_string(),
            path: "/srv/b".to_string(),
        },
        checkout_policy: LocationCheckoutPolicy::default(),
    });
    assert_eq!(
        validate_project_draft("Multi", None, None, &[a, b], None, None),
        Err(ProjectValidationError::MultipleDefaultLocations)
    );
}

#[test]
fn duplicate_existing_and_managed_locations_are_rejected() {
    let e1 = location("agent-a", "/srv/a");
    let e2 = location("agent-a", "/srv/a");
    assert_eq!(
        validate_project_draft("Dup", None, None, &[e1, e2], None, None),
        Err(ProjectValidationError::DuplicateLocation { index: 1 })
    );
    let ws = "ws_12345678-1234-4234-8234-123456789abc";
    let m1 = ProjectLocationInput::Unified(ProjectLocationDraft {
        location_id: None,
        name: None,
        is_default: false,
        kind: LocationKind::Managed {
            agent_id: "agent-a".to_string(),
            workspace_id: ws.to_string(),
            lower_digests: Vec::new(),
            base_digest: None,
            toolchains: Vec::new(),
        },
        checkout_policy: LocationCheckoutPolicy::default(),
    });
    let m2 = m1.clone();
    assert_eq!(
        validate_project_draft("DupM", None, None, &[m1, m2], None, None),
        Err(ProjectValidationError::DuplicateLocation { index: 1 })
    );
}

#[test]
fn invalid_paths_agents_and_digests_are_rejected() {
    assert!(validate_project_draft("P", None, None, &[location("", "/a")], None, None).is_err());
    assert!(validate_project_draft("P", None, None, &[location("a b", "/a")], None, None).is_err());
    assert!(validate_project_draft("P", None, None, &[location("a", "rel")], None, None).is_err());
    assert!(
        validate_project_draft("P", None, None, &[location("a", "/a/../b")], None, None).is_err()
    );
    assert!(validate_project_draft("P", None, None, &[], None, Some("sha256:bad")).is_err());
    assert!(!is_valid_project_id("not-a-project"));
    assert!(is_valid_project_id(
        "project-123e4567-e89b-42d3-a456-426614174000"
    ));
}

#[test]
fn project_patch_distinguishes_omitted_null_and_value_and_rejects_locations() {
    let empty: ProjectPatch = serde_json::from_value(serde_json::json!({})).unwrap();
    assert!(empty.is_empty());

    let patch: ProjectPatch = serde_json::from_value(serde_json::json!({
        "name": "Renamed",
        "description": null,
        "image_digest": format!("sha256:{}", "f".repeat(64))
    }))
    .unwrap();
    assert!(!patch.is_empty());
    assert_eq!(patch.name.as_deref(), Some("Renamed"));
    assert_eq!(patch.description, Some(None));
    assert!(patch.source.is_none());
    assert!(patch.session_defaults.is_none());
    assert_eq!(
        patch.image_digest,
        Some(Some(format!("sha256:{}", "f".repeat(64))))
    );

    // `locations` is strictly forbidden inside ProjectPatch.
    assert!(
        serde_json::from_value::<ProjectPatch>(serde_json::json!({ "locations": [] })).is_err()
    );

    // Missing `revision` defaults to 1 for backward compatibility.
    let legacy: Project = serde_json::from_value(serde_json::json!({
        "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
        "name": "Legacy",
        "locations": [],
        "created_at": 1,
        "updated_at": 2
    }))
    .unwrap();
    assert_eq!(legacy.revision, 1);
}

#[test]
fn env_filename_validator_rejects_traversal_and_non_env_suffix() {
    assert!(is_valid_env_filename("base.env"));
    assert!(is_valid_env_filename("prod-us.env"));
    for bad in [
        "",
        ".env",
        "base",
        "../base.env",
        "dir/base.env",
        "a\\b.env",
        "a b.env",
    ] {
        assert!(!is_valid_env_filename(bad), "should reject {bad:?}");
    }
    assert!(validate_project_draft(
        "P",
        None,
        None,
        &[],
        Some(&ProjectSessionDefaults {
            shell: None,
            env_profile_ids: vec!["../secret.env".to_string()],
            sandbox_policy_ref: None,
        }),
        None,
    )
    .is_err());
}
