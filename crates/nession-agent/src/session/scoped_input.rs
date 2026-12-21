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
pub(crate) async fn send_input(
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
                    &instance,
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
                    &instance,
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
        &instance,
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
fn into_writer(backend: AttachedBackend) -> Box<dyn TmuxSession> {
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

    // ── Real private-tmux input (#4860 SC-04/SC-05) ─────────────────────────

    use std::sync::Arc;

    use crate::config::AttachMode;
    use crate::server::outbound::P2pOutbound;
    use crate::session::registry::{FirstSubscriber, InputRejected};
    use crate::session::terminal::state::InputSequence;

    struct RealSession {
        guard: crate::test_support::TestSession,
        tmux: Arc<SessionManager>,
        registry: Arc<SessionRegistry>,
        service: Arc<SessionService>,
        instance: String,
    }

    impl RealSession {
        fn name(&self) -> &str {
            self.guard.name()
        }
    }

    async fn real_session(prefix: &str) -> RealSession {
        let guard = crate::test_support::TestSession::new(prefix);
        let tmux = Arc::new(SessionManager::new());
        tmux.create_session(
            guard.name(),
            80,
            24,
            &std::env::temp_dir().to_string_lossy(),
            &[],
        )
        .await
        .expect("create a real private Session");
        let instance = tmux
            .session_instance_id(guard.name())
            .await
            .expect("the created Session has a durable instance");
        let registry = Arc::new(SessionRegistry::new());
        let service = Arc::new(SessionService::new(Arc::clone(&tmux), AttachMode::Plain));
        RealSession {
            guard,
            tmux,
            registry,
            service,
            instance,
        }
    }

    fn text(value: &str) -> SessionInputAction {
        SessionInputAction::Text {
            text: value.to_string(),
        }
    }

    fn enter() -> SessionInputAction {
        SessionInputAction::Key {
            key: SessionInputKey::Enter,
        }
    }

    fn input_payload(
        runtime: &RealSession,
        actions: Vec<SessionInputAction>,
        take_control: bool,
    ) -> SessionInputPayload {
        SessionInputPayload {
            name: runtime.name().to_string(),
            expected_instance_id: runtime.instance.clone(),
            actions,
            take_control,
        }
    }

    async fn wait_for_file(path: &std::path::Path) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if path.exists() {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the submitted command never created {}",
                path.display()
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    #[tokio::test]
    async fn literal_text_waits_for_an_explicit_enter_and_releases_the_temp_runtime() {
        let runtime = real_session("input-literal").await;
        let name = runtime.name().to_string();
        let dir = tempfile::tempdir().expect("a scratch directory");
        let file = dir.path().join("typed-by-input");
        let command = format!("touch '{}'", file.display());

        let typed = send_input(
            &runtime.tmux,
            &runtime.service,
            &runtime.registry,
            &input_payload(&runtime, vec![text(&command)], false),
        )
        .await
        .expect("a proven write is a receipt");
        assert_eq!(typed.delivery, SessionInputDelivery::Applied);
        assert_eq!(typed.applied_actions, 1);
        assert_eq!(
            typed.applied_bytes,
            u64::try_from(command.len()).expect("fits")
        );
        assert!(typed.error.is_none(), "{typed:?}");
        assert!(
            !runtime.registry.is_attached(&name),
            "the temporary runtime is released when the batch ends"
        );
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        assert!(
            !file.exists(),
            "literal text alone never implies Enter; the line was submitted"
        );

        let submitted = send_input(
            &runtime.tmux,
            &runtime.service,
            &runtime.registry,
            &input_payload(&runtime, vec![enter()], false),
        )
        .await
        .expect("the explicit Enter is written");
        assert_eq!(submitted.delivery, SessionInputDelivery::Applied);
        assert_eq!(submitted.applied_actions, 1);
        assert_eq!(submitted.applied_bytes, 1);
        wait_for_file(&file).await;
        assert!(
            !runtime.registry.is_attached(&name),
            "each batch leaves no writer behind"
        );
    }

    #[tokio::test]
    async fn capture_input_capture_distinguishes_draft_from_execution() {
        use nession_protocol::contracts::session::v1::{SessionCaptureMode, SessionCapturePayload};

        let runtime = real_session("input-readback").await;
        let capture_payload = SessionCapturePayload {
            name: runtime.name().to_string(),
            expected_instance_id: runtime.instance.clone(),
            mode: SessionCaptureMode::Text,
            history_lines: 0,
        };
        let capture = || async {
            crate::session::capture::capture(&runtime.tmux, &capture_payload)
                .await
                .expect("capture the same Session")
                .text
                .expect("text capture")
                .screen
        };
        let baseline = capture().await;
        let command = "printf 'readback-%s\\n' confirmed";
        let marker = "readback-confirmed";
        assert!(!baseline.contains(marker));
        let typed = send_input(
            &runtime.tmux,
            &runtime.service,
            &runtime.registry,
            &input_payload(&runtime, vec![text(command)], false),
        )
        .await
        .expect("text delivery");
        assert_eq!(typed.delivery, SessionInputDelivery::Applied);

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let screen = capture().await;
            assert!(
                !screen.contains(marker),
                "text delivery executed prematurely"
            );
            if screen.contains(command) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "draft not observed");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        let submitted = send_input(
            &runtime.tmux,
            &runtime.service,
            &runtime.registry,
            &input_payload(&runtime, vec![enter()], false),
        )
        .await
        .expect("submit key delivery");
        assert_eq!(submitted.delivery, SessionInputDelivery::Applied);

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let screen = capture().await;
            if screen.lines().any(|line| line == marker) {
                assert_eq!(screen.matches(marker).count(), 1);
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "execution not observed"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    #[tokio::test]
    async fn an_invalid_batch_writes_nothing_and_attaches_nothing() {
        let runtime = real_session("input-invalid").await;
        let name = runtime.name().to_string();
        let dir = tempfile::tempdir().expect("a scratch directory");
        let file = dir.path().join("never-written");
        let command = format!("touch '{}'", file.display());

        let error = send_input(
            &runtime.tmux,
            &runtime.service,
            &runtime.registry,
            &input_payload(&runtime, vec![text(&command), text("\n")], false),
        )
        .await
        .expect_err("literal text carrying a control character is invalid");
        assert!(
            error.to_string().starts_with("invalid:"),
            "the refusal names the invalid batch: {error}"
        );
        assert!(
            !runtime.registry.is_attached(&name),
            "validation runs before a writer is attached"
        );
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            !file.exists(),
            "no prefix of an invalid batch reached the PTY"
        );
    }

    #[tokio::test]
    async fn a_recreated_session_conflicts_before_any_byte_is_written() {
        let runtime = real_session("input-stale").await;
        let name = runtime.name().to_string();
        let dir = tempfile::tempdir().expect("a scratch directory");
        let file = dir.path().join("stale-write");
        let command = format!("touch '{}'", file.display());

        runtime
            .tmux
            .kill_session(&name)
            .await
            .expect("kill the original Session");
        runtime
            .tmux
            .create_session(&name, 80, 24, &std::env::temp_dir().to_string_lossy(), &[])
            .await
            .expect("recreate the same name as a new incarnation");

        let error = send_input(
            &runtime.tmux,
            &runtime.service,
            &runtime.registry,
            &input_payload(&runtime, vec![text(&command), enter()], false),
        )
        .await
        .expect_err("the old incarnation is refused");
        assert!(
            error.to_string().contains("conflict"),
            "the refusal is an incarnation conflict: {error}"
        );
        assert!(
            !runtime.registry.is_attached(&name),
            "the refused batch never attached to the replacement"
        );
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            !file.exists(),
            "the replacement's shell never received the old incarnation's bytes"
        );
    }

    async fn attach_web_controller(
        runtime: &RealSession,
    ) -> (crate::session::registry::NewAttachment, Arc<()>) {
        let backend = runtime
            .service
            .attach(runtime.name(), 80, 24, None)
            .await
            .expect("attach a real Web controller backend");
        let writer = into_writer(backend);
        let token = Arc::new(());
        let (outbound, _receiver) = P2pOutbound::new();
        let attachment = runtime
            .registry
            .insert_new(
                runtime.name(),
                writer,
                80,
                FirstSubscriber {
                    client_id: "web",
                    subscription_id: Some("tab-web"),
                    peer_token: &token,
                    outbound,
                },
            )
            .expect("the first subscription becomes the controller");
        (attachment, token)
    }

    #[tokio::test]
    async fn a_web_controller_lease_is_refused_until_take_control_and_the_old_generation_is_fenced()
    {
        let runtime = real_session("input-lease").await;
        let name = runtime.name().to_string();
        let (_attachment, token) = attach_web_controller(&runtime).await;
        let dir = tempfile::tempdir().expect("a scratch directory");
        let file = dir.path().join("leased-write");
        let command = format!("touch '{}'", file.display());
        let before = runtime
            .tmux
            .tmux_dep()
            .ops()
            .pane_observation(&name)
            .await
            .expect("observe the pane before input");

        let refused = send_input(
            &runtime.tmux,
            &runtime.service,
            &runtime.registry,
            &input_payload(&runtime, vec![text(&command), enter()], false),
        )
        .await
        .expect("a held lease is a refusal receipt, not an error");
        assert_eq!(refused.delivery, SessionInputDelivery::Refused);
        assert_eq!(refused.error_kind.as_deref(), Some("conflict"));
        assert_eq!(refused.applied_actions, 0);
        assert_eq!(refused.control_generation, None);
        assert!(
            runtime.registry.is_attached(&name),
            "a refused batch leaves the Web runtime untouched"
        );
        assert!(!file.exists(), "the refused bytes never reached the pane");

        let applied = send_input(
            &runtime.tmux,
            &runtime.service,
            &runtime.registry,
            &input_payload(&runtime, vec![text(&command), enter()], true),
        )
        .await
        .expect("take_control acquires the lease");
        assert_eq!(applied.delivery, SessionInputDelivery::Applied);
        assert_eq!(applied.applied_actions, 2);
        assert_eq!(
            applied.control_generation,
            Some(2),
            "the takeover advanced the generation the Web controller held"
        );
        wait_for_file(&file).await;
        assert!(
            runtime.registry.is_attached(&name),
            "the Web runtime survives the scoped participant's release"
        );

        let after = runtime
            .tmux
            .tmux_dep()
            .ops()
            .pane_observation(&name)
            .await
            .expect("observe the pane after input");
        assert_eq!(
            (after.pane_width, after.pane_height),
            (before.pane_width, before.pane_height),
            "input never resizes the shared terminal"
        );

        let stale = runtime
            .registry
            .apply_input(
                &name,
                "web",
                &token,
                Some(1),
                InputSequence::Unsequenced,
                "ZQ==",
            )
            .await;
        assert!(
            matches!(stale, Err(InputRejected::NotController)),
            "the fenced generation can no longer write: {stale:?}"
        );
    }

    struct Hanging;

    #[async_trait::async_trait]
    impl TmuxSession for Hanging {
        async fn write_input(&mut self, _data: &[u8]) -> Result<()> {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            Ok(())
        }
        async fn resize(&mut self, _cols: u16, _rows: u16) -> Result<()> {
            Ok(())
        }
        fn viewport(&self) -> (u16, u16) {
            (80, 24)
        }
        fn session_name(&self) -> &str {
            "hanging"
        }
        async fn close(&mut self) -> Result<()> {
            Ok(())
        }
    }

    /// #4860 SC-07: a write that never completes is bounded, reported as
    /// `unknown` (nothing is claimed applied) and never retried.
    #[tokio::test]
    async fn a_write_that_never_completes_is_an_unknown_receipt_not_a_retry() {
        let runtime = real_session("input-timeout").await;
        let name = runtime.name().to_string();
        let lease = runtime
            .registry
            .insert_scoped(&name, Box::new(Hanging), 80, "web-hanging")
            .unwrap_or_else(|_| panic!("a scoped runtime with a hanging backend"));

        let started = tokio::time::Instant::now();
        let response = send_input(
            &runtime.tmux,
            &runtime.service,
            &runtime.registry,
            &input_payload(&runtime, vec![text("x"), text("y")], true),
        )
        .await
        .expect("a timeout is a receipt, not an error");
        assert_eq!(response.delivery, SessionInputDelivery::Unknown);
        assert_eq!(response.applied_actions, 0);
        assert_eq!(response.applied_bytes, 0);
        assert_eq!(response.error_kind.as_deref(), Some("unavailable"));
        assert!(
            response
                .error
                .as_deref()
                .is_some_and(|message| message.contains("did not finish writing")),
            "{response:?}"
        );
        assert!(
            started.elapsed() >= TMUX_QUERY_TIMEOUT,
            "the receipt waited for the bounded write"
        );
        assert!(
            runtime.registry.is_attached(&name),
            "the controller's runtime survives the timed-out batch"
        );

        runtime.registry.end_scoped(&lease).await;
        assert!(
            !runtime.registry.is_attached(&name),
            "cleanup removed the test runtime"
        );
    }
}
