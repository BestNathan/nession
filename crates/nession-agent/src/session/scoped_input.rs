//! Agent-owned literal input for `nession_agent_session_input` (#4860).
//!
//! The Agent is the authority: it resolves the Session's durable incarnation,
//! validates the whole ordered batch before writing a byte, encodes the closed
//! key allowlist against the pane's current terminal modes, and writes only
//! through the Session runtime's authoritative writer under the canonical
//! ControlLease.
//!
//! ## Paths
//!
//! * A runtime already exists (a Web client is attached): join it as a scoped
//!   participant through [`SessionRegistry::begin_scoped`]. A lease held by a
//!   Web controller is refused unless `take_control` asks for the canonical
//!   acquisition, which fences the previous generation exactly as an explicit
//!   Web takeover does.
//! * No runtime exists: attach one at the pane's observed geometry, verify the
//!   same incarnation and pane still answer, and install it as the scoped
//!   runtime ([`SessionRegistry::insert_scoped`]). The runtime lives exactly as
//!   long as this batch; a Web attach that wins the race is joined instead.
//!
//! Either path writes through [`SessionRegistry::write_scoped`], which
//! re-checks the stream incarnation and the lease generation immediately
//! before the backend write. There is no `send-keys` path.
//!
//! ## Delivery
//!
//! `applied` means the bytes were written to the existing PTY; it is never an
//! inference that a command ran or succeeded. A failed write after a proven
//! prefix is `partial`; a failure on the first action is `unknown` when the
//! backend write itself failed, because the OS may have accepted part of it.
//! Nothing is retried blind.

use anyhow::Result;
use uuid::Uuid;

use nession_protocol::contracts::session::v1::{
    is_scoped_session_id, validate_session_input_actions, SessionInputAction, SessionInputDelivery,
    SessionInputKey, SessionInputPayload, SessionInputResponse, SESSION_INPUT_MAX_BYTES,
};

use crate::session::metadata::{classify_session_error, require_instance};
use crate::session::registry::{
    deliver_control_notice, ControlNotice, ScopedInsertRejected, ScopedLease, ScopedLeaseError,
    ScopedWriteError, SessionRegistry,
};
use crate::session::service::{AttachedBackend, SessionService};
use crate::session::tmux_query::{bounded, TMUX_QUERY_TIMEOUT};
use crate::tmux::manager::SessionManager;
use crate::tmux::session::TmuxSession;

/// How many attach/insert rounds a concurrently created runtime gets.
const ACQUIRE_ATTEMPTS: usize = 3;

/// A lease held by another participant and `take_control` was not requested.
#[derive(Debug)]
struct ControlHeld {
    controller_client_id: Option<String>,
    controller_subscription_id: Option<String>,
}

impl std::fmt::Display for ControlHeld {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let holder = self
            .controller_subscription_id
            .as_deref()
            .or(self.controller_client_id.as_deref())
            .unwrap_or("another participant");
        write!(
            formatter,
            "the Session's ControlLease is held by {holder}; pass take_control=true to acquire \
             it, or send input from the controller"
        )
    }
}

impl std::error::Error for ControlHeld {}

