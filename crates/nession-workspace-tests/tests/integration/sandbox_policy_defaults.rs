//! Real Server + real Agent + real tmux + real SandboxRuntime integration
//! proof for Requirement #5559 (resolving Project `sandbox_policy_ref` from
//! the operator-owned Server policy catalog).
//!
//! Every test owns a disposable private tmux socket (`-S <tempdir>/tmux.sock`)
//! killed on drop, an isolated SQLite DB, and an isolated Sandbox state root.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use nession_agent::config::{AgentConfig, SandboxConfig};
use nession_agent::connection::ServerClient;
use nession_agent::sandbox_runtime::SandboxRuntime;
use nession_agent::tmux::cmd::TmuxCmd;
use nession_agent::tmux::manager::SessionManager;
use nession_common::config::ServerConfig;
use nession_protocol::contracts::agent::v1::AgentMetadata;
use nession_server::db::Database;
use nession_server::sandbox_policy::SandboxPolicyCatalog;
use nession_server::server::WebSocketServer;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::current_timestamp;

const SERVER_TOKEN: &str = "sandbox-5559-server-token";
const AGENT_ID: &str = "agent-sandbox-5559";

struct PrivateTmux {
    cmd: TmuxCmd,
}

impl PrivateTmux {
    fn new(socket_path: PathBuf) -> Self {
        Self {
            cmd: TmuxCmd::new("tmux", socket_path),
        }
    }

    fn cmd(&self) -> TmuxCmd {
        self.cmd.clone()
    }
}

impl Drop for PrivateTmux {
    fn drop(&mut self) {
        let _ = self.cmd.output_blocking(&["kill-server"]);
    }
}

async fn start_server_with_catalog(
    catalog_path: Option<PathBuf>,
) -> anyhow::Result<(
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
    tempfile::TempDir,
)> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("server.db").to_string_lossy().into_owned();
    let config = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        auth_token: SERVER_TOKEN.to_string(),
        db_path: db_path.clone(),
        image_blob_dir: dir
            .path()
            .join("images/blobs")
            .to_string_lossy()
            .into_owned(),
        image_build_dir: dir
            .path()
            .join("images/build")
            .to_string_lossy()
            .into_owned(),
        sandbox_policies_path: catalog_path.map(|p| p.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let db = Arc::new(Database::new(&db_path).await?);
    let mut server = WebSocketServer::new(config, db).await?;
    let addr = server.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = server
            .run(nession_common::readiness::Readiness::Unwatched)
            .await;
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    Ok((addr, handle, dir))
}

async fn start_real_agent(
    server_addr: std::net::SocketAddr,
    state_dir: PathBuf,
    sandbox_enabled: bool,
) -> anyhow::Result<(
    nession_agent::connection::ServerClientHandle,
    PrivateTmux,
    Arc<SessionManager>,
)> {
    let tmux = PrivateTmux::new(state_dir.join("tmux.sock"));
    let agent_config = AgentConfig {
        sandbox: SandboxConfig {
            enabled: sandbox_enabled,
            state_dir: Some(state_dir.join("sandbox")),
            ..Default::default()
        },
        ..Default::default()
    };
    let sandbox = SandboxRuntime::from_config(&agent_config, AGENT_ID, None);
    let session_mgr = Arc::new(
        SessionManager::for_tmux_cmd(tmux.cmd())
            .with_env_state_dir(state_dir.join("env"))
            .with_sandbox(sandbox),
    );
    let registry = Arc::new(nession_agent::extension::ExtensionRegistry::new(
        AGENT_ID,
        Vec::new(),
        nession_agent::protocol::served_descriptors()?,
    )?);
    let metadata = AgentMetadata {
        tmux_version: "3.3".to_string(),
        os_version: std::env::consts::OS.to_string(),
        nession_version: "0.1.0".to_string(),
        image_tag: "test".to_string(),
        architecture: std::env::consts::ARCH.to_string(),
        os: std::env::consts::OS.to_string(),
        variant: None,
    };
    let client = ServerClient::new(
        format!("ws://{server_addr}"),
        SERVER_TOKEN,
        AGENT_ID,
        "test-host",
        "127.0.0.1",
        0,
        None,
        vec![],
        None,
        metadata,
        Arc::clone(&session_mgr),
        "/tmp".to_string(),
        Some(registry),
        nession_common::SecretString::new("agent-token"),
        nession_agent::execution::mutation_scheduler(),
    );
    let (handle, _events) = client.connect_and_run().await?;
    Ok((handle, tmux, session_mgr))
}

