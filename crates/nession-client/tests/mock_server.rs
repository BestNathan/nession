//! The client against a mock socket: correlation, skipping, and bounds.
//!
//! The mock **echoes the wire name and `id` of the request it is answering**
//! rather than spelling either itself. That is deliberate, and it is the one
//! thing this file does differently from the mock it replaces: the old one
//! replied from a second copy of the same wire literals the client sent, so
//! every name assertion compared a string with itself and a rename could not
//! fail. Echoing makes the mock unable to disagree about a name — which is
//! right, because under #953 a reply carries its request's own name and is
//! correlated by `id`. Proving a wire name is correct is
//! `scripts/protocol-gate.mjs`'s job, not a fixture's.
//!
//! The mock runs *beside* the client under `tokio::join!` rather than in a
//! spawned task, so its failures reach the test: a spawned mock can only fail
//! by going quiet, and going quiet is indistinguishable from the timeout the
//! test is asserting on.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use nession_client::{
    ClientConfig, ClientConnection, ClientError, P2pConnection, RelayBeginOutcome,
};
use nession_protocol::contracts::agent::v1::AgentListReply;
use nession_protocol::Message;
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use tokio::net::TcpListener;

use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{accept_async, accept_hdr_async, WebSocketStream};

/// What a helper can fail with. `Box<dyn Error>` rather than `anyhow`: this
/// crate names no error-aggregating library even in dev-dependencies, so the
/// claim in its manifest stays true of everything under `crates/nession-client`.
type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

type ServerSocket = WebSocketStream<tokio::net::TcpStream>;

/// Bind a mock server on an OS-assigned port.
///
/// `127.0.0.1:0` rather than a fixed port: two runs of this suite must not
/// contend for one.
async fn bind() -> TestResult<(TcpListener, String)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("ws://{}", listener.local_addr()?);
    Ok((listener, url))
}

async fn accept(listener: &TcpListener) -> TestResult<ServerSocket> {
    let (stream, _) = listener.accept().await?;
    Ok(accept_async(stream).await?)
}

/// Accept a connection, keeping the request URI it arrived with.
///
/// A P2P credential travels as a query parameter on the URL (#1013), so the URI
/// is the only place the far side can see it — and therefore the only place a
/// test can prove it was sent. `accept` cannot: by the time it returns the
/// request is gone.
///
/// `OnceLock` rather than a `Mutex<Option<…>>`: the callback cannot await and
/// cannot propagate here, and `set` needs no unwrap, so there is no poisoned
/// case for a test helper to have to decide about.
async fn accept_capturing_uri(
    listener: &TcpListener,
) -> TestResult<(ServerSocket, Arc<OnceLock<String>>)> {
    let seen = Arc::new(OnceLock::new());
    let captured = Arc::clone(&seen);
    let (stream, _) = listener.accept().await?;
    let ws = accept_hdr_async(stream, move |request: &Request, response: Response| {
        let _ = captured.set(request.uri().to_string());
        Ok(response)
    })
    .await?;
    Ok((ws, seen))
}

/// The next text frame, decoded.
///
/// Keepalives are answered rather than skipped past, because a mock that let a
/// `Ping` pass unanswered would exercise the client's keepalive handling with a
/// socket the peer is about to abandon.
async fn next_request(ws: &mut ServerSocket) -> TestResult<Value> {
    loop {
        match ws.next().await {
            Some(Ok(WsMessage::Text(text))) => return Ok(serde_json::from_str(&text)?),
            Some(Ok(WsMessage::Ping(payload))) => ws.send(WsMessage::Pong(payload)).await?,
            Some(Ok(_)) => continue,
            other => return Err(format!("expected a text frame, got {other:?}").into()),
        }
    }
}

/// Answer `request` with `payload`, under the request's own wire name and id.
async fn answer(ws: &mut ServerSocket, request: &Value, payload: Value) -> TestResult<()> {
    let reply = Message::new(
        request["msg_type"].as_str().unwrap_or_default(),
        request["id"].as_str().unwrap_or_default(),
        0,
        payload,
    );
    ws.send(WsMessage::Text(serde_json::to_string(&reply)?))
        .await?;
    Ok(())
}

/// Push an envelope that is not a reply to anything outstanding.
async fn push(ws: &mut ServerSocket, wire: &str, id: &str, payload: Value) -> TestResult<()> {
    let frame = Message::new(wire, id, 0, payload);
    ws.send(WsMessage::Text(serde_json::to_string(&frame)?))
        .await?;
    Ok(())
}

/// Complete the handshake so [`ClientConnection::connect`] returns.
async fn handshake(ws: &mut ServerSocket) -> TestResult<Value> {
    let auth = next_request(ws).await?;
    answer(ws, &auth, json!({ "status": "success", "message": "ok" })).await?;
    Ok(auth)
}

/// Answer `client.auth` the way the **Agent** does.
///
/// The Agent's handshake is the one place its envelope does not echo the
/// request's wire: success is `ok` and refusal is `error` (#3440), while the
/// Server's `server.auth` replies under its own name. A mock that echoed here
/// would be exercising an envelope the Agent never sends.
async fn answer_agent_auth(
    ws: &mut ServerSocket,
    request: &Value,
    status: &str,
    message: &str,
) -> TestResult<()> {
    let (wire, payload) = if status == "success" {
        (
            "ok",
            json!({ "status": status, "message": message, "client_id": "mock-client" }),
        )
    } else {
        (
            "error",
            json!({ "code": "invalid_token", "message": message }),
        )
    };
    let reply = Message::new(wire, request["id"].as_str().unwrap_or_default(), 0, payload);
    ws.send(WsMessage::Text(serde_json::to_string(&reply)?))
        .await?;
    Ok(())
}

/// Complete the Agent handshake so [`P2pConnection::connect`] returns.
async fn agent_handshake(ws: &mut ServerSocket) -> TestResult<Value> {
    let auth = next_request(ws).await?;
    answer_agent_auth(ws, &auth, "success", "ok").await?;
    Ok(auth)
}

/// Hand the socket back only once the client has had a chance to read what was
/// just written: dropping it sends a close, and the point of most tests here is
/// what arrived *before* that.
async fn linger() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

// ── Session management ──────────────────────────────────────────────────────

/// A create names the agent and the session, and **no size**.
///
/// The size is the assertion worth having: `nession sessions create` has
/// `--width`/`--height` flags, the Server used to hard-code 80×24 when
/// forwarding, and the Agent ignores both — so a `width` on this payload would
/// be a field nothing honours. Measured on the real path before this was
/// written: a session created at `--width 111` came up at `SESSION_WIDTH`.
#[tokio::test]
async fn a_session_create_round_trips() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let create = next_request(&mut ws).await?;
        assert_eq!(create["msg_type"], "server.session.create");
        assert_eq!(create["payload"]["agent_id"], "a1");
        assert_eq!(create["payload"]["name"], "work");
        assert!(
            create["payload"].get("width").is_none(),
            "this wire carries no size: the Agent ignores one, so sending one \
             would be a value nothing reads"
        );
        answer(
            &mut ws,
            &create,
            json!({ "success": true, "session_id": "a1:work" }),
        )
        .await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let reply = client
            .create_session("a1", "work", None)
            .await
            .expect("the reply arrives");
        assert!(reply.success);
        assert_eq!(reply.session_id.as_deref(), Some("a1:work"));
    });

    server.unwrap();
}

/// A refusal is a **reply**, not a transport error.
///
/// The Server answers `success: false` with its own sentence for every case it
/// can name, and the caller is the one that decides what that means — the same
/// reading the list and attach replies get. Mapping it into `ClientError` here
/// would replace the Server's reason with a code.
#[tokio::test]
async fn a_refused_session_create_comes_back_as_a_reply() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let create = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &create,
            json!({ "success": false, "error": "Agent 'a1' is offline" }),
        )
        .await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let reply = client
            .create_session("a1", "work", None)
            .await
            .expect("a refusal is a reply, not a failure");
        assert!(!reply.success);
        assert_eq!(reply.error.as_deref(), Some("Agent 'a1' is offline"));
    });

    server.unwrap();
}

/// A kill carries the whole `agent:session` id the wire takes.
#[tokio::test]
async fn a_session_kill_round_trips() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let kill = next_request(&mut ws).await?;
        assert_eq!(kill["msg_type"], "server.session.kill");
        assert_eq!(
            kill["payload"]["session_id"], "a1:work",
            "the wire takes the whole id, not a name to be re-assembled"
        );
        assert!(
            kill["payload"].get("expected_instance_id").is_none(),
            "a legacy kill stays name-addressed on the wire"
        );
        answer(&mut ws, &kill, json!({ "success": true })).await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let reply = client
            .kill_session("a1:work", None)
            .await
            .expect("the reply arrives");
        assert!(reply.success);
        assert_eq!(reply.error, None);
    });

    server.unwrap();
}

/// #4302: a guarded kill carries the caller-observed incarnation on the wire,
/// and a classified refusal comes back whole instead of becoming a transport
/// error.
#[tokio::test]
async fn a_guarded_session_kill_round_trips_its_precondition_and_conflict() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let kill = next_request(&mut ws).await?;
        assert_eq!(kill["msg_type"], "server.session.kill");
        assert_eq!(kill["payload"]["session_id"], "a1:work");
        assert_eq!(
            kill["payload"]["expected_instance_id"], "instance-a",
            "the precondition rides the canonical payload"
        );
        answer(
            &mut ws,
            &kill,
            json!({
                "success": false,
                "error": "expected instance instance-a, current instance instance-b",
                "error_kind": "conflict"
            }),
        )
        .await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let reply = client
            .kill_session("a1:work", Some("instance-a"))
            .await
            .expect("the refusal is a delivered reply");
        assert!(!reply.success);
        assert_eq!(reply.error_kind.as_deref(), Some("conflict"));
    });

    server.unwrap();
}