/// Write one ordered batch into a Session's active pane.
#[doc(hidden)]
pub async fn send_input(
    tmux: &SessionManager,
    service: &SessionService,
    registry: &SessionRegistry,
    payload: &SessionInputPayload,
) -> Result<SessionInputResponse> {
    validate_session_input_actions(&payload.actions)
        .map_err(|error| anyhow::anyhow!("invalid: {error}"))?;
    if is_scoped_session_id(&payload.name) {
        anyhow::bail!(
            "invalid: this Tool addresses primary Sessions by name; the scoped external \
             Session id cannot be typed into here"
        );
    }

    let operation_id = Uuid::new_v4().to_string();
    let identity = format!("mcp-input:{operation_id}");
    let instance = bounded(
        tmux.session_instance_id(&payload.name),
        "reading the Session's instance identity",
    )
    .await
    .map_err(classify_session_error)?;
    require_instance(&instance, &payload.expected_instance_id)?;

    let acquired = match acquire(tmux, service, registry, payload, &identity).await {
        Ok(acquired) => acquired,
        Err(error) => {
            if let Some(held) = error.downcast_ref::<ControlHeld>() {
                return Ok(receipt(
                    payload,
                    &instance,
                    operation_id,
                    None,
                    SessionInputDelivery::Refused,
                    0,
                    0,
                    Some(("conflict".to_string(), held.to_string())),
                ));
            }
            return Err(error);
        }
    };
    let Acquired { lease, notice } = acquired;
    let generation = lease.generation;
    // Cancellation-safe from this point: the guard releases the participant
    // and any lease this batch acquired even if the request future is dropped.
    let mut guard = LeaseGuard {
        registry,
        lease,
        released: false,
    };
    deliver_control_notice(notice).await;

    // Encode after the lease is established so keys follow the pane's current
    // application-cursor mode, and validate the exact byte bound before the
    // first write.
    let encoded = match encode_actions(&payload.actions, &payload.name, tmux).await {
        Ok(encoded) => encoded,
        Err(error) => {
            guard.release().await;
            return Err(error);
        }
    };

    write_encoded_under_lease(
        tmux,
        registry,
        payload,
        &instance,
        operation_id,
        generation,
        guard,
        encoded,
    )
    .await
}

