//! `nession sessions attach` — resolve a route and run the terminal.
//!
//! Route selection (auto P2P candidate failover, then relay), credential
//! guarding and the relay begin all live here; the shared `nession-client`
//! boundary stays the transport owner.

use crate::connection::connect_with_scoped_session_id;
use std::time::Duration;

use anyhow::{Context, Result};
use nession_client::{AttachMode, ClientConnection, RelayBeginOptions, RelayBeginReceiptOutcome};
use nession_protocol::contracts::session::v1::{
    decode_session_id, scoped_session_capability_refusal_message, ClientSessionAttachReply,
    DecodedSessionId, CAPABILITY_SCOPED_SESSION_ID, SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
};

use crate::terminal::attach::{
    confirm_p2p_attach, validate_relay_receipt, AttachReceipt, AttachState,
    P2P_ATTACH_RECEIPT_TIMEOUT, PRE_RECEIPT_MAX_BYTES, PRE_RECEIPT_MAX_FRAMES,
};
use crate::terminal::escape::{InputFilter, LocalEscapeAction};
use crate::terminal::input_queue::{InputReconcileOutcome, PendingInputQueue};
use crate::terminal::io::{BoundedStdoutWriter, RawInputEvent, RawInputReader};
use crate::terminal::raw::{ExitReason, SessionLegConfig, TerminalTransport};
use crate::terminal::reconnect::{PinnedAttachContext, ReconnectPolicy};
use crate::terminal::tty::{RawTerminal, TtySize};

/// How the CLI chooses a route to the Agent (`#2811`).
///
/// The contract documents `"auto"` as resolved **by the client** — it asks for
/// `p2p` and falls back to `relay` — so this policy lives here rather than on
/// the wire. `nession-client` keeps only the two wire modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachPolicy {
    /// Try the Server's P2P candidates in order, then a fresh Server relay
    /// attach. The default.
    Auto,
    /// Only the advertised P2P candidates. Never switches to relay.
    P2p,
    /// Only the Server relay. This process dials no Agent address.
    Relay,
}

impl AttachPolicy {
    fn parse(force_mode: Option<&str>) -> Result<Self> {
        match force_mode {
            None | Some("auto") => Ok(Self::Auto),
            Some("p2p") => Ok(Self::P2p),
            Some("relay") => Ok(Self::Relay),
            Some(other) => {
                anyhow::bail!("Invalid mode '{other}'. Use 'auto' (default), 'p2p', or 'relay'.")
            }
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::P2p => "p2p",
            Self::Relay => "relay",
        }
    }
}

/// A confirmed transport to the Session, plus the route it came from.
pub struct AttachRoute {
    pub transport: crate::terminal::raw::WebSocketTransport,
    pub session_name: String,
    /// True when the Server is proxying the terminal.
    pub relay: bool,
    /// The Agent address a P2P route dialled, or `"relay"`.
    pub route: String,
    /// Verified positive attach receipt when already confirmed during route
    /// establishment (Relay confirms via `server.session.relay.ready`; P2P
    /// confirms on `agent.attach` in `attach_and_run`).
    pub receipt: Option<AttachReceipt>,
    /// Stable per-attach subscription identity used for ControlLease & receipt correlation.
    pub subscription_id: String,
}

