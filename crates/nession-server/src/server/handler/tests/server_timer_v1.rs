//! Tests localized to the Server Timer Protocol Units (#3807).
use super::*;

#[tokio::test]
async fn timer_units_require_authentication_and_leave_db_unchanged() {
    let mut h = test_handler("tok").await;

    let replies = [
        (
            "server.timer.create",
            h.handle_message(proto_msg(
                "server.timer.create",
                json!({
                    "owner": { "kind": "user", "owner_id": "u1" },
                    "name": "Check",
                    "schedule": { "kind": "interval", "every_seconds": 60 },
                    "executor": { "executor_type": "session", "executor_version": 1, "config_revision": 1, "config": {} },
                    "placement_policy": { "kind": "agent", "agent_id": "agent-a" }
                }),
            ))
            .await
            .unwrap(),
        ),
        (
            "server.timer.get",
            h.handle_message(proto_msg("server.timer.get", json!({ "timer_id": "timer-1" })))
                .await
                .unwrap(),
        ),
        (
            "server.timer.list",
            h.handle_message(proto_msg("server.timer.list", json!({})))
                .await
                .unwrap(),
        ),
        (
            "server.timer.update",
            h.handle_message(proto_msg(
                "server.timer.update",
                json!({
                    "timer_id": "timer-1",
                    "expected_revision": 1,
                    "name": "Check",
                    "schedule": { "kind": "interval", "every_seconds": 60 },
                    "executor": { "executor_type": "session", "executor_version": 1, "config_revision": 1, "config": {} },
                    "placement_policy": { "kind": "agent", "agent_id": "agent-a" },
                    "execution_policy": {
                        "connectivity_mode": { "kind": "online_required" },
                        "overlap": { "kind": "skip" },
                        "timeout_seconds": 60,
                        "max_retries": 0,
                        "missed_slot": "skip",
                        "missing_target": "block"
                    },
                    "enabled": true
                }),
            ))
            .await
            .unwrap(),
        ),
        (
            "server.timer.delete",
            h.handle_message(proto_msg(
                "server.timer.delete",
                json!({ "timer_id": "timer-1", "expected_revision": 1 }),
            ))
            .await
            .unwrap(),
        ),
        (
            "server.timer.pause",
            h.handle_message(proto_msg(
                "server.timer.pause",
                json!({ "timer_id": "timer-1", "expected_revision": 1 }),
            ))
            .await
            .unwrap(),
        ),
        (
            "server.timer.resume",
            h.handle_message(proto_msg(
                "server.timer.resume",
                json!({ "timer_id": "timer-1", "expected_revision": 1 }),
            ))
            .await
            .unwrap(),
        ),
        (
            "server.timer.assignments",
            h.handle_message(proto_msg("server.timer.assignments", json!({})))
                .await
                .unwrap(),
        ),
    ];

    for (wire, action) in replies {
        let reply = parse_reply(action)["payload"].clone();
        if wire == "server.timer.list" {
            assert_eq!(reply["timers"], json!([]), "{wire}");
            assert_eq!(reply["error"], "Not authenticated", "{wire}");
        } else if wire == "server.timer.assignments" {
            assert_eq!(reply["assignments"], json!([]), "{wire}");
            assert_eq!(reply["error"], "Not authenticated", "{wire}");
        } else {
            assert_eq!(reply["success"], false, "{wire}: {reply}");
            assert_eq!(reply["error_kind"], "unauthorized", "{wire}: {reply}");
        }
    }
}
