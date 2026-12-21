//! Attach lifecycle state machine and positive receipt verification (`#4695` Phase 2).
//!
//! Both P2P and Relay enter interactive terminal state **only** after a
//! matching, positive Agent attach receipt is validated. Frames that arrive
//! before the receipt (such as bootstrap output or control-changed notices) are
//! retained in order inside a bounded pre-receipt buffer; rejection, timeout,
//! buffer overflow, malformed payloads, or wrong session identity fail closed.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use nession_protocol::contracts::session::v1::ClientAttachResponse;
use nession_protocol::Message;
use serde_json::Value;

use crate::terminal::raw::TerminalTransport;

/// Maximum frames buffered before a positive attach receipt arrives.
pub const PRE_RECEIPT_MAX_FRAMES: usize = 256;
/// Maximum total bytes buffered before a positive attach receipt arrives.
pub const PRE_RECEIPT_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Maximum time to wait for a P2P `agent.attach` positive receipt.
pub const P2P_ATTACH_RECEIPT_TIMEOUT: Duration = Duration::from_secs(15);

/// Control role reported by the Agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlRole {
    Controller,
    Observer,
}

impl ControlRole {
    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw {
            Some("controller") => Some(Self::Controller),
            Some("observer") => Some(Self::Observer),
            _ => None,
        }
    }
}

/// Explicit CLI terminal runtime lifecycle state (`#4695` Phase 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachState {
    Resolving,
    Connecting,
    Authenticating,
    AwaitAttach,
    Initializing,
    Active(ControlRole),
    Reconnecting,
    Resynchronizing,
    Detaching,
    Ended,
    Failed(String),
}

/// Verified positive attach receipt produced by either P2P `agent.attach` (`ok`)
/// or Relay `server.session.relay.ready`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachReceipt {
    pub session_name: String,
    pub subscriber_generation: Option<u64>,
    pub stream_epoch: Option<u64>,
    pub stream_cursor: Option<u64>,
    pub control_role: Option<ControlRole>,
    pub control_generation: Option<u64>,
    pub controller_client_id: Option<String>,
    pub controller_subscription_id: Option<String>,
    pub input_epoch: Option<u64>,
    pub input_applied_through: Option<u64>,
    pub terminal_cols: Option<u16>,
    pub terminal_capabilities: Vec<String>,
}

/// Result of a confirmed P2P `agent.attach` handshake.
pub struct ConfirmedP2pAttach {
    pub receipt: AttachReceipt,
    /// Ordered frames received before the positive attach receipt; must be
    /// replayed ahead of subsequent socket reads.
    pub pre_receipt_frames: Vec<String>,
}

/// Send `agent.attach` with an explicit fresh bootstrap request and await the
/// correlated positive `ok` receipt.
///
/// Fails closed on:
/// - refusal (`error` frame),
/// - wrong `session_name` identity,
/// - malformed JSON or unexpected reply type,
/// - timeout or transport EOF/error,
/// - pre-receipt buffer overflow.
pub async fn confirm_p2p_attach<T: TerminalTransport>(
    transport: &mut T,
    session_name: &str,
    cols: u16,
    rows: u16,
    subscription_id: &str,
    timeout: Duration,
) -> Result<ConfirmedP2pAttach> {
    let mut attach_msg = nession_client::attach_frame_with_options(
        session_name,
        cols,
        rows,
        Some(true),
        Some(true),
        Some(subscription_id.to_string()),
    );
    let request_id = format!("cli-attach-{}", uuid::Uuid::new_v4());
    attach_msg.id = request_id.clone();

    let encoded = serde_json::to_string(&attach_msg).context("serialize agent.attach frame")?;
    transport
        .send_text(encoded)
        .await
        .context("send agent.attach frame")?;

    let deadline = tokio::time::Instant::now() + timeout;
    let mut pre_receipt_frames: Vec<String> = Vec::new();
    let mut buffered_bytes: usize = 0;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            bail!(
                "P2P attach to session '{session_name}' timed out after {timeout:?} without a positive Agent receipt"
            );
        }

        let frame = match tokio::time::timeout(remaining, transport.recv_text()).await {
            Err(_) => {
                bail!(
                    "P2P attach to session '{session_name}' timed out after {timeout:?} without a positive Agent receipt"
                );
            }
            Ok(Err(err)) => {
                return Err(err).context("transport error while awaiting P2P attach receipt");
            }
            Ok(Ok(None)) => {
                bail!(
                    "P2P transport closed before Agent confirmed attach to session '{session_name}'"
                );
            }
            Ok(Ok(Some(text))) => text,
        };

        let envelope: Message<Value> = serde_json::from_str(&frame)
            .context("malformed JSON frame received while awaiting P2P attach receipt")?;

        if envelope.id == request_id {
            match envelope.msg_type.as_str() {
                "ok" => {
                    let reply: ClientAttachResponse = serde_json::from_value(envelope.payload)
                        .context("malformed agent.attach positive receipt payload")?;
                    if reply.session_name != session_name {
                        bail!(
                            "P2P attach receipt named session '{}' instead of expected '{}'",
                            reply.session_name,
                            session_name
                        );
                    }
                    let receipt = AttachReceipt {
                        session_name: reply.session_name,
                        subscriber_generation: reply.subscriber_generation,
                        stream_epoch: reply.stream_epoch,
                        stream_cursor: reply.stream_cursor,
                        control_role: ControlRole::parse(reply.control_role.as_deref()),
                        control_generation: reply.control_generation,
                        controller_client_id: reply.controller_client_id,
                        controller_subscription_id: reply.controller_subscription_id,
                        input_epoch: reply.input_epoch,
                        input_applied_through: reply.input_applied_through,
                        terminal_cols: reply.terminal_cols,
                        terminal_capabilities: reply.terminal_capabilities.unwrap_or_default(),
                    };
                    return Ok(ConfirmedP2pAttach {
                        receipt,
                        pre_receipt_frames,
                    });
                }
                "error" => {
                    let message = envelope
                        .payload
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("agent refused attach");
                    bail!("Agent refused P2P attach to session '{session_name}': {message}");
                }
                other => {
                    bail!(
                        "unexpected reply type '{other}' for P2P attach to session '{session_name}'"
                    );
                }
            }
        }

        // Ordered pre-receipt frame (e.g., bootstrap output or control-changed):
        // retain within strict bounds.
        if pre_receipt_frames.len() >= PRE_RECEIPT_MAX_FRAMES
            || buffered_bytes + frame.len() > PRE_RECEIPT_MAX_BYTES
        {
            bail!(
                "pre-receipt buffer overflow ({} frames, {} bytes) before Agent confirmed attach to '{session_name}'",
                pre_receipt_frames.len(),
                buffered_bytes
            );
        }
        buffered_bytes += frame.len();
        pre_receipt_frames.push(frame);
    }
}

