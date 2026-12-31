//! Server handler integration tests for #5835:
//! - `server.agy-account.sync-from-agent` rejects missing consent and persists
//!   encrypted bundle on explicit consent with zero secret fields returned.
//! - `server.session.create` with a Server ENV profile declaring
//!   `NESSION_AGY_ACCOUNT=<alias>` dispatches `agent.agy-account.activate`
//!   BEFORE `agent.session.create`.
//! - `server.session.create` fails closed with `agy_account_host_conflict`
//!   (never dispatching `agent.session.create`) when the Agent reports a conflict.
use super::*;
use crate::agy_accounts::crypto::OpaqueAgyTokenBundle;
use crate::server::outbound::WsMessageSender;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use nession_protocol::contracts::agy_account::v1::{
    WIRE_AGENT_AGY_ACCOUNT_ACTIVATE, WIRE_AGENT_AGY_ACCOUNT_EXPORT_HOST_BUNDLE,
    WIRE_AGENT_AGY_ACCOUNT_HOST_STATUS, WIRE_SERVER_AGY_ACCOUNT_SYNC_FROM_AGENT,
};
use nession_protocol::ProtocolManifest;

fn agy_manifest() -> ProtocolManifest {
    serde_json::from_value(json!({
        "provider": "agent",
        "protocols": {
            WIRE_AGENT_AGY_ACCOUNT_HOST_STATUS: {
                "versions": [1],
                "wire": [WIRE_AGENT_AGY_ACCOUNT_HOST_STATUS]
            },
            WIRE_AGENT_AGY_ACCOUNT_EXPORT_HOST_BUNDLE: {
                "versions": [1],
                "wire": [WIRE_AGENT_AGY_ACCOUNT_EXPORT_HOST_BUNDLE]
            },
            WIRE_AGENT_AGY_ACCOUNT_ACTIVATE: {
                "versions": [1],
                "wire": [WIRE_AGENT_AGY_ACCOUNT_ACTIVATE]
            }
        }
    }))
    .unwrap()
}

fn reply_payload(action: HandlerAction) -> serde_json::Value {
    parse_reply(action)["payload"].clone()
}