// ── Correlation ─────────────────────────────────────────────────────────────

/// A push arriving before the reply must be **skipped**, not fail the call.
///
/// The consumer this replaces read exactly one frame and compared its `id`, so
/// a `server.agents.changed` push landing first turned a working call into
/// "Unexpected reply: id … is not the … request id". A Server may push at any
/// time and does.
#[tokio::test]
async fn a_push_arriving_first_does_not_fail_the_call() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        push(
            &mut ws,
            "server.agents.changed",
            "not-our-id",
            json!({ "agents": [] }),
        )
        .await?;
        let list = next_request(&mut ws).await?;
        answer(&mut ws, &list, json!({ "agents": [] })).await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let reply = client.list_agents().await.expect("the reply must arrive");
        assert!(matches!(reply, AgentListReply::Listed(_)));
    });

    server.unwrap();
}

/// Keepalives are transport chatter, not answers.
#[tokio::test]
async fn a_keepalive_does_not_fail_the_call() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        ws.send(WsMessage::Ping(vec![1, 2, 3])).await?;
        let list = next_request(&mut ws).await?;
        answer(&mut ws, &list, json!({ "agents": [] })).await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        client.list_agents().await.unwrap();
    });

    server.unwrap();
}

/// Two requests on one connection carry **different** ids.
///
/// The consumer this replaces built ids as `{prefix}_{millis}`, so two calls
/// inside one millisecond produced the same id and the second reply was
/// correlated against the first request. Issued back to back here, which is the
/// timing the old scheme lost to.
#[tokio::test]
async fn two_requests_in_a_row_carry_different_ids() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let mut ids = Vec::new();
        for _ in 0..2 {
            let list = next_request(&mut ws).await?;
            ids.push(list["id"].as_str().unwrap_or_default().to_string());
            answer(&mut ws, &list, json!({ "agents": [] })).await?;
        }
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(ids)
    };

    let (ids, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        client.list_agents().await.expect("first");
        client.list_agents().await.expect("second");
    });

    let ids = ids.unwrap();
    assert_ne!(
        ids[0], ids[1],
        "two requests on one connection must not share an id"
    );
}

/// A server that never answers must **time out**, not hang.
#[tokio::test]
async fn a_silent_server_times_out() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        // Read the request and answer nothing at all.
        let _ = next_request(&mut ws).await?;
        // Outlast the client's bound, then let the socket go.
        tokio::time::sleep(Duration::from_millis(500)).await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let error = client
            .request_within(
                nession_client::proto_msg(
                    nession_client::wire::SERVER_AGENT_LIST,
                    nession_protocol::contracts::agent::v1::AgentListPayload {},
                ),
                Duration::from_millis(200),
            )
            .await
            .expect_err("a silent server must not answer");

        match error {
            ClientError::Timeout { wire, .. } => assert_eq!(wire, "server.agent.list"),
            other => panic!("expected a timeout, got {other:?}"),
        }
    });

    server.unwrap();
}

/// A refusal is the Server's sentence, carried out to the caller.
#[tokio::test]
async fn an_auth_refusal_carries_the_servers_message() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        let auth = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &auth,
            json!({ "status": "error", "message": "invalid token" }),
        )
        .await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let error = match ClientConnection::connect(ClientConfig::new(&url, "wrong")).await {
            Ok(_) => panic!("a refused handshake must not produce a connection"),
            Err(error) => error,
        };

        match error {
            ClientError::Auth { message } => assert_eq!(message, "invalid token"),
            other => panic!("expected an auth error, got {other:?}"),
        }
    });

    server.unwrap();
}

/// A reply whose payload does not match the contract it answered under.
///
/// The interesting case in production is a Server and a consumer disagreeing
/// about a version. It is reported rather than retried because no retry fixes
/// it, and it is distinguishable from a frame that is not an envelope at all —
/// here there *is* a matching `id`, so the envelope is fine and only the
/// payload is wrong.
#[tokio::test]
async fn a_payload_that_misses_its_contract_is_reported() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let list = next_request(&mut ws).await?;
        // The right name and id, a payload neither arm of the union accepts.
        answer(&mut ws, &list, json!({ "nothing": "like a list" })).await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        match client.list_agents().await {
            Err(ClientError::Reply { wire, .. }) => assert_eq!(wire, "server.agent.list"),
            other => panic!("expected a decode failure, got {other:?}"),
        }
    });

    server.unwrap();
}

/// A text frame that is not an envelope is reported, not skipped.
///
/// Skipping is for frames that are *ours to ignore* — a push, a keepalive. A
/// frame with no readable envelope has no `id`, so there is nothing to decide
/// it by, and on a Server connection it means something is wrong.
#[tokio::test]
async fn a_frame_that_is_not_an_envelope_is_reported() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let _ = next_request(&mut ws).await?;
        ws.send(WsMessage::Text("this is not a protocol message".into()))
            .await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        match client.list_agents().await {
            Err(ClientError::Frame { wire, .. }) => assert_eq!(wire, "server.agent.list"),
            other => panic!("expected a frame error, got {other:?}"),
        }
    });

    server.unwrap();
}

/// The relay-mode request carries `"relay"`, and the reply's union decodes.
///
/// Also the only test that exercises the reply as a *union* on the mock side:
/// `Refused` and `Attached` are told apart by `message` against `mode`, and a
/// refusal has neither of the success fields — which is exactly what the flat
/// struct this replaced could not express.
#[tokio::test]
async fn a_relay_attach_decodes_as_the_union() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let attach = next_request(&mut ws).await?;
        assert_eq!(
            attach["payload"]["preferred_mode"], "relay",
            "the mode the caller chose must reach the wire"
        );
        answer(
            &mut ws,
            &attach,
            json!({ "status": "success", "mode": "relay", "session_id": "a:work" }),
        )
        .await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let reply = client
            .request_attach("a:work", nession_client::AttachMode::Relay)
            .await
            .expect("the server answered");
        match reply {
            nession_protocol::contracts::session::v1::ClientSessionAttachReply::Attached(a) => {
                assert_eq!(a.mode, "relay");
                assert_eq!(a.session_id, "a:work");
            }
            other => panic!("expected an attach plan, got {other:?}"),
        }

        client.close().await.expect("closing is not a failure");
    });

    server.unwrap();
}

/// The socket can be handed to a caller that takes it over.
///
/// Asserted by using it: the handoff is a move of the whole socket, so a client
/// that had split it would have nothing to give back, and a frame written on
/// what came out has to reach the peer.
#[tokio::test]
async fn the_socket_can_be_handed_over() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        // The relayed frame, read straight off the socket the client gave up.
        let relayed = next_request(&mut ws).await?;
        assert_eq!(relayed["msg_type"], "agent.attach");
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let mut socket = client.into_relay_transport();
        let frame = Message::new(
            "agent.attach",
            "relay-1",
            0,
            json!({ "session_name": "work" }),
        );
        socket
            .send(WsMessage::Text(serde_json::to_string(&frame).unwrap()))
            .await
            .unwrap();
        linger().await;
    });

    server.unwrap();
}

/// The one agent-socket constructor authenticates and hands back a socket.
///
/// `P2pConnection::connect` is the seam #3440 changed to carry the resolved
/// Agent Token, so the thing worth pinning is that a caller reaching an Agent
/// gets a socket it can write an attach on — and that the token was presented
/// as `client.auth` before the attach, not presumed by the transport.
#[tokio::test]
async fn the_p2p_constructor_hands_back_a_usable_socket() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        let auth = agent_handshake(&mut ws).await?;
        assert_eq!(auth["msg_type"], "client.auth");
        assert_eq!(auth["payload"]["auth_token"], "agent-token-abc");
        let frame = next_request(&mut ws).await?;
        assert_eq!(frame["msg_type"], "agent.attach");
        assert_eq!(frame["payload"]["session_name"], "work");
        assert_eq!(frame["payload"]["width"], 120);
        assert_eq!(frame["payload"]["height"], 40);
        assert!(
            !frame["id"].as_str().unwrap_or_default().is_empty(),
            "the envelope requires an id even when nothing correlates"
        );
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut socket = P2pConnection::connect(&url, "agent-token-abc")
            .await
            .expect("the agent socket opens")
            .into_stream();
        let attach = nession_client::attach_frame("work", 120, 40);
        socket
            .send(WsMessage::Text(serde_json::to_string(&attach).unwrap()))
            .await
            .unwrap();
        linger().await;
    });

    server.unwrap();
}

/// The Agent Token travels in the first frame, never in the URL.
///
/// Separate from the test above because it catches a different mistake:
/// `connect` could take a token, document it, and never present it — every
/// other test would still pass, because none of them looks at the *request*.
/// The mock sees both the upgrade URI and the first frame, so this pins both
/// halves of #3440's rule: the durable secret is presented on the authenticated
/// channel and never placed where an access log would capture it.
#[tokio::test]
async fn the_p2p_constructor_presents_the_agent_token_on_the_auth_frame() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let (mut ws, seen) = accept_capturing_uri(&listener).await?;
        let auth = next_request(&mut ws).await?;
        assert_eq!(auth["msg_type"], "client.auth");
        assert_eq!(auth["payload"]["auth_token"], "agent-token-abc");
        // `unwrap_or_default` rather than an unwrap: an empty string fails the
        // assertion below with the message saying the request never arrived,
        // which is more use than a panic from inside the helper.
        let uri = seen.get().cloned().unwrap_or_default();
        assert!(
            !uri.contains("agent-token-abc") && !uri.contains("token="),
            "the durable Agent Token must never ride the URL; the request was {uri:?}"
        );
        answer_agent_auth(&mut ws, &auth, "success", "ok").await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let _socket = P2pConnection::connect(&url, "agent-token-abc")
            .await
            .expect("the agent socket opens");
        linger().await;
    });

    server.unwrap();
}

