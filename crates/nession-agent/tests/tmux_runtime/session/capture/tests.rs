//! Relocated from `src/session/capture/mod.rs` (#5777 M5a).

use base64::Engine as _;
use nession_agent::session::capture::*;
use nession_agent::tmux::manager::SessionManager;
use nession_protocol::contracts::session::v1::{
    SessionCaptureMode, SessionCapturePayload, SessionCaptureResponse,
};

// ── Real private-tmux captures (#4860 SC-02/SC-03) ──────────────────────

fn payload(
    name: &str,
    instance: &str,
    mode: SessionCaptureMode,
    history_lines: u32,
) -> SessionCapturePayload {
    SessionCapturePayload {
        name: name.to_string(),
        expected_instance_id: instance.to_string(),
        mode,
        history_lines,
    }
}

async fn create_real_session(
    tmux: &SessionManager,
    prefix: &str,
) -> (crate::test_support::TestSession, String) {
    let session = crate::test_support::TestSession::new(prefix);
    tmux.create_session(
        session.name(),
        80,
        24,
        &std::env::temp_dir().to_string_lossy(),
        &[],
    )
    .await
    .expect("create a real private Session");
    let instance = tmux
        .session_instance_id(session.name())
        .await
        .expect("the created Session has a durable instance");
    (session, instance)
}

#[tokio::test]
async fn capture_refuses_invalid_identity_without_repairing_it() {
    let tmux = SessionManager::new();
    let (session, instance) = create_real_session(&tmux, "capture-invalid-id").await;
    let ops = tmux.tmux_dep().ops();
    ops.set_option(session.name(), "@nession_instance_id", "invalid")
        .await
        .expect("set up invalid identity");
    let error = capture(
        &tmux,
        &payload(session.name(), &instance, SessionCaptureMode::Text, 0),
    )
    .await
    .expect_err("identity must be refused");
    assert!(error.to_string().starts_with("conflict:"));
    assert_eq!(
        tmux.observed_instance_id(session.name())
            .await
            .unwrap()
            .as_deref(),
        Some("invalid")
    );
}