async fn connect_authed_client(
    server_addr: std::net::SocketAddr,
) -> anyhow::Result<(
    futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        WsMessage,
    >,
    futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    >,
)> {
    let (stream, _) = connect_async(format!("ws://{server_addr}")).await?;
    let (mut sink, mut rx) = stream.split();
    let reply = send_rpc(
        &mut sink,
        &mut rx,
        "server.auth",
        serde_json::json!({ "auth_token": SERVER_TOKEN }),
    )
    .await?;
    assert_eq!(
        reply
            .pointer("/payload/status")
            .and_then(serde_json::Value::as_str),
        Some("success"),
        "{reply}"
    );
    Ok((sink, rx))
}

async fn send_rpc(
    sink: &mut futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        WsMessage,
    >,
    rx: &mut futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    >,
    msg_type: &str,
    payload: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let id = uuid::Uuid::new_v4().to_string();
    let frame = serde_json::json!({
        "msg_type": msg_type,
        "id": id,
        "timestamp": current_timestamp(),
        "payload": payload,
    });
    sink.send(WsMessage::Text(frame.to_string())).await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            anyhow::bail!("timed out waiting for reply to {msg_type} ({id})");
        }
        match tokio::time::timeout(remaining, rx.next()).await? {
            Some(Ok(WsMessage::Text(text))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                if parsed.get("id").and_then(serde_json::Value::as_str) == Some(&id) {
                    return Ok(parsed);
                }
            }
            Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => {}
            Some(Ok(other)) => anyhow::bail!("unexpected WS frame: {other:?}"),
            Some(Err(err)) => return Err(err.into()),
            None => anyhow::bail!("WebSocket closed while waiting for {msg_type}"),
        }
    }
}