/// A refused Agent Token is an auth error, not a transport failure.
#[tokio::test]
async fn the_p2p_constructor_reports_a_refused_agent_token() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        let auth = next_request(&mut ws).await?;
        assert_eq!(auth["msg_type"], "client.auth");
        answer_agent_auth(&mut ws, &auth, "error", "invalid token").await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let error = match P2pConnection::connect(&url, "wrong-agent-token").await {
            Ok(_) => panic!("a refused Agent Token must not produce a connection"),
            Err(error) => error,
        };
        match error {
            ClientError::Auth { message } => assert_eq!(message, "invalid token"),
            other => panic!("expected an auth error, got {other:?}"),
        }
    });

    server.unwrap();
}

/// Closing mid-call is reported as closed — not a hang, not a decode failure.
#[tokio::test]
async fn a_close_mid_call_is_reported() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let _ = next_request(&mut ws).await?;
        ws.close(None).await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let error = client.list_agents().await.expect_err("closed");

        match error {
            ClientError::Closed { wire } => assert_eq!(wire, "server.agent.list"),
            other => panic!("expected a closed error, got {other:?}"),
        }
    });

    server.unwrap();
}

// ── Relay begin ─────────────────────────────────────────────────────────────

/// Only a receipt naming **this** begin request proves the relay is live, and
/// anything that arrived before it is kept for replay.
#[tokio::test]
async fn relay_begin_accepts_only_its_own_receipt_and_keeps_earlier_frames() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let begin = next_request(&mut ws).await?;
        assert_eq!(begin["msg_type"], "server.session.relay.begin");
        let request_id = begin["id"].as_str().unwrap_or_default().to_string();

        // Terminal output can precede the receipt; dropping it would lose the
        // session's first bytes.
        let terminal = Message::new(
            "terminal.output",
            "terminal-1",
            0,
            json!({ "data": "first bytes" }),
        );
        ws.send(WsMessage::Text(serde_json::to_string(&terminal)?))
            .await?;

        // A receipt for another begin cannot prove this one.
        push(
            &mut ws,
            "server.session.relay.ready",
            "ready-other",
            json!({ "relay_request_id": "another-request" }),
        )
        .await?;

        push(
            &mut ws,
            "server.session.relay.ready",
            "ready-ours",
            json!({ "relay_request_id": request_id }),
        )
        .await?;

        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, outcome) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        client
            .relay_begin("a1:work", 80, 24, Some(true))
            .await
            .expect("relay begin")
    });

    server.unwrap();
    match outcome {
        RelayBeginOutcome::Ready { buffered } => {
            assert_eq!(buffered.len(), 2, "both earlier frames must be replayed");
            assert_eq!(
                serde_json::from_str::<Value>(&buffered[0]).unwrap()["msg_type"],
                "terminal.output"
            );
            assert_eq!(
                serde_json::from_str::<Value>(&buffered[1]).unwrap()["payload"]["relay_request_id"],
                "another-request"
            );
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

/// A refusal travels with the sender's own sentence, in either envelope the
/// canonical unit accepts.
#[tokio::test]
async fn relay_begin_reports_a_refusal() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let _ = next_request(&mut ws).await?;
        push(
            &mut ws,
            "error",
            "refusal",
            json!({ "message": "the agent refused the relay" }),
        )
        .await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, outcome) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        client
            .relay_begin("a1:work", 80, 24, Some(true))
            .await
            .expect("relay begin")
    });

    server.unwrap();
    match outcome {
        RelayBeginOutcome::Refused { message } => {
            assert_eq!(message, "the agent refused the relay")
        }
        other => panic!("expected Refused, got {other:?}"),
    }
}

/// The unit's own error reply is a refusal too, not buffered terminal traffic.
#[tokio::test]
async fn relay_begin_reports_the_units_own_refusal() {
    let (listener, url) = bind().await.unwrap();

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let _ = next_request(&mut ws).await?;
        push(
            &mut ws,
            "server.session.relay.begin",
            "refusal",
            json!({ "status": "error", "message": "no relay route" }),
        )
        .await?;
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, outcome) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        client
            .relay_begin("a1:work", 80, 24, Some(true))
            .await
            .expect("relay begin")
    });

    server.unwrap();
    match outcome {
        RelayBeginOutcome::Refused { message } => assert_eq!(message, "no relay route"),
        other => panic!("expected Refused, got {other:?}"),
    }
}

#[tokio::test]
async fn relay_begin_with_options_reports_timeout_and_buffer_overflow() {
    use nession_client::{RelayBeginOptions, RelayBeginReceiptOutcome};

    // 1. Timeout -> Unconfirmed
    let (listener, url) = bind().await.unwrap();
    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;
        let _ = next_request(&mut ws).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };
    let (server, outcome) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        client
            .relay_begin_with_options(
                "a1:work",
                RelayBeginOptions {
                    timeout: Duration::from_millis(40),
                    ..RelayBeginOptions::default()
                },
            )
            .await
            .expect("relay_begin_with_options")
    });
    server.unwrap();
    assert!(matches!(
        outcome,
        RelayBeginReceiptOutcome::Unconfirmed { .. }
    ));

    // 2. BufferOverflow when pre-receipt frames exceed configured frame bound
    let (listener2, url2) = bind().await.unwrap();
    let server2 = async {
        let mut ws = accept(&listener2).await?;
        handshake(&mut ws).await?;
        let _ = next_request(&mut ws).await?;
        for i in 0..3 {
            push(
                &mut ws,
                "agent.terminal.output",
                &format!("o-{i}"),
                json!({ "session_name": "work", "data": "YQ==" }),
            )
            .await?;
        }
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };
    let (server2, outcome2) = tokio::join!(server2, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url2, "t"))
            .await
            .unwrap();
        client
            .relay_begin_with_options(
                "a1:work",
                RelayBeginOptions {
                    max_buffered_frames: 2,
                    timeout: Duration::from_secs(2),
                    ..RelayBeginOptions::default()
                },
            )
            .await
            .expect("relay_begin_with_options")
    });
    server2.unwrap();
    assert!(matches!(
        outcome2,
        RelayBeginReceiptOutcome::BufferOverflow { frames: 2, .. }
    ));

    // 3. attach_frame_with_options preserves explicit options
    let frame = nession_client::attach_frame_with_options(
        "work",
        100,
        30,
        Some(true),
        Some(true),
        Some("sub-1".into()),
    );
    assert_eq!(frame.payload.needs_bootstrap, Some(true));
    assert_eq!(frame.payload.size_known, Some(true));
    assert_eq!(frame.payload.subscription_id.as_deref(), Some("sub-1"));
}