async fn claim_agent(
    h: &ConnectionHandler,
) -> (
    Arc<crate::server::command_broker::CommandBroker>,
    crate::server::outbound::OutboundReceiver,
) {
    let (sender, rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    (Arc::clone(&h.command_broker), rx)
}

async fn auth(h: &mut ConnectionHandler) {
    let _ = h
        .handle_message(proto_msg("server.auth", json!({ "auth_token": "tok" })))
        .await
        .unwrap();
}

#[tokio::test]
async fn sync_from_agent_requires_consent_and_redacts_secrets_in_reply() {
    let deps = TestDeps::new().await;
    let mut h = deps.handler("tok");
    auth(&mut h).await;
    register_agent_id(&h, "a1", Some(agy_manifest())).await;

    // Without explicit consent, refuse immediately without contacting Agent.
    let denied = h
        .handle_message(proto_msg(
            WIRE_SERVER_AGY_ACCOUNT_SYNC_FROM_AGENT,
            json!({
                "agent_id": "a1",
                "alias": "work",
                "explicit_consent": false
            }),
        ))
        .await
        .unwrap();
    let denied_v = reply_payload(denied);
    assert_eq!(denied_v["success"], false);
    assert_eq!(denied_v["error_kind"], "consent_required");

    // With explicit consent, export -> encrypt -> store -> record_sync_only.
    let secret = "SECRET_SYNC_TOKEN_BYTES_5835";
    let secret_b64 = BASE64_STANDARD.encode(secret.as_bytes());
    let (broker, mut rx) = claim_agent(&h).await;
    let call = h.handle_message(proto_msg(
        WIRE_SERVER_AGY_ACCOUNT_SYNC_FROM_AGENT,
        json!({
            "agent_id": "a1",
            "alias": "work",
            "explicit_consent": true
        }),
    ));
    let secret_b64_clone = secret_b64.clone();
    let mock_agent = async move {
        // 1. export-host-bundle
        let msg1 = rx.recv().await.unwrap();
        let v1: serde_json::Value = serde_json::from_str(msg1.message.to_text().unwrap()).unwrap();
        assert_eq!(v1["msg_type"], WIRE_AGENT_AGY_ACCOUNT_EXPORT_HOST_BUNDLE);
        let rid1 = v1["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                rid1,
                json!({
                    "success": true,
                    "display_identity": "alex.work@example.test",
                    "cli_version": "1.6.7",
                    "unified_token_b64": secret_b64_clone,
                }),
            )
            .await;

        // 2. record_sync_only activate
        let msg2 = rx.recv().await.unwrap();
        let v2: serde_json::Value = serde_json::from_str(msg2.message.to_text().unwrap()).unwrap();
        assert_eq!(v2["msg_type"], WIRE_AGENT_AGY_ACCOUNT_ACTIVATE);
        assert_eq!(v2["payload"]["record_sync_only"], true);
        let rid2 = v2["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                rid2,
                json!({
                    "success": true,
                    "already_active": true,
                    "restarted_idle_server": false,
                    "host_status": {
                        "agent_id": "a1",
                        "status": "synced",
                        "agy_installed": true,
                        "cli_version": "1.6.7",
                        "display_identity": "alex.work@example.test",
                        "active_account_id": v2["payload"]["account_id"],
                        "active_alias": "work",
                        "active_bundle_generation": 1,
                        "active_agy_sessions": [],
                        "active_agy_process_count": 0,
                        "observed_at": "2026-12-31T05:00:00Z"
                    }
                }),
            )
            .await;
    };

    let (action, ()) = tokio::join!(call, mock_agent);
    let reply = reply_payload(action.unwrap());
    assert_eq!(reply["success"], true, "{reply}");
    assert_eq!(reply["account"]["alias"], "work");
    assert_eq!(reply["host_status"]["status"], "synced");

    let serialized = reply.to_string();
    assert!(!serialized.contains(secret));
    assert!(!serialized.contains(&secret_b64));
    assert!(!serialized.contains("sha256"));
    assert!(!serialized.contains("encrypted_bundle"));
    assert!(!serialized.contains("bundle_nonce"));
}

#[tokio::test]
async fn session_create_activates_agy_account_before_create_and_fails_closed_on_conflict() {
    let deps = TestDeps::new().await;
    let mut h = deps.handler("tok");
    auth(&mut h).await;
    register_agent_id(&h, "a1", Some(agy_manifest())).await;

    // Seed encrypted Server AGY account + Server ENV profile.
    let bundle = OpaqueAgyTokenBundle {
        unified_token_b64: BASE64_STANDARD.encode(b"WORK_TOKEN_BYTES"),
        unified_session_b64: None,
    };
    let row = h
        .agy_accounts
        .create_account(
            "work",
            Some("alex.work@example.test"),
            Some("1.6.7"),
            &bundle,
        )
        .await
        .unwrap();
    h.env_service
        .store
        .write("agy-work.env", "NESSION_AGY_ACCOUNT=work\n", true)
        .await
        .unwrap();

    // Case 1: Host conflict refuses session create and NEVER sends agent.session.create.
    let (broker, mut rx) = claim_agent(&h).await;
    let create_conflict = h.handle_message(proto_msg(
        "server.session.create",
        json!({
            "agent_id": "a1",
            "name": "conflict-sess",
            "env_files": [{ "name": "agy-work.env", "source": "server" }]
        }),
    ));
    let mock_conflict = async move {
        let msg = rx.recv().await.unwrap();
        let v: serde_json::Value = serde_json::from_str(msg.message.to_text().unwrap()).unwrap();
        assert_eq!(v["msg_type"], WIRE_AGENT_AGY_ACCOUNT_ACTIVATE);
        assert_eq!(v["payload"]["alias"], "work");
        assert_eq!(v["payload"]["record_sync_only"], false);
        let rid = v["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                rid,
                json!({
                    "success": false,
                    "error_kind": "agy_account_host_conflict",
                    "error": "host occupied by personal",
                    "conflict": {
                        "occupying_account_id": "agy-acct-personal",
                        "occupying_alias": "personal",
                        "occupying_sessions": ["dev-personal"],
                        "occupying_process_count": 1
                    }
                }),
            )
            .await;
        // Verify no agent.session.create follows.
        let follow = tokio::time::timeout(std::time::Duration::from_millis(80), rx.recv()).await;
        assert!(
            follow.is_err(),
            "agent.session.create must NOT be sent on host conflict"
        );
    };
    let (conflict_res, ()) = tokio::join!(create_conflict, mock_conflict);
    let conflict_v = reply_payload(conflict_res.unwrap());
    assert_eq!(conflict_v["success"], false);
    assert!(
        conflict_v["error"]
            .as_str()
            .unwrap_or("")
            .contains("agy_account_host_conflict"),
        "{conflict_v}"
    );

    // Case 2: Successful activation precedes agent.session.create.
    let (broker, mut rx) = claim_agent(&h).await;
    let create_ok = h.handle_message(proto_msg(
        "server.session.create",
        json!({
            "agent_id": "a1",
            "name": "ok-sess",
            "env_files": [{ "name": "agy-work.env", "source": "server" }]
        }),
    ));
    let expected_acct_id = row.account_id.clone();
    let mock_ok = async move {
        let msg1 = rx.recv().await.unwrap();
        let v1: serde_json::Value = serde_json::from_str(msg1.message.to_text().unwrap()).unwrap();
        assert_eq!(v1["msg_type"], WIRE_AGENT_AGY_ACCOUNT_ACTIVATE);
        assert_eq!(v1["payload"]["account_id"], expected_acct_id);
        let rid1 = v1["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                rid1,
                json!({
                    "success": true,
                    "already_active": false,
                    "restarted_idle_server": true
                }),
            )
            .await;

        let msg2 = rx.recv().await.unwrap();
        let v2: serde_json::Value = serde_json::from_str(msg2.message.to_text().unwrap()).unwrap();
        assert_eq!(v2["msg_type"], "agent.session.create");
        let rid2 = v2["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                rid2,
                json!({
                    "success": true,
                    "instance_id": "inst-ok-sess"
                }),
            )
            .await;
    };
    let (ok_res, ()) = tokio::join!(create_ok, mock_ok);
    let ok_v = reply_payload(ok_res.unwrap());
    assert_eq!(ok_v["success"], true, "{ok_v}");
    assert_eq!(ok_v["session_id"], "a1:ok-sess");
}
