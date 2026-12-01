//! Tests localized to the server_agent_session_update_v1 handler (Issue #1258).
use super::*;

#[tokio::test]
async fn session_update_active() {
    let mut h = test_handler("").await;
    // Register agent
    h.handle_message(proto_msg(
        "server.agent.register",
        json!({
            "agent_id": "a1",
            "hostname": "host",
            "ip_address": "1.2.3.4",
            "port": 19091,
            "auth_token": "",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "addresses": [],
            "connect_url": null,
            "metadata": { "tmux_version": "3.3", "os_version": "linux", "nession_version": "0.1" },
        }),
    ))
    .await
    .unwrap();

    let action = h
        .handle_message(proto_msg(
            "server.agent.session-update",
            json!({
                "agent_id": "a1",
                "session_name": "dev",
                "status": "active",
                "window_count": 2,
                "attached_clients": 1,
            }),
        ))
        .await
        .unwrap();
    assert!(matches!(action, HandlerAction::Reply(None)));
}

#[tokio::test]
async fn session_update_all_statuses() {
    let mut h = test_handler("").await;
    h.handle_message(proto_msg(
        "server.agent.register",
        json!({
            "agent_id": "a1",
            "hostname": "host",
            "ip_address": "1.2.3.4",
            "port": 19091,
            "auth_token": "",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "addresses": [],
            "connect_url": null,
            "metadata": { "tmux_version": "3.3", "os_version": "linux", "nession_version": "0.1" },
        }),
    ))
    .await
    .unwrap();

    for status in &["active", "detached", "recovering", "orphaned", "zombie"] {
        let action = h
            .handle_message(proto_msg(
                "server.agent.session-update",
                json!({
                    "agent_id": "a1",
                    "session_name": format!("s_{status}"),
                    "status": status,
                    "window_count": 1,
                    "attached_clients": 0,
                }),
            ))
            .await
            .unwrap();
        assert!(matches!(action, HandlerAction::Reply(None)));
    }
}

#[tokio::test]
async fn session_update_unknown_status_returns_none() {
    let mut h = test_handler("").await;
    h.handle_message(proto_msg(
        "server.agent.register",
        json!({
            "agent_id": "a1",
            "hostname": "host",
            "ip_address": "1.2.3.4",
            "port": 19091,
            "auth_token": "",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "addresses": [],
            "connect_url": null,
            "metadata": { "tmux_version": "3.3", "os_version": "linux", "nession_version": "0.1" },
        }),
    ))
    .await
    .unwrap();
    let action = h
        .handle_message(proto_msg(
            "server.agent.session-update",
            json!({
                "agent_id": "a1",
                "session_name": "dev",
                "status": "invalid_status",
            }),
        ))
        .await
        .unwrap();
    assert!(matches!(action, HandlerAction::Reply(None)));
}

