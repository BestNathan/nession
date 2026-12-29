use super::v1::*;

const SAMPLE_WORK_ID: &str = "work-12345678-1234-4234-8234-1234567890ab";
const SAMPLE_BINDING_ID: &str = "wb-abcdef01-2345-4678-9abc-def012345678";

#[test]
fn canonicalizes_github_issue_keys_to_lowercase() {
    let key = canonicalize_github_issue_key("GitHub.COM/BestNathan/Nession#2541").unwrap();
    assert_eq!(key, "github.com/bestnathan/nession#2541");

    let ghe = canonicalize_github_issue_key("  git.corp.example.com/Team-A/Repo_1.2#42  ").unwrap();
    assert_eq!(ghe, "git.corp.example.com/team-a/repo_1.2#42");

    let local = canonicalize_github_issue_key("LOCALHOST/Dev/App#7").unwrap();
    assert_eq!(local, "localhost/dev/app#7");
}

#[test]
fn rejects_raw_urls_and_malformed_github_issue_keys() {
    let invalid = [
        "",
        "https://github.com/BestNathan/nession/issues/2541",
        "http://github.com/BestNathan/nession#2541",
        "github.com/owner/repo#0",
        "github.com/owner/repo#-5",
        "github.com/owner/repo#+5",
        "github.com/owner/repo#01",
        "github.com/owner/repo#abc",
        "github.com/owner/repo#1#2",
        "github.com/owner/repo",
        "github.com/owner/repo.git#12",
        "github.com/owner/../repo#12",
        "github.com/../repo#12",
        "github.com/owner/repo/extra#12",
        "no-dot-host/owner/repo#12",
        ".github.com/owner/repo#12",
        "github.com/owner/repo#12?foo=bar",
        "github.com/owner/repo#12\n",
        "github.com/owner/repo #12",
    ];
    for raw in invalid {
        assert_eq!(
            canonicalize_github_issue_key(raw),
            Err(WorkValidationError::InvalidGithubIssueKey),
            "expected rejection for `{raw}`"
        );
    }
}

#[test]
fn validates_native_and_binding_identifiers() {
    assert!(is_valid_native_work_id(SAMPLE_WORK_ID));
    assert!(!is_valid_native_work_id("work-NOT-A-UUID"));
    assert!(!is_valid_native_work_id(
        "work-12345678-1234-4234-8234-1234567890AB"
    ));
    assert!(!is_valid_native_work_id(
        "project-12345678-1234-4234-8234-1234567890ab"
    ));

    assert!(is_valid_work_binding_id(SAMPLE_BINDING_ID));
    assert!(!is_valid_work_binding_id("wb-123"));
    assert!(!is_valid_work_binding_id(SAMPLE_WORK_ID));
}

#[test]
fn canonicalize_work_ref_formats_canonical_strings() {
    let native = canonicalize_work_ref(WorkRefKind::Native, SAMPLE_WORK_ID).unwrap();
    assert_eq!(
        native.canonical_string(),
        format!("native:{SAMPLE_WORK_ID}")
    );

    let gh = canonicalize_work_ref(WorkRefKind::GithubIssue, "GitHub.com/Org/Repo#9").unwrap();
    assert_eq!(gh.canonical_string(), "github_issue:github.com/org/repo#9");

    assert_eq!(
        canonicalize_work_ref(WorkRefKind::Native, "bad"),
        Err(WorkValidationError::InvalidWorkId)
    );
}

#[test]
fn validates_native_work_draft_and_preserves_multiline_description() {
    let normalized = validate_native_work_draft(
        "  Fix reconnect scroll  ",
        Some("Line 1\n\tLine 2"),
        NativeWorkStatus::InProgress,
        Some("  project-abc  "),
    )
    .unwrap();
    assert_eq!(normalized.title, "Fix reconnect scroll");
    assert_eq!(normalized.description.as_deref(), Some("Line 1\n\tLine 2"));
    assert_eq!(normalized.status, NativeWorkStatus::InProgress);
    assert_eq!(normalized.project_id.as_deref(), Some("project-abc"));

    assert_eq!(
        validate_native_work_draft("   ", None, NativeWorkStatus::Open, None),
        Err(WorkValidationError::EmptyTitle)
    );
    assert_eq!(
        validate_native_work_draft("ok\0bad", None, NativeWorkStatus::Open, None),
        Err(WorkValidationError::TitleHasControlCharacters)
    );
    assert_eq!(
        validate_native_work_draft("ok", Some("a\0b"), NativeWorkStatus::Open, None),
        Err(WorkValidationError::DescriptionHasControlCharacters)
    );
    assert_eq!(
        validate_native_work_draft("ok", None, NativeWorkStatus::Open, Some("has space")),
        Err(WorkValidationError::ProjectIdHasInvalidCharacters)
    );
}

#[test]
fn validates_binding_input_and_round_trips_json() {
    let payload = WorkBindingCreatePayload {
        work_ref_kind: WorkRefKind::GithubIssue,
        work_ref_key: "GitHub.com/Example/Nession#2541".to_string(),
        agent_id: "mac-studio".to_string(),
        session_id: "mac-studio:dev".to_string(),
        instance_id: "inst_01".to_string(),
        relation_state: None,
        sort_order: Some(1),
        dispatch_meta: Some(WorkDispatchMeta {
            provider_id: "claude-code".to_string(),
            operation_request_id: "req_001".to_string(),
            dispatched_at: 1_767_000_000,
        }),
    };
    let normalized = validate_work_binding_input(&payload).unwrap();
    assert_eq!(
        normalized.work_ref.work_ref_key,
        "github.com/example/nession#2541"
    );
    assert_eq!(normalized.relation_state, WorkRelationState::Active);

    let json = serde_json::to_string(&payload).unwrap();
    let decoded: WorkBindingCreatePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, payload);
    assert!(!json.contains("relation_state"));

    let bad = WorkBindingCreatePayload {
        instance_id: "   ".to_string(),
        ..payload
    };
    assert_eq!(
        validate_work_binding_input(&bad),
        Err(WorkValidationError::EmptyInstanceId)
    );
}