async fn wait_for_agent_online(
    sink: &mut futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        WsMessage,
    >,
    rx: &mut futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    >,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let reply = send_rpc(sink, rx, "server.agent.list", serde_json::json!({})).await?;
        let online = reply
            .pointer("/payload/agents")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|agents| {
                agents.iter().any(|agent| {
                    agent.get("agent_id").and_then(serde_json::Value::as_str) == Some(AGENT_ID)
                        && agent.get("status").and_then(serde_json::Value::as_str) == Some("online")
                })
            });
        if online {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("agent {AGENT_ID} did not come online in time: {reply}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn server_startup_fails_fast_on_invalid_or_missing_sandbox_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("server.db").to_string_lossy().into_owned();

    let missing = dir.path().join("missing.toml");
    let config_missing = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        auth_token: SERVER_TOKEN.to_string(),
        db_path: db_path.clone(),
        image_blob_dir: dir
            .path()
            .join("images/blobs")
            .to_string_lossy()
            .into_owned(),
        image_build_dir: dir
            .path()
            .join("images/build")
            .to_string_lossy()
            .into_owned(),
        sandbox_policies_path: Some(missing.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let db = Arc::new(Database::new(&db_path).await.unwrap());
    assert!(WebSocketServer::new(config_missing, Arc::clone(&db))
        .await
        .is_err());

    let bad = dir.path().join("bad.toml");
    std::fs::write(
        &bad,
        r#"
version = 1
[policies.default.policy]
version = 1
enabled = false
"#,
    )
    .unwrap();
    let config_bad = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        auth_token: SERVER_TOKEN.to_string(),
        db_path,
        image_blob_dir: dir
            .path()
            .join("images/blobs")
            .to_string_lossy()
            .into_owned(),
        image_build_dir: dir
            .path()
            .join("images/build")
            .to_string_lossy()
            .into_owned(),
        sandbox_policies_path: Some(bad.to_string_lossy().into_owned()),
        ..Default::default()
    };
    assert!(WebSocketServer::new(config_bad, db).await.is_err());
}

#[tokio::test]
async fn sc01_and_sc02_real_server_agent_sandbox_policy_defaults_roundtrip() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let agent_dir = tempfile::tempdir()?;
    let work_dir = dir.path().join("project-work");
    std::fs::create_dir_all(&work_dir)?;
    let work_dir_str = work_dir.canonicalize()?.to_string_lossy().into_owned();

    // Probe the host once so we assert positive execution whenever this host
    // actually supports `network.deny` (macOS Seatbelt / Linux Bubblewrap).
    let probe_settings = nession_sandbox::SandboxSettings::new(
        agent_dir.path().join("probe"),
        PathBuf::from("/usr/bin/true"),
        PathBuf::from("bwrap"),
        PathBuf::from("/usr/bin/sandbox-exec"),
    );
    let caps = nession_sandbox::probe(&probe_settings);
    let can_enforce_network_deny = caps.backend.is_some() && caps.network_deny;

    let catalog_path = dir.path().join("sandbox_policies.toml");
    // Write a placeholder catalog first, then replace with the Project's exact
    // minted ID? We want the Server to validate the real Project ID, so use an
    // unconstrained entry for SC-01, a mismatched allowlist entry for SC-02
    // unauthorized, and an unenforceable Linux-only cgroup entry (on macOS) for
    // SC-02 execution refusal.
    std::fs::write(
        &catalog_path,
        r#"
version = 1

[policies."sandbox/default"]
description = "Network-denied sandbox for #5559 integration proof"
allowed_agents = ["agent-sandbox-5559"]

[policies."sandbox/default".policy]
version = 1
enabled = true
enforcement = "required"

[policies."sandbox/default".policy.network]
mode = "deny"

[policies."sandbox/other-agent"]
allowed_agents = ["some-other-agent"]

[policies."sandbox/other-agent".policy]
version = 1
enabled = true
enforcement = "required"

[policies."sandbox/other-agent".policy.network]
mode = "deny"

[policies."sandbox/linux-cgroup"]
allowed_agents = ["agent-sandbox-5559"]

[policies."sandbox/linux-cgroup".policy]
version = 1
enabled = true
enforcement = "required"

[policies."sandbox/linux-cgroup".policy.resource.cgroup_v2]
"pids.max" = "64"
"#,
    )?;
    let loaded_catalog = SandboxPolicyCatalog::load_from_path(&catalog_path)?;
    let expected_default = loaded_catalog
        .resolve(
            "sandbox/default",
            "project-00000000-0000-4000-8000-000000000000",
            AGENT_ID,
        )
        .expect("catalog entry resolves");

    let (server_addr, server_handle, _server_dir) =
        start_server_with_catalog(Some(catalog_path)).await?;
    let (agent_handle, _tmux, _session_mgr) =
        start_real_agent(server_addr, agent_dir.path().to_path_buf(), true).await?;
    let (mut sink, mut rx) = connect_authed_client(server_addr).await?;
    wait_for_agent_online(&mut sink, &mut rx).await?;

    // SC-02: Unresolvable reference refuses before Agent dispatch.
    let missing_project = create_project(
        &mut sink,
        &mut rx,
        "missing-ref",
        &work_dir_str,
        "sandbox/missing",
    )
    .await?;
    let missing_reply = send_rpc(
        &mut sink,
        &mut rx,
        "server.session.create",
        serde_json::json!({
            "contract_version": 2,
            "scope": { "kind": "project", "project_id": missing_project },
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": AGENT_ID,
            "name": "s-missing",
            "working_dir": work_dir_str,
        }),
    )
    .await?;
    assert_eq!(
        missing_reply["payload"]["success"], false,
        "{missing_reply}"
    );

    // SC-02: Unauthorized Agent allowlist refuses before Agent dispatch.
    let unauth_project = create_project(
        &mut sink,
        &mut rx,
        "unauth-agent",
        &work_dir_str,
        "sandbox/other-agent",
    )
    .await?;
    let unauth_reply = send_rpc(
        &mut sink,
        &mut rx,
        "server.session.create",
        serde_json::json!({
            "contract_version": 2,
            "scope": { "kind": "project", "project_id": unauth_project },
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": AGENT_ID,
            "name": "s-unauth",
            "working_dir": work_dir_str,
        }),
    )
    .await?;
    assert_eq!(unauth_reply["payload"]["success"], false, "{unauth_reply}");
    assert!(
        unauth_reply["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("not authorized"),
        "{unauth_reply}"
    );

    // SC-02: On hosts without cgroup v2 delegation (e.g. macOS Seatbelt),
    // requesting `resource.cgroup_v2` must fail closed at the Agent with zero
    // surviving tmux Session.
    if cfg!(target_os = "macos") || caps.cgroup_v2.is_none() {
        let cgroup_project = create_project(
            &mut sink,
            &mut rx,
            "cgroup-fail",
            &work_dir_str,
            "sandbox/linux-cgroup",
        )
        .await?;
        let cgroup_reply = send_rpc(
            &mut sink,
            &mut rx,
            "server.session.create",
            serde_json::json!({
                "contract_version": 2,
                "scope": { "kind": "project", "project_id": cgroup_project },
                "attempt_id": uuid::Uuid::new_v4().to_string(),
                "agent_id": AGENT_ID,
                "name": "s-cgroup",
                "working_dir": work_dir_str,
            }),
        )
        .await?;
        assert_eq!(cgroup_reply["payload"]["success"], false, "{cgroup_reply}");
        assert!(
            cgroup_reply["payload"]["sandbox"].is_null(),
            "{cgroup_reply}"
        );
    }

    // Confirm zero Sessions exist after every refusal above.
    let list_after_refusals = send_rpc(
        &mut sink,
        &mut rx,
        "server.session.list",
        serde_json::json!({ "agent_id": AGENT_ID, "observe_live": true }),
    )
    .await?;
    assert_eq!(
        list_after_refusals["payload"]["sessions"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "{list_after_refusals}"
    );

    // SC-01: Positive end-to-end execution + authoritative readback for both
    // scoped v2 and legacy v1 Project creates.
    if can_enforce_network_deny {
        let ok_project = create_project(
            &mut sink,
            &mut rx,
            "ok-default",
            &work_dir_str,
            "sandbox/default",
        )
        .await?;
        for (name, payload) in [
            (
                "s-v2-ok",
                serde_json::json!({
                    "contract_version": 2,
                    "scope": { "kind": "project", "project_id": ok_project },
                    "attempt_id": uuid::Uuid::new_v4().to_string(),
                    "agent_id": AGENT_ID,
                    "name": "s-v2-ok",
                    "working_dir": work_dir_str,
                }),
            ),
            (
                "s-v1-ok",
                serde_json::json!({
                    "agent_id": AGENT_ID,
                    "name": "s-v1-ok",
                    "project_id": ok_project,
                    "working_dir": work_dir_str,
                }),
            ),
        ] {
            let create_reply =
                send_rpc(&mut sink, &mut rx, "server.session.create", payload).await?;
            assert_eq!(
                create_reply["payload"]["success"], true,
                "{name}: {create_reply}"
            );
            let session_id = create_reply["payload"]["session_id"]
                .as_str()
                .unwrap()
                .to_string();
            let instance_id = create_reply["payload"]["instance_id"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(create_reply["payload"]["project_id"], ok_project);
            assert_eq!(
                create_reply["payload"]["sandbox"]["policy_digest"],
                expected_default.digest
            );
            assert!(create_reply["payload"]["sandbox"]["mechanisms"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m.as_str() == Some("network.deny")));

            // Authoritative Project/instance readback via server.session.list.
            let list_reply = send_rpc(
                &mut sink,
                &mut rx,
                "server.session.list",
                serde_json::json!({ "agent_id": AGENT_ID, "observe_live": true }),
            )
            .await?;
            let row = list_reply["payload"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["session_id"].as_str() == Some(&session_id))
                .expect("created Session visible in live session list");
            assert_eq!(row["project_id"], ok_project);
            assert_eq!(row["instance_id"], instance_id);

            // Authoritative Sandbox readback via server.session.sandbox.context.
            let ctx_reply = send_rpc(
                &mut sink,
                &mut rx,
                "server.session.sandbox.context",
                serde_json::json!({ "session_id": session_id }),
            )
            .await?;
            assert_eq!(ctx_reply["payload"]["success"], true, "{ctx_reply}");
            let ctx = &ctx_reply["payload"]["context"];
            assert_eq!(ctx["status"], "inside", "{ctx_reply}");
            assert_eq!(ctx["scope"]["session_instance_id"], instance_id);
            assert_eq!(ctx["execution"]["policy_digest"], expected_default.digest);
            assert_eq!(
                ctx["effective_policy"]["network"]["mode"], "deny",
                "{ctx_reply}"
            );
        }
    }

    drop(agent_handle);
    server_handle.abort();
    Ok(())
}

async fn create_project(
    sink: &mut futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        WsMessage,
    >,
    rx: &mut futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    >,
    name: &str,
    work_dir_str: &str,
    policy_ref: &str,
) -> anyhow::Result<String> {
    let reply = send_rpc(
        sink,
        rx,
        "server.project.create",
        serde_json::json!({
            "name": name,
            "locations": [{ "agent_id": AGENT_ID, "path": work_dir_str }],
            "session_defaults": {
                "sandbox_policy_ref": policy_ref
            }
        }),
    )
    .await?;
    assert_eq!(
        reply
            .pointer("/payload/success")
            .and_then(serde_json::Value::as_bool),
        Some(true),
        "{reply}"
    );
    reply
        .pointer("/payload/project/project_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("missing project_id in reply: {reply}"))
}

#[tokio::test]
async fn sc02_agent_with_sandbox_disabled_refuses_project_default_without_fallback(
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let agent_dir = tempfile::tempdir()?;
    let work_dir = dir.path().join("project-work");
    std::fs::create_dir_all(&work_dir)?;
    let work_dir_str = work_dir.canonicalize()?.to_string_lossy().into_owned();

    let catalog_path = dir.path().join("sandbox_policies.toml");
    std::fs::write(
        &catalog_path,
        r#"
version = 1
[policies."sandbox/default".policy]
version = 1
enabled = true
enforcement = "required"
[policies."sandbox/default".policy.network]
mode = "deny"
"#,
    )?;

    let (server_addr, server_handle, _server_dir) =
        start_server_with_catalog(Some(catalog_path)).await?;
    let (agent_handle, _tmux, _session_mgr) =
        start_real_agent(server_addr, agent_dir.path().to_path_buf(), false).await?;
    let (mut sink, mut rx) = connect_authed_client(server_addr).await?;
    wait_for_agent_online(&mut sink, &mut rx).await?;

    let project_reply = send_rpc(
        &mut sink,
        &mut rx,
        "server.project.create",
        serde_json::json!({
            "name": "disabled-agent-proj",
            "locations": [{ "agent_id": AGENT_ID, "path": work_dir_str }],
            "session_defaults": { "sandbox_policy_ref": "sandbox/default" }
        }),
    )
    .await?;
    assert_eq!(project_reply["payload"]["success"], true, "{project_reply}");
    let project_id = project_reply["payload"]["project"]["project_id"]
        .as_str()
        .unwrap();

    let create_reply = send_rpc(
        &mut sink,
        &mut rx,
        "server.session.create",
        serde_json::json!({
            "contract_version": 2,
            "scope": { "kind": "project", "project_id": project_id },
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": AGENT_ID,
            "name": "s-disabled",
            "working_dir": work_dir_str,
        }),
    )
    .await?;
    assert_eq!(create_reply["payload"]["success"], false, "{create_reply}");
    assert!(
        create_reply["payload"]["sandbox"].is_null(),
        "{create_reply}"
    );

    let list_reply = send_rpc(
        &mut sink,
        &mut rx,
        "server.session.list",
        serde_json::json!({ "agent_id": AGENT_ID, "observe_live": true }),
    )
    .await?;
    assert_eq!(
        list_reply["payload"]["sessions"].as_array().unwrap().len(),
        0,
        "{list_reply}"
    );

    drop(agent_handle);
    server_handle.abort();
    Ok(())
}
