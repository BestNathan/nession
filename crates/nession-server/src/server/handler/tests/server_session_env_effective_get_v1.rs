//! Tests localized to the effective-environment observation (#4711).
use super::*;
use crate::server::outbound::WsMessageSender;

fn observation() -> serde_json::Value {
    json!({
        "bound": true,
        "applied_revision": 12,
        "observed_at": 1_700_000_000u64,
        "status": "in_sync",
        "shell": "bash",
        "shell_revision": 12,
        "keys": [
            {
                "key": "MODE",
                "availability": "redacted",
                "provenance": "profile",
                "profile": { "name": "staging.env", "source": "server" },
            },
            {
                "key": "CAPSULE_PUBLIC",
                "availability": "available",
                "provenance": "profile",
                "profile": { "name": "staging.env", "source": "server" },
                "display_value": "public-value",
            },
        ],
    })
}

/// Answer one `agent.session.env.effective.get` and return the request it saw.
async fn answer_effective(
    rx: &mut crate::server::outbound::OutboundReceiver,
    broker: &Arc<crate::server::command_broker::CommandBroker>,
    effective: serde_json::Value,
) -> serde_json::Value {
    let text = rx
        .recv()
        .await
        .expect("Agent receives the effective observation request")
        .message
        .to_text()
        .unwrap()
        .to_string();
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        parsed["msg_type"], "agent.session.env.effective.get",
        "the observation must travel on its canonical wire"
    );
    let request_id = parsed["payload"]["request_id"].as_str().unwrap();
    broker
        .resolve_command(
            "a1",
            request_id,
            json!({ "success": true, "effective": effective }),
        )
        .await;
    parsed
}

#[tokio::test]
async fn effective_query_refuses_an_unauthenticated_client() {
    let mut h = test_handler("").await;
    let action = h
        .handle_message(proto_msg(
            "server.session.env.effective.get",
            json!({ "session_id": "a1:s1" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["success"], false);
    assert_eq!(reply["payload"]["error"], "Not authenticated");
    assert!(reply["payload"].get("effective").is_none());
}

#[tokio::test]
async fn effective_query_refuses_a_session_the_registry_does_not_know() {
    let mut h = handler_with_online_agent().await;
    let reply = relay_payload(
        &mut h,
        "server.session.env.effective.get",
        json!({ "session_id": "a1:missing" }),
    )
    .await;
    assert_eq!(reply["success"], false);
    assert!(
        reply["error"]
            .as_str()
            .is_some_and(|error| error.contains("not found")),
        "the refusal names the missing Session: {reply}"
    );
    assert!(reply.get("effective").is_none());
}

#[tokio::test]
async fn effective_query_relays_the_agent_observation_and_defaults_values_off() {
    let mut h = handler_with_online_agent().await;
    add_session(&mut h, "a1", "s1").await;

    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let request = h.handle_message(proto_msg(
        "server.session.env.effective.get",
        json!({ "session_id": "a1:s1" }),
    ));
    let agent = async move { answer_effective(&mut rx, &broker, observation()).await };
    let (action, sent) = tokio::join!(request, agent);
    let reply = parse_reply(action.unwrap())["payload"].clone();

    assert_eq!(reply["success"], true);
    assert_eq!(reply["session_id"], "a1:s1");
    assert_eq!(reply["effective"]["applied_revision"], 12);
    assert_eq!(reply["effective"]["keys"][0]["key"], "MODE");
    assert_eq!(reply["effective"]["keys"][0]["availability"], "redacted");
    assert_eq!(reply["effective"]["keys"][0]["provenance"], "profile");
    assert_eq!(
        reply["effective"]["keys"][0]["profile"]["name"],
        "staging.env"
    );
    // The Server relays exactly the Agent's answer; it does not grant values.
    assert_eq!(
        reply["effective"]["keys"][1]["display_value"],
        "public-value"
    );

    // The default request asks for no values. A browser cannot widen the
    // Agent's allowlist by omission or implication.
    assert_eq!(sent["payload"]["name"], "s1");
    assert_eq!(sent["payload"]["include_values"], false);
}

#[tokio::test]
async fn effective_query_forwards_an_explicit_value_request_without_granting_it() {
    let mut h = handler_with_online_agent().await;
    add_session(&mut h, "a1", "s1").await;

    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let request = h.handle_message(proto_msg(
        "server.session.env.effective.get",
        json!({ "session_id": "a1:s1", "include_values": true }),
    ));
    let agent = async move { answer_effective(&mut rx, &broker, observation()).await };
    let (_, sent) = tokio::join!(request, agent);

    assert_eq!(
        sent["payload"]["include_values"], true,
        "the caller's ask is forwarded; the Agent's allowlist is the boundary"
    );
}

#[tokio::test]
async fn effective_query_reports_an_agent_answer_without_an_observation() {
    let mut h = handler_with_online_agent().await;
    add_session(&mut h, "a1", "s1").await;

    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let request = h.handle_message(proto_msg(
        "server.session.env.effective.get",
        json!({ "session_id": "a1:s1" }),
    ));
    let agent = async move {
        let text = rx
            .recv()
            .await
            .expect("Agent receives the request")
            .message
            .to_text()
            .unwrap()
            .to_string();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        broker
            .resolve_command(
                "a1",
                parsed["payload"]["request_id"].as_str().unwrap(),
                json!({ "success": true }),
            )
            .await;
    };
    let (action, _) = tokio::join!(request, agent);
    let reply = parse_reply(action.unwrap())["payload"].clone();

    assert_eq!(reply["success"], false);
    assert!(reply["effective"].is_null());
    assert!(
        reply["error"]
            .as_str()
            .is_some_and(|error| error.contains("did not return")),
        "the refusal is explicit: {reply}"
    );
}