/// All 12 Server-routed image catalog, pull, Agent mount pool, and Session
/// mount client units (#4930) correlate cleanly over `ClientConnection`.
#[tokio::test]
async fn server_image_and_mount_pool_units_round_trip() {
    use nession_protocol::contracts::image::v1::{
        ClientAgentImageMountPayload, ClientAgentImageUnmountPayload, ImageGetPayload,
        ImageListPayload, ImagePullResolvePayload, ImagePullSubmitPayload,
    };
    use nession_protocol::contracts::session::v1::{
        ClientSessionImageMountPayload, ClientSessionImageMountsPayload,
        ClientSessionImageUnmountPayload, MountLifecycle,
    };

    let (listener, url) = bind().await.unwrap();
    let digest = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    let server = async {
        let mut ws = accept(&listener).await?;
        handshake(&mut ws).await?;

        // 1. list_images
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({ "images": [], "total": 0, "has_more": false }),
        )
        .await?;

        // 2. get_image
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({ "success": false, "image": null, "error": "not found" }),
        )
        .await?;

        // 3. resolve_image_pull
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({ "success": false, "resolution": null, "error": "offline", "error_kind": "unavailable" }),
        )
        .await?;

        // 4. submit_image_pull
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({ "success": false, "operation_id": null, "operation": null, "error": "expired" }),
        )
        .await?;

        // 5. get_image_pull
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({ "success": false, "operation": null, "error": "not found" }),
        )
        .await?;

        // 5b. get_image_pull_policy (#5790)
        let req = next_request(&mut ws).await?;
        assert_eq!(req["msg_type"], "server.image.pull.policy.get");
        answer(
            &mut ws,
            &req,
            json!({
                "success": true,
                "policy": {
                    "enabled": true,
                    "origins": ["ghcr.io/bestnathan/"],
                    "redirect_hosts": ["pkg-containers.githubusercontent.com"],
                    "proxy_configured": true,
                    "https_proxy_configured": true,
                    "no_proxy_configured": false
                }
            }),
        )
        .await?;

        // 6. agent_image_mount
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({ "success": false, "mount": null, "pending": null, "operation_id": "op-1", "error": "unsupported" }),
        )
        .await?;

        // 7. agent_image_unmount
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({ "success": true, "binding_id": "b-1", "released": true, "physical_unmounted": true, "remaining_consumers": 0, "operation_id": "op-2" }),
        )
        .await?;

        // 8. agent_image_mounts
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({
                "success": true,
                "agent_id": "a1",
                "observed_at": 1700000000,
                "mount_manager_available": true,
                "completeness": "complete",
                "physical_mounts": [],
                "bindings": [],
                "corrupted_state_count": 0
            }),
        )
        .await?;

        // 9. agent_image_operation
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({ "success": false, "operation": null, "error": "not found" }),
        )
        .await?;

        // 10. session_image_mount
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({ "success": false, "mount": null, "error": "unsupported" }),
        )
        .await?;

        // 11. session_image_unmount
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({ "success": true, "mount_id": "m-1", "released": true }),
        )
        .await?;

        // 12. session_image_mounts
        let req = next_request(&mut ws).await?;
        answer(
            &mut ws,
            &req,
            json!({
                "success": true,
                "session_id": "a1:work",
                "session_instance_id": "inst-1",
                "observed_at": 1700000000,
                "mount_manager_available": true,
                "completeness": "complete",
                "uses": [],
                "bindings": []
            }),
        )
        .await?;

        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();

        let listed = client
            .list_images(ImageListPayload {
                offset: 0,
                limit: 50,
                query: String::new(),
            })
            .await
            .unwrap();
        assert_eq!(listed.total, 0);

        let inspected = client
            .get_image(ImageGetPayload {
                digest: Some(digest.to_string()),
                alias: None,
            })
            .await
            .unwrap();
        assert!(inspected.image.is_none());

        let resolved = client
            .resolve_image_pull(ImagePullResolvePayload {
                reference: "ghcr.io/bestnathan/nession-toolchain:latest".to_string(),
                platform: "linux/amd64".to_string(),
                credential_ref: None,
                local_repository: None,
                local_tag: None,
            })
            .await
            .unwrap();
        assert!(!resolved.success);

        let submitted = client
            .submit_image_pull(ImagePullSubmitPayload {
                request_id: "req-pull-1".to_string(),
                resolution_id: "res-1".to_string(),
                local_repository: "tools/demo".to_string(),
                local_tag: "latest".to_string(),
                expected_tag_digest: None,
                storage_mode: None,
            })
            .await
            .unwrap();
        assert!(!submitted.success);

        let pull_status = client.get_image_pull("op-pull-1").await.unwrap();
        assert!(!pull_status.success);

        let pull_policy = client.get_image_pull_policy().await.unwrap();
        assert!(pull_policy.success);
        let policy = pull_policy.policy.expect("policy summary");
        assert!(policy.enabled);
        assert_eq!(policy.origins, vec!["ghcr.io/bestnathan/".to_string()]);
        assert_eq!(
            policy.redirect_hosts,
            vec!["pkg-containers.githubusercontent.com".to_string()]
        );
        assert!(policy.proxy_configured);
        assert!(policy.https_proxy_configured);
        assert!(!policy.no_proxy_configured);

        let agent_mounted = client
            .agent_image_mount(ClientAgentImageMountPayload {
                agent_id: "a1".to_string(),
                request_id: "req-m-1".to_string(),
                image_digest: digest.to_string(),
                alias: "demo".to_string(),
                replace: false,
                expected_revision: None,
                lifecycle: Some(MountLifecycle::Durable),
                created_via: None,
                image_ref: None,
            })
            .await
            .unwrap();
        assert_eq!(agent_mounted.operation_id.as_deref(), Some("op-1"));

        let agent_unmounted = client
            .agent_image_unmount(ClientAgentImageUnmountPayload {
                agent_id: "a1".to_string(),
                binding_id: "b-1".to_string(),
                request_id: Some("req-u-1".to_string()),
                expected_revision: None,
            })
            .await
            .unwrap();
        assert!(agent_unmounted.released);

        let agent_mounts = client.agent_image_mounts("a1").await.unwrap();
        assert!(agent_mounts.success);

        let agent_op = client.agent_image_operation("a1", "op-1").await.unwrap();
        assert!(!agent_op.success);

        let session_mounted = client
            .session_image_mount(ClientSessionImageMountPayload {
                session_id: "a1:work".to_string(),
                expected_instance_id: "inst-1".to_string(),
                image_digest: digest.to_string(),
                request_id: "req-sm-1".to_string(),
                alias: Some("demo".to_string()),
                replace: false,
                expected_revision: None,
                lifecycle: Some(MountLifecycle::Durable),
                activate_env: true,
                created_via: None,
                image_ref: None,
            })
            .await
            .unwrap();
        assert!(!session_mounted.success);

        let session_unmounted = client
            .session_image_unmount(ClientSessionImageUnmountPayload {
                session_id: "a1:work".to_string(),
                expected_instance_id: "inst-1".to_string(),
                mount_id: "m-1".to_string(),
                request_id: None,
                expected_revision: None,
            })
            .await
            .unwrap();
        assert!(session_unmounted.released);

        let session_mounts = client
            .session_image_mounts(ClientSessionImageMountsPayload {
                session_id: "a1:work".to_string(),
                expected_instance_id: Some("inst-1".to_string()),
            })
            .await
            .unwrap();
        assert!(session_mounts.success);
    });

    server.unwrap();
}

/// All 7 direct Agent P2P image mount RPC units (#4930) correlate cleanly over
/// `AgentConnection`.
#[tokio::test]
async fn agent_connection_image_mount_units_round_trip() {
    use nession_client::AgentConnection;
    use nession_protocol::contracts::image::v1::{
        ServerAgentImageMountPayload, ServerAgentImageUnmountPayload,
    };
    use nession_protocol::contracts::session::v1::{
        ManagedImageGrant, ManagedImageRole, MountLifecycle, ServerSessionImageMountPayload,
        ServerSessionImageMountsPayload, ServerSessionImageUnmountPayload,
    };

    let (listener, url) = bind().await.unwrap();
    let digest = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    let server = async {
        let mut ws = accept(&listener).await?;
        agent_handshake(&mut ws).await?;

        async fn answer_ok(ws: &mut ServerSocket, req: &Value, payload: Value) -> TestResult<()> {
            push(ws, "ok", req["id"].as_str().unwrap_or_default(), payload).await
        }

        // 1. agent_image_mount
        let req = next_request(&mut ws).await?;
        answer_ok(
            &mut ws,
            &req,
            json!({ "success": false, "mount": null, "pending": null, "operation_id": "op-p2p-1", "error": "unsupported" }),
        )
        .await?;

        // 2. agent_image_unmount
        let req = next_request(&mut ws).await?;
        answer_ok(
            &mut ws,
            &req,
            json!({ "success": true, "binding_id": "b-p2p", "released": true }),
        )
        .await?;

        // 3. agent_image_mounts
        let req = next_request(&mut ws).await?;
        answer_ok(
            &mut ws,
            &req,
            json!({
                "success": true,
                "agent_id": "a1",
                "observed_at": 1700000000,
                "mount_manager_available": true,
                "completeness": "complete",
                "physical_mounts": [],
                "bindings": [],
                "corrupted_state_count": 0
            }),
        )
        .await?;

        // 4. agent_image_operation
        let req = next_request(&mut ws).await?;
        answer_ok(
            &mut ws,
            &req,
            json!({ "success": false, "operation": null, "error": "not found" }),
        )
        .await?;

        // 5. session_image_mount
        let req = next_request(&mut ws).await?;
        answer_ok(
            &mut ws,
            &req,
            json!({ "success": false, "mount": null, "error": "unsupported" }),
        )
        .await?;

        // 6. session_image_unmount
        let req = next_request(&mut ws).await?;
        answer_ok(
            &mut ws,
            &req,
            json!({ "success": true, "mount_id": "m-p2p", "released": true }),
        )
        .await?;

        // 7. session_image_mounts
        let req = next_request(&mut ws).await?;
        answer_ok(
            &mut ws,
            &req,
            json!({
                "success": true,
                "session_id": "a1:work",
                "session_instance_id": "inst-1",
                "observed_at": 1700000000,
                "mount_manager_available": true,
                "completeness": "complete",
                "uses": [],
                "bindings": []
            }),
        )
        .await?;

        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut conn = AgentConnection::connect(&url, "agent-token").await.unwrap();

        let mounted = conn
            .agent_image_mount(ServerAgentImageMountPayload {
                request_id: "req-p2p-1".to_string(),
                client_request_id: "client-req-1".to_string(),
                image_digest: digest.to_string(),
                resolved_manifest_digest: None,
                alias: "demo".to_string(),
                replace: false,
                expected_revision: None,
                lifecycle: Some(MountLifecycle::Durable),
                created_via: None,
                image_ref: None,
                grant: None,
            })
            .await
            .unwrap();
        assert_eq!(mounted.operation_id.as_deref(), Some("op-p2p-1"));

        let unmounted = conn
            .agent_image_unmount(ServerAgentImageUnmountPayload {
                request_id: "req-p2p-2".to_string(),
                client_request_id: None,
                binding_id: "b-p2p".to_string(),
                expected_revision: None,
            })
            .await
            .unwrap();
        assert!(unmounted.released);

        let mounts = conn.agent_image_mounts().await.unwrap();
        assert!(mounts.success);

        let op = conn.agent_image_operation("op-p2p-1").await.unwrap();
        assert!(!op.success);

        let smount = conn
            .session_image_mount(ServerSessionImageMountPayload {
                request_id: "req-p2p-3".to_string(),
                client_request_id: "client-req-3".to_string(),
                session_name: "work".to_string(),
                expected_instance_id: "inst-1".to_string(),
                image_digest: digest.to_string(),
                resolved_manifest_digest: None,
                alias: Some("demo".to_string()),
                replace: false,
                expected_revision: None,
                lifecycle: Some(MountLifecycle::Durable),
                activate_env: true,
                created_via: None,
                image_ref: None,
                grant: Some(ManagedImageGrant {
                    role: ManagedImageRole::Base,
                    digest: digest.to_string(),
                    path: format!("/images/blobs/{digest}"),
                    target: None,
                    objects: Vec::new(),
                    sources: Vec::new(),
                }),
            })
            .await
            .unwrap();
        assert!(!smount.success);

        let sunmount = conn
            .session_image_unmount(ServerSessionImageUnmountPayload {
                request_id: "req-p2p-4".to_string(),
                client_request_id: None,
                session_name: "work".to_string(),
                expected_instance_id: "inst-1".to_string(),
                mount_id: "m-p2p".to_string(),
                expected_revision: None,
            })
            .await
            .unwrap();
        assert!(sunmount.released);

        let smounts = conn
            .session_image_mounts(ServerSessionImageMountsPayload {
                request_id: "req-p2p-5".to_string(),
                session_name: "work".to_string(),
                expected_instance_id: Some("inst-1".to_string()),
            })
            .await
            .unwrap();
        assert!(smounts.success);
    });

    server.unwrap();
}

