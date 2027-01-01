// Single harness for cross-crate integration tests (#5777 M5b).
//
// Moving tests that combine multiple workspace crates (e.g. `nession-agent` +
// `nession-server`, `nession-mcp` + `nession-server` + `nession-agent`) into
// this leaf crate breaks the workspace dev-dependency cycles.

mod full_chain;
mod image_library_unification;
mod peer_registry;
mod relay;
mod sandbox_policy_defaults;
mod session_events_system;
#[cfg(unix)]
mod session_watcher_admission;
mod standalone;
mod telemetry_capability;
mod timer_definitions;
mod timer_execution;
mod timer_multi_execution;
mod timer_observability;
mod timer_session_executor;
mod typed_agent_rpc;
mod worker_launcher_v2;

// ── Shared helpers ───────────────────────────────────────────────────────────

use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use nession_agent::p2p_auth::P2pAuth;
use nession_agent::server::websocket::{
    msg_types, new_message, AuthResponsePayload, ClientAuthPayload, Message,
};
use rand::Rng;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Unix timestamp in seconds (shared by moved Server integration tests).
pub(crate) fn current_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Prefix shared by every tmux session these tests create.
pub(crate) const TEST_SESSION_PREFIX: &str = "nession-test-";

pub(crate) fn unique_session_name(prefix: &str) -> String {
    let suffix: u32 = rand::thread_rng().gen();
    format!("{TEST_SESSION_PREFIX}{prefix}-{suffix}")
}

/// The agent id every test `AgentServer` in this harness registers under.
pub(crate) const TEST_AGENT_ID: &str = "test-agent";

/// The durable Agent Token every test `AgentServer` is configured with and
/// every dial presents (#3440).
pub(crate) const TEST_AGENT_TOKEN: &str = "nession-test-agent-token";

pub(crate) type WsSink = futures_util::stream::SplitSink<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio_tungstenite::tungstenite::Message,
>;
pub(crate) type WsStream = futures_util::stream::SplitStream<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
>;

pub(crate) async fn authenticate_with_capabilities(
    sink: &mut WsSink,
    stream: &mut WsStream,
    client_id: Option<&str>,
    capabilities: Vec<String>,
) -> anyhow::Result<()> {
    let request = new_message(
        msg_types::CLIENT_AUTH,
        ClientAuthPayload {
            auth_token: TEST_AGENT_TOKEN.into(),
            client_id: client_id.map(str::to_string),
            capabilities,
        },
    );
    let request_id = request.id.clone();
    sink.send(WsMessage::Text(serde_json::to_string(&request)?))
        .await?;
    loop {
        match stream.next().await {
            Some(Ok(WsMessage::Text(text))) => {
                let raw: serde_json::Value = serde_json::from_str(&text)?;
                if raw.get("id").and_then(serde_json::Value::as_str) != Some(request_id.as_str()) {
                    continue;
                }
                let reply: Message<AuthResponsePayload> = serde_json::from_value(raw)?;
                anyhow::ensure!(
                    reply.msg_type == msg_types::OK && reply.payload.status == "success",
                    "client.auth was refused: {:?}",
                    reply.payload
                );
                if let Some(client_id) = client_id {
                    anyhow::ensure!(
                        reply.payload.client_id.as_deref() == Some(client_id),
                        "the agent assigned a different client id than the one presented"
                    );
                }
                return Ok(());
            }
            Some(Ok(_)) => continue,
            Some(Err(error)) => return Err(error.into()),
            None => anyhow::bail!("the agent closed before answering client.auth"),
        }
    }
}

pub(crate) async fn connect(
    auth: &P2pAuth,
    addr: std::net::SocketAddr,
) -> anyhow::Result<(WsSink, WsStream)> {
    connect_as(auth, addr, None).await
}

pub(crate) async fn connect_as(
    auth: &P2pAuth,
    addr: std::net::SocketAddr,
    client_id: Option<&str>,
) -> anyhow::Result<(WsSink, WsStream)> {
    anyhow::ensure!(
        auth.verify(TEST_AGENT_TOKEN),
        "the token a test dial presents must be the one its agent verifies"
    );
    let (ws, _resp) = connect_async(format!("ws://{addr}")).await?;
    let (mut sink, mut stream) = ws.split();
    authenticate_with_capabilities(&mut sink, &mut stream, client_id, Vec::new()).await?;
    Ok((sink, stream))
}

/// Owns a generated session name and kills the tmux session on drop.
pub(crate) struct TestSession {
    name: String,
}

impl TestSession {
    pub(crate) fn new(prefix: &str) -> Self {
        Self {
            name: unique_session_name(prefix),
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for TestSession {
    fn drop(&mut self) {
        let _ = nession_agent::tmux::cmd::global()
            .std()
            .args(["kill-session", "-t", &format!("={}", self.name)])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Fake tmux binary helper for `session_watcher_admission` (#4291).
#[cfg(unix)]
pub(crate) struct FakeTmux {
    bin: String,
    dir: std::path::PathBuf,
    socket: std::path::PathBuf,
}

#[cfg(unix)]
impl FakeTmux {
    pub(crate) fn new(dir: &std::path::Path, script: &str) -> std::io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("tmux");
        let src = bin.with_extension("src");
        let body = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"-S\" ]; then shift 2; fi\n\
             if [ \"$1\" = \"-f\" ]; then shift 2; fi\n\
             {script}\n"
        );
        std::fs::write(&src, body)?;
        let status = std::process::Command::new("cp")
            .arg(&src)
            .arg(&bin)
            .status();
        let _ = std::fs::remove_file(&src);
        if !status?.success() {
            return Err(std::io::Error::other("installing fake tmux failed"));
        }
        let mut perms = std::fs::metadata(&bin)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms)?;
        Ok(Self {
            bin: bin.to_string_lossy().into_owned(),
            dir: dir.to_path_buf(),
            socket: dir.join("tmux.sock"),
        })
    }

    #[allow(dead_code)]
    pub(crate) fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    #[allow(dead_code)]
    pub(crate) fn socket(&self) -> &std::path::Path {
        &self.socket
    }

    #[allow(dead_code)]
    pub(crate) fn bin(&self) -> &str {
        &self.bin
    }
}
