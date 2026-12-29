const TMUX_QUERY_TIMEOUT: Duration = Duration::from_secs(10);

use anyhow::Result;
use nession_agent::session::registry::SessionRegistry;
use nession_agent::session::scoped_input::*;
use nession_agent::session::service::SessionService;
use nession_agent::tmux::manager::SessionManager;
use nession_agent::tmux::session::TmuxSession;
use nession_protocol::contracts::session::v1::{
    SessionInputAction, SessionInputDelivery, SessionInputKey, SessionInputPayload,
};
/// Relocated from `src/session/scoped_input.rs` (#5777 M5a).
use std::time::Duration;

// ── Real private-tmux input (#4860 SC-04/SC-05) ─────────────────────────

use std::sync::Arc;

use nession_agent::config::AttachMode;
use nession_agent::server::outbound::P2pOutbound;
use nession_agent::session::registry::{FirstSubscriber, InputRejected};
use nession_agent::session::terminal::state::InputSequence;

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
        nession_agent::session::capture::capture(&runtime.tmux, &capture_payload)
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
) -> (nession_agent::session::registry::NewAttachment, Arc<()>) {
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
async fn a_web_controller_lease_is_refused_until_take_control_and_the_old_generation_is_fenced() {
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
