use super::v1::*;
use crate::contracts::sandbox::v1::{
    SandboxActionResult, SandboxFieldError, SandboxPreflightResult,
};

#[test]
fn a_process_snapshot_round_trips_with_its_honest_unknowns() {
    // #2514: the wire must be able to say "not sampled" without a number, and
    // must keep a sampled zero looking like an observation rather than an
    // absence. Both are asserted in one round trip because that is the shape a
    // consumer actually has to render.
    let snapshot = ProcessSnapshot {
        session_name: "work".to_string(),
        snapshot_at_ms: 1_700_000_000_000,
        platform: "linux".to_string(),
        methods: vec![
            ProcessDiscoveryMethod::Cgroup,
            ProcessDiscoveryMethod::ProcessTree,
        ],
        panes: vec![PaneProcessSnapshot {
            session_ids: vec!["$0".to_string(), "$1".to_string()],
            session_names: vec!["work".to_string(), "linked".to_string()],
            window_id: "@1".to_string(),
            window_index: 1,
            window_name: "editor".to_string(),
            pane_id: "%3".to_string(),
            pane_index: 0,
            pane_pid: Some(4242),
            pane_tty: Some("/dev/pts/3".to_string()),
            method: ProcessDiscoveryMethod::Cgroup,
            coverage: ProcessCoverage::Complete,
            reason_codes: vec!["shared_window".to_string()],
            processes: vec![DiscoveredProcess {
                pid: 4242,
                parent_pid: Some(1),
                start_time_ms: Some(1_699_999_000_000),
                tty: Some("/dev/pts/3".to_string()),
                sid: Some(4242),
                pgid: Some(4242),
                executable: "bash".to_string(),
                command: "bash -l --token [REDACTED]".to_string(),
                command_state: ProcessMetricState::Sampled,
                command_reason: None,
                redacted: true,
                truncated: false,
                cpu_percent: ProcessMetric::sampled(0.0),
                rss_mib: ProcessMetric::sampled(12.5),
                threads: ProcessMetric::unavailable(
                    ProcessMetricState::Denied,
                    "proc_status_denied",
                ),
                elapsed_ms: ProcessMetric::sampled(60_000.0),
                io_read_kib_per_s: ProcessMetric::unavailable(
                    ProcessMetricState::Unsupported,
                    "no_io_counters",
                ),
                io_write_kib_per_s: ProcessMetric::unavailable(
                    ProcessMetricState::Unsupported,
                    "no_io_counters",
                ),
            }],
        }],
        truncated: false,
        limits: ProcessDiscoveryLimits {
            max_processes: 512,
            max_depth: 32,
            cpu_window_ms: 150,
        },
    };

    let encoded = serde_json::to_value(&snapshot).unwrap();
    let decoded: ProcessSnapshot = serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(decoded, snapshot);

    // A sampled zero keeps its value; an unsupported metric carries no value.
    assert_eq!(
        encoded["panes"][0]["processes"][0]["cpu_percent"]["value"],
        0.0
    );
    assert_eq!(
        encoded["panes"][0]["processes"][0]["cpu_percent"]["state"],
        "sampled"
    );
    assert!(encoded["panes"][0]["processes"][0]["threads"]
        .get("value")
        .is_none());
    assert_eq!(
        encoded["panes"][0]["processes"][0]["threads"]["state"],
        "denied"
    );
}

#[test]
fn a_process_refusal_is_not_a_snapshot() {
    // The untagged reply is only safe while the two shapes are disjoint. This
    // pins the discriminant: a refusal decodes to Refused, and a snapshot
    // decodes to Snapshot, with no field overlap required.
    let refusal: ServerSessionProcessesReply = serde_json::from_value(serde_json::json!({
        "status": "error",
        "message": "Not authenticated"
    }))
    .unwrap();
    assert!(matches!(refusal, ServerSessionProcessesReply::Refused(_)));

    let reply: ServerSessionProcessesReply = serde_json::from_value(serde_json::json!({
        "snapshot": {
            "session_name": "s",
            "snapshot_at_ms": 1,
            "platform": "macos",
            "methods": [],
            "panes": [],
            "truncated": false,
            "limits": { "max_processes": 1, "max_depth": 1, "cpu_window_ms": 1 }
        }
    }))
    .unwrap();
    assert!(matches!(reply, ServerSessionProcessesReply::Snapshot(_)));
}

#[test]
fn test_default_attach_mode() {
    assert_eq!(default_attach_mode(), "p2p");
}

#[test]
fn test_terminal_resize_payload_serde() {
    let payload = AgentTerminalResizePayload {
        session_id: "session-123".to_string(),
        cols: 120,
        rows: 40,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let deserialized: AgentTerminalResizePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized.session_id, "session-123");
    assert_eq!(deserialized.cols, 120);
    assert_eq!(deserialized.rows, 40);
}

#[test]
fn test_server_terminal_resize_payload_serde() {
    let payload = ServerTerminalResizePayload {
        session_id: "session-123".to_string(),
        cols: 120,
        rows: 40,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let deserialized: ServerTerminalResizePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized.session_id, "session-123");
    assert_eq!(deserialized.cols, 120);
    assert_eq!(deserialized.rows, 40);
}

#[test]
fn test_client_session_attach_reply_states_the_agent_token() {
    // #3440: the authenticated attach hands off the resolved Agent's durable
    // token. The relay arm omits it because the Server dials the Agent itself.
    let reply: ClientSessionAttachReply = serde_json::from_value(serde_json::json!({
        "status": "success",
        "mode": "p2p",
        "session_id": "agent:session",
        "agent_token": "agent-token"
    }))
    .unwrap();
    let ClientSessionAttachReply::Attached(payload) = reply else {
        panic!("expected the attached arm");
    };
    assert_eq!(
        payload
            .agent_token
            .as_ref()
            .map(crate::secret::RedactedToken::as_str),
        Some("agent-token")
    );

    let legacy: ClientSessionAttachReply = serde_json::from_value(serde_json::json!({
        "status": "success",
        "mode": "relay",
        "session_id": "agent:session"
    }))
    .unwrap();
    let ClientSessionAttachReply::Attached(legacy) = legacy else {
        panic!("expected the attached arm");
    };
    assert_eq!(legacy.agent_token, None);
}

#[test]
fn test_client_session_attach_payload_default_env_snapshots() {
    let json = serde_json::json!({
        "session_id": "agent:session",
        "preferred_mode": "relay"
    });
    let payload: ClientSessionAttachPayload = serde_json::from_value(json).unwrap();
    assert_eq!(payload.session_id, "agent:session");
    assert_eq!(payload.preferred_mode, "relay");
    assert!(payload.env_snapshots.is_empty());
}

#[test]
fn test_client_session_attach_payload_with_env_snapshots() {
    let json = serde_json::json!({
        "session_id": "agent:session",
        "preferred_mode": "relay",
        "env_snapshots": [{
            "name": "staging.env",
            "source": "server",
            "vars": [["NODE_ENV", "staging"], ["DEBUG", "true"]],
            "warnings": []
        }]
    });
    let payload: ClientSessionAttachPayload = serde_json::from_value(json).unwrap();
    assert_eq!(payload.env_snapshots.len(), 1);
    assert_eq!(payload.env_snapshots[0].name, "staging.env");
    assert_eq!(payload.env_snapshots[0].vars.len(), 2);
}

#[test]
fn test_server_session_create_payload() {
    let payload = ServerSessionCreatePayload {
        persist_receipt: false,
        request_id: "req-1".to_string(),
        name: "my-session".to_string(),
        width: 120,
        height: 40,
        working_dir: None,
        env_snapshots: Vec::new(),
        binding_profiles: Vec::new(),
        binding_revision: None,
        terminal_cols: None,
        sandbox: None,
        managed: None,
        initial_metadata: None,
        parent: None,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: ServerSessionCreatePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.request_id, "req-1");
    assert_eq!(decoded.name, "my-session");
    assert_eq!(decoded.width, 120);
    assert_eq!(decoded.height, 40);
}

#[test]
fn test_server_session_create_default_dimensions() {
    let json = r#"{"request_id":"req-1","name":"sess"}"#;
    let decoded: ServerSessionCreatePayload = serde_json::from_str(json).unwrap();
    assert_eq!(decoded.width, 80);
    assert_eq!(decoded.height, 24);
}

#[test]
fn test_server_session_kill_payload() {
    let payload = ServerSessionKillPayload {
        request_id: "req-2".to_string(),
        name: "doomed".to_string(),
        expected_instance_id: None,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: ServerSessionKillPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.request_id, "req-2");
    assert_eq!(decoded.name, "doomed");
    assert!(
        !json.contains("expected_instance_id"),
        "an absent precondition stays absent on the legacy wire"
    );

    // #4302: a guarded kill carries the caller-observed incarnation.
    let guarded = ServerSessionKillPayload {
        expected_instance_id: Some("instance-a".to_string()),
        ..payload
    };
    let json = serde_json::to_string(&guarded).unwrap();
    let decoded: ServerSessionKillPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.expected_instance_id.as_deref(), Some("instance-a"));
}