/// Write one validated multiline/tab-containing prompt as an atomic
/// bracketed-paste frame (`ESC[200~ ... ESC[201~`) followed by explicit submit
/// keys under canonical `ControlLease` arbitration (`#5898`).
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub async fn send_bracketed_paste_and_keys(
    tmux: &SessionManager,
    service: &SessionService,
    registry: &SessionRegistry,
    session_name: &str,
    expected_instance_id: &str,
    normalized_text: &str,
    submit_keys: &[SessionInputKey],
    take_control: bool,
) -> Result<SessionInputResponse> {
    if is_scoped_session_id(session_name) {
        anyhow::bail!(
            "invalid: this Tool addresses primary Sessions by name; the scoped external \
             Session id cannot be typed into here"
        );
    }
    // Fail-closed pre-validation before touching tmux or acquiring any lease.
    let _ = encode_bracketed_paste_chunks(normalized_text, submit_keys, false)?;

    let payload = SessionInputPayload {
        name: session_name.to_string(),
        expected_instance_id: expected_instance_id.to_string(),
        actions: Vec::new(),
        take_control,
    };

    let operation_id = Uuid::new_v4().to_string();
    let identity = format!("mcp-input:{operation_id}");
    let instance = bounded(
        tmux.session_instance_id(&payload.name),
        "reading the Session's instance identity",
    )
    .await
    .map_err(classify_session_error)?;
    require_instance(&instance, &payload.expected_instance_id)?;

    let acquired = match acquire(tmux, service, registry, &payload, &identity).await {
        Ok(acquired) => acquired,
        Err(error) => {
            if let Some(held) = error.downcast_ref::<ControlHeld>() {
                return Ok(receipt(
                    &payload,
                    &instance,
                    operation_id,
                    None,
                    SessionInputDelivery::Refused,
                    0,
                    0,
                    Some(("conflict".to_string(), held.to_string())),
                ));
            }
            return Err(error);
        }
    };
    let Acquired { lease, notice } = acquired;
    let generation = lease.generation;
    let mut guard = LeaseGuard {
        registry,
        lease,
        released: false,
    };
    deliver_control_notice(notice).await;

    let application_cursor = if submit_keys.is_empty() {
        false
    } else {
        match bounded(
            tmux.tmux_dep().ops().pane_mode_flags(&payload.name),
            "reading the pane's terminal modes",
        )
        .await
        .map_err(classify_session_error)
        {
            Ok(flags) => flags.keypad_cursor,
            Err(error) => {
                guard.release().await;
                return Err(error);
            }
        }
    };

    let encoded =
        match encode_bracketed_paste_chunks(normalized_text, submit_keys, application_cursor) {
            Ok(encoded) => encoded,
            Err(error) => {
                guard.release().await;
                return Err(error);
            }
        };

    write_encoded_under_lease(
        tmux,
        registry,
        &payload,
        &instance,
        operation_id,
        generation,
        guard,
        encoded,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn write_encoded_under_lease(
    tmux: &SessionManager,
    registry: &SessionRegistry,
    payload: &SessionInputPayload,
    instance: &str,
    operation_id: String,
    generation: u64,
    mut guard: LeaseGuard<'_>,
    encoded: Vec<Vec<u8>>,
) -> Result<SessionInputResponse> {
    // The incarnation must still be the caller's at the write boundary. The
    // runtime being scoped keeps it alive; this proves the tmux Session under
    // that name was not replaced externally in the meantime.
    let current = match bounded(
        tmux.session_instance_id(&payload.name),
        "re-reading the Session's instance identity",
    )
    .await
    {
        Ok(current) => current,
        Err(error) => {
            guard.release().await;
            return Err(classify_session_error(error));
        }
    };
    if let Err(error) = require_instance(&current, &payload.expected_instance_id) {
        guard.release().await;
        return Err(error);
    }

    let mut applied_actions = 0u32;
    let mut applied_bytes = 0u64;
    for (index, action_bytes) in encoded.iter().enumerate() {
        let write = tokio::time::timeout(
            TMUX_QUERY_TIMEOUT,
            registry.write_scoped(&guard.lease, action_bytes),
        )
        .await;
        match write {
            Ok(Ok(())) => {
                applied_actions = applied_actions.saturating_add(1);
                applied_bytes = applied_bytes
                    .saturating_add(u64::try_from(action_bytes.len()).unwrap_or(u64::MAX));
            }
            Ok(Err(error)) => {
                guard.release().await;
                return Ok(failure_receipt(
                    payload,
                    instance,
                    operation_id,
                    generation,
                    applied_actions,
                    applied_bytes,
                    error,
                    index,
                ));
            }
            Err(_) => {
                guard.release().await;
                return Ok(receipt(
                    payload,
                    instance,
                    operation_id,
                    Some(generation),
                    if applied_actions == 0 {
                        SessionInputDelivery::Unknown
                    } else {
                        SessionInputDelivery::Partial
                    },
                    applied_actions,
                    applied_bytes,
                    Some((
                        "unavailable".to_string(),
                        format!(
                            "action {index} did not finish writing within {} seconds; delivery \
                             is unproven, observe the Session before retrying",
                            TMUX_QUERY_TIMEOUT.as_secs()
                        ),
                    )),
                ));
            }
        }
    }

    guard.release().await;
    Ok(receipt(
        payload,
        instance,
        operation_id,
        Some(generation),
        SessionInputDelivery::Applied,
        applied_actions,
        applied_bytes,
        None,
    ))
}

struct Acquired {
    lease: ScopedLease,
    notice: Option<ControlNotice>,
}

/// Join the existing runtime, or create and install the scoped runtime.
async fn acquire(
    tmux: &SessionManager,
    service: &SessionService,
    registry: &SessionRegistry,
    payload: &SessionInputPayload,
    identity: &str,
) -> Result<Acquired> {
    let ops = tmux.tmux_dep().ops();
    let mut last_mismatch = None;
    for _ in 0..ACQUIRE_ATTEMPTS {
        match registry.begin_scoped(&payload.name, identity, payload.take_control) {
            Ok(begin) => {
                return Ok(Acquired {
                    lease: begin.lease,
                    notice: begin.notice,
                })
            }
            Err(ScopedLeaseError::ControlHeld {
                controller_client_id,
                controller_subscription_id,
            }) => {
                return Err(anyhow::Error::new(ControlHeld {
                    controller_client_id,
                    controller_subscription_id,
                }))
            }
            Err(ScopedLeaseError::NotAttached) => {}
        }

        // No runtime: attach one at the pane's current geometry. The same
        // observation is also what the scoped runtime records as terminal
        // width, so rows are the only part a resize may vary.
        let before = bounded(
            ops.pane_observation(&payload.name),
            "observing the active pane",
        )
        .await
        .map_err(classify_session_error)?;
        if before.pane_width == 0 || before.pane_height == 0 {
            anyhow::bail!(
                "unavailable: tmux reported a {width}×{height} active pane; refusing to attach \
                 a writer to an invented screen",
                width = before.pane_width,
                height = before.pane_height
            );
        }
        let backend = bounded(
            service.attach(&payload.name, before.pane_width, before.pane_height, None),
            "attaching a Session writer",
        )
        .await
        .map_err(classify_session_error)?;
        let writer = into_writer(backend);

        let current = match bounded(
            tmux.session_instance_id(&payload.name),
            "re-reading the Session's instance identity",
        )
        .await
        {
            Ok(current) => current,
            Err(error) => {
                close_writer(writer).await;
                return Err(classify_session_error(error));
            }
        };
        if let Err(error) = require_instance(&current, &payload.expected_instance_id) {
            close_writer(writer).await;
            return Err(error);
        }
        let after = match bounded(
            ops.pane_observation(&payload.name),
            "re-observing the active pane",
        )
        .await
        {
            Ok(after) => after,
            Err(error) => {
                close_writer(writer).await;
                return Err(classify_session_error(error));
            }
        };
        if after.pane_id != before.pane_id
            || after.pane_width != before.pane_width
            || after.pane_height != before.pane_height
            || after.alternate_on != before.alternate_on
        {
            close_writer(writer).await;
            last_mismatch = Some("the active pane changed while a writer was being attached");
            continue;
        }

        match registry.insert_scoped(&payload.name, writer, before.pane_width, identity) {
            Ok(lease) => {
                return Ok(Acquired {
                    lease,
                    notice: None,
                })
            }
            Err(ScopedInsertRejected::Busy(writer)) => {
                close_writer(writer).await;
                // A Web attach won; the next round joins its runtime.
            }
        }
    }
    anyhow::bail!(
        "conflict: {}; no input was written. Observe the Session and retry",
        last_mismatch.unwrap_or("a Session writer could not be established")
    )
}

/// Move the attached backend's output away from the request.
///
/// The writer's tmux client keeps producing output while the batch runs; an
/// unconsumed channel would backpressure it. The backends' `Drop` closes the
/// client, and the runtime closes it explicitly on the scoped path.
#[doc(hidden)]
pub fn into_writer(backend: AttachedBackend) -> Box<dyn TmuxSession> {
    match backend {
        AttachedBackend::Plain {
            session,
            mut output,
        } => {
            tokio::spawn(async move { while output.recv().await.is_some() {} });
            session
        }
        AttachedBackend::Control {
            session,
            mut output,
            resize,
            capture,
        } => {
            tokio::spawn(async move {
                let _keep_resize = resize;
                drop(capture);
                while output.recv().await.is_some() {}
            });
            session
        }
    }
}

async fn close_writer(mut writer: Box<dyn TmuxSession>) {
    let _ = writer.close().await;
}

/// Encode every action before the first write.
async fn encode_actions(
    actions: &[SessionInputAction],
    session_name: &str,
    tmux: &SessionManager,
) -> Result<Vec<Vec<u8>>> {
    let has_keys = actions
        .iter()
        .any(|action| matches!(action, SessionInputAction::Key { .. }));
    let application_cursor = if has_keys {
        bounded(
            tmux.tmux_dep().ops().pane_mode_flags(session_name),
            "reading the pane's terminal modes",
        )
        .await
        .map_err(classify_session_error)?
        .keypad_cursor
    } else {
        false
    };

    let mut encoded = Vec::with_capacity(actions.len());
    let mut total = 0usize;
    for (index, action) in actions.iter().enumerate() {
        let bytes: Vec<u8> = match action {
            SessionInputAction::Text { text } => text.as_bytes().to_vec(),
            SessionInputAction::Key { key } => encode_key(*key, application_cursor).to_vec(),
        };
        total = total.saturating_add(bytes.len());
        if total > SESSION_INPUT_MAX_BYTES {
            anyhow::bail!(
                "invalid: the batch encodes to more than {SESSION_INPUT_MAX_BYTES} bytes by \
                 action {index}"
            );
        }
        encoded.push(bytes);
    }
    Ok(encoded)
}

const BRACKETED_PASTE_START: &[u8] = b"\x1b[200~";
const BRACKETED_PASTE_END: &[u8] = b"\x1b[201~";

/// Validate and encode a normalized multiline/tab-containing prompt into a
/// single atomic bracketed-paste frame followed by encoded submit keys.
fn encode_bracketed_paste_chunks(
    normalized_text: &str,
    submit_keys: &[SessionInputKey],
    application_cursor: bool,
) -> Result<Vec<Vec<u8>>> {
    if normalized_text.is_empty() {
        anyhow::bail!("invalid: prompt must not be empty");
    }
    if let Some(control) = normalized_text
        .chars()
        .find(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
    {
        anyhow::bail!(
            "invalid: prompt contains disallowed control character U+{:04X}",
            u32::from(control)
        );
    }

    let mut paste_frame = Vec::with_capacity(
        BRACKETED_PASTE_START.len() + normalized_text.len() + BRACKETED_PASTE_END.len(),
    );
    paste_frame.extend_from_slice(BRACKETED_PASTE_START);
    paste_frame.extend_from_slice(normalized_text.as_bytes());
    paste_frame.extend_from_slice(BRACKETED_PASTE_END);

    let mut total = paste_frame.len();
    let mut encoded = Vec::with_capacity(1 + submit_keys.len());
    if total > SESSION_INPUT_MAX_BYTES {
        anyhow::bail!(
            "invalid: bracketed-paste prompt exceeds the {SESSION_INPUT_MAX_BYTES}-byte limit"
        );
    }
    encoded.push(paste_frame);

    for (index, key) in submit_keys.iter().enumerate() {
        let bytes = encode_key(*key, application_cursor).to_vec();
        total = total.saturating_add(bytes.len());
        if total > SESSION_INPUT_MAX_BYTES {
            anyhow::bail!(
                "invalid: bracketed-paste batch encodes to more than {SESSION_INPUT_MAX_BYTES} bytes at submit key {index}"
            );
        }
        encoded.push(bytes);
    }

    Ok(encoded)
}

/// The closed v1 key allowlist.
///
/// Arrow and Home/End use the SS3 forms while the pane's application-cursor
/// mode is active; PageUp/PageDown/Delete are always CSI sequences.
fn encode_key(key: SessionInputKey, application_cursor: bool) -> &'static [u8] {
    match key {
        SessionInputKey::Enter => b"\r",
        SessionInputKey::Escape => b"\x1b",
        SessionInputKey::Tab => b"\t",
        SessionInputKey::Backspace => b"\x7f",
        SessionInputKey::Delete => b"\x1b[3~",
        SessionInputKey::ArrowUp => {
            if application_cursor {
                b"\x1bOA"
            } else {
                b"\x1b[A"
            }
        }
        SessionInputKey::ArrowDown => {
            if application_cursor {
                b"\x1bOB"
            } else {
                b"\x1b[B"
            }
        }
        SessionInputKey::ArrowRight => {
            if application_cursor {
                b"\x1bOC"
            } else {
                b"\x1b[C"
            }
        }
        SessionInputKey::ArrowLeft => {
            if application_cursor {
                b"\x1bOD"
            } else {
                b"\x1b[D"
            }
        }
        SessionInputKey::Home => {
            if application_cursor {
                b"\x1bOH"
            } else {
                b"\x1b[H"
            }
        }
        SessionInputKey::End => {
            if application_cursor {
                b"\x1bOF"
            } else {
                b"\x1b[F"
            }
        }
        SessionInputKey::PageUp => b"\x1b[5~",
        SessionInputKey::PageDown => b"\x1b[6~",
        SessionInputKey::CtrlC => b"\x03",
        SessionInputKey::CtrlL => b"\x0c",
        SessionInputKey::CtrlD => b"\x04",
    }
}

/// Cancellation-safe cleanup of one scoped participant and the lease it took.
struct LeaseGuard<'a> {
    registry: &'a SessionRegistry,
    lease: ScopedLease,
    released: bool,
}

impl LeaseGuard<'_> {
    async fn release(&mut self) {
        if !self.released {
            self.released = true;
            self.registry.end_scoped(&self.lease).await;
        }
    }
}

