//! `nession sessions kill` — kill one Session through the Server.

use crate::connection::connect_with_scoped_session_id;
use anyhow::{Context, Result};
use nession_protocol::contracts::session::v1::{
    decode_session_id, scoped_session_capability_refusal_message, DecodedSessionId,
    SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
};

/// Kill a tmux session on an agent.
///
/// Parses the session_id through the canonical codec (#4601/#4832):
/// legacy `agent_id:session_name` keeps its name-addressed kill, while an
/// opaque `s1_…` scoped id requires negotiated `session.scoped_id.v1` and
/// sends its encoded incarnation as `expected_instance_id`.
pub async fn kill_session(server_url: &str, auth_token: &str, session_id: &str) -> Result<()> {
    let (agent_id, display_label, expected_instance_id) = match decode_session_id(session_id) {
        Ok(DecodedSessionId::Legacy(route)) => (route.agent_id, route.session_name, None),
        Ok(DecodedSessionId::Scoped(identity)) => (
            identity.agent_id,
            session_id.to_string(),
            Some(identity.session_instance_id),
        ),
        Err(error) => {
            anyhow::bail!(
                "Invalid session ID '{session_id}'. Expected 'agent_id:session_name' or a valid scoped id: {error}"
            );
        }
    };

    let mut client = connect_with_scoped_session_id(server_url, auth_token).await?;
    if expected_instance_id.is_some() && !client.supports_scoped_session_id() {
        client.close().await.ok();
        anyhow::bail!(
            "{}: {}",
            SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
            scoped_session_capability_refusal_message(session_id)
        );
    }
    println!("Killing session '{display_label}' on agent '{agent_id}'...");

    let reply = client
        .kill_session(session_id, expected_instance_id.as_deref())
        .await
        .with_context(|| {
            format!("Failed to kill session '{display_label}' on agent '{agent_id}'")
        })?;
    client.close().await.ok();

    if !reply.success {
        let reason = reply.error.unwrap_or_else(|| "no reason given".to_string());
        anyhow::bail!("Server refused to kill session '{display_label}': {reason}");
    }

    println!("Session '{display_label}' killed successfully.");

    Ok(())
}

/// The leaf entry point: confirm unless forced, then kill.
pub async fn run(server_url: &str, auth_token: &str, session_id: &str, force: bool) -> Result<()> {
    if !force {
        print!("Are you sure you want to kill session '{session_id}'? [y/N] ");
        use std::io::Write;
        std::io::stdout().flush()?;
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        let input = input.trim().to_lowercase();
        if input != "y" && input != "yes" {
            println!("Aborted.");
            return Ok(());
        }
    }
    kill_session(server_url, auth_token, session_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use nession_protocol::contracts::session::v1::{encode_session_id, SessionRoute};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    fn scoped_id() -> String {
        encode_session_id(&SessionRoute::scoped(
            "agent-a",
            "work",
            "srv_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "$1",
            Some("11111111-1111-4111-8111-111111111111".to_string()),
        ))
        .expect("scoped id")
    }

    async fn mock_server(negotiate_scoped: bool) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let mut ws = tokio_tungstenite::accept_async(stream)
                .await
                .expect("accept");
            while let Some(Ok(WsMessage::Text(text))) = ws.next().await {
                let frame: serde_json::Value = serde_json::from_str(&text).expect("json");
                let msg_type = frame["msg_type"].as_str().unwrap_or_default();
                let id = frame["id"].as_str().unwrap_or_default();
                let reply = match msg_type {
                    "server.auth" => {
                        let mut payload = serde_json::json!({
                            "status": "success",
                            "message": "ok",
                        });
                        if negotiate_scoped {
                            payload["capabilities"] = serde_json::json!(["session.scoped_id.v1"]);
                        }
                        serde_json::json!({
                            "msg_type": "server.auth",
                            "id": id,
                            "timestamp": 1,
                            "payload": payload,
                        })
                    }
                    "server.session.kill" => {
                        assert_eq!(
                            frame["payload"]["expected_instance_id"],
                            "11111111-1111-4111-8111-111111111111"
                        );
                        serde_json::json!({
                            "msg_type": "server.session.kill",
                            "id": id,
                            "timestamp": 1,
                            "payload": { "success": true, "error": null },
                        })
                    }
                    _ => break,
                };
                ws.send(WsMessage::Text(reply.to_string()))
                    .await
                    .expect("send");
            }
        });
        (format!("ws://{addr}"), handle)
    }

    #[tokio::test]
    async fn scoped_kill_succeeds_when_server_negotiates_capability_and_refuses_when_absent() {
        let id = scoped_id();
        let (url, handle) = mock_server(true).await;
        kill_session(&url, "", &id)
            .await
            .expect("negotiated scoped kill succeeds");
        handle.abort();

        let (url, handle) = mock_server(false).await;
        let err = kill_session(&url, "", &id)
            .await
            .expect_err("downgraded server must refuse scoped kill");
        assert!(
            err.to_string()
                .contains(SCOPED_SESSION_CAPABILITY_REQUIRED_CODE),
            "{err}"
        );
        handle.abort();
    }
}
