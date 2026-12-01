//! Release-pinned mixed-version runtime (`#4825`, SC-02).
//!
//! One real Server hosts the actual released v1.1.0 Agent and a candidate
//! Agent built from the exact acceptance checkout. Both register over real
//! WebSockets with their real manifests; the real MCP endpoint then serves
//! unchanged Tools to the old target, refuses changed Tools only on that
//! target, and re-evaluates the target across reconnect, upgrade and
//! downgrade.
//!
//! This test needs binaries the normal Quality run does not build, so it is
//! `#[ignore]`d and executed by the `#4825` staging Case with the environment
//! it prepares:
//!
//! - `NESSON_V110_AGENT`: extracted `nession-agent` from the checksum-verified
//!   v1.1.0 release asset;
//! - `NESSON_CANDIDATE_AGENT`: `nession-agent` built from this checkout.
//!
//! It starts only isolated processes with isolated homes, tmux sockets, ports
//! and fake tokens. No production credential or live user Session is touched.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::mcp::{call_tool, enabled_mcp, initialize, start_server, text_of, TOKEN};

const STATUS: &str = "nession_claude_status";
const LIST: &str = "nession_claude_list_conversations";
const GET: &str = "nession_claude_get_conversation";

/// One isolated Agent process and the filesystem it owns.
struct TestAgent {
    child: Child,
    root: PathBuf,
    tmux_socket: PathBuf,
}