impl Drop for LeaseGuard<'_> {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            self.registry.abandon_scoped(&self.lease);
        }
    }
}

/// Build a receipt for a write that failed after `applied_actions` successes.
#[allow(clippy::too_many_arguments)]
fn failure_receipt(
    payload: &SessionInputPayload,
    instance: &str,
    operation_id: String,
    generation: u64,
    applied_actions: u32,
    applied_bytes: u64,
    error: ScopedWriteError,
    index: usize,
) -> SessionInputResponse {
    let (delivery_when_zero, kind, message) = match error {
        // Both fences run before the backend write, so this action provably
        // did not reach the PTY.
        ScopedWriteError::StateChanged => (
            SessionInputDelivery::Refused,
            "unavailable",
            format!(
                "the Session runtime was replaced before action {index} was written; nothing \
                 from that action reached the pane"
            ),
        ),
        ScopedWriteError::ControlLost => (
            SessionInputDelivery::Refused,
            "conflict",
            format!(
                "the ControlLease moved to another generation before action {index} was \
                 written; nothing from that action reached the pane"
            ),
        ),
        // The backend failed mid-write: a partial write to the PTY is not
        // provable either way, so a first-action failure is delivery-unknown.
        ScopedWriteError::Write(error) => (
            SessionInputDelivery::Unknown,
            "unavailable",
            format!("action {index} could not be written: {error:#}"),
        ),
    };
    let delivery = if applied_actions == 0 {
        delivery_when_zero
    } else {
        SessionInputDelivery::Partial
    };
    receipt(
        payload,
        instance,
        operation_id,
        Some(generation),
        delivery,
        applied_actions,
        applied_bytes,
        Some((kind.to_string(), message)),
    )
}