#[tokio::test]
async fn timer_units_roundtrip_wire_and_payloads() {
    use nession_protocol::contracts::timer::v1::{
        TimerAssignmentsPayload, TimerCreatePayload, TimerDeletePayload, TimerExecutionPolicy,
        TimerExecutorBinding, TimerGetPayload, TimerListPayload, TimerOwner, TimerPausePayload,
        TimerPlacementPolicy, TimerResumePayload, TimerSchedule, TimerUpdatePayload,
    };

    let (listener, url) = bind().await.unwrap();
    let sample_timer = json!({
        "timer_id": "timer-1",
        "owner": { "kind": "user", "owner_id": "u1" },
        "name": "Check",
        "schedule": { "kind": "interval", "every_seconds": 60 },
        "executor": {
            "executor_type": "session",
            "executor_version": 1,
            "config_revision": 1,
            "config": { "mode": "existing_session" }
        },
        "placement_policy": { "kind": "agent", "agent_id": "agent-a" },
        "execution_policy": {
            "connectivity_mode": { "kind": "online_required" },
            "overlap": { "kind": "skip" },
            "timeout_seconds": 60,
            "max_retries": 0,
            "missed_slot": "skip",
            "missing_target": "block"
        },
        "enabled": true,
        "revision": 1,
        "created_at_ms": 1,
        "updated_at_ms": 1
    });
    let sample_assignment = json!({
        "timer_id": "timer-1",
        "agent_id": "agent-a",
        "epoch": 1,
        "desired_revision": 1,
        "applied_revision": 1,
        "deployment_status": "ready",
        "updated_at_ms": 1
    });

    let server = async {
        let mut ws = accept(&listener).await?;
        let _ = handshake(&mut ws).await?;

        for expected_reply in [
            json!({ "success": true, "timer": sample_timer, "assignment": sample_assignment }),
            json!({ "success": true, "timer": sample_timer, "assignment": sample_assignment }),
            json!({ "timers": [{ "timer": sample_timer, "assignment": sample_assignment }] }),
            json!({ "success": true, "timer": sample_timer, "assignment": sample_assignment }),
            json!({ "success": true, "timer": sample_timer, "assignment": sample_assignment }),
            json!({ "success": true, "timer": sample_timer, "assignment": sample_assignment }),
            json!({
                "success": true,
                "tombstone": { "timer_id": "timer-1", "epoch": 2, "revision": 2, "deleted_at_ms": 10 }
            }),
            json!({ "assignments": [sample_assignment] }),
        ] {
            let req = next_request(&mut ws).await?;
            answer(&mut ws, &req, expected_reply).await?;
        }

        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let schedule = TimerSchedule::Interval {
            every_seconds: 60,
            start_at_ms: None,
        };
        let executor = TimerExecutorBinding {
            executor_type: "session".into(),
            executor_version: 1,
            config_revision: 1,
            config: json!({ "mode": "existing_session" }),
        };
        let placement_policy = TimerPlacementPolicy::Agent {
            agent_id: "agent-a".into(),
        };
        let execution_policy = TimerExecutionPolicy::default();

        let created = client
            .timer_create(TimerCreatePayload {
                timer_id: Some("timer-1".into()),
                owner: TimerOwner::User {
                    owner_id: "u1".into(),
                },
                name: "Check".into(),
                description: None,
                schedule: schedule.clone(),
                executor: executor.clone(),
                placement_policy: placement_policy.clone(),
                execution_policy: execution_policy.clone(),
                enabled: true,
            })
            .await
            .unwrap();
        assert!(created.success);

        let fetched = client
            .timer_get(TimerGetPayload {
                timer_id: "timer-1".into(),
            })
            .await
            .unwrap();
        assert!(fetched.success);
        assert_eq!(fetched.timer.unwrap().timer_id, "timer-1");

        let listed = client
            .timer_list(TimerListPayload {
                project_id: None,
                agent_id: Some("agent-a".into()),
                include_deleted: false,
            })
            .await
            .unwrap();
        assert_eq!(listed.timers.len(), 1);

        let updated = client
            .timer_update(TimerUpdatePayload {
                timer_id: "timer-1".into(),
                expected_revision: 1,
                name: "Check v2".into(),
                description: None,
                schedule,
                executor,
                placement_policy,
                execution_policy,
                enabled: true,
            })
            .await
            .unwrap();
        assert!(updated.success);

        let paused = client
            .timer_pause(TimerPausePayload {
                timer_id: "timer-1".into(),
                expected_revision: 1,
            })
            .await
            .unwrap();
        assert!(paused.success);

        let resumed = client
            .timer_resume(TimerResumePayload {
                timer_id: "timer-1".into(),
                expected_revision: 1,
            })
            .await
            .unwrap();
        assert!(resumed.success);

        let deleted = client
            .timer_delete(TimerDeletePayload {
                timer_id: "timer-1".into(),
                expected_revision: 1,
            })
            .await
            .unwrap();
        assert!(deleted.success);
        assert_eq!(deleted.tombstone.unwrap().timer_id, "timer-1");

        let assignments = client
            .timer_assignments(TimerAssignmentsPayload {
                timer_id: Some("timer-1".into()),
                agent_id: None,
            })
            .await
            .unwrap();
        assert_eq!(assignments.assignments.len(), 1);
    });

    server.unwrap();
}

#[tokio::test]
async fn timer_run_units_roundtrip_wire_and_payloads() {
    use nession_protocol::contracts::timer::v1::{
        TimerCancelRunPayload, TimerRunStatus, TimerRunsListPayload, TimerTriggerNowPayload,
        TimerTriggerSource,
    };
    let (listener, url) = bind().await.unwrap();
    let sample_run = json!({
        "run_id": "run-1",
        "timer_id": "timer-1",
        "agent_id": "agent-a",
        "epoch": 1,
        "desired_revision": 1,
        "config_revision": 1,
        "planned_slot_ms": 1000,
        "idempotency_key": "manual:timer-1:1:k1",
        "trigger_source": "manual",
        "executor_type": "test.ext",
        "executor_version": 1,
        "status": "completed",
        "attempt": 1,
        "created_at_ms": 1000,
        "possible_external_side_effect": false,
        "exactly_once_guaranteed": false,
        "local_log_retained": true,
        "updated_at_ms": 1005
    });

    let server = async {
        let mut ws = accept(&listener).await?;
        let _auth = handshake(&mut ws).await?;
        for expected in [
            json!({ "success": true, "runs": [sample_run], "last_outcome": "completed" }),
            json!({ "success": true, "run": sample_run }),
            json!({ "success": true, "run": sample_run }),
        ] {
            let req = next_request(&mut ws).await?;
            answer(&mut ws, &req, expected).await?;
        }
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        let listed = client
            .timer_runs(TimerRunsListPayload {
                timer_id: "timer-1".into(),
                limit: Some(10),
            })
            .await
            .unwrap();
        assert!(listed.success);
        assert_eq!(listed.runs.len(), 1);
        assert_eq!(listed.runs[0].trigger_source, TimerTriggerSource::Manual);
        assert_eq!(listed.last_outcome, Some(TimerRunStatus::Completed));

        let triggered = client
            .timer_trigger(TimerTriggerNowPayload {
                timer_id: "timer-1".into(),
                idempotency_key: "k1".into(),
            })
            .await
            .unwrap();
        assert!(triggered.success);
        assert_eq!(triggered.run.unwrap().run_id, "run-1");

        let cancelled = client
            .timer_cancel_run(TimerCancelRunPayload {
                timer_id: "timer-1".into(),
                run_id: "run-1".into(),
            })
            .await
            .unwrap();
        assert!(cancelled.success);
    });

    server.unwrap();
}