#[tokio::test]
async fn session_update_gone_removes_session() {
    let mut h = test_handler("").await;
    // Register agent
    h.handle_message(proto_msg(
        "server.agent.register",
        json!({
            "agent_id": "a1",
            "hostname": "host",
            "ip_address": "1.2.3.4",
            "port": 19091,
            "auth_token": "",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "addresses": [],
            "connect_url": null,
            "metadata": { "tmux_version": "3.3", "os_version": "linux", "nession_version": "0.1" },
        }),
    ))
    .await
    .unwrap();
    // Create a session
    h.handle_message(proto_msg(
        "server.agent.session-update",
        json!({
            "agent_id": "a1",
            "session_name": "dev",
            "status": "active",
            "window_count": 1,
            "attached_clients": 0,
        }),
    ))
    .await
    .unwrap();
    // Remove it
    h.handle_message(proto_msg(
        "server.agent.session-update",
        json!({
            "agent_id": "a1",
            "session_name": "dev",
            "status": "gone",
        }),
    ))
    .await
    .unwrap();
    // Session should be gone
    let _action = h
        .handle_message(proto_msg("server.session.list", json!({})))
        .await
        .unwrap();
    // First need to authenticate
    h.authenticated_client = true;
    let action = h
        .handle_message(proto_msg("server.session.list", json!({})))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert!(reply["payload"]["sessions"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn session_update_from_unregistered_agent() {
    let mut h = test_handler("").await;
    let action = h
        .handle_message(proto_msg(
            "server.agent.session-update",
            json!({
                "agent_id": "unknown",
                "session_name": "dev",
                "status": "active",
            }),
        ))
        .await
        .unwrap();
    assert!(matches!(action, HandlerAction::Reply(None)));
}

/// Session ids are `agent_id:session_name`, so the payload's id chooses the
/// namespace an update writes into — a connection registered as `a1`
/// reporting for `a2` would rewrite another agent's session list.
#[tokio::test]
async fn session_update_for_another_agent_is_refused() {
    let mut h = test_handler("").await;
    register_agent_connection(&mut h, "a1").await;
    register_agent_id(&h, "a2", None).await;

    h.handle_message(proto_msg(
        "server.agent.session-update",
        json!({ "agent_id": "a2", "session_name": "sneaky", "status": "active" }),
    ))
    .await
    .unwrap();

    assert!(
        h.session_registry
            .list()
            .await
            .iter()
            .all(|session| !session.session_id.starts_with("a2:")),
        "a1's connection must not create sessions under a2"
    );
}

/// A message that names no agent is not lying about one: the connection's
/// registered identity supplies the answer, so an agent that sends the id
/// only in its registration is still understood.
#[tokio::test]
async fn session_update_without_an_agent_id_uses_the_connection_identity() {
    let mut h = test_handler("").await;
    register_agent_connection(&mut h, "a1").await;

    h.handle_message(proto_msg(
        "server.agent.session-update",
        json!({ "session_name": "dev", "status": "active", "window_count": 1 }),
    ))
    .await
    .unwrap();

    assert!(
        h.session_registry
            .list()
            .await
            .iter()
            .any(|session| session.session_id == "a1:dev"),
        "the bound identity must be enough to place the update"
    );
}

/// The Server half of #2804's binding-preservation contract.
///
/// Only a `gone` update clears the durable desired Environment Binding. The
/// Agent watcher must therefore never turn a failed tmux enumeration into
/// `gone` (its own tests assert that); a normal snapshot update is what a
/// successful poll sends, and it must leave the user's desired binding intact.
#[tokio::test]
async fn a_non_gone_update_keeps_the_desired_environment_binding() {
    let mut h = test_handler("").await;
    register_agent_connection(&mut h, "a1").await;
    bind_for_test(
        &h,
        "a1:dev",
        &[EnvFileRef {
            name: "base.env".to_string(),
            source: EnvSource::Server,
            agent_id: None,
        }],
    )
    .await;
    assert!(
        h.env_service
            .bindings
            .get("a1:dev")
            .await
            .unwrap()
            .is_some(),
        "the fixture established a desired binding"
    );

    // What a successful poll sends for a still-live Session.
    h.handle_message(proto_msg(
        "server.agent.session-update",
        json!({
            "agent_id": "a1",
            "session_name": "dev",
            "status": "detached",
            "window_count": 1,
            "attached_clients": 0,
        }),
    ))
    .await
    .unwrap();
    assert!(
        h.env_service
            .bindings
            .get("a1:dev")
            .await
            .unwrap()
            .is_some(),
        "a non-gone update must not clear the desired binding"
    );
    assert!(h.session_registry.get("a1:dev").await.is_some());

    // Genuine deletion is the one path that clears it.
    h.handle_message(proto_msg(
        "server.agent.session-update",
        json!({ "agent_id": "a1", "session_name": "dev", "status": "gone" }),
    ))
    .await
    .unwrap();
    assert!(
        h.env_service
            .bindings
            .get("a1:dev")
            .await
            .unwrap()
            .is_none(),
        "a genuine gone clears the desired binding"
    );
    assert!(h.session_registry.get("a1:dev").await.is_none());
}

async fn register_a1(h: &mut ConnectionHandler) {
    h.handle_message(proto_msg(
        "server.agent.register",
        json!({
            "agent_id": "a1",
            "hostname": "host",
            "ip_address": "1.2.3.4",
            "port": 19091,
            "auth_token": "",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "addresses": [],
            "connect_url": null,
            "metadata": { "tmux_version": "3.3", "os_version": "linux", "nession_version": "0.1" },
        }),
    ))
    .await
    .unwrap();
}

fn scoped_id(name: &str, server: &str, native: &str, instance: &str) -> String {
    use nession_protocol::contracts::session::v1::{encode_session_id, SessionRoute};
    encode_session_id(&SessionRoute::scoped(
        "a1",
        name,
        server,
        native,
        Some(instance.to_string()),
    ))
    .expect("valid scoped route")
}

#[tokio::test]
async fn scoped_session_updates_keep_same_name_rows_distinct() {
    let mut h = test_handler("").await;
    register_a1(&mut h).await;

    let instance_a = "11111111-1111-4111-8111-111111111111";
    let instance_b = "22222222-2222-4222-8222-222222222222";
    let server_a = "srv_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let server_b = "srv_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    for (server, instance) in [(server_a, instance_a), (server_b, instance_b)] {
        h.handle_message(proto_msg(
            "server.agent.session-update",
            json!({
                "agent_id": "a1",
                "session_name": "work",
                "status": "detached",
                "window_count": 1,
                "attached_clients": 0,
                "instance_id": instance,
                "server_instance_id": server,
                "native_session_id": "$1",
            }),
        ))
        .await
        .unwrap();
    }

    let id_a = scoped_id("work", server_a, "$1", instance_a);
    let id_b = scoped_id("work", server_b, "$1", instance_b);
    assert_ne!(id_a, id_b);
    let row_a = h.session_registry.get(&id_a).await.expect("server A row");
    let row_b = h.session_registry.get(&id_b).await.expect("server B row");
    assert_eq!(row_a.session_name, "work");
    assert_eq!(row_b.session_name, "work");
    assert_eq!(row_a.server_instance_id.as_deref(), Some(server_a));
    assert_eq!(row_b.server_instance_id.as_deref(), Some(server_b));
    assert_eq!(row_a.native_session_id.as_deref(), Some("$1"));
    assert_eq!(row_b.native_session_id.as_deref(), Some("$1"));
    assert!(
        h.session_registry.get("a1:work").await.is_none(),
        "a scoped row must not occupy the legacy name key"
    );

    // A gone frame removes exactly its scope.
    h.handle_message(proto_msg(
        "server.agent.session-update",
        json!({
            "agent_id": "a1",
            "session_name": "work",
            "status": "gone",
            "instance_id": instance_a,
            "server_instance_id": server_a,
            "native_session_id": "$1",
        }),
    ))
    .await
    .unwrap();
    assert!(h.session_registry.get(&id_a).await.is_none());
    assert!(h.session_registry.get(&id_b).await.is_some());
}

#[tokio::test]
async fn a_half_scoped_session_update_is_refused_without_creating_a_row() {
    let mut h = test_handler("").await;
    register_a1(&mut h).await;

    h.handle_message(proto_msg(
        "server.agent.session-update",
        json!({
            "agent_id": "a1",
            "session_name": "work",
            "status": "detached",
            "window_count": 1,
            "attached_clients": 0,
            "instance_id": "11111111-1111-4111-8111-111111111111",
            "server_instance_id": "srv_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        }),
    ))
    .await
    .unwrap();

    assert!(h.session_registry.get("a1:work").await.is_none());
    assert!(
        h.session_registry
            .list()
            .await
            .iter()
            .all(|row| row.session_name != "work"),
        "a half-scoped frame creates no row"
    );
}