async fn capture_until(
    tmux: &SessionManager,
    name: &str,
    instance: &str,
    needle: &str,
    mode: SessionCaptureMode,
    history_lines: u32,
) -> SessionCaptureResponse {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let response = capture(tmux, &payload(name, instance, mode, history_lines))
            .await
            .expect("capture the real Session");
        let screen = response
            .text
            .as_ref()
            .map(|text| text.screen.as_str())
            .unwrap_or_default();
        if screen.contains(needle) {
            return response;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "`{needle}` never appeared in the pane: {screen}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_real_tmux_capture_returns_normalized_text_and_no_escapes() {
    let tmux = SessionManager::new();
    let (session, instance) = create_real_session(&tmux, "capture-real-text").await;
    let name = session.name();
    tmux.tmux_dep()
        .ops()
        .send_literal_line(
            name,
            r#"printf '\033[1;31mRED\033[0m plain βeta 猫\n\n  indented\n'"#,
        )
        .await
        .expect("type the fixture line");

    let response = capture_until(
        &tmux,
        name,
        &instance,
        "RED plain βeta 猫",
        SessionCaptureMode::Text,
        0,
    )
    .await;
    let text = response.text.expect("text mode returns the text half");
    assert!(
        text.screen.contains("RED plain βeta 猫"),
        "printable Unicode survives: {text:?}"
    );
    assert!(
        text.screen.contains("\n\n  indented"),
        "blank lines and leading indentation survive: {text:?}"
    );
    assert!(
        !text.screen.contains('\u{1b}'),
        "the SGR sequence is consumed by the parser, not returned: {text:?}"
    );
    assert!(text.history.is_empty(), "history 0 asks for none");
    assert_eq!(response.rows, 24);
    assert_eq!(response.cols, 80);
    assert!(!response.history_truncated);
    assert_eq!(response.instance_id, instance);
}

#[tokio::test]
async fn a_real_tmux_capture_returns_bounded_history_above_the_screen() {
    let tmux = SessionManager::new();
    let (session, instance) = create_real_session(&tmux, "capture-real-history").await;
    let name = session.name();
    tmux.tmux_dep()
        .ops()
        .send_literal_line(
            name,
            "i=0; while [ $i -lt 120 ]; do i=$((i+1)); echo row-$i; done",
        )
        .await
        .expect("type the fixture loop");
    capture_until(
        &tmux,
        name,
        &instance,
        "row-120",
        SessionCaptureMode::Text,
        0,
    )
    .await;

    let response = capture(
        &tmux,
        &payload(name, &instance, SessionCaptureMode::Text, 40),
    )
    .await
    .expect("capture with history");
    let text = response.text.expect("text half");
    assert_eq!(
        text.history.lines().count(),
        usize::try_from(response.history_lines_returned).expect("usize")
    );
    assert!(
        response.history_truncated,
        "120 printed rows leave more than 40 above the visible screen"
    );
    assert!(
        text.history.contains("row-80"),
        "the bounded window is the most recent rows above the screen: {text:?}"
    );
    assert!(
        text.screen.contains("row-110"),
        "the visible screen is the current grid: {text:?}"
    );

    let none = capture(
        &tmux,
        &payload(name, &instance, SessionCaptureMode::Text, 0),
    )
    .await
    .expect("capture without history");
    let none = none.text.expect("text half");
    assert!(none.history.is_empty());
}

#[tokio::test]
async fn a_real_alternate_screen_never_mixes_main_history_into_the_screen() {
    let tmux = SessionManager::new();
    let (session, instance) = create_real_session(&tmux, "capture-real-alt").await;
    let name = session.name();
    tmux.tmux_dep()
        .ops()
        .send_literal_line(
            name,
            r#"sh -c "printf '\033[?1049hALT-SCREEN 猫'; sleep 30""#,
        )
        .await
        .expect("enter the alternate screen");
    let response = capture_until(
        &tmux,
        name,
        &instance,
        "ALT-SCREEN 猫",
        SessionCaptureMode::Text,
        10,
    )
    .await;
    let text = response.text.expect("text half");
    assert!(
        text.history_omitted,
        "the alternate screen has no main-screen history to return"
    );
    assert!(text.history.is_empty());
    assert_eq!(response.history_lines_returned, 0);
    assert!(text.screen.contains("ALT-SCREEN 猫"));
}

#[tokio::test]
async fn a_real_capture_renders_the_same_grid_as_a_png_and_both_mode_agrees() {
    let tmux = SessionManager::new();
    let (session, instance) = create_real_session(&tmux, "capture-real-image").await;
    let name = session.name();
    tmux.tmux_dep()
        .ops()
        .send_literal_line(name, "echo image-4860")
        .await
        .expect("type the fixture line");
    let text = capture_until(
        &tmux,
        name,
        &instance,
        "image-4860",
        SessionCaptureMode::Text,
        0,
    )
    .await;
    let text_screen = text.text.expect("text half").screen;

    // The pane is quiescent at a prompt, so a text capture and the text
    // half of a `both` capture must describe the same grid. Retry the
    // comparison while the shell settles rather than freezing a mid-draw
    // screen.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    let both = loop {
        let both = capture(
            &tmux,
            &payload(name, &instance, SessionCaptureMode::Both, 5),
        )
        .await
        .expect("capture both halves");
        if both
            .text
            .as_ref()
            .is_some_and(|half| half.screen == text_screen)
        {
            break both;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "text-only and both-mode captures never described the same screen"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert_eq!(
        both.text.as_ref().expect("both carries text").screen,
        text_screen,
        "one snapshot, one screen"
    );
    let image = both.image.expect("both carries the image descriptor");
    assert_eq!(image.mime_type, "image/png");
    let encoded = image.png_b64.expect("the wire carrier is present");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .expect("PNG base64");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(
        image.byte_length,
        u64::try_from(bytes.len()).expect("length")
    );
    assert_eq!(image.width_px, u32::from(both.cols) * 8);
    assert_eq!(image.height_px, u32::from(both.rows) * 16);

    let image_only = capture(
        &tmux,
        &payload(name, &instance, SessionCaptureMode::Image, 0),
    )
    .await
    .expect("image-only capture");
    assert!(image_only.text.is_none(), "image-only excludes screen text");
    assert!(image_only.image.is_some());
}
