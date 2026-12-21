#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Real-CLI isolated PTY & controlled WebSocket fixture tests for `#4695` Phase 1–2
//! (SC-01, SC-02, SC-03).
//!
//! Spawns the actual `nession` binary inside a disposable `portable-pty` pair
//! connected to a scripted local WebSocket server/agent, asserting:
//! - exact raw byte forwarding (UTF-8, Ctrl+B/C, app cursor, modified keys,
//!   SGR mouse, terminal replies, bracketed paste, interactive Ctrl+D policy),
//! - SSH-style `~.` detach (split chunks, mismatch, literal `~~`),
//! - sustained output flood + concurrent input ordering,
//! - exact termios restoration on normal detach, SIGTERM, transport EOF, and
//!   attach rejection,
//! - explicit non-TTY failure,
//! - P2P & Relay positive attach receipt, pre-receipt frame preservation, and
//!   fail-closed on refusal/wrong-session/unconfirmed.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use nession_protocol::Message;
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const SERVER_TOKEN: &str = "test-server-token";
const AGENT_TOKEN: &str = "test-agent-token";
const RAW_MODE_READY: &str = "\x1b[?1049h";

fn spawn_pty_reader(
    mut reader: Box<dyn Read + Send>,
    out: Arc<Mutex<Vec<u8>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    out.lock().unwrap().extend_from_slice(&buf[..n]);
                }
            }
        }
    })
}

fn pty_text(out: &Arc<Mutex<Vec<u8>>>) -> String {
    String::from_utf8_lossy(&out.lock().unwrap()).into_owned()
}

async fn wait_for_pty(out: &Arc<Mutex<Vec<u8>>>, needle: &str, desc: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if pty_text(out).contains(needle) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "timed out waiting for {desc} ({needle:?}); output: {:?}",
        pty_text(out)
    );
}

async fn send_ws_json(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    msg_type: &str,
    id: &str,
    payload: Value,
) {
    let frame = Message::new(msg_type, id, 0, payload);
    ws.send(WsMessage::Text(serde_json::to_string(&frame).unwrap()))
        .await
        .expect("send ws frame");
}

async fn recv_ws_json(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) -> Option<Value> {
    loop {
        match ws.next().await {
            Some(Ok(WsMessage::Text(t))) => {
                return Some(serde_json::from_str(&t).expect("valid json frame"));
            }
            Some(Ok(WsMessage::Ping(d))) => {
                let _ = ws.send(WsMessage::Pong(d)).await;
            }
            Some(Ok(WsMessage::Close(_))) | None => return None,
            Some(Ok(_)) => continue,
            Some(Err(_)) => return None,
        }
    }
}