#[tokio::test]
async fn coding_agent_v5710_units_roundtrip_wire_and_payloads() {
    use nession_protocol::contracts::coding_agent::{
        CancelRequestV2, ChangesRequestV1, CodingAgentConversationRef, CodingAgentHistoryScope,
        CodingAgentOperation, CodingAgentSessionRef, CommandEnvelope, CommandReceipt,
        ConversationCoverage, ConversationSnapshotV3, ConversationSummaryV3,
        ConversationsRequestV3, EnterModeV2, EnterRequestV2, EventSubscriptionAction,
        EventSubscriptionScope, EventsSubscribeRequestV1, ExecutionOutcome, ExitRequestV2,
        MessagesRequestV3, NativeSubmitStatus, PermissionRespondRequestV1, PermissionsRequestV1,
        ProjectionLimits, ProvidersRequestV3, ReceiptLookupRequestV1, RetainedBoundary,
        SourceCompleteness, StatusRequestV2, SubmitContentBlock, SubmitRequestV2,
        TransportAckStatus,
    };

    let (listener, url) = bind().await.unwrap();
    let sref = CodingAgentSessionRef {
        agent_id: "agent-a".into(),
        session: "work".into(),
        session_instance_id: Some("inst-1".into()),
    };
    let conv_ref = CodingAgentConversationRef {
        scope: CodingAgentHistoryScope {
            agent_id: "agent-a".into(),
            provider_id: "claude".into(),
            storage_scope_id: "default".into(),
        },
        provider_conversation_id: "conv-1".into(),
    };
    let coverage = ConversationCoverage {
        source_completeness: SourceCompleteness::Complete,
        limits: ProjectionLimits {
            max_items: 200,
            max_bytes: 262_144,
            filtered_count: 0,
            truncated_blocks: 0,
            unreadable_records: 0,
            omitted_hidden_reasoning: false,
        },
    };
    let summary = ConversationSummaryV3 {
        conversation_ref: conv_ref.clone(),
        title: Some("Sample".into()),
        cwd: None,
        created_at_ms: Some(1000),
        last_activity_at_ms: Some(1000),
        last_message_preview: None,
        coverage: coverage.clone(),
        observed_binding: None,
        source_generation: "gen-1".into(),
    };
    let snapshot = ConversationSnapshotV3 {
        conversation: summary.clone(),
        epoch: "ep-1".into(),
        source_generation: "gen-1".into(),
        watermark_seq: 1,
        revision: 1,
        coverage: coverage.clone(),
        records: vec![],
        older_cursor: None,
        newer_cursor: None,
        retained_boundary: RetainedBoundary {
            earliest_source_order: None,
            latest_source_order: None,
            has_older: false,
            has_newer: false,
            retention_capped: false,
        },
        reset_reason: None,
    };
    let make_env = |op: CodingAgentOperation| CommandEnvelope {
        request_id: "req-1".into(),
        operation: op,
        session_ref: sref.clone(),
        expected_session_instance_id: "inst-1".into(),
        provider_id: nession_protocol::contracts::coding_agent::CodingAgentProviderId::Claude,
        expected_runtime_generation: Some(1),
        expected_conversation_ref: Some(conv_ref.clone()),
        expected_turn_ref: None,
        expected_permission_ref: None,
        expected_revision: Some(1),
    };
    let make_receipt = |op: CodingAgentOperation| CommandReceipt {
        request_id: "req-1".into(),
        idempotency_key: "u:inst-1:req-1".into(),
        payload_fingerprint: "sha256:abc".into(),
        operation: op,
        session_ref: sref.clone(),
        session_instance_id: "inst-1".into(),
        runtime_generation: Some(1),
        conversation_ref: Some(conv_ref.clone()),
        transport_ack: TransportAckStatus::Admitted,
        native_submit: NativeSubmitStatus::Accepted,
        execution_outcome: ExecutionOutcome::Succeeded,
        replayed: false,
        reconciled: true,
        recorded_at_ms: 1000,
        error: None,
    };

    let expected_replies = vec![
        (
            "agent.coding-agent.providers",
            json!({ "contract_version": 3, "providers": [] }),
        ),
        (
            "agent.coding-agent.status",
            json!({
                "contract_version": 2,
                "session_ref": sref,
                "entries": [],
                "observed_at_ms": 1000
            }),
        ),
        (
            "agent.coding-agent.conversations",
            json!({
                "contract_version": 3,
                "items": [summary],
                "coverage": coverage,
                "source_generation": "gen-1"
            }),
        ),
        (
            "agent.coding-agent.messages",
            json!({ "contract_version": 3, "snapshot": snapshot }),
        ),
        (
            "agent.coding-agent.changes",
            json!({
                "contract_version": 1,
                "epoch": "ep-1",
                "watermark_seq": 1,
                "events": [],
                "has_more": false,
                "requires_fresh_snapshot": false
            }),
        ),
        (
            "agent.coding-agent.permissions",
            json!({
                "contract_version": 1,
                "items": [],
                "revision": 1,
                "observed_at_ms": 1000
            }),
        ),
        (
            "agent.coding-agent.enter",
            json!({
                "contract_version": 2,
                "receipt": make_receipt(CodingAgentOperation::EnterNew)
            }),
        ),
        (
            "agent.coding-agent.submit",
            json!({
                "contract_version": 2,
                "receipt": make_receipt(CodingAgentOperation::SubmitText)
            }),
        ),
        (
            "agent.coding-agent.cancel",
            json!({
                "contract_version": 2,
                "receipt": make_receipt(CodingAgentOperation::Cancel)
            }),
        ),
        (
            "agent.coding-agent.exit",
            json!({
                "contract_version": 2,
                "receipt": make_receipt(CodingAgentOperation::Exit),
                "session_preserved": true
            }),
        ),
        (
            "agent.coding-agent.permission.respond",
            json!({
                "contract_version": 1,
                "receipt": make_receipt(CodingAgentOperation::PermissionRespond),
                "already_resolved": false
            }),
        ),
        (
            "agent.coding-agent.receipt",
            json!({
                "contract_version": 1,
                "found": true,
                "receipt": make_receipt(CodingAgentOperation::SubmitText),
                "fingerprint_matched": true
            }),
        ),
        (
            "agent.coding-agent.events.subscribe",
            json!({
                "contract_version": 1,
                "subscription_id": "sub-1",
                "epoch": "ep-1",
                "watermark_seq": 1,
                "reset_required": false,
                "buffered_events": [],
                "max_buffer_events": 64
            }),
        ),
    ];

    let server = async {
        let mut ws = accept(&listener).await?;
        let _auth = handshake(&mut ws).await?;
        for (wire_name, reply) in expected_replies {
            let req = next_request(&mut ws).await?;
            assert_eq!(req["msg_type"].as_str(), Some(wire_name));
            answer(&mut ws, &req, reply).await?;
        }
        linger().await;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };

    let (server, ()) = tokio::join!(server, async {
        let mut client = ClientConnection::connect(ClientConfig::new(&url, "t"))
            .await
            .unwrap();
        assert_eq!(
            client
                .coding_agent_providers_v3(ProvidersRequestV3 {
                    contract_version: 3,
                    agent_id: "agent-a".into(),
                })
                .await
                .unwrap()
                .contract_version,
            3
        );
        assert_eq!(
            client
                .coding_agent_status_v2(StatusRequestV2 {
                    contract_version: 2,
                    agent_id: "agent-a".into(),
                    session_ref: sref.clone(),
                    provider_id: Some("claude".into()),
                })
                .await
                .unwrap()
                .contract_version,
            2
        );
        assert_eq!(
            client
                .coding_agent_conversations_v3(ConversationsRequestV3 {
                    contract_version: 3,
                    agent_id: "agent-a".into(),
                    provider_id: "claude".into(),
                    session_ref: Some(sref.clone()),
                    storage_scope_id: None,
                    cwd: None,
                    cursor: None,
                    limit: Some(50),
                })
                .await
                .unwrap()
                .items
                .len(),
            1
        );
        assert_eq!(
            client
                .coding_agent_messages_v3(MessagesRequestV3 {
                    contract_version: 3,
                    agent_id: "agent-a".into(),
                    conversation_ref: conv_ref.clone(),
                    cursor: None,
                    limit: Some(50),
                    direction: None,
                })
                .await
                .unwrap()
                .snapshot
                .epoch,
            "ep-1"
        );
        assert_eq!(
            client
                .coding_agent_changes_v1(ChangesRequestV1 {
                    contract_version: 1,
                    agent_id: "agent-a".into(),
                    scope: EventSubscriptionScope::Conversation {
                        conversation_ref: conv_ref.clone(),
                    },
                    after_epoch: "ep-1".into(),
                    after_seq: 0,
                    cursor: None,
                    limit: Some(50),
                })
                .await
                .unwrap()
                .watermark_seq,
            1
        );
        assert!(client
            .coding_agent_permissions_v1(PermissionsRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                session_ref: sref.clone(),
                provider_id: Some("claude".into()),
                runtime_generation: Some(1),
                conversation_ref: Some(conv_ref.clone()),
                include_resolved: false,
            })
            .await
            .unwrap()
            .items
            .is_empty());
        assert_eq!(
            client
                .coding_agent_enter_v2(EnterRequestV2 {
                    contract_version: 2,
                    agent_id: "agent-a".into(),
                    envelope: make_env(CodingAgentOperation::EnterNew),
                    mode: EnterModeV2::New,
                    control_transport: None,
                })
                .await
                .unwrap()
                .receipt
                .request_id,
            "req-1"
        );
        assert_eq!(
            client
                .coding_agent_submit_v2(SubmitRequestV2 {
                    contract_version: 2,
                    agent_id: "agent-a".into(),
                    envelope: make_env(CodingAgentOperation::SubmitText),
                    blocks: vec![SubmitContentBlock::Text {
                        text: "hello".into(),
                    }],
                })
                .await
                .unwrap()
                .receipt
                .execution_outcome,
            ExecutionOutcome::Succeeded
        );
        assert_eq!(
            client
                .coding_agent_cancel_v2(CancelRequestV2 {
                    contract_version: 2,
                    agent_id: "agent-a".into(),
                    envelope: make_env(CodingAgentOperation::Cancel),
                })
                .await
                .unwrap()
                .contract_version,
            2
        );
        assert!(
            client
                .coding_agent_exit_v2(ExitRequestV2 {
                    contract_version: 2,
                    agent_id: "agent-a".into(),
                    envelope: make_env(CodingAgentOperation::Exit),
                    preserve_session: true,
                })
                .await
                .unwrap()
                .session_preserved
        );
        assert!(
            !client
                .coding_agent_permission_respond_v1(PermissionRespondRequestV1 {
                    contract_version: 1,
                    agent_id: "agent-a".into(),
                    envelope: make_env(CodingAgentOperation::PermissionRespond),
                    permission_ref: "perm-1".into(),
                    choice_id: "allow_once".into(),
                })
                .await
                .unwrap()
                .already_resolved
        );
        assert!(
            client
                .coding_agent_receipt_lookup_v1(ReceiptLookupRequestV1 {
                    contract_version: 1,
                    agent_id: "agent-a".into(),
                    session_ref: sref.clone(),
                    operation_request_id: "req-1".into(),
                    operation: Some(CodingAgentOperation::SubmitText),
                    payload_fingerprint: Some("sha256:abc".into()),
                })
                .await
                .unwrap()
                .found
        );
        assert_eq!(
            client
                .coding_agent_events_subscribe_v1(EventsSubscribeRequestV1 {
                    contract_version: 1,
                    agent_id: "agent-a".into(),
                    action: EventSubscriptionAction::Subscribe,
                    scope: EventSubscriptionScope::Session {
                        session_ref: sref.clone(),
                        provider_id: Some("claude".into()),
                    },
                    after_epoch: Some("ep-1".into()),
                    after_seq: Some(0),
                    max_buffer_events: Some(64),
                    subscription_id: None,
                })
                .await
                .unwrap()
                .subscription_id,
            "sub-1"
        );
    });

    server.unwrap();
}