#[allow(clippy::too_many_arguments)]
fn receipt(
    payload: &SessionInputPayload,
    instance: &str,
    operation_id: String,
    control_generation: Option<u64>,
    delivery: SessionInputDelivery,
    applied_actions: u32,
    applied_bytes: u64,
    error: Option<(String, String)>,
) -> SessionInputResponse {
    SessionInputResponse {
        name: payload.name.clone(),
        instance_id: instance.to_string(),
        operation_id,
        delivery,
        applied_actions,
        applied_bytes,
        control_generation,
        error: error.as_ref().map(|(_, message)| message.clone()),
        error_kind: error.map(|(kind, _)| kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_protocol::contracts::session::v1::{SessionInputDelivery, SessionInputResponse};

    fn payload(actions: Vec<SessionInputAction>) -> SessionInputPayload {
        SessionInputPayload {
            name: "s".to_string(),
            expected_instance_id: "i".to_string(),
            actions,
            take_control: false,
        }
    }

    #[test]
    fn the_key_allowlist_uses_application_forms_only_where_defined() {
        assert_eq!(encode_key(SessionInputKey::ArrowUp, false), b"\x1b[A");
        assert_eq!(encode_key(SessionInputKey::ArrowUp, true), b"\x1bOA");
        assert_eq!(encode_key(SessionInputKey::Home, false), b"\x1b[H");
        assert_eq!(encode_key(SessionInputKey::Home, true), b"\x1bOH");
        assert_eq!(encode_key(SessionInputKey::End, true), b"\x1bOF");
        // These are not affected by DECCKM.
        assert_eq!(encode_key(SessionInputKey::PageUp, true), b"\x1b[5~");
        assert_eq!(encode_key(SessionInputKey::PageDown, false), b"\x1b[6~");
        assert_eq!(encode_key(SessionInputKey::Delete, true), b"\x1b[3~");
        assert_eq!(encode_key(SessionInputKey::Enter, false), b"\r");
        assert_eq!(encode_key(SessionInputKey::CtrlC, false), b"\x03");
    }

    #[test]
    fn a_failed_first_write_is_refused_when_the_fence_ran_and_unknown_when_the_os_failed() {
        let payload = payload(vec![SessionInputAction::Text {
            text: "x".to_string(),
        }]);
        let refused = failure_receipt(
            &payload,
            "i",
            "op".to_string(),
            1,
            0,
            0,
            ScopedWriteError::ControlLost,
            0,
        );
        assert_eq!(refused.delivery, SessionInputDelivery::Refused);
        assert_eq!(refused.error_kind.as_deref(), Some("conflict"));
        let unknown = failure_receipt(
            &payload,
            "i",
            "op".to_string(),
            1,
            0,
            0,
            ScopedWriteError::Write(anyhow::anyhow!("pty gone")),
            0,
        );
        assert_eq!(unknown.delivery, SessionInputDelivery::Unknown);
        assert_eq!(unknown.error_kind.as_deref(), Some("unavailable"));
    }

    #[test]
    fn a_write_failure_after_a_proven_prefix_is_partial() {
        let payload = payload(vec![
            SessionInputAction::Text {
                text: "a".to_string(),
            },
            SessionInputAction::Text {
                text: "b".to_string(),
            },
        ]);
        let partial = failure_receipt(
            &payload,
            "i",
            "op".to_string(),
            1,
            1,
            1,
            ScopedWriteError::Write(anyhow::anyhow!("pty gone")),
            1,
        );
        assert_eq!(partial.delivery, SessionInputDelivery::Partial);
        assert_eq!(partial.applied_actions, 1);
        assert_eq!(partial.applied_bytes, 1);
    }

    #[test]
    fn the_receipt_names_the_operation_and_the_incarnation() {
        let payload = payload(vec![SessionInputAction::Key {
            key: SessionInputKey::Enter,
        }]);
        let response: SessionInputResponse = receipt(
            &payload,
            "instance",
            "operation".to_string(),
            Some(7),
            SessionInputDelivery::Applied,
            1,
            1,
            None,
        );
        assert_eq!(response.name, "s");
        assert_eq!(response.instance_id, "instance");
        assert_eq!(response.operation_id, "operation");
        assert_eq!(response.control_generation, Some(7));
        assert!(response.error.is_none());
        assert!(response.error_kind.is_none());
    }

    #[test]
    fn the_test_backend_can_be_stored_as_a_trait_object() {
        // Guard the coercion the temp-runtime path relies on.
        struct Fake;
        #[async_trait::async_trait]
        impl TmuxSession for Fake {
            async fn write_input(&mut self, _data: &[u8]) -> Result<()> {
                Ok(())
            }
            async fn resize(&mut self, _cols: u16, _rows: u16) -> Result<()> {
                Ok(())
            }
            fn viewport(&self) -> (u16, u16) {
                (80, 24)
            }
            fn session_name(&self) -> &str {
                "s"
            }
            async fn close(&mut self) -> Result<()> {
                Ok(())
            }
        }
        let _writer: Box<dyn TmuxSession> = Box::new(Fake);
    }

    #[test]
    fn bracketed_paste_encoding_frames_atomically_and_rejects_controls_and_overflow() {
        let chunks =
            encode_bracketed_paste_chunks("line1\n\tline2", &[SessionInputKey::Enter], false)
                .expect("valid multiline paste");
        assert_eq!(
            chunks,
            vec![b"\x1b[200~line1\n\tline2\x1b[201~".to_vec(), b"\r".to_vec()]
        );

        for bad in [
            "",
            "a\0b",
            "a\x1bb",
            "a\rb",
            "a\x07b",
            "a\x7fb",
            "a\u{009b}b",
        ] {
            assert!(
                encode_bracketed_paste_chunks(bad, &[SessionInputKey::Enter], false).is_err(),
                "expected refusal for {bad:?}"
            );
        }

        let too_long = "x".repeat(SESSION_INPUT_MAX_BYTES - 12);
        assert!(
            encode_bracketed_paste_chunks(&too_long, &[SessionInputKey::Enter], false).is_err()
        );
    }
}