impl TestAgent {
    fn spawn(binary: &Path, agent_id: &str, server: SocketAddr) -> Self {
        // A tmux socket path is bounded by the platform unix-socket limit, so
        // the isolated root must stay short even when the harness TMPDIR is
        // deep (macOS `$TMPDIR` alone exceeds the limit).
        let root = Path::new("/tmp").join(format!(
            "n4825-{agent_id}-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        let home = root.join("home");
        let tmp = root.join("tmp");
        fs::create_dir_all(&home).expect("agent home");
        fs::create_dir_all(&tmp).expect("agent tmp");
        let tmux_socket = root.join("tmux.sock");
        let listen = free_port();
        let config = format!(
            "agent_id = \"{agent_id}\"\n\
             server_url = \"ws://{server}\"\n\
             auth_token = \"{TOKEN}\"\n\
             agent_token = \"{agent_id}-inbound-token\"\n\
             listen_address = \"127.0.0.1:{listen}\"\n\
             default_working_dir = \"{}\"\n\
             tmux_socket_path = \"{}\"\n\
             \n[mcp]\nenabled = true\n",
            root.display(),
            tmux_socket.display()
        );
        fs::write(root.join("config.toml"), config).expect("agent config");
        // not-tmux: `binary` names the Agent executable, which itself owns
        // tmux through the socket environment above.
        let child = Command::new(binary)
            .arg(root.join("config.toml"))
            .env_clear()
            .env(
                "PATH",
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
            )
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("TMPDIR", &tmp)
            .env("NESSION_HOME", home.join(".nession"))
            .env("NESSION_TMUX_SOCKET", &tmux_socket)
            .env("RUST_LOG", "info")
            // The child Agents are evidence sources observed through their real
            // protocol answers, not through their log stream. Keeping their
            // output off this process's stdout keeps the test harness line
            // (`test … ... ok`) contiguous for the acceptance Case.
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the Agent binary");
        Self {
            child,
            root,
            tmux_socket,
        }
    }

    /// Create one ordinary Session on this Agent's isolated tmux server.
    fn create_session(&self, name: &str) {
        let status = nession_tmux::TmuxCommand::new("tmux", &self.tmux_socket)
            .std()
            .args(["new-session", "-d", "-s", name, "sleep", "600"])
            .env_clear()
            .env(
                "PATH",
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
            )
            .env("HOME", self.root.join("home"))
            .status()
            .expect("tmux");
        assert!(status.success(), "could not create the isolated Session");
    }
}

impl Drop for TestAgent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("free port");
    listener.local_addr().expect("address").port()
}

fn binary(variable: &str) -> PathBuf {
    let value = std::env::var(variable)
        .unwrap_or_else(|_| panic!("{variable} must name the Agent binary for this release Case"));
    let path = PathBuf::from(value);
    assert!(
        path.is_file(),
        "{variable} does not name a file: {}",
        path.display()
    );
    path
}

/// Wait until the registry reports the Agent online. This proves the process
/// started; each restarted process below additionally waits on the routing
/// answer itself, because a previous process's row can outlive its connection
/// for a moment and a fresh connection replaces it asynchronously.
async fn wait_online(addr: SocketAddr, session: &str, agent_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let listed = call_tool(addr, session, "nession_server_list_agents", json!({})).await;
        if listed["isError"] == false {
            let agents = text_of(&listed)["agents"].clone();
            let online = agents.as_array().is_some_and(|agents| {
                agents
                    .iter()
                    .any(|agent| agent["agent_id"] == agent_id && agent["status"] == "online")
            });
            if online {
                return;
            }
            let summary: Vec<Value> = agents
                .as_array()
                .map(|agents| {
                    agents
                        .iter()
                        .map(|agent| {
                            json!({
                                "agent_id": agent["agent_id"],
                                "status": agent["status"],
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            assert!(
                Instant::now() < deadline,
                "Agent '{agent_id}' did not register online: {summary:#?}"
            );
        } else {
            assert!(
                Instant::now() < deadline,
                "the Agent registry is unavailable: {listed:#}"
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[derive(Clone, Copy, Debug)]
enum Expect {
    Success,
    ContractRefusal,
}

/// Wait for one target's capability fact to reach the expected state. A
/// restarted Agent replaces its registration; the previous process may still
/// be visible for a moment, so the test observes the routing answer itself
/// rather than guessing from process lifetime.
async fn wait_tool(
    addr: SocketAddr,
    session: &str,
    name: &str,
    arguments: Value,
    expect: Expect,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let result = call_tool(addr, session, name, arguments.clone()).await;
        let matched = match expect {
            Expect::Success => result["isError"] == false,
            Expect::ContractRefusal => {
                error_reason(&result).as_deref() == Some("tool_contract_incompatible")
            }
        };
        if matched {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "`{name}` never reached {expect:?}: {result:#}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

fn error_reason(result: &Value) -> Option<String> {
    result["content"][0]["text"]
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|payload| payload["error"]["reason"].as_str().map(str::to_string))
}

async fn tool_names(addr: SocketAddr, session: &str) -> Vec<String> {
    let body = json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }).to_string();
    let response = super::mcp::send(addr, "POST", "/mcp", Some(TOKEN), Some(session), &body)
        .await
        .expect("tools/list response");
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect()
}

/// One mixed-version registration order, from first registration through
/// reconnect, upgrade and downgrade.
async fn run_order(old: &Path, candidate: &Path, old_first: bool) {
    let (addr, _server, _db) = start_server(enabled_mcp()).await;
    let session = initialize(addr).await;

    let old_agent = TestAgent::spawn(old, "agent-old", addr);
    let new_agent = TestAgent::spawn(candidate, "agent-new", addr);
    if old_first {
        wait_online(addr, &session, "agent-old").await;
        wait_online(addr, &session, "agent-new").await;
    } else {
        wait_online(addr, &session, "agent-new").await;
        wait_online(addr, &session, "agent-old").await;
    }
    old_agent.create_session("work");
    new_agent.create_session("work");

    // The public catalog is the canonical one in both orders: unchanged and
    // changed Claude Tools are discoverable, the retired raw transcript Tool is
    // not, and the Server-owned/Agent-session Tools are untouched.
    let names = tool_names(addr, &session).await;
    for approved in [
        STATUS,
        "nession_claude_enter",
        "nession_claude_submit",
        LIST,
        GET,
    ] {
        assert!(
            names.iter().any(|name| name == approved),
            "approved Tool `{approved}` is missing from the public catalog: {names:?}"
        );
    }
    assert!(
        !names
            .iter()
            .any(|name| name == "nession_claude_get_transcript"),
        "retired `nession_claude_get_transcript` is advertised: {names:?}"
    );
    for core in ["nession_agent_list_sessions", "nession_server_list_agents"] {
        assert!(
            names.iter().any(|name| name == core),
            "core Tool `{core}` was displaced: {names:?}"
        );
    }

    // Unchanged contract: the actual v1.1.0 executor answers through the new
    // Server, and the candidate target answers the same Tool.
    for (agent, session_name) in [
        ("agent-old", "agent-old:work"),
        ("agent-new", "agent-new:work"),
    ] {
        let status = call_tool(
            addr,
            &session,
            STATUS,
            json!({ "agent_id": agent, "session_id": session_name }),
        )
        .await;
        assert_eq!(status["isError"], false, "{agent} status: {status:#}");
        let status = text_of(&status);
        assert_eq!(status["agent_id"], agent);
        assert_eq!(status["session_id"], session_name);
        assert_eq!(
            status["process"], "not_running",
            "the real executor observed the isolated Session: {status:#}"
        );
        assert_eq!(status["observation"], "verified", "{status:#}");
    }

    // Changed contract: refused on the release target before execution, served
    // by the compatible candidate target.
    let refused = call_tool(addr, &session, LIST, json!({ "agent_id": "agent-old" })).await;
    assert_eq!(refused["isError"], true, "{refused:#}");
    assert_eq!(
        error_reason(&refused).as_deref(),
        Some("tool_contract_incompatible"),
        "{refused:#}"
    );
    let refused = call_tool(
        addr,
        &session,
        GET,
        json!({ "agent_id": "agent-old", "conversation_id": "c1" }),
    )
    .await;
    assert_eq!(refused["isError"], true, "{refused:#}");
    assert_eq!(
        error_reason(&refused).as_deref(),
        Some("tool_contract_incompatible"),
        "{refused:#}"
    );

    let served = call_tool(addr, &session, LIST, json!({ "agent_id": "agent-new" })).await;
    assert_eq!(served["isError"], false, "candidate target: {served:#}");
    let served = text_of(&served);
    assert!(
        served["state"].is_string(),
        "the compatible target answered its typed contract: {served:#}"
    );
    let served = call_tool(
        addr,
        &session,
        GET,
        json!({ "agent_id": "agent-new", "conversation_id": "c1" }),
    )
    .await;
    assert_eq!(served["isError"], false, "candidate get: {served:#}");
    let served = text_of(&served);
    assert!(
        served["state"].is_string(),
        "the compatible target answered the changed get contract: {served:#}"
    );

    // The unchanged submit contract reaches the real v1.1.0 executor. Claude is
    // not running in this isolated Session, so the executor must answer with its
    // own typed business refusal - a successful reply, not a transport or
    // contract failure, and no mutation.
    let submit = call_tool(
        addr,
        &session,
        "nession_claude_submit",
        json!({
            "agent_id": "agent-old",
            "session_id": "agent-old:work",
            "conversation_id": "c1",
            "prompt": "ping",
        }),
    )
    .await;
    assert_eq!(submit["isError"], false, "v1.1.0 submit: {submit:#}");
    let submit = text_of(&submit);
    assert!(
        submit["status"].is_string(),
        "the v1.1.0 executor answered its typed submit contract: {submit:#}"
    );

    // Core Agent-session calls still use the ordinary Protocol route.
    let sessions = call_tool(
        addr,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": "agent-old" }),
    )
    .await;
    assert_eq!(sessions["isError"], false, "{sessions:#}");
    assert!(
        text_of(&sessions)["sessions"]
            .as_array()
            .is_some_and(|sessions| sessions.iter().any(|session| session["name"] == "work")),
        "the old Agent's ordinary Session route was displaced: {sessions:#}"
    );

    // Reconnect: an ordinary re-registration keeps the same facts and does not
    // make the changed Tool routable.
    drop(old_agent);
    let old_agent = TestAgent::spawn(old, "agent-old", addr);
    old_agent.create_session("work");
    wait_tool(
        addr,
        &session,
        STATUS,
        json!({ "agent_id": "agent-old", "session_id": "agent-old:work" }),
        Expect::Success,
    )
    .await;
    wait_tool(
        addr,
        &session,
        LIST,
        json!({ "agent_id": "agent-old" }),
        Expect::ContractRefusal,
    )
    .await;

    // Upgrade: the same agent identity now advertises the canonical contract,
    // so the changed Tool becomes routable without restarting the Server.
    drop(old_agent);
    let upgraded = TestAgent::spawn(candidate, "agent-old", addr);
    upgraded.create_session("work");
    wait_tool(
        addr,
        &session,
        LIST,
        json!({ "agent_id": "agent-old" }),
        Expect::Success,
    )
    .await;

    // Downgrade: the same identity back on 1.1.0 is refused again.
    drop(upgraded);
    let downgraded = TestAgent::spawn(old, "agent-old", addr);
    wait_tool(
        addr,
        &session,
        LIST,
        json!({ "agent_id": "agent-old" }),
        Expect::ContractRefusal,
    )
    .await;
    drop(downgraded);
}

#[tokio::test]
#[ignore = "requires the release-pinned v1.1.0 Agent; run by the #4825 staging Case"]
async fn release_v110_and_candidate_agents_share_one_server_in_both_orders() {
    let old = binary("NESSON_V110_AGENT");
    let candidate = binary("NESSON_CANDIDATE_AGENT");
    for old_first in [true, false] {
        run_order(&old, &candidate, old_first).await;
    }
}