#[test]
fn test_agent_command_response_payload() {
    let payload = AgentCommandResponsePayload {
        request_id: "req-1".to_string(),
        command: "session.create".to_string(),
        success: true,
        error: None,
        session_name: Some("new-session".to_string()),
        sandbox: None,
        instance_id: Some("instance-a".to_string()),
        metadata: None,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: AgentCommandResponsePayload = serde_json::from_str(&json).unwrap();
    assert!(decoded.success);
    assert_eq!(decoded.session_name, Some("new-session".to_string()));
}

#[test]
fn test_agent_command_response_payload_failure() {
    let payload = AgentCommandResponsePayload {
        request_id: "req-2".to_string(),
        command: "session.create".to_string(),
        success: false,
        error: Some("session already exists".to_string()),
        session_name: None,
        sandbox: None,
        instance_id: None,
        metadata: None,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: AgentCommandResponsePayload = serde_json::from_str(&json).unwrap();
    assert!(!decoded.success);
    assert_eq!(decoded.error, Some("session already exists".to_string()));
    assert!(decoded.session_name.is_none());
}

#[test]
fn test_client_session_create_payload() {
    let payload = ClientSessionCreatePayload {
        attempt_id: None,
        scope: None,
        agent_id: "agent-1".to_string(),
        name: "new-session".to_string(),
        working_dir: None,
        env_files: Vec::new(),
        env_selection_mode: None,
        sandbox: None,
        project_id: None,
        managed: None,
        initial_metadata: None,
        parent: None,
        location_id: None,
        checkout: None,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: ClientSessionCreatePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.agent_id, "agent-1");
    assert_eq!(decoded.name, "new-session");
    assert!(decoded.env_files.is_empty());
    assert!(decoded.project_id.is_none());
}

#[test]
fn test_client_session_create_project_reference_is_optional_and_round_trips() {
    // #3025: a Project reference is additive. An old client omits it and is
    // unchanged; a Project-aware client names it together with the Existing
    // Location's Agent and directory.
    let json = serde_json::json!({
        "agent_id": "agent-1",
        "name": "new-session",
        "working_dir": "/srv/project",
        "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
    });
    let decoded: ClientSessionCreatePayload = serde_json::from_value(json).unwrap();
    assert_eq!(
        decoded.project_id.as_deref(),
        Some("project-123e4567-e89b-42d3-a456-426614174000")
    );
    assert_eq!(decoded.working_dir.as_deref(), Some("/srv/project"));

    let legacy: ClientSessionCreatePayload =
        serde_json::from_value(serde_json::json!({ "agent_id": "a", "name": "n" })).unwrap();
    assert!(legacy.project_id.is_none());
}

#[test]
fn test_client_session_create_env_files_are_part_of_the_contract() {
    // `env_files` was read off the payload by the handler for as long as
    // create-time injection has existed, and was not declared until reading it
    // stopped compiling — the parse moved the payload and the second read was
    // left dangling. Pinned here so the contract keeps naming it.
    let json = serde_json::json!({
        "agent_id": "agent-1",
        "name": "new-session",
        "env_files": [{ "name": "staging.env", "source": "server" }],
    });
    let decoded: ClientSessionCreatePayload = serde_json::from_value(json).unwrap();
    assert_eq!(decoded.env_files.len(), 1);
    assert_eq!(decoded.env_files.first().unwrap().name, "staging.env");
}

#[test]
fn test_client_session_create_env_selection_mode_is_optional_and_typed() {
    // #3649: absence preserves the old inherit/explicit precedence. The two
    // supported values are the only wire spellings; an unknown value must fail
    // decoding rather than degrade into a different selection.
    let legacy: ClientSessionCreatePayload =
        serde_json::from_value(serde_json::json!({ "agent_id": "a", "name": "n" })).unwrap();
    assert!(legacy.env_selection_mode.is_none());

    for (wire, expected) in [
        ("inherit", EnvSelectionMode::Inherit),
        ("replace", EnvSelectionMode::Replace),
    ] {
        let decoded: ClientSessionCreatePayload = serde_json::from_value(serde_json::json!({
            "agent_id": "a",
            "name": "n",
            "env_selection_mode": wire,
        }))
        .unwrap();
        assert_eq!(decoded.env_selection_mode, Some(expected));
    }

    let invalid = serde_json::from_value::<ClientSessionCreatePayload>(serde_json::json!({
        "agent_id": "a",
        "name": "n",
        "env_selection_mode": "append",
    }));
    assert!(
        invalid.is_err(),
        "an unsupported env_selection_mode must not decode"
    );
}

#[test]
fn test_client_session_create_response_carries_project_membership() {
    let json = serde_json::json!({
        "success": true,
        "session_id": "a1:s1",
        "warnings": [],
        "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
    });
    let decoded: ClientSessionCreateResponsePayload = serde_json::from_value(json).unwrap();
    assert_eq!(
        decoded.project_id.as_deref(),
        Some("project-123e4567-e89b-42d3-a456-426614174000")
    );
    let legacy: ClientSessionCreateResponsePayload =
        serde_json::from_value(serde_json::json!({ "success": true, "session_id": "a1:s1" }))
            .unwrap();
    assert!(legacy.project_id.is_none());
}

#[test]
fn test_session_project_binding_payload_removes_with_null_and_carries_expected_revision() {
    let json = serde_json::json!({
        "session_id": "a1:s1",
        "project_id": null,
        "expected_revision": 2,
    });
    let decoded: SessionProjectBindingUpdatePayload = serde_json::from_value(json).unwrap();
    assert!(decoded.project_id.is_none());
    assert_eq!(decoded.expected_revision, Some(2));

    let absent: SessionProjectBindingUpdatePayload =
        serde_json::from_value(serde_json::json!({ "session_id": "a1:s1" })).unwrap();
    assert!(absent.project_id.is_none());
    assert!(absent.expected_revision.is_none());
}

#[test]
fn test_session_instance_identity_is_optional_on_updates_and_reports() {
    let update: AgentSessionUpdatePayload = serde_json::from_value(serde_json::json!({
        "agent_id": "a1",
        "session_name": "s1",
        "status": "active",
        "window_count": 1,
        "attached_clients": 0,
        "instance_id": "instance-1",
    }))
    .unwrap();
    assert_eq!(update.instance_id.as_deref(), Some("instance-1"));

    let legacy_update: AgentSessionUpdatePayload = serde_json::from_value(serde_json::json!({
        "agent_id": "a1",
        "session_name": "s1",
        "status": "active",
        "window_count": 1,
        "attached_clients": 0,
    }))
    .unwrap();
    assert!(legacy_update.instance_id.is_none());

    let report: SessionInfo = serde_json::from_value(serde_json::json!({
        "name": "s1",
        "created_at": 1,
        "window_count": 1,
        "attached_clients": 0,
        "width": 80,
        "height": 24,
        "foreground_command": null,
        "instance_id": "instance-1",
    }))
    .unwrap();
    assert_eq!(report.instance_id.as_deref(), Some("instance-1"));
}

#[test]
fn session_activity_is_optional_and_independent_on_the_web_projection() {
    let base = serde_json::json!({
        "session_id": "a1:s1",
        "agent_id": "a1",
        "session_name": "s1",
        "status": "detached",
        "window_count": 1,
        "attached_clients": 0,
        "last_activity": "2026-11-18T00:00:00Z",
    });

    // A legacy Agent reports no activity at all. That is `unknown` to a
    // consumer, and the wire says so by absence rather than inventing idle.
    let legacy: WebSessionInfo = serde_json::from_value(base).unwrap();
    assert!(legacy.activity.is_none());

    let with_activity: WebSessionInfo = serde_json::from_value(serde_json::json!({
        "session_id": "a1:s1",
        "agent_id": "a1",
        "session_name": "s1",
        "status": "detached",
        "window_count": 1,
        "attached_clients": 0,
        "activity": {
            "state": "working",
            "attention": "input_required",
            "capability_id": "claude-code",
            "observed_at_ms": 1_700_000_000_000_i64
        },
        "last_activity": "2026-11-18T00:00:00Z",
    }))
    .unwrap();
    let activity = with_activity.activity.expect("activity is present");
    assert_eq!(activity.state, "working");
    assert_eq!(activity.attention.as_deref(), Some("input_required"));
    assert_eq!(activity.capability_id.as_deref(), Some("claude-code"));

    // The lifecycle `status` and the activity level are different fields with
    // different values; the projection does not merge them.
    assert_eq!(with_activity.status, "detached");
}

#[test]
fn agent_session_activity_payload_round_trips_with_its_identity_fence() {
    let payload = AgentSessionActivityPayload {
        agent_id: "a1".to_string(),
        session_name: "s1".to_string(),
        instance_id: "inc-1".to_string(),
        server_instance_id: None,
        epoch: "epoch-1".to_string(),
        generation: 7,
        state: "idle".to_string(),
        attention: None,
        capability_id: Some("shell".to_string()),
        observed_at_ms: 1_700_000_000_000,
    };
    let json = serde_json::to_value(&payload).unwrap();
    assert!(
        json.get("attention").is_none(),
        "an absent attention is absent"
    );
    let decoded: AgentSessionActivityPayload = serde_json::from_value(json).unwrap();
    assert_eq!(decoded, payload);
}

#[test]
fn test_client_session_kill_payload() {
    let payload = ClientSessionKillPayload {
        session_id: "agent-1:doomed".to_string(),
        expected_instance_id: None,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: ClientSessionKillPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.session_id, "agent-1:doomed");
    assert!(
        !json.contains("expected_instance_id"),
        "an absent precondition stays absent on the legacy wire"
    );

    // #4302: a legacy payload without the field still decodes, and a guarded
    // one round-trips its precondition.
    let legacy: ClientSessionKillPayload =
        serde_json::from_str(r#"{"session_id":"agent-1:doomed"}"#).unwrap();
    assert_eq!(legacy.expected_instance_id, None);
    let guarded = ClientSessionKillPayload {
        expected_instance_id: Some("instance-a".to_string()),
        ..payload
    };
    let json = serde_json::to_string(&guarded).unwrap();
    let decoded: ClientSessionKillPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.expected_instance_id.as_deref(), Some("instance-a"));
}

#[test]
fn test_client_session_create_response_payload() {
    let payload = ClientSessionCreateResponsePayload {
        candidate_project_ids: Vec::new(),
        success: true,
        session_id: Some("agent-1:new-sess".to_string()),
        error: None,
        context_error: None,
        warnings: Vec::new(),
        project_id: None,
        sandbox: None,
        instance_id: None,
        metadata: None,
        parent: None,
        location_id: None,
        workspace_binding: None,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: ClientSessionCreateResponsePayload = serde_json::from_str(&json).unwrap();
    assert!(decoded.success);
    assert_eq!(decoded.session_id, Some("agent-1:new-sess".to_string()));
}

#[test]
fn test_client_session_kill_response_payload() {
    let payload = ClientSessionKillResponsePayload {
        success: true,
        error: None,
        error_kind: None,
    };
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: ClientSessionKillResponsePayload = serde_json::from_str(&json).unwrap();
    assert!(decoded.success);
    assert!(
        !json.contains("error_kind"),
        "a success carries no refusal classification"
    );

    // #4302: a guarded refusal classifies itself; a legacy refusal decodes
    // without the field.
    let refused = ClientSessionKillResponsePayload {
        success: false,
        error: Some("expected instance a, current instance b".to_string()),
        error_kind: Some("conflict".to_string()),
    };
    let json = serde_json::to_string(&refused).unwrap();
    let decoded: ClientSessionKillResponsePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.error_kind.as_deref(), Some("conflict"));
    let legacy: ClientSessionKillResponsePayload =
        serde_json::from_str(r#"{"success":false,"error":"nope"}"#).unwrap();
    assert_eq!(legacy.error_kind, None);
}

#[test]
fn agent_session_kill_payload_carries_an_optional_incarnation_precondition() {
    // #4302: the Agent wire's kill request stays name-addressed for legacy
    // callers and carries the caller-observed instance for guarded ones.
    let legacy: SessionKillPayload = serde_json::from_str(r#"{"name":"dev"}"#).unwrap();
    assert_eq!(legacy.name, "dev");
    assert_eq!(legacy.expected_instance_id, None);
    let json = serde_json::to_string(&legacy).unwrap();
    assert!(!json.contains("expected_instance_id"));

    let guarded = SessionKillPayload {
        name: "dev".to_string(),
        expected_instance_id: Some("instance-a".to_string()),
    };
    let json = serde_json::to_string(&guarded).unwrap();
    let decoded: SessionKillPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.expected_instance_id.as_deref(), Some("instance-a"));
}

#[test]
fn web_session_kill_response_classifies_a_guarded_refusal() {
    // #4302: the Server-side declaration of the same kill reply wire carries
    // the identical optional classification.
    let legacy: WebSessionKillResponse =
        serde_json::from_str(r#"{"success":false,"error":"nope"}"#).unwrap();
    assert_eq!(legacy.error_kind, None);
    let refused = WebSessionKillResponse {
        success: false,
        error: Some("expected instance a, current instance b".to_string()),
        error_kind: Some("conflict".to_string()),
    };
    let json = serde_json::to_string(&refused).unwrap();
    let decoded: WebSessionKillResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.error_kind.as_deref(), Some("conflict"));
    let success = WebSessionKillResponse {
        success: true,
        error: None,
        error_kind: None,
    };
    let json = serde_json::to_string(&success).unwrap();
    assert!(!json.contains("error_kind"));
}

// ---------------------------------------------------------------------------
// Session metadata (#2789)
// ---------------------------------------------------------------------------

#[test]
fn absent_metadata_is_revision_zero_and_old_payloads_stay_readable() {
    // A legacy Session has no file; the wire still answers the contract. A
    // payload written before the optional fields existed must decode, not
    // become an error the caller reads as "save failed".
    let empty: SessionMetadata = serde_json::from_str("{\"revision\":0}").unwrap();
    assert_eq!(empty.revision, 0);
    assert!(empty.title.is_none());
    assert!(empty.description.is_none());
    assert!(empty.tags.is_empty());
    assert!(empty.created_at.is_none());
    assert!(empty.updated_at.is_none());
    assert_eq!(empty.display_title("agent:work"), "agent:work");

    let update: SessionMetadataUpdatePayload =
        serde_json::from_str("{\"name\":\"work\",\"expected_revision\":0}").unwrap();
    assert!(update.title.is_none());
    assert!(update.description.is_none());
    assert!(update.tags.is_empty());
    assert_eq!(update.expected_revision, 0);
}

#[test]
fn initial_metadata_is_input_only_and_rejects_owner_written_fields() {
    let parsed: SessionInitialMetadata = serde_json::from_value(serde_json::json!({
        "title": " OAuth implementation ",
        "description": null,
        "tags": ["backend", "oauth"]
    }))
    .expect("a valid initial metadata object");
    assert_eq!(parsed.title.as_deref(), Some(" OAuth implementation "));
    assert!(parsed.description.is_none());
    assert_eq!(parsed.tags, vec!["backend", "oauth"]);

    for owner_written in [
        serde_json::json!({ "revision": 3 }),
        serde_json::json!({ "instance_id": "instance-a" }),
        serde_json::json!({ "created_at": 1 }),
        serde_json::json!({ "updated_at": 1 }),
        serde_json::json!({ "name": "other" }),
    ] {
        assert!(
            serde_json::from_value::<SessionInitialMetadata>(owner_written.clone()).is_err(),
            "owner-written/unknown field must be refused: {owner_written}"
        );
    }
}

#[test]
fn initial_metadata_uses_the_shared_normalization_and_bounds() {
    let normalized = SessionInitialMetadata {
        title: Some("  Release triage  ".to_string()),
        description: Some("  Fix staging  ".to_string()),
        tags: vec![" release ".to_string(), "Staging".to_string()],
    }
    .normalized()
    .expect("valid values");
    assert_eq!(normalized.title.as_deref(), Some("Release triage"));
    assert_eq!(normalized.description.as_deref(), Some("Fix staging"));
    assert_eq!(normalized.tags, vec!["release", "Staging"]);

    let too_long = SessionInitialMetadata {
        title: Some("x".repeat(SESSION_METADATA_TITLE_MAX_CHARS + 1)),
        ..SessionInitialMetadata::default()
    };
    assert_eq!(
        too_long.normalized().unwrap_err(),
        SessionMetadataValidationError::TitleTooLong {
            max: SESSION_METADATA_TITLE_MAX_CHARS
        }
    );
    let duplicate = SessionInitialMetadata {
        tags: vec!["same".to_string(), "SAME".to_string()],
        ..SessionInitialMetadata::default()
    };
    assert_eq!(
        duplicate.normalized().unwrap_err(),
        SessionMetadataValidationError::DuplicateTag { index: 1 }
    );
    let empty_tag = SessionInitialMetadata {
        tags: vec!["  ".to_string()],
        ..SessionInitialMetadata::default()
    };
    assert_eq!(
        empty_tag.normalized().unwrap_err(),
        SessionMetadataValidationError::EmptyTag { index: 0 }
    );
}

#[test]
fn create_payloads_accept_initial_metadata_additively() {
    // The field is absent for every pre-#4081 caller and round-trips when set.
    let minimal = serde_json::json!({"name": "work"});
    let direct: SessionCreatePayload = serde_json::from_value(minimal).unwrap();
    assert!(direct.initial_metadata.is_none());
    let web: WebSessionCreatePayload =
        serde_json::from_value(serde_json::json!({"agent_id": "a", "name": "work"})).unwrap();
    assert!(web.initial_metadata.is_none());

    let metadata = serde_json::json!({
        "title": "OAuth implementation",
        "description": "Goal: implement and validate the OAuth flow.",
        "tags": ["backend", "oauth"]
    });
    let direct: SessionCreatePayload = serde_json::from_value(serde_json::json!({
        "name": "work",
        "initial_metadata": metadata
    }))
    .unwrap();
    let initial = direct.initial_metadata.expect("initial metadata");
    assert_eq!(initial.title.as_deref(), Some("OAuth implementation"));
    assert_eq!(initial.normalized().unwrap().tags.len(), 2);
}

#[test]
fn metadata_round_trips_and_display_title_prefers_a_nonempty_title() {
    let metadata = SessionMetadata {
        revision: 3,
        title: Some("Release triage".to_string()),
        description: Some("Triage the failing staging run".to_string()),
        tags: vec!["release".to_string(), "staging".to_string()],
        created_at: Some(1_700_000_000),
        updated_at: Some(1_700_000_100),
    };
    let json = serde_json::to_string(&metadata).unwrap();
    let decoded: SessionMetadata = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, metadata);
    assert_eq!(decoded.display_title("agent:work"), "Release triage");

    let blank = SessionMetadata {
        title: Some("   ".to_string()),
        ..metadata
    };
    assert_eq!(blank.display_title("agent:work"), "agent:work");
}

#[test]
fn metadata_validation_trims_and_counts_unicode_codepoints() {
    let normalized = validate_session_metadata(
        Some("  Release triage  "),
        Some("  Fix the staging run  "),
        &[" release ".to_string(), "Staging".to_string()],
    )
    .unwrap();
    assert_eq!(normalized.title.as_deref(), Some("Release triage"));
    assert_eq!(
        normalized.description.as_deref(),
        Some("Fix the staging run")
    );
    assert_eq!(normalized.tags, vec!["release", "Staging"]);

    // An empty title is absence, not a 0-length title: navigation falls back.
    let empty = validate_session_metadata(Some("   "), None, &[]).unwrap();
    assert!(empty.title.is_none());
    assert!(empty.description.is_none());

    // 120 scalars pass; 121 do not, even when the bytes are four per scalar.
    let at_limit = "𝄞".repeat(SESSION_METADATA_TITLE_MAX_CHARS);
    assert!(validate_session_metadata(Some(&at_limit), None, &[]).is_ok());
    let over = "𝄞".repeat(SESSION_METADATA_TITLE_MAX_CHARS + 1);
    assert_eq!(
        validate_session_metadata(Some(&over), None, &[]).unwrap_err(),
        SessionMetadataValidationError::TitleTooLong {
            max: SESSION_METADATA_TITLE_MAX_CHARS
        }
    );
    let description = "a".repeat(SESSION_METADATA_DESCRIPTION_MAX_CHARS + 1);
    assert_eq!(
        validate_session_metadata(None, Some(&description), &[]).unwrap_err(),
        SessionMetadataValidationError::DescriptionTooLong {
            max: SESSION_METADATA_DESCRIPTION_MAX_CHARS
        }
    );
}

#[test]
fn metadata_validation_rejects_invalid_tags() {
    assert_eq!(
        validate_session_metadata(None, None, &["  ".to_string()]).unwrap_err(),
        SessionMetadataValidationError::EmptyTag { index: 0 }
    );
    assert_eq!(
        validate_session_metadata(None, None, &["ok".to_string(), " OK ".to_string()]).unwrap_err(),
        SessionMetadataValidationError::DuplicateTag { index: 1 }
    );
    let too_long = "x".repeat(SESSION_METADATA_TAG_MAX_CHARS + 1);
    assert_eq!(
        validate_session_metadata(None, None, &[too_long]).unwrap_err(),
        SessionMetadataValidationError::TagTooLong {
            index: 0,
            max: SESSION_METADATA_TAG_MAX_CHARS
        }
    );
    let many: Vec<String> = (0..=SESSION_METADATA_TAG_LIMIT)
        .map(|index| format!("tag-{index}"))
        .collect();
    assert_eq!(
        validate_session_metadata(None, None, &many).unwrap_err(),
        SessionMetadataValidationError::TooManyTags {
            max: SESSION_METADATA_TAG_LIMIT
        }
    );
}

#[test]
fn metadata_patch_distinguishes_omitted_null_and_values() {
    let current = SessionMetadata {
        revision: 4,
        title: Some("Old title".to_string()),
        description: Some("Old description".to_string()),
        tags: vec!["alpha".to_string()],
        created_at: None,
        updated_at: None,
    };

    // Omitted fields preserve; explicit null clears; a value replaces.
    let patch: SessionMetadataPatch =
        serde_json::from_value(serde_json::json!({ "description": null })).unwrap();
    assert!(patch.title.is_none(), "omitted title must stay unspecified");
    assert_eq!(patch.description, Some(None), "null is an explicit clear");
    assert!(patch.tags.is_none(), "omitted tags preserve the list");
    assert_eq!(
        patch.apply(&current),
        (
            Some("Old title".to_string()),
            None,
            vec!["alpha".to_string()]
        )
    );

    let title: SessionMetadataPatch =
        serde_json::from_value(serde_json::json!({ "title": "New title" })).unwrap();
    assert_eq!(title.title, Some(Some("New title".to_string())));
    assert_eq!(
        title.apply(&current),
        (
            Some("New title".to_string()),
            Some("Old description".to_string()),
            vec!["alpha".to_string()]
        )
    );

    // `[]` clears tags; an omitted tag list is not the same state.
    let tags: SessionMetadataPatch =
        serde_json::from_value(serde_json::json!({ "tags": [] })).unwrap();
    assert_eq!(tags.tags, Some(Vec::new()));
    assert_eq!(
        tags.apply(&current),
        (
            Some("Old title".to_string()),
            Some("Old description".to_string()),
            Vec::new()
        )
    );

    let empty: SessionMetadataPatch = serde_json::from_value(serde_json::json!({})).unwrap();
    assert!(empty.is_empty());
    assert_eq!(
        empty.apply(&current),
        (
            current.title.clone(),
            current.description.clone(),
            current.tags.clone()
        )
    );

    let round_trip = serde_json::to_value(&patch).expect("patch json");
    assert_eq!(round_trip, serde_json::json!({ "description": null }));

    // An unknown patch field is refused rather than silently ignored: a
    // caller must never believe it changed something the owner never saw.
    assert!(
        serde_json::from_value::<SessionMetadataPatch>(serde_json::json!({
            "title": "New",
            "unknown_field": true
        }))
        .is_err()
    );
}

#[test]
fn metadata_patch_payload_requires_incarnation_and_revision() {
    let missing: Result<SessionMetadataPatchPayload, _> = serde_json::from_value(
        serde_json::json!({ "name": "work", "patch": { "description": "Next" } }),
    );
    assert!(
        missing.is_err(),
        "a partial update without an incarnation/revision has no safe merge base"
    );

    let payload: SessionMetadataPatchPayload = serde_json::from_value(serde_json::json!({
        "name": "work",
        "expected_instance_id": "instance-a",
        "expected_revision": 4,
        "patch": { "description": "Next" }
    }))
    .expect("guarded patch payload");
    assert_eq!(payload.expected_instance_id, "instance-a");
    assert_eq!(payload.expected_revision, 4);
    assert!(payload.patch.title.is_none());

    let web: WebSessionMetadataPatchPayload = serde_json::from_value(serde_json::json!({
        "session_id": "agent-a:work",
        "expected_instance_id": "instance-a",
        "expected_revision": 4,
        "patch": { "title": null }
    }))
    .expect("web patch payload");
    assert_eq!(web.session_id, "agent-a:work");
    assert_eq!(web.patch.title, Some(None));
}

#[test]
fn metadata_update_precondition_is_optional_and_additive() {
    // A previously written payload still decodes and keeps the legacy
    // unguarded behavior.
    let legacy: SessionMetadataUpdatePayload =
        serde_json::from_str("{\"name\":\"work\",\"expected_revision\":0}").unwrap();
    assert!(legacy.expected_instance_id.is_none());
    let web_legacy: WebSessionMetadataUpdatePayload =
        serde_json::from_str("{\"session_id\":\"a:work\",\"expected_revision\":0}").unwrap();
    assert!(web_legacy.expected_instance_id.is_none());

    let guarded: SessionMetadataUpdatePayload = serde_json::from_value(serde_json::json!({
        "name": "work",
        "expected_revision": 4,
        "expected_instance_id": "instance-a"
    }))
    .unwrap();
    assert_eq!(guarded.expected_instance_id.as_deref(), Some("instance-a"));
    let guarded_web: WebSessionMetadataUpdatePayload = serde_json::from_value(serde_json::json!({
        "session_id": "a:work",
        "expected_revision": 4,
        "expected_instance_id": "instance-a"
    }))
    .unwrap();
    assert_eq!(
        guarded_web.expected_instance_id.as_deref(),
        Some("instance-a")
    );
}

#[test]
fn metadata_response_carries_the_instance_identity() {
    let metadata = SessionMetadata {
        revision: 5,
        title: Some("Work".to_string()),
        description: None,
        tags: Vec::new(),
        created_at: Some(1),
        updated_at: Some(2),
    };
    let response = SessionMetadataResponse::success_for("instance-a".to_string(), metadata);
    let json = serde_json::to_value(&response).unwrap();
    assert_eq!(json["instance_id"], "instance-a");
    assert_eq!(json["metadata"]["revision"], 5);
    let decoded: SessionMetadataResponse = serde_json::from_value(json).unwrap();
    assert_eq!(decoded, response);

    // Older replies and failures omit the identity without failing to decode.
    let failed: SessionMetadataResponse =
        serde_json::from_str("{\"success\":false,\"error\":\"nope\",\"error_kind\":\"not_found\"}")
            .unwrap();
    assert!(failed.instance_id.is_none());
}

#[test]
fn session_list_metadata_availability_is_explicit() {
    let available: SessionMetadataAvailability = serde_json::from_value(serde_json::json!({
        "state": "available",
        "summary": { "revision": 0, "tags": [] }
    }))
    .unwrap();
    assert_eq!(
        available,
        SessionMetadataAvailability::available(SessionMetadataSummary {
            revision: 0,
            title: None,
            tags: Vec::new(),
        })
    );
    let unavailable: SessionMetadataAvailability =
        serde_json::from_value(serde_json::json!({ "state": "unavailable" })).unwrap();
    assert_eq!(unavailable, SessionMetadataAvailability::unavailable());
    assert_eq!(
        serde_json::to_value(&unavailable).unwrap(),
        serde_json::json!({ "state": "unavailable" })
    );

    let session: SessionInfo = serde_json::from_value(serde_json::json!({
        "name": "work",
        "created_at": 0,
        "window_count": 1,
        "attached_clients": 0,
        "width": 80,
        "height": 24,
        "foreground_command": null,
        "metadata": {
            "state": "available",
            "summary": { "revision": 2, "title": "Release triage", "tags": ["release"] }
        }
    }))
    .unwrap();
    assert_eq!(
        session.metadata,
        Some(SessionMetadataAvailability::available(
            SessionMetadataSummary {
                revision: 2,
                title: Some("Release triage".to_string()),
                tags: vec!["release".to_string()],
            }
        ))
    );

    // A legacy entry without the field decodes; the caller treats it as unknown.
    let legacy: SessionInfo = serde_json::from_value(serde_json::json!({
        "name": "work",
        "created_at": 0,
        "window_count": 1,
        "attached_clients": 0,
        "width": 80,
        "height": 24,
        "foreground_command": null
    }))
    .unwrap();
    assert!(legacy.metadata.is_none());

    let web: WebSessionInfo = serde_json::from_value(serde_json::json!({
        "session_id": "a:work",
        "agent_id": "agent-a",
        "session_name": "work",
        "status": "detached",
        "window_count": 1,
        "attached_clients": 0,
        "last_activity": "2026-11-19T00:00:00Z",
        "metadata": { "state": "unavailable" }
    }))
    .unwrap();
    assert_eq!(
        web.metadata,
        Some(SessionMetadataAvailability::unavailable())
    );
}

#[test]
fn sandbox_command_payloads_round_trip_with_empty_first_rows() {
    // #3124: the client sends the Web-safe draft; empty Resource/Syscall rows
    // survive the wire as an empty list, not as a fabricated option.
    let enter: ClientSessionSandboxEnterPayload = serde_json::from_value(serde_json::json!({
        "session_id": "agent:work",
        "generation": "gen-1",
        "probe_generation": "probe-1",
        "enter_id": "enter-1",
        "policy": {
            "enabled": true,
            "filesystem": { "access": { "read": ["/usr"], "write": ["/workspace"] } },
            "network": { "mode": "deny" },
            "resource": [],
            "syscall": []
        },
        "working_dir": "/workspace"
    }))
    .expect("the client draft must parse");
    assert!(enter.policy.resource.is_empty());
    let value = serde_json::to_value(&enter).unwrap();
    assert_eq!(value["policy"]["resource"], serde_json::json!([]));
    let parsed: ClientSessionSandboxEnterPayload = serde_json::from_value(value).unwrap();
    assert_eq!(parsed.enter_id, "enter-1");
    assert_eq!(parsed.probe_generation, "probe-1");

    // The Agent side carries the broker request id *and* the client's enter
    // id: correlation and idempotency are different identities.
    let agent: ServerSessionSandboxEnterPayload = serde_json::from_value(serde_json::json!({
        "request_id": "broker-1",
        "session_name": "work",
        "generation": "gen-1",
        "probe_generation": "probe-1",
        "enter_id": "enter-1",
        "policy": { "enabled": true, "resource": [{ "key": "memory.max", "value": "max" }] }
    }))
    .expect("the agent draft must parse");
    assert_eq!(agent.request_id, "broker-1");
    assert_eq!(agent.enter_id, "enter-1");
    assert_eq!(agent.probe_generation, "probe-1");
    assert_eq!(agent.policy.resource[0].key, "memory.max");

    // A client built before catalog v2 omits the probe generation; it parses
    // as empty and the Agent treats that as a stale, refused binding.
    let legacy: ClientSessionSandboxPreflightPayload = serde_json::from_value(serde_json::json!({
        "session_id": "agent:work",
        "generation": "gen-1",
        "policy": { "enabled": true }
    }))
    .expect("legacy payload remains readable");
    assert_eq!(legacy.probe_generation, "");
}

#[test]
fn sandbox_context_and_action_replies_round_trip() {
    let context = SandboxContextResponse {
        success: false,
        error: Some("Agent 'a' is offline".to_string()),
        context: None,
        cache_statuses: Vec::new(),
        cache_observations: Vec::new(),
    };
    let value = serde_json::to_value(&context).unwrap();
    assert_eq!(value["success"], false);
    assert!(value.get("context").is_none());

    let action = SandboxActionResult {
        success: false,
        error_kind: Some(crate::contracts::sandbox::v1::SandboxActionErrorKind::Conflict),
        error: Some("the Sandbox context changed; re-run preflight".to_string()),
        field_errors: None,
        context: None,
    };
    let value = serde_json::to_value(&action).unwrap();
    assert_eq!(value["error_kind"], "conflict");

    let preflight = SandboxPreflightResult {
        ok: false,
        error: None,
        generation: "gen-1".to_string(),
        policy_digest: None,
        backend: None,
        mechanisms: Vec::new(),
        errors: vec![SandboxFieldError {
            field: "resource[0].key".to_string(),
            code: "unknown-key".to_string(),
            message: "only the four V1 cgroup keys are accepted".to_string(),
        }],
        warnings: Vec::new(),
        catalog: crate::contracts::sandbox::v1::SandboxCapabilityCatalog {
            catalog_version: crate::contracts::sandbox::v1::SANDBOX_CATALOG_VERSION,
            status: crate::contracts::sandbox::v1::SandboxCatalogStatus::Available,
            platform: "linux".to_string(),
            backend: Some("linux-bwrap".to_string()),
            probe_generation: "probe-1".to_string(),
            source: "agent-host-probe".to_string(),
            detail: Vec::new(),
            reason: None,
            implementations: Vec::new(),
            resource_fields: Vec::new(),
            syscall_fields: Vec::new(),
        },
    };
    let value = serde_json::to_value(&preflight).unwrap();
    assert_eq!(value["errors"][0]["code"], "unknown-key");
    assert!(value.get("error").is_none());
}

// ---- Managed EROFS creation (#3062) ----

const DIGEST_A: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST_B: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[test]
fn a_client_managed_create_round_trips_its_pinned_artifacts() {
    let payload: ClientSessionCreatePayload = serde_json::from_value(serde_json::json!({
        "agent_id": "agent-a",
        "name": "managed",
        "project_id": "project-00000000-0000-0000-0000-000000000001",
        "managed": {
            "base_digest": DIGEST_A,
            "toolchains": [{ "digest": DIGEST_B, "target": "/opt/rust" }]
        }
    }))
    .expect("a managed create parses");
    let managed = payload.managed.clone().expect("managed request");
    assert_eq!(managed.base_digest, DIGEST_A);
    assert_eq!(managed.toolchains.len(), 1);
    assert_eq!(managed.toolchains[0].digest, DIGEST_B);
    assert_eq!(managed.toolchains[0].target.as_deref(), Some("/opt/rust"));

    let encoded = serde_json::to_value(&payload).unwrap();
    let decoded: ClientSessionCreatePayload = serde_json::from_value(encoded).unwrap();
    assert_eq!(
        decoded.managed.unwrap().toolchains[0].target.as_deref(),
        Some("/opt/rust")
    );
}

#[test]
fn a_server_managed_create_carries_one_grant_per_role() {
    let payload: ServerSessionCreatePayload = serde_json::from_value(serde_json::json!({
        "request_id": "req-1",
        "name": "managed",
        "managed": {
            "images": [
                { "role": "base", "digest": DIGEST_A, "path": "/images/blobs/aaa" },
                { "role": "workspace", "digest": DIGEST_B, "path": "/images/blobs/bbb" },
                { "role": "toolchain", "digest": DIGEST_B, "path": "/images/blobs/bbb", "target": "/opt/rust" }
            ]
        }
    }))
    .expect("a server managed create parses");
    let images = payload.managed.clone().expect("managed images").images;
    assert_eq!(images[0].role, ManagedImageRole::Base);
    assert_eq!(images[1].role, ManagedImageRole::Workspace);
    assert_eq!(images[2].role, ManagedImageRole::Toolchain);
    assert_eq!(images[2].target.as_deref(), Some("/opt/rust"));
    let encoded = serde_json::to_value(&payload).unwrap();
    assert_eq!(encoded["managed"]["images"][0]["role"], "base");
    assert!(encoded["managed"]["images"][0].get("target").is_none());
}

#[test]
fn unknown_managed_fields_are_refused() {
    let client = serde_json::from_value::<ClientManagedCreate>(serde_json::json!({
        "base_digest": DIGEST_A,
        "unexpected": true
    }));
    assert!(client.is_err(), "an unknown managed key must be refused");

    let grant = serde_json::from_value::<ManagedImageGrant>(serde_json::json!({
        "role": "base",
        "digest": DIGEST_A,
        "path": "/images/blobs/aaa",
        "unexpected": true
    }));
    assert!(grant.is_err(), "an unknown grant key must be refused");

    let toolchain = serde_json::from_value::<ManagedToolchainRequest>(serde_json::json!({
        "digest": DIGEST_A,
        "target": "/opt/rust",
        "unexpected": true
    }));
    assert!(
        toolchain.is_err(),
        "an unknown toolchain key must be refused"
    );
}

#[test]
fn managed_image_grant_sources_are_additive_and_forbid_credentials() {
    let legacy: ManagedImageGrant = serde_json::from_value(serde_json::json!({
        "role": "base",
        "digest": DIGEST_A,
        "path": "/v2/team/app/manifests/sha256:aaa"
    }))
    .expect("legacy grant without sources must deserialize");
    assert!(legacy.sources.is_empty());

    let multi: ManagedImageGrant = serde_json::from_value(serde_json::json!({
        "role": "toolchain",
        "digest": DIGEST_A,
        "path": "/v2/bestnathan/nession-toolchain/manifests/sha256:aaa",
        "sources": [
            {
                "kind": "server_registry",
                "repository": "bestnathan/nession-toolchain",
                "auth_mode": "server_token"
            },
            {
                "kind": "oci_registry",
                "origin": "https://ghcr.io",
                "repository": "bestnathan/nession-toolchain",
                "auth_mode": "anonymous",
                "redirect_hosts": ["pkg-containers.githubusercontent.com"]
            }
        ]
    }))
    .expect("multi-source grant must deserialize");
    assert_eq!(multi.sources.len(), 2);
    assert_eq!(
        multi.sources[0].kind,
        ImageDistributionSourceKind::ServerRegistry
    );
    assert_eq!(
        multi.sources[1].kind,
        ImageDistributionSourceKind::OciRegistry
    );
    assert_eq!(
        multi.sources[1].auth_mode,
        ImageDistributionAuthMode::Anonymous
    );

    for bad_key in ["token", "authorization", "password", "credential_ref"] {
        let mut obj = serde_json::json!({
            "kind": "oci_registry",
            "origin": "https://ghcr.io",
            "repository": "bestnathan/nession-toolchain",
            "auth_mode": "anonymous"
        });
        obj[bad_key] = serde_json::json!("secret-value");
        assert!(
            serde_json::from_value::<ImageDistributionSource>(obj).is_err(),
            "credential key {bad_key:?} must be refused"
        );
    }
}

/// #3796: the prepare request carries the user's explicit intent instead of
/// inferring a download from an observation read, and an unknown field is a
/// contract error rather than a silently ignored hint.
#[test]
fn an_image_prepare_request_carries_an_explicit_intent() {
    use crate::contracts::image::v1::{ImageCacheObservation, ImageCachePhase};

    let digest = format!("sha256:{}", "a".repeat(64));
    let payload: ClientSessionSandboxImagePreparePayload =
        serde_json::from_value(serde_json::json!({
            "session_id": "a1:s1",
            "digest": digest,
            "intent": "resume",
        }))
        .expect("a resume request is valid");
    assert_eq!(payload.intent, SandboxImagePrepareIntent::Resume);
    assert_eq!(payload.digest, digest);
    assert_eq!(
        serde_json::to_value(&payload).unwrap()["intent"],
        serde_json::json!("resume")
    );

    assert!(
        serde_json::from_value::<ClientSessionSandboxImagePreparePayload>(serde_json::json!({
            "session_id": "a1:s1",
            "digest": digest,
            "intent": "prepare",
            "download": true,
        }))
        .is_err(),
        "an extra field must not silently change a cache mutation"
    );
    assert!(
        serde_json::from_value::<ClientSessionSandboxImagePreparePayload>(serde_json::json!({
            "session_id": "a1:s1",
            "digest": digest,
            "intent": "download",
        }))
        .is_err(),
        "an unknown intent is refused rather than guessed"
    );

    let observation = ImageCacheObservation {
        contract_version: crate::contracts::image::v1::IMAGE_CACHE_OBSERVATION_VERSION,
        digest: format!("sha256:{}", "b".repeat(64)),
        phase: ImageCachePhase::Verifying,
        downloaded_bytes: Some(5),
        total_bytes: Some(10),
        active: true,
        updated_at: 1,
        detail: None,
    };
    observation.validate().unwrap();
    let reply = SandboxImagePrepareResponse {
        success: true,
        error: None,
        error_kind: None,
        observation: Some(observation.clone()),
        observations: vec![observation],
    };
    let round_trip: SandboxImagePrepareResponse =
        serde_json::from_value(serde_json::to_value(&reply).unwrap()).unwrap();
    assert_eq!(round_trip, reply);
}

#[test]
fn lowercase_slug_session_names_are_accepted() {
    for name in ["a", "z9", "work", "my-session", "a.b_c-1", "123", "a1"] {
        assert_eq!(validate_session_name(name), Ok(()), "accepts {name:?}");
    }
}

#[test]
fn mixed_case_and_path_like_session_names_are_rejected() {
    for name in [
        "Test",
        "TEST",
        "test space",
        "\ttest",
        "a/b",
        "a\\b",
        "a:b",
        ".hidden",
        "-hidden",
        "_hidden",
        "..",
        "中文",
        "café",
    ] {
        assert_eq!(
            validate_session_name(name),
            Err(SessionNameValidationError::Invalid),
            "rejects {name:?}"
        );
    }
    assert_eq!(
        validate_session_name(""),
        Err(SessionNameValidationError::Empty),
        "an absent name is its own refusal"
    );
}

#[test]
fn session_ref_requires_a_canonical_address_and_incarnation() {
    let valid = SessionRef {
        session_id: "agent-1:coordinator".to_string(),
        instance_id: "123e4567-e89b-42d3-a456-426614174000".to_string(),
    };
    assert_eq!(validate_session_ref(&valid), Ok(()));

    for (session_id, instance_id, expected) in [
        (
            "",
            "123e4567-e89b-42d3-a456-426614174000",
            SessionRefValidationError::EmptySessionId,
        ),
        (
            "   ",
            "123e4567-e89b-42d3-a456-426614174000",
            SessionRefValidationError::EmptySessionId,
        ),
        (
            "agent-1:bad\u{0}name",
            "123e4567-e89b-42d3-a456-426614174000",
            SessionRefValidationError::InvalidSessionId,
        ),
        ("agent-1:x", "", SessionRefValidationError::EmptyInstanceId),
        (
            "agent-1:x",
            "instance-1",
            SessionRefValidationError::InvalidInstanceId,
        ),
        (
            "agent-1:x",
            "123E4567-E89B-42D3-A456-426614174000",
            SessionRefValidationError::InvalidInstanceId,
        ),
    ] {
        let reference = SessionRef {
            session_id: session_id.to_string(),
            instance_id: instance_id.to_string(),
        };
        assert_eq!(
            validate_session_ref(&reference),
            Err(expected),
            "{reference:?}"
        );
    }

    // A scoped address is decoded by the #4601 owner, and its embedded
    // incarnation must agree with the sibling `instance_id`.
    let scoped = encode_session_id(&scoped_route()).expect("scoped id");
    let identity = scoped_identity();
    assert_eq!(
        validate_session_ref(&SessionRef {
            session_id: scoped.clone(),
            instance_id: identity.session_instance_id.clone(),
        }),
        Ok(())
    );
    assert_eq!(
        validate_session_ref(&SessionRef {
            session_id: scoped,
            instance_id: "123e4567-e89b-42d3-a456-426614174000".to_string(),
        }),
        Err(SessionRefValidationError::InstanceMismatch)
    );
    assert_eq!(
        validate_session_ref(&SessionRef {
            session_id: "s1_not-base64".to_string(),
            instance_id: identity.session_instance_id,
        }),
        Err(SessionRefValidationError::InvalidSessionId)
    );
    assert_eq!(
        validate_session_ref(&SessionRef {
            session_id: "agent-1".to_string(),
            instance_id: "123e4567-e89b-42d3-a456-426614174000".to_string(),
        }),
        Err(SessionRefValidationError::InvalidSessionId)
    );
}

// ── Session route identity (#4601) ──────────────────────────────────────────

fn scoped_route() -> SessionRoute {
    SessionRoute::scoped(
        "agent-a",
        "work",
        "srv_0123456789abcdef0123456789abcdef",
        "$42",
        Some("0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90".to_string()),
    )
}

fn scoped_identity() -> ScopedSessionIdentity {
    ScopedSessionIdentity {
        agent_id: "agent-a".to_string(),
        server_instance_id: "srv_0123456789abcdef0123456789abcdef".to_string(),
        native_session_id: "$42".to_string(),
        session_instance_id: "0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90".to_string(),
    }
}

#[test]
fn a_legacy_session_id_round_trips_and_preserves_name_colons() {
    let route = SessionRoute::primary("agent-a", "work:logs", None);
    let id = encode_session_id(&route).expect("encode legacy");
    assert_eq!(id, "agent-a:work:logs");
    let decoded = decode_session_id(&id).expect("decode legacy");
    assert_eq!(decoded, DecodedSessionId::Legacy(route));
    let legacy = decoded.legacy_route().expect("legacy route");
    assert!(!legacy.is_scoped());
    assert!(legacy.is_primary_alias_for("agent-a", "work:logs"));
    assert!(!legacy.is_primary_alias_for("agent-b", "work:logs"));
}

#[test]
fn a_scoped_session_id_is_stable_opaque_and_name_free() {
    let route = scoped_route();
    let id = encode_session_id(&route).expect("encode scoped");
    assert!(id.starts_with(SCOPED_SESSION_ID_PREFIX));
    assert!(!id.contains("agent-a"), "the id is opaque on the wire");
    assert!(!id.contains("work"), "the display name is not identity");
    assert!(!id.contains("srv_"), "the id is opaque on the wire");
    assert_eq!(id, encode_session_id(&route).expect("stable encode"));
    let decoded = decode_session_id(&id).expect("decode scoped");
    assert_eq!(
        decoded.scoped_identity().expect("scoped identity"),
        &scoped_identity()
    );
    assert_eq!(
        decoded
            .scoped_identity()
            .expect("identity")
            .route_with_name("work"),
        route
    );
    assert!(decoded.legacy_route().is_none());
}

#[test]
fn renaming_a_session_does_not_change_its_scoped_identity() {
    let before = scoped_route();
    let mut after = before.clone();
    after.session_name = "renamed".to_string();
    assert_eq!(
        encode_session_id(&before).expect("before"),
        encode_session_id(&after).expect("after"),
        "a rename preserves the stable scoped id"
    );
    // The display name travels beside the id (inventory/projection), never
    // inside it.
    let identity = decode_session_id(&encode_session_id(&after).expect("encode"))
        .expect("decode")
        .scoped_identity()
        .expect("identity")
        .clone();
    assert_eq!(identity.route_with_name("renamed"), after);
}

#[test]
fn scoped_ids_distinguish_server_native_and_incarnation() {
    let first = scoped_route();
    let first_id = encode_session_id(&first).expect("first");

    let mut other_server = first.clone();
    other_server.server_instance_id = Some("srv_ffffffffffffffffffffffffffffffff".to_string());
    let other_server_id = encode_session_id(&other_server).expect("server difference");
    assert_ne!(first_id, other_server_id);

    let mut other_native = first.clone();
    other_native.native_session_id = Some("$43".to_string());
    assert_ne!(
        first_id,
        encode_session_id(&other_native).expect("native difference")
    );

    let mut other_incarnation = first;
    other_incarnation.session_instance_id =
        Some("1f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90".to_string());
    assert_ne!(
        first_id,
        encode_session_id(&other_incarnation).expect("incarnation difference")
    );
}

#[test]
fn escaped_quotes_and_backslashes_round_trip() {
    // serde_json cannot borrow escaped strings; the wire struct uses owned
    // fields so a legal agent id containing `"` or `\` survives.
    let route = SessionRoute::scoped(
        "agent\"quoted",
        "work",
        "srv_0123456789abcdef0123456789abcdef",
        "$42",
        Some("0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90".to_string()),
    );
    let id = encode_session_id(&route).expect("encode");
    let decoded = decode_session_id(&id).expect("decode");
    assert_eq!(
        decoded.scoped_identity().expect("identity").agent_id,
        "agent\"quoted"
    );
}

#[test]
fn a_malformed_scoped_id_is_refused_without_legacy_fallback() {
    for value in [
        "s1_",
        "s1_!!!!",
        "s1_not-base64",
        "s1_YWdlbnQtYTp3b3Jr", // base64 of "agent-a:work", not the wire object
    ] {
        let error = decode_session_id(value).expect_err("must refuse");
        assert!(
            matches!(
                error,
                SessionRouteError::InvalidScopedSessionId(_)
                    | SessionRouteError::UnsupportedScopedSessionIdVersion(_)
            ),
            "{value}: {error}"
        );
    }
}

#[test]
fn parent_is_an_optional_typed_reference_and_unknown_keys_are_refused() {
    // Omitted stays valid: a legacy create with no parent is unchanged.
    let legacy: ClientSessionCreatePayload =
        serde_json::from_str(r#"{"agent_id":"a","name":"child"}"#).unwrap();
    assert_eq!(legacy.parent, None);

    let json = serde_json::json!({
        "agent_id": "a",
        "name": "child",
        "parent": {
            "session_id": "b:parent",
            "instance_id": "123e4567-e89b-42d3-a456-426614174000"
        }
    });
    let decoded: ClientSessionCreatePayload = serde_json::from_value(json).unwrap();
    assert_eq!(
        decoded.parent,
        Some(SessionRef {
            session_id: "b:parent".to_string(),
            instance_id: "123e4567-e89b-42d3-a456-426614174000".to_string(),
        })
    );

    // The parent object is closed: a third key is not a future-compatible
    // gesture, it is an unknown field the owner must refuse before side
    // effects.
    let with_unknown = serde_json::json!({
        "agent_id": "a",
        "name": "child",
        "parent": {
            "session_id": "b:parent",
            "instance_id": "123e4567-e89b-42d3-a456-426614174000",
            "kind": "root"
        }
    });
    assert!(serde_json::from_value::<ClientSessionCreatePayload>(with_unknown).is_err());

    // A name alone is not an identity.
    let name_only = serde_json::json!({
        "agent_id": "a",
        "name": "child",
        "parent": { "session_id": "b:parent" }
    });
    assert!(serde_json::from_value::<ClientSessionCreatePayload>(name_only).is_err());
}

#[test]
fn a_scoped_id_for_another_wire_version_is_refused() {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    let json = br#"{"v":2,"agent_id":"agent-a","server_instance_id":"srv_0123456789abcdef0123456789abcdef","native_session_id":"$42","session_instance_id":"0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90"}"#;
    let value = format!("s1_{}", URL_SAFE_NO_PAD.encode(json));
    assert_eq!(
        decode_session_id(&value),
        Err(SessionRouteError::UnsupportedScopedSessionIdVersion(2))
    );
}

#[test]
fn a_scoped_id_with_an_unknown_field_is_refused() {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    let json = br#"{"v":1,"agent_id":"agent-a","session_name":"work","server_instance_id":"srv_0123456789abcdef0123456789abcdef","native_session_id":"$42","session_instance_id":"0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90","socket_path":"/tmp/x"}"#;
    let value = format!("s1_{}", URL_SAFE_NO_PAD.encode(json));
    assert!(matches!(
        decode_session_id(&value),
        Err(SessionRouteError::InvalidScopedSessionId(_))
    ));
}

#[test]
fn an_incomplete_or_invalid_route_is_refused() {
    let mut route = SessionRoute::primary("agent-a", "work", None);
    route.server_instance_id = Some("srv_0123456789abcdef0123456789abcdef".to_string());
    assert_eq!(route.validate(), Err(SessionRouteError::IncompleteScope));

    let mut route = SessionRoute::primary("agent-a", "work", None);
    route.native_session_id = Some("$1".to_string());
    assert_eq!(route.validate(), Err(SessionRouteError::IncompleteScope));

    let mut route = scoped_route();
    route.session_instance_id = None;
    assert_eq!(
        route.validate(),
        Err(SessionRouteError::MissingSessionInstanceId)
    );

    let mut route = scoped_route();
    route.server_instance_id = Some("/tmp/tmux.sock".to_string());
    assert!(matches!(
        route.validate(),
        Err(SessionRouteError::InvalidServerInstanceId(_))
    ));

    let mut route = scoped_route();
    route.native_session_id = Some("../escape".to_string());
    assert!(matches!(
        route.validate(),
        Err(SessionRouteError::InvalidNativeSessionId(_))
    ));

    let mut route = scoped_route();
    route.session_instance_id = Some("not-a-uuid".to_string());
    assert!(matches!(
        route.validate(),
        Err(SessionRouteError::InvalidSessionInstanceId(_))
    ));
}

#[test]
fn a_legacy_route_cannot_silently_drop_an_incarnation() {
    let route = SessionRoute::primary(
        "agent-a",
        "work",
        Some("0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90".to_string()),
    );
    assert_eq!(
        encode_session_id(&route),
        Err(SessionRouteError::LegacyRouteCarriesIncarnation)
    );
}

#[test]
fn empty_control_overlong_or_ambiguous_names_are_refused() {
    for agent in ["", "agent\nname", &"a".repeat(1025), "host:1"] {
        let route = SessionRoute::primary(agent, "work", None);
        assert!(
            matches!(route.validate(), Err(SessionRouteError::InvalidAgentId(_))),
            "{agent:?}"
        );
    }
    for name in ["", "work\tname", &"n".repeat(1025)] {
        let route = SessionRoute::primary("agent-a", name, None);
        assert!(matches!(
            route.validate(),
            Err(SessionRouteError::InvalidSessionName(_))
        ));
    }
}

#[test]
fn a_legacy_id_without_a_colon_is_refused() {
    assert_eq!(
        decode_session_id("just-a-name"),
        Err(SessionRouteError::MalformedLegacySessionId(
            "just-a-name".to_string()
        ))
    );
    assert!(matches!(
        decode_session_id(":name"),
        Err(SessionRouteError::InvalidAgentId(_))
    ));
    assert!(matches!(
        decode_session_id("agent-a:"),
        Err(SessionRouteError::InvalidSessionName(_))
    ));
}

#[test]
fn parse_legacy_session_id_never_splits_a_scoped_id() {
    let id = encode_session_id(&scoped_route()).expect("encode");
    assert!(matches!(
        parse_legacy_session_id(&id),
        Err(SessionRouteError::InvalidScopedSessionId(_))
    ));
}

#[test]
fn a_legacy_agent_id_that_begins_with_the_scoped_prefix_still_decodes_as_legacy() {
    // A scoped id is base64url and never contains ':'; the legacy alias must
    // win for an agent id that happens to start with `s1_`.
    let route = SessionRoute::primary("s1_agent", "work", None);
    let id = encode_session_id(&route).expect("encode");
    assert_eq!(id, "s1_agent:work");
    assert!(!is_scoped_session_id(&id));
    assert_eq!(
        decode_session_id(&id).expect("legacy"),
        DecodedSessionId::Legacy(route)
    );
    assert!(parse_legacy_session_id(&id).is_ok());
}

#[test]
fn the_scope_pair_is_validated_atomically() {
    assert!(validate_session_scope(None, None).is_ok());
    assert!(
        validate_session_scope(Some("srv_0123456789abcdef0123456789abcdef"), Some("$42")).is_ok()
    );
    assert_eq!(
        validate_session_scope(Some("srv_0123456789abcdef0123456789abcdef"), None),
        Err(SessionRouteError::IncompleteScope)
    );
    assert_eq!(
        validate_session_scope(None, Some("$42")),
        Err(SessionRouteError::IncompleteScope)
    );
    assert!(matches!(
        validate_session_scope(Some("/tmp/tmux.sock"), Some("$42")),
        Err(SessionRouteError::InvalidServerInstanceId(_))
    ));
}

#[test]
fn the_route_json_carries_no_filesystem_or_process_identity() {
    let json = serde_json::to_value(scoped_route()).expect("serialize route");
    let object = json.as_object().expect("route object");
    for key in [
        "agent_id",
        "session_name",
        "server_instance_id",
        "native_session_id",
        "session_instance_id",
    ] {
        assert!(object.contains_key(key), "missing {key}");
    }
    assert!(!object.keys().any(|key| key.contains("path")));
    assert!(!object.keys().any(|key| key.contains("pid")));
    assert!(!object.keys().any(|key| key.contains("socket")));
}

// ── Mixed-version compatibility fixtures (#4601 SC-03) ──────────────────────
//
// An older peer omits the additive scope fields. These fixtures are the
// compatibility matrix's negative half: absent fields must decode as None,
// never fail, and never invent a scope.

#[test]
fn an_older_p2p_session_info_without_scope_decodes() {
    let old = serde_json::json!({
        "name": "work",
        "created_at": 1,
        "window_count": 1,
        "attached_clients": 0,
        "width": 80,
        "height": 24,
        "foreground_command": null
    });
    let info: SessionInfo = serde_json::from_value(old).expect("legacy SessionInfo");
    assert!(info.server_instance_id.is_none());
    assert!(info.native_session_id.is_none());
    assert_eq!(info.name, "work");
}

#[test]
fn an_older_web_session_info_without_scope_decodes() {
    let old = serde_json::json!({
        "session_id": "agent-a:work",
        "agent_id": "agent-a",
        "session_name": "work",
        "status": "active",
        "window_count": 1,
        "attached_clients": 0,
        "last_activity": "2026-01-01T00:00:00Z"
    });
    let info: WebSessionInfo = serde_json::from_value(old).expect("legacy WebSessionInfo");
    assert!(info.server_instance_id.is_none());
    assert!(info.native_session_id.is_none());
    assert_eq!(info.session_id, "agent-a:work");
}

#[test]
fn an_older_inventory_and_activity_payload_without_scope_decodes() {
    let update = serde_json::json!({
        "agent_id": "agent-a",
        "session_name": "work",
        "status": "active",
        "window_count": 1,
        "attached_clients": 0
    });
    let update: AgentSessionUpdatePayload =
        serde_json::from_value(update).expect("legacy inventory payload");
    assert!(update.server_instance_id.is_none());
    assert!(update.native_session_id.is_none());

    let activity = serde_json::json!({
        "agent_id": "agent-a",
        "session_name": "work",
        "instance_id": "0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90",
        "epoch": "epoch-1",
        "generation": 1,
        "state": "idle",
        "observed_at_ms": 1
    });
    let activity: AgentSessionActivityPayload =
        serde_json::from_value(activity).expect("legacy activity payload");
    assert!(activity.server_instance_id.is_none());
}

#[test]
fn a_new_peer_omitting_the_fields_keeps_the_legacy_meaning_on_the_wire() {
    // Serializing a legacy route/projection never emits the scope fields: an
    // old peer receives exactly the shape it already understood.
    let info = SessionInfo {
        name: "work".to_string(),
        created_at: 1,
        window_count: 1,
        attached_clients: 0,
        width: 80,
        height: 24,
        foreground_command: None,
        working_dir: None,
        instance_id: None,
        metadata: None,
        server_instance_id: None,
        native_session_id: None,
        parent: None,
    };
    let json = serde_json::to_value(info).expect("serialize");
    assert!(json.get("server_instance_id").is_none());
    assert!(json.get("native_session_id").is_none());
    assert!(json.get("parent").is_none());
}

#[test]
fn session_event_and_attention_contracts_round_trip_snake_case_and_redact_secrets() {
    let raw_detail = SessionEventDetail::AttentionRequired {
        attention_ref: "req-1".to_string(),
        reason: SessionAttentionReason::Approval,
        severity: SessionAttentionSeverity::Urgent,
        title: "\u{1b}[31mPermission required\u{1b}[0m Bearer super-secret-bearer-token-12345"
            .to_string(),
        summary: format!(
            "Run deploy with api_key=secret123456 and sk-abcdefghijklmnopqrstuvwxyz1234 {}",
            "x".repeat(400)
        ),
        reference: Some("token=hidden-value ref://turn/7".to_string()),
    }
    .sanitized();

    if let SessionEventDetail::AttentionRequired {
        title,
        summary,
        reference,
        ..
    } = &raw_detail
    {
        assert!(!title.contains("\u{1b}"));
        assert!(!title.contains("super-secret-bearer-token"));
        assert!(title.contains("[REDACTED]"));
        assert!(!summary.contains("secret123456"));
        assert!(!summary.contains("sk-abcdef"));
        assert!(summary.chars().count() <= ATTENTION_SUMMARY_MAX_CHARS);
        assert_eq!(reference.as_deref(), Some("token=[REDACTED] ref://turn/7"));
    } else {
        panic!("expected sanitized AttentionRequired");
    }

    let publish = AgentSessionEventPublishPayload {
        event_id: "018f0000-0000-7000-8000-000000000001".to_string(),
        agent_id: "devbox-01".to_string(),
        session_name: "agy-5308".to_string(),
        instance_id: "11111111-1111-4111-8111-111111111111".to_string(),
        server_instance_id: None,
        native_session_id: None,
        event_type: SessionEventType::AttentionRequired,
        source: SessionEventSource {
            kind: SessionEventSourceKind::Provider,
            provider_id: Some("agy".to_string()),
            provenance: SessionEventProvenance::Native,
        },
        source_epoch: Some("epoch-1".to_string()),
        source_sequence: Some(3),
        execution_ref: Some("turn-7".to_string()),
        correlation_id: None,
        causation_id: None,
        occurred_at_ms: 1_766_480_000_000,
        detail: raw_detail,
        source_gap_before: false,
    };

    let encoded = serde_json::to_value(&publish).expect("encode publish");
    assert_eq!(encoded["event_type"], "attention.required");
    assert_eq!(encoded["detail"]["kind"], "attention_required");
    let decoded: AgentSessionEventPublishPayload =
        serde_json::from_value(encoded).expect("decode publish");
    assert_eq!(decoded, publish);

    // Unknown future event_type degrades safely to SessionEventType::Unknown.
    let future_type: SessionEventType =
        serde_json::from_value(serde_json::json!("future.capability.signal"))
            .expect("unknown future event type");
    assert_eq!(future_type, SessionEventType::Unknown);
}

#[test]
fn session_event_subscription_ack_and_sse_frames_round_trip_and_reject_server_owned_fields() {
    // 1. All canonical lifecycle/connectivity/execution/attention/binding event types round-trip.
    let all_types = [
        (SessionEventType::SessionCreated, "session.created"),
        (SessionEventType::SessionStarted, "session.started"),
        (SessionEventType::SessionTerminating, "session.terminating"),
        (SessionEventType::SessionTerminated, "session.terminated"),
        (
            SessionEventType::SessionCreationFailed,
            "session.creation_failed",
        ),
        (
            SessionEventType::ConnectivityDisconnected,
            "connectivity.disconnected",
        ),
        (
            SessionEventType::ConnectivityReconnected,
            "connectivity.reconnected",
        ),
        (
            SessionEventType::ConnectivityUnreachable,
            "connectivity.unreachable",
        ),
        (SessionEventType::ExecutionSubmitted, "execution.submitted"),
        (SessionEventType::ExecutionStarted, "execution.started"),
        (SessionEventType::ExecutionCompleted, "execution.completed"),
        (SessionEventType::ExecutionFailed, "execution.failed"),
        (
            SessionEventType::ExecutionInterrupted,
            "execution.interrupted",
        ),
        (SessionEventType::AttentionRequired, "attention.required"),
        (SessionEventType::AttentionResolved, "attention.resolved"),
        (SessionEventType::BindingEstablished, "binding.established"),
        (SessionEventType::BindingInvalidated, "binding.invalidated"),
        (SessionEventType::BindingRestored, "binding.restored"),
    ];
    for (variant, wire) in all_types {
        assert_eq!(variant.as_str(), wire);
        let encoded = serde_json::to_value(variant).expect("encode event type");
        assert_eq!(encoded, serde_json::json!(wire));
        let decoded: SessionEventType = serde_json::from_value(encoded).expect("decode event type");
        assert_eq!(decoded, variant);
    }

    // 2. Publish input rejects server-owned fields (offset, recorded_at_ms, project_id).
    for forbidden in ["offset", "recorded_at_ms", "project_id"] {
        let mut raw = serde_json::json!({
            "event_id": "018f0000-0000-7000-8000-000000000010",
            "agent_id": "agent-1",
            "session_name": "work",
            "instance_id": "11111111-1111-4111-8111-111111111111",
            "event_type": "session.created",
            "source": { "kind": "runtime", "provenance": "native" },
            "occurred_at_ms": 1_766_480_000_000_i64,
            "detail": { "kind": "lifecycle", "status": "starting" }
        });
        raw[forbidden] = serde_json::json!("forged");
        assert!(
            serde_json::from_value::<AgentSessionEventPublishPayload>(raw).is_err(),
            "publish payload must reject server-owned field `{forbidden}`"
        );
    }

    // 3. Lossless decimal offset cursor > 2^53 survives JSON round-trip in subscribe, ack, and SSE frames.
    let huge_offset = "9007199254740993123456".to_string();
    let subscribe = ClientSessionEventSubscribePayload {
        action: SessionEventSubscriptionAction::Create {
            name: "audit-consumer".to_string(),
            filter: SessionEventFilter {
                project_ids: vec!["proj-1".to_string()],
                agent_ids: vec!["agent-1".to_string()],
                instance_ids: Vec::new(),
                event_types: vec![
                    SessionEventType::ExecutionCompleted,
                    SessionEventType::BindingEstablished,
                ],
            },
            start_position: SessionEventStartPosition::AfterOffset {
                after_offset: huge_offset.clone(),
            },
        },
    };
    let sub_json = serde_json::to_value(&subscribe).expect("encode subscribe");
    assert_eq!(sub_json["action"]["kind"], "create");
    assert_eq!(
        sub_json["action"]["start_position"]["after_offset"],
        huge_offset
    );
    let sub_decoded: ClientSessionEventSubscribePayload =
        serde_json::from_value(sub_json).expect("decode subscribe");
    assert_eq!(sub_decoded, subscribe);

    let ack = ClientSessionEventAckPayload {
        subscription_id: "sub-123".to_string(),
        lease_generation: 7,
        store_epoch: "epoch-abc".to_string(),
        scanned_through_offset: huge_offset.clone(),
    };
    let ack_json = serde_json::to_value(&ack).expect("encode ack");
    assert_eq!(ack_json["scanned_through_offset"], huge_offset);
    let ack_decoded: ClientSessionEventAckPayload =
        serde_json::from_value(ack_json).expect("decode ack");
    assert_eq!(ack_decoded, ack);

    let reset_frame = SessionEventStreamFrame::ResetRequired {
        error_code: SessionEventErrorCode::OffsetExpired,
        store_epoch: "epoch-abc".to_string(),
        retention_floor_offset: huge_offset,
        high_watermark_offset: "9007199254740993999999".to_string(),
        reason: "cursor precedes retention floor".to_string(),
        subscription_id: Some("sub-123".to_string()),
        lease_generation: Some(7),
        irrecoverable_history_gap: true,
    };
    let envelope = crate::ProtocolMessage {
        msg_type: SESSION_EVENT_SSE_RESET_REQUIRED_TYPE.to_string(),
        id: "msg-1".to_string(),
        timestamp: 1_766_480_000,
        payload: reset_frame.clone(),
    };
    let env_json = serde_json::to_string(&envelope).expect("encode SSE envelope");
    let env_decoded: crate::ProtocolMessage<SessionEventStreamFrame> =
        serde_json::from_str(&env_json).expect("decode SSE envelope");
    assert_eq!(env_decoded.msg_type, "session.event.reset_required");
    assert_eq!(env_decoded.payload, reset_frame);
    assert_eq!(SESSION_EVENT_SSE_SNAPSHOT_TYPE, "session.event.snapshot");
    assert_eq!(
        SESSION_EVENT_SSE_CHECKPOINT_TYPE,
        "session.event.checkpoint"
    );
}

#[test]
fn scoped_session_capability_negotiation_and_refusal_error_kind_round_trip() {
    assert!(!supports_scoped_session_id(&[]));
    assert!(negotiated_client_capabilities(&[]).is_empty());
    assert!(negotiated_client_capabilities(&["future.cap.v9".to_string()]).is_empty());

    let requested = vec![
        "future.cap.v9".to_string(),
        CAPABILITY_SCOPED_SESSION_ID.to_string(),
        CAPABILITY_SCOPED_SESSION_ID.to_string(),
    ];
    assert!(supports_scoped_session_id(&requested));
    assert_eq!(
        negotiated_client_capabilities(&requested),
        vec![CAPABILITY_SCOPED_SESSION_ID.to_string()]
    );

    let legacy_refusal: SessionRefusal = serde_json::from_value(serde_json::json!({
        "status": "error",
        "message": "Not found"
    }))
    .expect("legacy refusal decodes");
    assert!(legacy_refusal.error_kind.is_none());
    let legacy_json = serde_json::to_value(&legacy_refusal).expect("serialize legacy refusal");
    assert!(legacy_json.get("error_kind").is_none());

    let typed_refusal = SessionRefusal {
        status: "error".to_string(),
        message: scoped_session_capability_refusal_message("s1_example"),
        error_kind: Some(SCOPED_SESSION_CAPABILITY_REQUIRED_CODE.to_string()),
    };
    let typed_json = serde_json::to_value(&typed_refusal).expect("serialize typed refusal");
    assert_eq!(
        typed_json["error_kind"],
        SCOPED_SESSION_CAPABILITY_REQUIRED_CODE
    );
    let back: SessionRefusal = serde_json::from_value(typed_json).expect("decode typed refusal");
    assert_eq!(
        back.error_kind.as_deref(),
        Some(SCOPED_SESSION_CAPABILITY_REQUIRED_CODE)
    );
}