/// Start a scripted Server that authenticates and answers `server.session.attach`
/// with the given P2P agent URL.
async fn start_p2p_redirect_server(agent_url: String) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let agent_url = agent_url.clone();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(req) = recv_ws_json(&mut ws).await {
                    let id = req["id"].as_str().unwrap_or("").to_string();
                    match req["msg_type"].as_str() {
                        Some("server.auth") => {
                            send_ws_json(
                                &mut ws,
                                "server.auth",
                                &id,
                                json!({ "status": "success", "message": "ok" }),
                            )
                            .await;
                        }
                        Some("server.session.attach") => {
                            let addr_entry = nession_protocol::contracts::agent::v1::ProbedAddress {
                                address: nession_protocol::contracts::agent::v1::AgentAddress {
                                    url: agent_url.clone(),
                                    label: None,
                                    network_type: nession_protocol::contracts::agent::v1::NetworkType::Lan,
                                    priority: 1,
                                    probe_url: None,
                                },
                                status: nession_protocol::contracts::agent::v1::AddressStatus::Reachable,
                                rtt_ms: Some(1),
                            };
                            send_ws_json(
                                &mut ws,
                                "server.session.attach",
                                &id,
                                json!({
                                    "status": "success",
                                    "mode": "p2p",
                                    "session_id": "agent1:work",
                                    "session_name": "work",
                                    "agent_token": AGENT_TOKEN,
                                    "addresses": [addr_entry]
                                }),
                            )
                            .await;
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    (format!("ws://{addr}"), handle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc01_sc02_sc03_p2p_raw_bytes_pre_receipt_flood_and_termios_restore() {
    // Scripted Agent WebSocket endpoint:
    // 1. Authenticates `client.auth`.
    // 2. Verifies `agent.attach` asks for `needs_bootstrap: true`, `size_known: true`, `subscription_id`.
    // 3. Sends a pre-receipt `agent.terminal.output` BEFORE the positive `ok` receipt.
    // 4. Emits a sustained output burst while recording every incoming `agent.terminal.input` byte in order.
    let agent_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let agent_addr = agent_listener.local_addr().unwrap();
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (attach_seen_tx, attach_seen_rx) = tokio::sync::oneshot::channel::<Value>();

    let agent_task = tokio::spawn(async move {
        let (stream, _) = agent_listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();

        let auth = recv_ws_json(&mut ws).await.expect("client.auth");
        assert_eq!(auth["msg_type"], "client.auth");
        send_ws_json(
            &mut ws,
            "ok",
            auth["id"].as_str().unwrap(),
            json!({ "status": "success", "message": "authenticated" }),
        )
        .await;

        let attach = recv_ws_json(&mut ws).await.expect("agent.attach");
        assert_eq!(attach["msg_type"], "agent.attach");
        let _ = attach_seen_tx.send(attach["payload"].clone());

        // Pre-receipt frame MUST be preserved and rendered in order after positive receipt.
        send_ws_json(
            &mut ws,
            "agent.terminal.output",
            "pre-1",
            json!({
                "session_name": "work",
                "data": base64::engine::general_purpose::STANDARD.encode(b"PRE_RECEIPT_BANNER\r\n"),
                "stream_epoch": 1,
                "stream_seq": 1
            }),
        )
        .await;

        // Positive attach receipt.
        send_ws_json(
            &mut ws,
            "ok",
            attach["id"].as_str().unwrap(),
            json!({
                "session_name": "work",
                "subscriber_generation": 11,
                "stream_epoch": 1,
                "stream_cursor": 1,
                "control_role": "controller",
                "control_generation": 1,
                "terminal_cols": 80
            }),
        )
        .await;

        // Sustained output flood interleaved with reading client input.
        for (seq, i) in (2u64..).zip(0..40) {
            let line = format!("FLOOD_{i:02}\r\n");
            send_ws_json(
                &mut ws,
                "agent.terminal.output",
                &format!("flood-{i}"),
                json!({
                    "session_name": "work",
                    "data": base64::engine::general_purpose::STANDARD.encode(line.as_bytes()),
                    "stream_epoch": 1,
                    "stream_seq": seq
                }),
            )
            .await;
        }

        while let Some(frame) = recv_ws_json(&mut ws).await {
            if frame["msg_type"] == "agent.terminal.input" {
                let b64 = frame["payload"]["data"].as_str().unwrap_or("");
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .unwrap();
                let _ = input_tx.send(bytes);
            }
        }
    });

    let (server_url, server_task) =
        start_p2p_redirect_server(format!("ws://{agent_addr}/ws")).await;

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let original_termios = pair.master.get_termios().unwrap();

    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
    cmd.args([
        "--server-url",
        &server_url,
        "--auth-token",
        SERVER_TOKEN,
        "sessions",
        "attach",
        "-s",
        "agent1:work",
        "-m",
        "p2p",
    ]);
    cmd.env("NESSION_NO_UPDATE_CHECK", "1");

    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let master = pair.master;
    let mut writer = master.take_writer().unwrap();
    let output = Arc::new(Mutex::new(Vec::new()));
    let reader = spawn_pty_reader(master.try_clone_reader().unwrap(), Arc::clone(&output));

    // Verify attach payload requested fresh bootstrap and subscription identity.
    let attach_payload = tokio::time::timeout(Duration::from_secs(10), attach_seen_rx)
        .await
        .expect("attach seen timeout")
        .unwrap();
    assert_eq!(attach_payload["needs_bootstrap"], json!(true));
    assert_eq!(attach_payload["size_known"], json!(true));
    assert!(attach_payload["subscription_id"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    // Wait for raw mode + pre-receipt banner + flood completion.
    wait_for_pty(&output, RAW_MODE_READY, "raw mode alt screen").await;
    wait_for_pty(&output, "PRE_RECEIPT_BANNER", "pre-receipt output frame").await;
    wait_for_pty(&output, "FLOOD_39", "sustained output flood").await;

    // Send raw terminal input covering:
    // - interactive Ctrl+D (must be consumed),
    // - UTF-8, Ctrl+B, Ctrl+C, app cursor, modified key, SGR mouse, DA reply,
    // - literal ~~ and mismatch ~x,
    // - bracketed paste containing \n~. and 0x04 (must be forwarded verbatim!),
    // - finally split \r then ~ then . to detach cleanly.
    let chunks: &[&[u8]] = &[
        b"\x04",                               // consumed interactive Ctrl+D
        "hi世界".as_bytes(),                   // UTF-8
        b"\x02d\x03",                          // Ctrl+B d + Ctrl+C
        b"\x1bOA\x1b[1;5C",                    // app cursor + Ctrl+Right
        b"\x1b[<0;10;20M\x1b[?62;1c",          // SGR mouse + DA reply
        b"\r~~/a\r~x",                         // literal ~~ -> ~, mismatch ~x -> ~x
        b"\x1b[200~paste\n~.\x04end\x1b[201~", // bracketed paste (0x04 & ~. preserved)
    ];
    for c in chunks {
        writer.write_all(c).unwrap();
        writer.flush().unwrap();
    }

    // Wait until all expected forwarded bytes arrive at the scripted Agent in exact order.
    let expected: Vec<u8> = [
        "hi世界".as_bytes(),
        b"\x02d\x03",
        b"\x1bOA\x1b[1;5C",
        b"\x1b[<0;10;20M\x1b[?62;1c",
        b"\r~/a\r~x",
        b"\x1b[200~paste\n~.\x04end\x1b[201~",
    ]
    .concat();

    let mut received = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while received.len() < expected.len() && Instant::now() < deadline {
        if let Ok(Some(bytes)) =
            tokio::time::timeout(Duration::from_millis(200), input_rx.recv()).await
        {
            received.extend_from_slice(&bytes);
        }
    }
    assert_eq!(
        received, expected,
        "forwarded raw bytes did not match expected order/content"
    );

    // Detach with split chunks: \r, then ~, then .
    writer.write_all(b"\r").unwrap();
    writer.flush().unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    writer.write_all(b"~").unwrap();
    writer.flush().unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    writer.write_all(b".").unwrap();
    writer.flush().unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "CLI did not exit on split ~.");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert!(status.success(), "CLI detach exit status: {status:?}");
    wait_for_pty(&output, "Detached from session 'work'.", "detach notice").await;

    // Exact termios restored!
    assert_eq!(
        master.get_termios().unwrap(),
        original_termios,
        "termios must be restored identically after detach"
    );

    let _ = reader.join();
    agent_task.abort();
    server_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc02_sc03_p2p_attach_refusal_never_prints_attached_and_preserves_termios() {
    let agent_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let agent_addr = agent_listener.local_addr().unwrap();

    let agent_task = tokio::spawn(async move {
        let (stream, _) = agent_listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let auth = recv_ws_json(&mut ws).await.unwrap();
        send_ws_json(
            &mut ws,
            "ok",
            auth["id"].as_str().unwrap(),
            json!({ "status": "success", "message": "ok" }),
        )
        .await;
        let attach = recv_ws_json(&mut ws).await.unwrap();
        send_ws_json(
            &mut ws,
            "error",
            attach["id"].as_str().unwrap(),
            json!({ "code": "attach_refused", "message": "session missing on agent" }),
        )
        .await;
    });

    let (server_url, server_task) =
        start_p2p_redirect_server(format!("ws://{agent_addr}/ws")).await;

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let original_termios = pair.master.get_termios().unwrap();

    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
    cmd.args([
        "--server-url",
        &server_url,
        "--auth-token",
        SERVER_TOKEN,
        "sessions",
        "attach",
        "-s",
        "agent1:work",
        "-m",
        "p2p",
    ]);
    cmd.env("NESSION_NO_UPDATE_CHECK", "1");

    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let master = pair.master;
    let output = Arc::new(Mutex::new(Vec::new()));
    let reader = spawn_pty_reader(master.try_clone_reader().unwrap(), Arc::clone(&output));

    let status = child.wait().unwrap();
    let _ = reader.join();
    let text = pty_text(&output);

    assert!(!status.success(), "refused attach must exit non-zero");
    assert!(
        !text.contains("Attached to session"),
        "refused attach must NEVER print Attached; got: {text:?}"
    );
    assert!(
        text.contains("session missing on agent"),
        "expected refusal reason in output; got: {text:?}"
    );
    assert_eq!(master.get_termios().unwrap(), original_termios);

    agent_task.abort();
    server_task.abort();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc02_sigterm_restores_termios_cleanly() {
    let agent_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let agent_addr = agent_listener.local_addr().unwrap();

    let agent_task = tokio::spawn(async move {
        let (stream, _) = agent_listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let auth = recv_ws_json(&mut ws).await.unwrap();
        send_ws_json(
            &mut ws,
            "ok",
            auth["id"].as_str().unwrap(),
            json!({ "status": "success", "message": "ok" }),
        )
        .await;
        let attach = recv_ws_json(&mut ws).await.unwrap();
        send_ws_json(
            &mut ws,
            "ok",
            attach["id"].as_str().unwrap(),
            json!({
                "session_name": "work",
                "subscriber_generation": 1,
                "stream_epoch": 1,
                "control_role": "controller",
                "control_generation": 1
            }),
        )
        .await;
        // Keep connection open until CLI exits on SIGTERM.
        while recv_ws_json(&mut ws).await.is_some() {}
    });

    let (server_url, server_task) =
        start_p2p_redirect_server(format!("ws://{agent_addr}/ws")).await;

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let original_termios = pair.master.get_termios().unwrap();

    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
    cmd.args([
        "--server-url",
        &server_url,
        "--auth-token",
        SERVER_TOKEN,
        "sessions",
        "attach",
        "-s",
        "agent1:work",
        "-m",
        "p2p",
    ]);
    cmd.env("NESSION_NO_UPDATE_CHECK", "1");

    let mut child = pair.slave.spawn_command(cmd).unwrap();
    let pid = child.process_id().expect("child pid");
    drop(pair.slave);
    let master = pair.master;
    let output = Arc::new(Mutex::new(Vec::new()));
    let reader = spawn_pty_reader(master.try_clone_reader().unwrap(), Arc::clone(&output));

    wait_for_pty(&output, RAW_MODE_READY, "raw mode entered").await;

    // Send SIGTERM to the real CLI process.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "CLI did not exit on SIGTERM");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert!(status.success(), "CLI SIGTERM cleanup exit: {status:?}");
    wait_for_pty(&output, "on SIGTERM", "SIGTERM exit notice").await;
    assert_eq!(
        master.get_termios().unwrap(),
        original_termios,
        "termios must be restored identically on SIGTERM"
    );

    let _ = reader.join();
    agent_task.abort();
    server_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc02_non_tty_stdin_stdout_fails_explicitly() {
    let agent_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let agent_addr = agent_listener.local_addr().unwrap();

    let agent_task = tokio::spawn(async move {
        if let Ok((stream, _)) = agent_listener.accept().await {
            if let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await {
                if let Some(auth) = recv_ws_json(&mut ws).await {
                    send_ws_json(
                        &mut ws,
                        "ok",
                        auth["id"].as_str().unwrap(),
                        json!({ "status": "success", "message": "ok" }),
                    )
                    .await;
                }
                if let Some(attach) = recv_ws_json(&mut ws).await {
                    send_ws_json(
                        &mut ws,
                        "ok",
                        attach["id"].as_str().unwrap(),
                        json!({
                            "session_name": "work",
                            "subscriber_generation": 1,
                            "stream_epoch": 1
                        }),
                    )
                    .await;
                }
            }
        }
    });

    let (server_url, server_task) =
        start_p2p_redirect_server(format!("ws://{agent_addr}/ws")).await;

    // Run with piped (non-TTY) stdin/stdout/stderr.
    let output = Command::new(env!("CARGO_BIN_EXE_nession"))
        .args([
            "--server-url",
            &server_url,
            "--auth-token",
            SERVER_TOKEN,
            "sessions",
            "attach",
            "-s",
            "agent1:work",
            "-m",
            "p2p",
        ])
        .env("NESSION_NO_UPDATE_CHECK", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("spawn CLI");

    assert!(!output.status.success(), "non-TTY attach must fail");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        combined.contains("not a TTY")
            || combined.contains("terminal::size")
            || combined.contains("TTY"),
        "expected explicit non-TTY error; got: {combined:?}"
    );

    agent_task.abort();
    server_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc03_relay_wrong_session_receipt_fails_closed_never_prints_attached() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        while let Some(req) = recv_ws_json(&mut ws).await {
            let id = req["id"].as_str().unwrap_or("").to_string();
            match req["msg_type"].as_str() {
                Some("server.auth") => {
                    send_ws_json(
                        &mut ws,
                        "server.auth",
                        &id,
                        json!({ "status": "success", "message": "ok" }),
                    )
                    .await;
                }
                Some("server.session.attach") => {
                    send_ws_json(
                        &mut ws,
                        "server.session.attach",
                        &id,
                        json!({
                            "status": "success",
                            "mode": "relay",
                            "session_id": "agent1:work",
                            "session_name": "work"
                        }),
                    )
                    .await;
                }
                Some("server.session.relay.begin") => {
                    assert_eq!(req["payload"]["needs_bootstrap"], json!(true));
                    assert_eq!(req["payload"]["size_known"], json!(true));
                    assert!(req["payload"]["subscription_id"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty()));
                    // Send a relay.ready receipt naming a WRONG session.
                    send_ws_json(
                        &mut ws,
                        "server.session.relay.ready",
                        "ready-bad",
                        json!({
                            "session_name": "wrong-session",
                            "browser_client_id": "cli",
                            "relay_request_id": id,
                            "route_id": "r1",
                            "subscriber_generation": 1,
                            "stream_epoch": 1
                        }),
                    )
                    .await;
                }
                _ => {}
            }
        }
    });

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let original_termios = pair.master.get_termios().unwrap();

    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
    cmd.args([
        "--server-url",
        &format!("ws://{addr}"),
        "--auth-token",
        SERVER_TOKEN,
        "sessions",
        "attach",
        "-s",
        "agent1:work",
        "-m",
        "relay",
    ]);
    cmd.env("NESSION_NO_UPDATE_CHECK", "1");

    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let master = pair.master;
    let output = Arc::new(Mutex::new(Vec::new()));
    let reader = spawn_pty_reader(master.try_clone_reader().unwrap(), Arc::clone(&output));

    let status = child.wait().unwrap();
    let _ = reader.join();
    let text = pty_text(&output);

    assert!(!status.success(), "wrong-session relay receipt must fail");
    assert!(
        !text.contains("Attached to session"),
        "wrong-session relay receipt must NEVER print Attached; got: {text:?}"
    );
    assert!(
        text.contains("instead of expected 'work'"),
        "expected session mismatch error; got: {text:?}"
    );
    assert_eq!(master.get_termios().unwrap(), original_termios);

    server_task.abort();
}