/// Validate the Server's `server.session.relay.ready` receipt payload.
pub fn validate_relay_receipt(
    expected_session_name: &str,
    payload: &Value,
) -> Result<AttachReceipt> {
    let session_name = payload
        .get("session_name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("relay receipt missing session_name"))?;
    if session_name != expected_session_name {
        bail!(
            "relay attach receipt named session '{session_name}' instead of expected '{expected_session_name}'"
        );
    }

    let subscriber_generation = payload
        .get("subscriber_generation")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0)
        .ok_or_else(|| anyhow::anyhow!("relay receipt missing valid subscriber_generation"))?;
    let stream_epoch = payload
        .get("stream_epoch")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0)
        .ok_or_else(|| anyhow::anyhow!("relay receipt missing valid stream_epoch"))?;

    let terminal_capabilities = payload
        .get("terminal_capabilities")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    Ok(AttachReceipt {
        session_name: session_name.to_string(),
        subscriber_generation: Some(subscriber_generation),
        stream_epoch: Some(stream_epoch),
        stream_cursor: payload.get("stream_cursor").and_then(Value::as_u64),
        control_role: ControlRole::parse(payload.get("control_role").and_then(Value::as_str)),
        control_generation: payload.get("control_generation").and_then(Value::as_u64),
        controller_client_id: payload
            .get("controller_client_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        controller_subscription_id: payload
            .get("controller_subscription_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        input_epoch: payload.get("input_epoch").and_then(Value::as_u64),
        input_applied_through: payload.get("input_applied_through").and_then(Value::as_u64),
        terminal_cols: payload
            .get("terminal_cols")
            .and_then(Value::as_u64)
            .and_then(|v| u16::try_from(v).ok()),
        terminal_capabilities,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::sync::mpsc;

    struct ScriptedTransport {
        sent: mpsc::UnboundedSender<String>,
        recv: mpsc::UnboundedReceiver<String>,
    }

    #[async_trait::async_trait]
    impl TerminalTransport for ScriptedTransport {
        async fn send_text(&mut self, text: String) -> Result<()> {
            self.sent
                .send(text)
                .map_err(|_| anyhow::anyhow!("send closed"))
        }
        async fn recv_text(&mut self) -> Result<Option<String>> {
            Ok(self.recv.recv().await)
        }
    }

    #[tokio::test]
    async fn p2p_attach_preserves_pre_receipt_frames_and_requires_matching_session() {
        let (sent_tx, mut sent_rx) = mpsc::unbounded_channel();
        let (recv_tx, recv_rx) = mpsc::unbounded_channel();
        let mut transport = ScriptedTransport {
            sent: sent_tx,
            recv: recv_rx,
        };

        let peer = tokio::spawn(async move {
            let attach_raw = sent_rx.recv().await.expect("attach sent");
            let attach: Message<Value> = serde_json::from_str(&attach_raw).unwrap();
            assert_eq!(attach.msg_type, "agent.attach");
            assert_eq!(attach.payload["needs_bootstrap"], json!(true));
            assert_eq!(attach.payload["size_known"], json!(true));
            assert_eq!(attach.payload["subscription_id"], json!("sub-1"));

            // Send a bootstrap frame BEFORE the correlated ok receipt.
            let pre = Message::new(
                "agent.terminal.output",
                "out-1",
                0,
                json!({ "session_name": "work", "data": "aGk=" }),
            );
            recv_tx.send(serde_json::to_string(&pre).unwrap()).unwrap();

            let ok = Message::new(
                "ok",
                attach.id,
                0,
                json!({
                    "session_name": "work",
                    "subscriber_generation": 7,
                    "stream_epoch": 3,
                    "control_role": "controller",
                    "control_generation": 1,
                    "terminal_cols": 120
                }),
            );
            recv_tx.send(serde_json::to_string(&ok).unwrap()).unwrap();
        });

        let confirmed = confirm_p2p_attach(
            &mut transport,
            "work",
            120,
            40,
            "sub-1",
            Duration::from_secs(2),
        )
        .await
        .expect("positive receipt");
        peer.await.unwrap();

        assert_eq!(confirmed.receipt.session_name, "work");
        assert_eq!(confirmed.receipt.subscriber_generation, Some(7));
        assert_eq!(confirmed.receipt.stream_epoch, Some(3));
        assert_eq!(
            confirmed.receipt.control_role,
            Some(ControlRole::Controller)
        );
        assert_eq!(confirmed.receipt.terminal_cols, Some(120));
        assert_eq!(confirmed.pre_receipt_frames.len(), 1);
    }

    #[tokio::test]
    async fn p2p_attach_fails_closed_on_wrong_session_or_refusal_or_timeout() {
        // Wrong session name
        let (sent_tx, mut sent_rx) = mpsc::unbounded_channel();
        let (recv_tx, recv_rx) = mpsc::unbounded_channel();
        let mut t1 = ScriptedTransport {
            sent: sent_tx,
            recv: recv_rx,
        };
        tokio::spawn(async move {
            let attach: Message<Value> =
                serde_json::from_str(&sent_rx.recv().await.unwrap()).unwrap();
            let ok = Message::new("ok", attach.id, 0, json!({ "session_name": "other" }));
            let _ = recv_tx.send(serde_json::to_string(&ok).unwrap());
        });
        let err = confirm_p2p_attach(&mut t1, "work", 80, 24, "sub-1", Duration::from_secs(1))
            .await
            .err()
            .expect("wrong session must fail");
        assert!(err.to_string().contains("instead of expected 'work'"));

        // Refusal
        let (sent_tx, mut sent_rx) = mpsc::unbounded_channel();
        let (recv_tx, recv_rx) = mpsc::unbounded_channel();
        let mut t2 = ScriptedTransport {
            sent: sent_tx,
            recv: recv_rx,
        };
        tokio::spawn(async move {
            let attach: Message<Value> =
                serde_json::from_str(&sent_rx.recv().await.unwrap()).unwrap();
            let err_frame = Message::new(
                "error",
                attach.id,
                0,
                json!({ "message": "session does not exist" }),
            );
            let _ = recv_tx.send(serde_json::to_string(&err_frame).unwrap());
        });
        let err = confirm_p2p_attach(&mut t2, "work", 80, 24, "sub-1", Duration::from_secs(1))
            .await
            .err()
            .expect("refusal must fail");
        assert!(err.to_string().contains("session does not exist"));

        // Timeout
        let (sent_tx, _sent_rx) = mpsc::unbounded_channel();
        let (_recv_tx, recv_rx) = mpsc::unbounded_channel();
        let mut t3 = ScriptedTransport {
            sent: sent_tx,
            recv: recv_rx,
        };
        let err = confirm_p2p_attach(&mut t3, "work", 80, 24, "sub-1", Duration::from_millis(50))
            .await
            .err()
            .expect("timeout must fail");
        assert!(err.to_string().contains("timed out"));
    }

    #[test]
    fn relay_receipt_validation_rejects_wrong_session_and_missing_identity() {
        let valid = json!({
            "session_name": "work",
            "subscriber_generation": 2,
            "stream_epoch": 5,
            "control_role": "observer",
            "control_generation": 9,
            "terminal_cols": 100
        });
        let receipt = validate_relay_receipt("work", &valid).expect("valid receipt");
        assert_eq!(receipt.subscriber_generation, Some(2));
        assert_eq!(receipt.stream_epoch, Some(5));
        assert_eq!(receipt.control_role, Some(ControlRole::Observer));
        assert_eq!(receipt.terminal_cols, Some(100));

        assert!(validate_relay_receipt("other", &valid).is_err());
        assert!(validate_relay_receipt("work", &json!({ "session_name": "work" })).is_err());
    }
}
