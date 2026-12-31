use super::v1::*;

#[test]
fn alias_validation_matches_canonical_rules() {
    assert!(is_valid_agy_account_alias("personal"));
    assert!(is_valid_agy_account_alias("work_2-main"));
    assert!(is_valid_agy_account_alias("0abc"));
    assert!(!is_valid_agy_account_alias(""));
    assert!(!is_valid_agy_account_alias("Personal"));
    assert!(!is_valid_agy_account_alias("-leading"));
    assert!(!is_valid_agy_account_alias("has space"));
    assert!(!is_valid_agy_account_alias("a/b"));
    assert!(!is_valid_agy_account_alias(&"a".repeat(65)));
}

#[test]
fn secret_payloads_redact_sensitive_fields_in_debug() {
    let complete = ServerAgyAccountLoginCompletePayload {
        flow_id: "flow-1".to_string(),
        code_or_callback_url: "super-secret-oauth-code".to_string(),
    };
    let dbg = format!("{complete:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains("super-secret-oauth-code"));

    let agent_complete = AgentAgyAccountLoginCompletePayload {
        request_id: "req-1".to_string(),
        flow_id: "flow-1".to_string(),
        code_or_callback_url: "https://antigravity.google/oauth-callback?code=SECRET123"
            .to_string(),
    };
    let dbg = format!("{agent_complete:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains("SECRET123"));

    let activate = AgentAgyAccountActivatePayload {
        request_id: "req-2".to_string(),
        account_id: "acct-1".to_string(),
        alias: "work".to_string(),
        bundle_generation: 3,
        display_identity: Some("user@example.test".to_string()),
        unified_token_b64: "RAW_TOKEN_MATERIAL_BASE64".to_string(),
        unified_session_b64: Some("RAW_SESSION_MATERIAL_BASE64".to_string()),
        mode: AgyMaterializationMode::HostHome,
        record_sync_only: false,
    };
    let dbg = format!("{activate:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains("RAW_TOKEN_MATERIAL_BASE64"));
    assert!(!dbg.contains("RAW_SESSION_MATERIAL_BASE64"));

    let host_resp = AgentAgyAccountHostStatusResponse {
        host_status: HostAgyAccountStatus {
            agent_id: "agent-1".to_string(),
            status: HostAgyAccountObservationStatus::Synced,
            agy_installed: true,
            cli_version: Some("1.6.7".to_string()),
            display_identity: Some("user@example.test".to_string()),
            active_account_id: Some("acct-1".to_string()),
            active_alias: Some("work".to_string()),
            active_bundle_generation: Some(3),
            active_agy_sessions: Vec::new(),
            active_agy_process_count: 0,
            observed_at: "2026-12-31T00:00:00Z".to_string(),
        },
        observed_bundle_sha256: Some("deadbeefcafebabe".to_string()),
    };
    let dbg = format!("{host_resp:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains("deadbeefcafebabe"));
}

#[test]
fn public_summary_and_conflict_round_trip_snake_case() {
    let summary = ServerAgyAccountSummary {
        account_id: "acct-1".to_string(),
        alias: "personal".to_string(),
        display_identity: Some("alex@example.test".to_string()),
        cli_version: Some("1.6.7".to_string()),
        bundle_generation: 2,
        status: ServerAgyAccountStatus::Active,
        created_at: 100,
        updated_at: 200,
        in_use: true,
        active_agent_ids: vec!["agent-a".to_string()],
    };
    let json = serde_json::to_string(&summary).unwrap();
    assert!(json.contains("\"account_id\""));
    assert!(json.contains("\"bundle_generation\""));
    assert!(json.contains("\"active_agent_ids\""));
    assert!(!json.contains("sha256"));
    assert!(!json.contains("bundle_nonce"));
    let back: ServerAgyAccountSummary = serde_json::from_str(&json).unwrap();
    assert_eq!(back, summary);

    let activate_resp = ServerAgyAccountActivateResponsePayload {
        success: false,
        already_active: false,
        restarted_idle_server: false,
        account: None,
        host_status: None,
        conflict: Some(AgyAccountHostConflict {
            occupying_account_id: Some("acct-2".to_string()),
            occupying_alias: "work".to_string(),
            occupying_sessions: vec!["dev-session".to_string()],
            occupying_process_count: 1,
        }),
        error: Some("agy_account_host_conflict".to_string()),
        error_kind: Some(ServerAgyAccountErrorKind::AgyAccountHostConflict),
    };
    let json = serde_json::to_string(&activate_resp).unwrap();
    assert!(json.contains("\"agy_account_host_conflict\""));
    let back: ServerAgyAccountActivateResponsePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(back, activate_resp);
}