#[tokio::test]
async fn agent_connection_session_and_metadata_units_round_trip() {
    use nession_client::AgentConnection;
    use nession_protocol::contracts::session::v1::{
        SessionCaptureMode, SessionInputAction, SessionMetadataPatch, SessionMetadataPatchPayload,
    };

    let (listener, url) = bind().await.unwrap();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener).await.unwrap();
        let auth = next_request(&mut ws).await.unwrap();
        assert_eq!(auth["msg_type"], "client.auth");
        async fn reply_ok(ws: &mut ServerSocket, req: Value, payload: Value) {
            let reply = Message::new("ok", req["id"].as_str().unwrap(), 0, payload);
            ws.send(WsMessage::Text(serde_json::to_string(&reply).unwrap()))
                .await
                .unwrap();
        }
        reply_ok(
            &mut ws,
            auth,
            json!({
                "status": "success",
                "message": "ok",
                "client_id": "c-1",
                "capabilities": ["session.scoped_id.v1"],
            }),
        )
        .await;

        let r = next_request(&mut ws).await.unwrap();
        assert_eq!(r["msg_type"], "agent.session.list");
        reply_ok(&mut ws, r, json!({ "sessions": [] })).await;

        let r = next_request(&mut ws).await.unwrap();
        assert_eq!(r["msg_type"], "agent.session.metadata.get");
        reply_ok(
            &mut ws,
            r,
            json!({ "success": true, "instance_id": "i1", "metadata": { "revision": 0, "tags": [] } }),
        )
        .await;

        let r = next_request(&mut ws).await.unwrap();
        assert_eq!(r["msg_type"], "agent.session.metadata.patch");
        reply_ok(
            &mut ws,
            r,
            json!({ "success": true, "instance_id": "i1", "metadata": { "revision": 1, "tags": [] } }),
        )
        .await;

        let r = next_request(&mut ws).await.unwrap();
        assert_eq!(r["msg_type"], "agent.mcp.tool.call");
        reply_ok(
            &mut ws,
            r,
            json!({ "success": true, "result": { "ok": true } }),
        )
        .await;

        let r = next_request(&mut ws).await.unwrap();
        assert_eq!(r["msg_type"], "agent.session.create");
        reply_ok(
            &mut ws,
            r,
            json!({ "name": "s1", "warnings": [], "instance_id": "i1" }),
        )
        .await;

        let r = next_request(&mut ws).await.unwrap();
        assert_eq!(r["msg_type"], "agent.session.kill");
        reply_ok(&mut ws, r, json!({ "name": "s1" })).await;

        let r = next_request(&mut ws).await.unwrap();
        assert_eq!(r["msg_type"], "agent.session.capture");
        reply_ok(
            &mut ws,
            r,
            json!({
                "name": "s1",
                "instance_id": "i1",
                "snapshot_id": "snap-1",
                "captured_at": "2026-01-01T00:00:00Z",
                "mode": "text",
                "rows": 24,
                "cols": 80,
                "cursor": { "row": 0, "col": 0, "known": true },
                "history_lines_returned": 0,
                "history_truncated": false,
                "alt_screen": false,
            }),
        )
        .await;

        let r = next_request(&mut ws).await.unwrap();
        assert_eq!(r["msg_type"], "agent.session.input");
        reply_ok(
            &mut ws,
            r,
            json!({
                "name": "s1",
                "instance_id": "i1",
                "operation_id": "op-1",
                "delivery": "applied",
                "applied_actions": 1,
                "applied_bytes": 2,
            }),
        )
        .await;
    });

    let mut agent = AgentConnection::connect(&url, "tok").await.unwrap();
    assert!(agent.supports_scoped_session_id());
    assert_eq!(agent.negotiated_capabilities(), &["session.scoped_id.v1"]);
    assert!(agent.list_sessions().await.unwrap().sessions.is_empty());
    let _ = agent.get_session_metadata("s1").await.unwrap();
    let _ = agent
        .patch_session_metadata(SessionMetadataPatchPayload {
            name: "s1".into(),
            expected_instance_id: "i1".into(),
            expected_revision: 0,
            patch: SessionMetadataPatch::default(),
        })
        .await
        .unwrap();
    let _ = agent.call_mcp_tool("a1", "tool", json!({})).await.unwrap();
    let _ = agent
        .create_session("s1", Some("/tmp"), None, None)
        .await
        .unwrap();
    let _ = agent.kill_session("s1", Some("i1")).await.unwrap();
    let _ = agent
        .capture_session("s1", "i1", SessionCaptureMode::Text, 10)
        .await
        .unwrap();
    let _ = agent
        .input_session(
            "s1",
            "i1",
            vec![SessionInputAction::Text { text: "hi".into() }],
            false,
        )
        .await
        .unwrap();
    agent.close().await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn client_connection_env_project_agent_session_and_mcp_units_round_trip() {
    use nession_protocol::contracts::env::v1::{
        ClientEnvDeletePayload, ClientEnvGetPayload, ClientEnvWritePayload, EnvSource,
    };
    use nession_protocol::contracts::project::v1::ProjectGetPayload;
    use nession_protocol::contracts::session::v1::{
        ClientSessionCapturePayload, ClientSessionEnvBindingGetPayload,
        ClientSessionEnvBindingReapplyPayload, ClientSessionEnvBindingSetPayload,
        ClientSessionInputPayload, SessionCaptureMode, SessionInputAction, SessionMetadataPatch,
        WebSessionMetadataPatchPayload,
    };

    let (listener, url) = bind().await.unwrap();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener).await.unwrap();
        handshake(&mut ws).await.unwrap();

        let cases: Vec<(&str, Value)> = vec![
            ("server.env.list", json!({ "files": [] })),
            (
                "server.env.get",
                json!({ "status": "ok", "source": "server", "name": "a.env", "content": "" }),
            ),
            (
                "server.env.write",
                json!({ "status": "ok", "source": "server", "name": "a.env", "content_hash": "h" }),
            ),
            (
                "server.env.delete",
                json!({ "status": "ok", "source": "server", "name": "a.env" }),
            ),
            (
                "server.session.env.binding.get",
                json!({ "status": "ok", "session_id": "a:s", "revision": 0, "profiles": [], "convergence": "converged" }),
            ),
            (
                "server.session.env.binding.set",
                json!({ "status": "ok", "session_id": "a:s", "revision": 1, "profiles": [], "convergence": "converged" }),
            ),
            (
                "server.session.env.binding.reapply",
                json!({ "status": "ok", "session_id": "a:s", "revision": 2, "profiles": [], "convergence": "converged" }),
            ),
            (
                "server.session.list",
                json!({ "sessions": [], "stale_agents": [] }),
            ),
            (
                "server.session.list",
                json!({ "sessions": [], "stale_agents": [] }),
            ),
            (
                "server.session.metadata.get",
                json!({ "status": "ok", "session_name": "s", "instance_id": "i", "metadata": { "revision": 0, "tags": [] } }),
            ),
            (
                "server.session.metadata.patch",
                json!({ "status": "ok", "session_name": "s", "instance_id": "i", "metadata": { "revision": 1, "tags": [] } }),
            ),
            ("server.project.list", json!({ "projects": [] })),
            (
                "server.project.get",
                json!({ "status": "ok", "project": { "id": "p", "name": "p", "locations": [] } }),
            ),
            (
                "server.info",
                json!({ "version": "1.8.0", "uptime_secs": 1, "agent_count": 0, "session_count": 0 }),
            ),
            (
                "server.session.capture",
                json!({ "status": "ok", "session_name": "s", "instance_id": "i", "mode": "text", "text": "", "screen_rows": 24, "screen_cols": 80, "history_lines": 0, "truncated": false, "alt_screen": false }),
            ),
            (
                "server.session.input",
                json!({ "status": "ok", "session_name": "s", "instance_id": "i", "operation_id": "op", "delivery": "sent", "applied_actions": 1, "applied_bytes": 1 }),
            ),
            (
                "server.session.capture-preview",
                json!({ "status": "ok", "content": "" }),
            ),
            (
                "server.agent.rename",
                json!({ "status": "ok", "agent_id": "a" }),
            ),
            (
                "server.agent.delete",
                json!({ "status": "error", "code": "disabled", "message": "disabled" }),
            ),
            (
                "server.agent.get",
                json!({ "status": "not_found", "agent_id": "a" }),
            ),
            (
                "server.agent.remove.preview",
                json!({ "status": "not_found", "agent_id": "a" }),
            ),
            (
                "server.agent.remove",
                json!({ "status": "not_found", "agent_id": "a" }),
            ),
            (
                "server.agent.reenroll",
                json!({ "status": "not_found", "agent_id": "a" }),
            ),
            (
                "server.mcp.tools.list",
                json!({ "revision": 1, "tools": [] }),
            ),
            (
                "server.mcp.skill.get",
                json!({ "status": "not_found", "message": "missing" }),
            ),
            (
                "agent.mcp.skill.fetch",
                json!({ "status": "not_found", "message": "missing" }),
            ),
            (
                "server.mcp.tool.call",
                json!({ "status": "ok", "result": {} }),
            ),
        ];

        for (expected_wire, payload) in cases {
            let req = next_request(&mut ws).await.unwrap();
            assert_eq!(req["msg_type"], expected_wire);
            answer(&mut ws, &req, payload).await.unwrap();
        }
    });

    let cfg = ClientConfig::new(url, "tok").with_scoped_session_id();
    let mut client = ClientConnection::connect(cfg).await.unwrap();
    let _ = client.negotiated_capabilities();
    let _ = client.supports_scoped_session_id();
    let _ = client.env_list().await;
    let _ = client
        .env_get(ClientEnvGetPayload {
            source: EnvSource::Server,
            agent_id: None,
            name: "a.env".into(),
        })
        .await;
    let _ = client
        .env_write(ClientEnvWritePayload {
            source: EnvSource::Server,
            agent_id: None,
            name: "a.env".into(),
            content: String::new(),
            overwrite: true,
            force: false,
        })
        .await;
    let _ = client
        .env_delete(ClientEnvDeletePayload {
            source: EnvSource::Server,
            agent_id: None,
            name: "a.env".into(),
            force: false,
        })
        .await;
    let _ = client
        .session_env_binding_get(ClientSessionEnvBindingGetPayload {
            session_id: "a:s".into(),
        })
        .await;
    let _ = client
        .session_env_binding_set(ClientSessionEnvBindingSetPayload {
            session_id: "a:s".into(),
            profiles: vec![],
            expected_revision: None,
        })
        .await;
    let _ = client
        .session_env_binding_reapply(ClientSessionEnvBindingReapplyPayload {
            session_id: "a:s".into(),
            expected_revision: None,
        })
        .await;
    let _ = client.list_sessions(Some("a")).await;
    let _ = client.observe_sessions("a").await;
    let _ = client.get_session_metadata("a:s").await;
    let _ = client
        .patch_session_metadata(WebSessionMetadataPatchPayload {
            session_id: "a:s".into(),
            expected_instance_id: "i".into(),
            expected_revision: 0,
            patch: SessionMetadataPatch::default(),
        })
        .await;
    let _ = client.project_list().await;
    let _ = client
        .project_get(ProjectGetPayload {
            project_id: "p".into(),
        })
        .await;
    let _ = client.get_server_info().await;
    let _ = client
        .capture_session(ClientSessionCapturePayload {
            session_id: "a:s".into(),
            expected_instance_id: "i".into(),
            mode: SessionCaptureMode::Text,
            history_lines: 0,
        })
        .await;
    let _ = client
        .input_session(ClientSessionInputPayload {
            session_id: "a:s".into(),
            expected_instance_id: "i".into(),
            actions: vec![SessionInputAction::Text { text: "x".into() }],
            take_control: false,
        })
        .await;
    let _ = client.capture_session_preview("a:s", 10).await;
    let _ = client.rename_agent("a", Some("A")).await;
    let _ = client.delete_agent("a").await;
    let _ = client.get_agent("a").await;
    let _ = client.preview_remove_agent("a").await;
    let _ = client.remove_agent("a", 1, 1, "k").await;
    let _ = client.reenroll_agent("a").await;
    let _ = client.list_mcp_tools().await;
    let _ = client.get_mcp_skill("o", "r", "1.0", "sha256:0").await;
    let _ = client
        .fetch_mcp_skill("a", "o", "r", "1.0", "sha256:0")
        .await;
    let _ = client.call_mcp_tool("a", "t", json!({})).await;
    server.await.unwrap();
}