/// How long one advertised P2P candidate may take to accept a WebSocket.
///
/// A dial against a blackholed endpoint otherwise waits out the operating
/// system's TCP timeout, which is tens of seconds per candidate. A failed
/// candidate must not consume the operation's whole budget.
const P2P_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Replace the scoped credential a failed dial carried.
///
/// A `ClientError::Connect` names the URL it dialled, and that URL carries the
/// Server-issued credential in its query (#1013). The credential is short-lived
/// and scoped, but it is still the thing that authorises the attach, and a
/// failure sentence printed to a terminal or captured by CI is not where it
/// belongs. The endpoint and the reason stay: they are what makes the sentence
/// actionable.
fn redact_credential(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    const MARKER: &str = "token=";
    while let Some(position) = rest.find(MARKER) {
        let (before, after) = rest.split_at(position + MARKER.len());
        out.push_str(before);
        out.push_str("<redacted>");
        let end = after
            .find(|character: char| {
                !(character.is_ascii_alphanumeric()
                    || character == '%'
                    || character == '-'
                    || character == '_')
            })
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// The session name the attach reply names, falling back to the `agent:name`
/// composite the request already carried.
fn attach_session_name(session_id: &str, reply_name: Option<&str>) -> String {
    reply_name.map(str::to_string).unwrap_or_else(|| {
        if matches!(
            decode_session_id(session_id),
            Ok(DecodedSessionId::Scoped(_))
        ) {
            session_id.to_string()
        } else {
            session_id
                .split(':')
                .nth(1)
                .unwrap_or(session_id)
                .to_string()
        }
    })
}

/// Prefix for an error that followed failed direct routes.
fn p2p_context(p2p_failure: Option<&String>) -> String {
    match p2p_failure {
        Some(reason) => format!("P2P did not reach the agent ({reason}). "),
        None => String::new(),
    }
}

/// Choose and establish the route this attach will use (`#2811`).
///
/// **Auto** asks for a P2P plan, tries every advertised candidate in the
/// Server's order, and only then requests a fresh Server relay attach. The
/// legacy single `agent_address` is the fallback candidate when the modern list
/// is empty. A P2P reply with no Server-issued credential is never dialled:
/// `nession-client`'s one agent-socket constructor requires that credential
/// (#1013), and guessing past its absence would be the credential bypass that
/// boundary exists to prevent.
///
/// **P2P** and **Relay** are forced route families, not preferences: a forced
/// P2P caller gets an actionable error rather than a silent relay switch, and a
/// forced relay caller dials no Agent address itself.
pub async fn resolve_attach_route(
    mut client: ClientConnection,
    session_id: &str,
    policy: AttachPolicy,
    cols: u16,
    rows: u16,
) -> Result<AttachRoute> {
    let is_scoped = matches!(
        decode_session_id(session_id),
        Ok(DecodedSessionId::Scoped(_))
    );
    if is_scoped && !client.supports_scoped_session_id() {
        anyhow::bail!(
            "{}: {}",
            SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
            scoped_session_capability_refusal_message(session_id)
        );
    }
    if policy == AttachPolicy::Relay {
        return enter_relay(client, session_id, cols, rows, None).await;
    }

    // Request attach. The reply is the contract's, not a narrowed copy: it
    // carries `addresses` (the modern list) beside the legacy single
    // `agent_address`, and the consumer this replaces read only the legacy one —
    // which is why it could not reach an agent advertised solely over TLS.
    let attach = client
        .request_attach(session_id, AttachMode::P2p)
        .await
        .with_context(|| "Failed to attach to session")?;

    // The reply is a union, so a refusal cannot be mistaken for an attach plan
    // with missing fields. Nothing is lost by matching: a refusal carries no
    // mode, no address and no name, so there was never anything to proceed
    // with. Auto does not retry relay after a delivered refusal: the Server
    // checks the Session and Agent before it chooses a mode, so its sentence
    // would be the same one and is the thing worth handing on.
    let attach = match attach {
        ClientSessionAttachReply::Attached(attach) => attach,
        ClientSessionAttachReply::Refused(refusal) => {
            anyhow::bail!("Attach request failed: {}", refusal.message)
        }
    };
    let session_name = attach_session_name(session_id, attach.session_name.as_deref());

    if attach.mode == "relay" {
        // A Server that answers a P2P request with the relay route is offering
        // the only route it has. Forced P2P asked not to take it.
        if policy == AttachPolicy::P2p {
            anyhow::bail!(
                "The server answered a P2P attach request with relay mode; \
                 re-run without --mode p2p to allow the relay route."
            );
        }
        return enter_relay(client, session_id, cols, rows, None).await;
    }

    // The Server's order is the order the Server ranked these in; the CLI does
    // not re-rank them. A malformed URL is still a candidate: it fails its own
    // dial and the next one is tried, which is the same rule as an unreachable
    // endpoint.
    let mut candidates: Vec<String> = attach
        .addresses
        .iter()
        .map(|probed| probed.address.url.trim().to_string())
        .filter(|url| !url.is_empty())
        .collect();
    if candidates.is_empty() {
        if let Some(legacy) = attach.agent_address.as_deref() {
            let legacy = legacy.trim();
            if !legacy.is_empty() {
                candidates.push(legacy.to_string());
            }
        }
    }

    let p2p_failure = match attach
        .agent_token
        .as_ref()
        .map(nession_protocol::RedactedToken::as_str)
    {
        // Required rather than defaulted: the Server resolved this Agent's
        // durable token, so a P2P reply without one is a disagreement worth
        // naming rather than a connection to attempt.
        None => Some(
            "the server's P2P attach reply carried no Agent token, so no Agent was dialled"
                .to_string(),
        ),
        Some(_) if candidates.is_empty() => {
            Some("the server's P2P attach reply named no agent address to connect to".to_string())
        }
        Some(agent_token) => {
            let mut failures = Vec::new();
            for url in &candidates {
                println!("Connecting to agent at {url} (P2P mode)...");
                // Through the boundary's one agent-socket constructor, not
                // `open_ws`. That is the seam #1013 exists for: one
                // constructor is one signature to change, rather than a
                // search for every place a socket was opened.
                match tokio::time::timeout(
                    P2P_CONNECT_TIMEOUT,
                    nession_client::P2pConnection::connect_with_capabilities(
                        url,
                        agent_token,
                        vec![CAPABILITY_SCOPED_SESSION_ID.to_string()],
                    ),
                )
                .await
                {
                    Ok(Ok(connection)) => {
                        if is_scoped && !connection.supports_scoped_session_id() {
                            let reason = format!(
                                "{SCOPED_SESSION_CAPABILITY_REQUIRED_CODE}: {}",
                                scoped_session_capability_refusal_message(session_id)
                            );
                            println!("  ...failed: {reason}");
                            failures.push(format!("{url}: {reason}"));
                            continue;
                        }
                        return Ok(AttachRoute {
                            transport: crate::terminal::raw::WebSocketTransport::new(
                                connection.into_stream(),
                            ),
                            session_name,
                            relay: false,
                            route: url.clone(),
                            receipt: None,
                            subscription_id: format!("cli-{}", uuid::Uuid::new_v4()),
                        });
                    }
                    Ok(Err(error)) => {
                        let reason = redact_credential(&error.to_string());
                        println!("  ...failed: {reason}");
                        failures.push(format!("{url}: {reason}"));
                    }
                    Err(_) => {
                        let reason = format!("timed out after {}s", P2P_CONNECT_TIMEOUT.as_secs());
                        println!("  ...failed: {reason}");
                        failures.push(format!("{url}: {reason}"));
                    }
                }
            }
            Some(format!(
                "no advertised P2P candidate answered; tried {}: {}",
                candidates.len(),
                failures.join("; ")
            ))
        }
    };

    match policy {
        AttachPolicy::P2p => {
            let reason = p2p_failure.unwrap_or_else(|| "P2P is unavailable".to_string());
            anyhow::bail!(
                "Could not attach to session '{session_id}' over P2P: {reason}. \
                 Use --mode auto (or omit --mode) to allow a relay fallback."
            );
        }
        AttachPolicy::Auto => enter_relay(client, session_id, cols, rows, p2p_failure).await,
        AttachPolicy::Relay => unreachable!("handled above"),
    }
}

/// Establish the Server relay route after a relay attach and a begin.
///
/// The Server, not this process, dials the Agent and sends `agent.attach`, so
/// the returned transport must **not** send `agent.attach` again. `relay_begin`
/// confirms the Server's relay attach receipt before this returns; a refusal or
/// a closed socket becomes an error that also names the failed direct routes.
async fn enter_relay(
    mut client: ClientConnection,
    session_id: &str,
    cols: u16,
    rows: u16,
    p2p_failure: Option<String>,
) -> Result<AttachRoute> {
    println!("Requesting a relay attach for session '{session_id}'...");
    let reply = client
        .request_attach(session_id, AttachMode::Relay)
        .await
        .with_context(|| "Failed to request a relay attach")?;
    let attach = match reply {
        ClientSessionAttachReply::Attached(attach) => attach,
        ClientSessionAttachReply::Refused(refusal) => {
            anyhow::bail!(
                "{}Relay attach failed: {}",
                p2p_context(p2p_failure.as_ref()),
                refusal.message
            )
        }
    };
    if attach.mode != "relay" {
        anyhow::bail!(
            "{}The server answered a relay attach request with mode '{}'.",
            p2p_context(p2p_failure.as_ref()),
            attach.mode
        );
    }
    let session_name = attach_session_name(session_id, attach.session_name.as_deref());
    println!("Using relay mode (server proxies I/O)...");

    let subscription_id = format!("cli-{}", uuid::Uuid::new_v4());
    // `size_known: Some(true)` because this is a measurement of the terminal
    // the process is running in, and `needs_bootstrap: Some(true)` because a
    // fresh CLI process has no prior terminal buffer (#4695 Phase 2).
    let outcome = client
        .relay_begin_with_options(
            session_id,
            RelayBeginOptions {
                cols,
                rows,
                size_known: Some(true),
                needs_bootstrap: Some(true),
                subscription_id: Some(subscription_id.clone()),
                timeout: P2P_ATTACH_RECEIPT_TIMEOUT,
                max_buffered_frames: PRE_RECEIPT_MAX_FRAMES,
                max_buffered_bytes: PRE_RECEIPT_MAX_BYTES,
            },
        )
        .await
        .with_context(|| {
            format!(
                "{}The relay did not start",
                p2p_context(p2p_failure.as_ref())
            )
        })?;
    let (buffered, receipt) = match outcome {
        RelayBeginReceiptOutcome::Ready {
            buffered,
            receipt_payload,
        } => {
            let receipt =
                validate_relay_receipt(&session_name, &receipt_payload).with_context(|| {
                    format!(
                        "{}Relay attach receipt failed validation",
                        p2p_context(p2p_failure.as_ref())
                    )
                })?;
            (buffered, receipt)
        }
        RelayBeginReceiptOutcome::Unconfirmed { .. } => {
            anyhow::bail!(
                "{}Relay attach timed out without a positive confirmation receipt from the server/agent",
                p2p_context(p2p_failure.as_ref())
            )
        }
        RelayBeginReceiptOutcome::BufferOverflow { frames, bytes } => {
            anyhow::bail!(
                "{}Relay pre-receipt buffer overflow ({frames} frames, {bytes} bytes) before confirmation",
                p2p_context(p2p_failure.as_ref())
            )
        }
        RelayBeginReceiptOutcome::Refused { message } => {
            anyhow::bail!(
                "{}Relay attach failed: {message}",
                p2p_context(p2p_failure.as_ref())
            )
        }
    };

    Ok(AttachRoute {
        // The server relays on the connection this request was just answered
        // on, so the socket it was answered on *is* the transport. Frames the
        // Server forwarded before its receipt are the session's first screen
        // and are replayed ahead of the socket.
        transport: crate::terminal::raw::WebSocketTransport::with_pending(
            client.into_relay_transport(),
            buffered,
        ),
        session_name,
        relay: true,
        route: "relay".to_string(),
        receipt: Some(receipt),
        subscription_id,
    })
}

/// Attach to a remote tmux session.
///
/// Connects to the Server, resolves a route under `force_mode`'s policy, and
/// then forwards terminal I/O bidirectionally until the session ends or the
/// user detaches. The default policy is [`AttachPolicy::Auto`] (#2811).
///
/// # Arguments
///
/// * `server_url` - URL of the nession server
/// * `auth_token` - Authentication token
/// * `session_id` - Session ID in format "agent_id:session_name"
/// * `force_mode` - Optional mode override ("auto", "p2p" or "relay")
pub async fn run(
    server_url: &str,
    auth_token: &str,
    session_id: &str,
    force_mode: Option<&str>,
) -> Result<()> {
    let policy = AttachPolicy::parse(force_mode)?;

    // Measured once: the P2P attach frame and the relay begin both state the
    // terminal this process is running in.
    let (cols, rows) = crate::terminal::raw::RawTerminal::size()?;
    let size = TtySize::validate(cols, rows)?;

    let mut _state = AttachState::Resolving;
    let client = connect_with_scoped_session_id(server_url, auth_token).await?;
    println!(
        "Requesting to attach to session '{session_id}' (mode: {})...",
        policy.as_str()
    );
    let _state = AttachState::Connecting;
    let route = resolve_attach_route(client, session_id, policy, size.cols, size.rows).await?;
    if !route.relay {
        println!("Using P2P route {}.", route.route);
    }
    let pinned = PinnedAttachContext {
        server_url: server_url.to_string(),
        auth_token: auth_token.to_string(),
        session_id: session_id.to_string(),
        session_name: route.session_name.clone(),
        subscription_id: route.subscription_id.clone(),
    };
    attach_and_run(route, pinned, policy, size.cols, size.rows).await
}

/// Confirm `agent.attach` on a P2P transport (Relay already confirmed via
/// `server.session.relay.ready`).
async fn confirm_route_receipt(
    route: &mut AttachRoute,
    cols: u16,
    rows: u16,
) -> Result<AttachReceipt> {
    if route.relay {
        route
            .receipt
            .take()
            .ok_or_else(|| anyhow::anyhow!("relay route missing verified positive attach receipt"))
    } else {
        let confirmed = confirm_p2p_attach(
            &mut route.transport,
            &route.session_name,
            cols,
            rows,
            &route.subscription_id,
            P2P_ATTACH_RECEIPT_TIMEOUT,
        )
        .await?;
        if !confirmed.pre_receipt_frames.is_empty() {
            route
                .transport
                .prepend_pending(confirmed.pre_receipt_frames);
        }
        Ok(confirmed.receipt)
    }
}

/// Wait for `delay` while allowing immediate user detach (`~.`) or termination signal.
async fn cancellable_backoff(
    delay: Duration,
    input: &mut RawInputReader,
    filter: &mut InputFilter,
) -> Option<ExitReason> {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);

    #[cfg(unix)]
    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    #[cfg(unix)]
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).ok();
    #[cfg(unix)]
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();

    loop {
        tokio::select! {
            biased;
            () = &mut sleep => return None,
            event = input.recv() => {
                match event {
                    Some(RawInputEvent::Bytes(bytes)) => {
                        let out = filter.feed(&bytes);
                        if out.action == Some(LocalEscapeAction::Detach) {
                            return Some(ExitReason::UserDetach);
                        }
                    }
                    Some(RawInputEvent::Eof) | None => return Some(ExitReason::StdinEof),
                    Some(RawInputEvent::Error(_)) => return Some(ExitReason::StdinEof),
                }
            }
            _ = async {
                #[cfg(unix)]
                if let Some(s) = sigterm.as_mut() { s.recv().await; } else { std::future::pending::<()>().await; }
                #[cfg(not(unix))]
                std::future::pending::<()>().await;
            } => return Some(ExitReason::Signal("SIGTERM")),
            _ = async {
                #[cfg(unix)]
                if let Some(s) = sigint.as_mut() { s.recv().await; } else { std::future::pending::<()>().await; }
                #[cfg(not(unix))]
                std::future::pending::<()>().await;
            } => return Some(ExitReason::Signal("SIGINT")),
            _ = async {
                #[cfg(unix)]
                if let Some(s) = sighup.as_mut() { s.recv().await; } else { std::future::pending::<()>().await; }
                #[cfg(not(unix))]
                std::future::pending::<()>().await;
            } => return Some(ExitReason::Signal("SIGHUP")),
        }
    }
}