#[tokio::test]
async fn memory_client_methods_send_canonical_wire_and_decode_replies() {
    use nession_protocol::contracts::memory::v1::{
        MemoryRecordInputDto, MemoryRecordKind, MemoryRecordScope, ServerMemoryConfigGetPayload,
        ServerMemoryConfigUpdatePayload, ServerMemoryRecordPromotePayload,
        ServerMemoryRecordResolvePayload, ServerMemoryRecordRetractPayload,
        ServerMemoryRecordStagePayload, ServerMemoryRetrievePayload, ServerMemorySearchPayload,
        ServerMemoryStatusPayload,
    };

    let (listener, url) = bind().await.unwrap();
    let server = tokio::spawn(async move {
        let mut ws = accept(&listener).await.unwrap();
        handshake(&mut ws).await.unwrap();

        let cases = [
            ("server.memory.config.get", json!({ "success": true })),
            ("server.memory.config.update", json!({ "success": true })),
            (
                "server.memory.status",
                json!({ "success": true, "policies": [], "agents": [] }),
            ),
            (
                "server.memory.search",
                json!({ "success": true, "hits": [], "coverage": [], "complete": true }),
            ),
            (
                "server.memory.retrieve",
                json!({
                    "success": true,
                    "curated_records": [],
                    "hot_conversations": [],
                    "cold_archive_omitted": [],
                    "cold_fetch_results": [],
                    "coverage": {
                        "hot_included": 0,
                        "hot_budget_truncated": 0,
                        "cold_filtered": 0,
                        "pruned_or_unavailable": 0,
                        "absent_or_empty": 0,
                        "cold_segments_fetched": 0
                    },
                    "agents": [],
                    "complete": true
                }),
            ),
            (
                "server.memory.record.stage",
                json!({ "success": true, "agent_id": "agent-a", "conflicted_ids": [], "superseded_ids": [], "fts_rebuilt": false }),
            ),
            (
                "server.memory.record.promote",
                json!({ "success": true, "agent_id": "agent-a", "conflicted_ids": [], "superseded_ids": [], "fts_rebuilt": true }),
            ),
            (
                "server.memory.record.resolve",
                json!({ "success": true, "agent_id": "agent-a", "conflicted_ids": [], "superseded_ids": [], "fts_rebuilt": true }),
            ),
            (
                "server.memory.record.retract",
                json!({ "success": true, "agent_id": "agent-a", "fts_removed": true }),
            ),
        ];

        for (expected_wire, payload) in cases {
            let req = next_request(&mut ws).await.unwrap();
            assert_eq!(req["msg_type"], expected_wire);
            answer(&mut ws, &req, payload).await.unwrap();
        }
    });

    let mut client = ClientConnection::connect(ClientConfig::new(url, "tok"))
        .await
        .unwrap();
    let sample_record = MemoryRecordInputDto {
        memory_id: "mem-1".into(),
        kind: MemoryRecordKind::Preference,
        scope: MemoryRecordScope::Project,
        project_id: Some("proj-1".into()),
        claim_key: "pref:lang".into(),
        version: 1,
        title: Some("Language".into()),
        tags: vec!["rust".into()],
        provenance: Vec::new(),
        body_md: "Prefer Rust".into(),
    };

    assert!(
        client
            .memory_config_get(ServerMemoryConfigGetPayload {
                project_id: "proj-1".into(),
            })
            .await
            .unwrap()
            .success
    );
    assert!(
        client
            .memory_config_update(ServerMemoryConfigUpdatePayload {
                project_id: "proj-1".into(),
                expected_revision: None,
                enabled: Some(true),
                target_repo_url: None,
                main_branch: None,
                staging_branch: None,
                archive_branch: None,
                hot_window_days: None,
                batch_interval_secs: None,
                strip_telemetry: None,
                strip_encrypted_content: None,
                shard_catalog: None,
            })
            .await
            .unwrap()
            .success
    );
    assert!(
        client
            .memory_status(ServerMemoryStatusPayload::default())
            .await
            .unwrap()
            .success
    );
    assert!(
        client
            .memory_search(ServerMemorySearchPayload::default())
            .await
            .unwrap()
            .success
    );
    assert!(
        client
            .memory_retrieve(ServerMemoryRetrievePayload::default())
            .await
            .unwrap()
            .success
    );
    assert!(
        client
            .memory_record_stage(ServerMemoryRecordStagePayload {
                agent_id: "agent-a".into(),
                record: sample_record.clone(),
            })
            .await
            .unwrap()
            .success
    );
    assert!(
        client
            .memory_record_promote(ServerMemoryRecordPromotePayload {
                agent_id: "agent-a".into(),
                record: sample_record,
                verify_provenance: false,
            })
            .await
            .unwrap()
            .success
    );
    assert!(
        client
            .memory_record_resolve(ServerMemoryRecordResolvePayload {
                agent_id: "agent-a".into(),
                claim_key: "pref:lang".into(),
                scope: MemoryRecordScope::Project,
                project_id: Some("proj-1".into()),
                new_memory_id: "mem-2".into(),
                kind: MemoryRecordKind::Preference,
                title: None,
                tags: Vec::new(),
                provenance: Vec::new(),
                body_md: "Resolved".into(),
            })
            .await
            .unwrap()
            .success
    );
    assert!(
        client
            .memory_record_retract(ServerMemoryRecordRetractPayload {
                agent_id: "agent-a".into(),
                project_id: Some("proj-1".into()),
                memory_id: "mem-2".into(),
                reason: "obsolete".into(),
                retracted_by: "op".into(),
                purge_scheduled_at: None,
                scrub_body: true,
            })
            .await
            .unwrap()
            .success
    );

    server.await.unwrap();
}