/// Confirm `agent.attach` on a P2P transport (Relay already confirmed via
/// `server.session.relay.ready`) and run the terminal with Phase 3–5 control,
/// stream/input reconciliation, and bounded reconnect until detach or failure.
async fn attach_and_run(
    mut route: AttachRoute,
    pinned: PinnedAttachContext,
    policy: AttachPolicy,
    cols: u16,
    rows: u16,
) -> Result<()> {
    let session_name = pinned.session_name.clone();
    let mut receipt = confirm_route_receipt(&mut route, cols, rows).await?;

    // Only print attached AFTER positive receipt verification (#4695 Phase 2).
    if route.relay {
        println!(
            "Attached to session '{session_name}' via relay. Detach with Enter then ~. (~~ for literal ~, ~c to take control)."
        );
    } else {
        println!(
            "Attached to session '{session_name}'. Detach with Enter then ~. (~~ for literal ~, ~c to take control)."
        );
    }

    let reconnect_policy = ReconnectPolicy::default();
    let mut raw = RawTerminal::enter()?;
    let mut input = RawInputReader::start_stdin().context("start terminal input reader")?;
    let mut stdout = BoundedStdoutWriter::start_stdout().context("start bounded stdout writer")?;
    let mut input_queue = PendingInputQueue::new(
        session_name.clone(),
        receipt.input_epoch,
        receipt.input_applied_through,
        receipt.control_generation,
    );

    let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let mut is_reconnect = false;
    let mut current_transport = route.transport;
    let final_reason: Result<ExitReason>;

    loop {
        let (cur_cols, cur_rows) = RawTerminal::size().unwrap_or((cols, rows));
        let mut session = crate::terminal::TerminalSession::new(
            session_name.clone(),
            current_transport,
            cancel_rx.clone(),
        );
        let leg_result = session
            .run_leg(
                &mut input,
                &mut stdout,
                &mut input_queue,
                SessionLegConfig {
                    subscription_id: pinned.subscription_id.clone(),
                    receipt: receipt.clone(),
                    local_cols: cur_cols,
                    local_rows: cur_rows,
                    is_reconnect,
                    reconnect_policy,
                },
            )
            .await;

        let disconnect_reason = match leg_result {
            Ok(ExitReason::TransportLost(r)) | Ok(ExitReason::ReattachRequired(r)) => r,
            other => {
                final_reason = other;
                break;
            }
        };

        // Phase 5: Bounded, cancellable reconnect using the pinned connection context.
        let mut recovered = None;
        let mut cancel_filter = InputFilter::new(true);
        let mut cancelled_during_recovery = None;

        for attempt in 1..=reconnect_policy.max_attempts {
            let delay = reconnect_policy.backoff_for_attempt(attempt);
            let _ = stdout
                .write(
                    format!(
                        "\r\n[nession] Connection lost ({disconnect_reason}). Reconnecting ({attempt}/{}) in {:?}... (Enter then ~. to detach)\r\n",
                        reconnect_policy.max_attempts, delay
                    )
                    .into_bytes(),
                )
                .await;

            if let Some(reason) = cancellable_backoff(delay, &mut input, &mut cancel_filter).await {
                cancelled_during_recovery = Some(reason);
                break;
            }

            let (m_cols, m_rows) = RawTerminal::size().unwrap_or((cols, rows));
            let client = match connect_with_scoped_session_id(
                &pinned.server_url,
                &pinned.auth_token,
            )
            .await
            {
                Ok(c) => c,
                Err(err) => {
                    let _ = stdout
                        .write(
                            format!("[nession] Reconnect attempt {attempt} failed: {err}\r\n")
                                .into_bytes(),
                        )
                        .await;
                    continue;
                }
            };
            let mut next_route = match resolve_attach_route(
                client,
                &pinned.session_id,
                policy,
                m_cols,
                m_rows,
            )
            .await
            {
                Ok(r) => r,
                Err(err) => {
                    let _ = stdout
                        .write(
                            format!(
                                "[nession] Reconnect route attempt {attempt} failed: {err}\r\n"
                            )
                            .into_bytes(),
                        )
                        .await;
                    continue;
                }
            };
            // Keep our pinned subscription identity across passive reconnects.
            next_route.subscription_id = pinned.subscription_id.clone();

            let next_receipt = match confirm_route_receipt(&mut next_route, m_cols, m_rows).await {
                Ok(r) => r,
                Err(err) => {
                    let _ = stdout
                        .write(
                            format!(
                                "[nession] Reconnect receipt attempt {attempt} failed: {err}\r\n"
                            )
                            .into_bytes(),
                        )
                        .await;
                    continue;
                }
            };

            // Refuse silent attach to a different Session identity.
            if next_receipt.session_name != pinned.session_name {
                let _ = stdout
                    .write(
                        format!(
                            "[nession] Refusing reconnect: server returned session '{}' instead of pinned '{}'\r\n",
                            next_receipt.session_name, pinned.session_name
                        )
                        .into_bytes(),
                    )
                    .await;
                break;
            }

            // Reconcile pending input (#1307) on the same proven identity before resuming.
            match input_queue.reconcile_after_reconnect(
                true,
                next_receipt.input_epoch,
                next_receipt.input_applied_through,
                next_receipt.control_generation,
                std::time::Instant::now(),
            ) {
                InputReconcileOutcome::Clean { .. } => {}
                InputReconcileOutcome::Resend { frames, .. } => {
                    for frame in frames {
                        let _ = next_route.transport.send_text(frame).await;
                    }
                }
                InputReconcileOutcome::UncertainDropped { reason, .. } => {
                    let _ = stdout
                        .write(format!("[nession] {reason}\r\n").into_bytes())
                        .await;
                }
            }

            recovered = Some((next_route.transport, next_receipt));
            break;
        }

        if let Some(reason) = cancelled_during_recovery {
            final_reason = Ok(reason);
            break;
        }

        match recovered {
            Some((next_transport, next_receipt)) => {
                current_transport = next_transport;
                receipt = next_receipt;
                is_reconnect = true;
                let _ = stdout
                    .write(b"[nession] Reconnected (passive; use Enter then ~c to take control if observer).\r\n".to_vec())
                    .await;
            }
            None => {
                final_reason = Err(anyhow::anyhow!(
                    "session '{session_name}' lost connection ({disconnect_reason}) and reconnect failed after {} attempts",
                    reconnect_policy.max_attempts
                ));
                break;
            }
        }
    }

    // Stop workers BEFORE restoring local TTY.
    input.shutdown();
    stdout.shutdown();
    raw.deactivate();

    let reason = final_reason?;
    match reason {
        ExitReason::UserDetach => println!("\nDetached from session '{session_name}'."),
        ExitReason::TransportLost(r) => {
            println!("\nSession '{session_name}' connection closed ({r}).")
        }
        ExitReason::ReattachRequired(r) => {
            println!("\nSession '{session_name}' stopped ({r}).")
        }
        ExitReason::Signal(sig) => println!("\nDetached from session '{session_name}' on {sig}."),
        ExitReason::StdinEof => {
            println!("\nDetached from session '{session_name}' (local stdin EOF).")
        }
        ExitReason::Cancelled => println!("\nDetached from session '{session_name}' (cancelled)."),
    }

    Ok(())
}

/// Source-aligned entry point used by the CLI integration tests.
pub async fn attach_session(
    server_url: &str,
    auth_token: &str,
    session_id: &str,
    force_mode: Option<&str>,
) -> Result<()> {
    run(server_url, auth_token, session_id, force_mode).await
}
