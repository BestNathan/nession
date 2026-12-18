//! Agent-owned terminal observation for `nession_agent_session_capture`
//! (#4860).
//!
//! The Agent is the semantic owner: it resolves the Session's durable tmux
//! incarnation, reads the active pane on its private tmux server through the
//! canonical SDK, and derives both halves of one Snapshot — normalized text
//! and a deterministic PNG — from the same immutable grid. It never attaches,
//! never takes the ControlLease and never resizes: capture is a read-only
//! observer.
//!
//! ## What "same snapshot" means
//!
//! tmux has no atomic capture-with-metadata primitive, so the honest
//! consistency rule is the observable one: one `display-message` answer gives
//! the pane identity, grid size, cursor, alternate-screen state and
//! scrollback depth; the styled grid is captured; the same observation is
//! read again. A changed pane id, size, alternate-screen state or durable
//! Session incarnation across those reads means the bytes describe a screen
//! this code cannot name — it retries a bounded number of times and then
//! refuses with `conflict:` rather than returning a mixture. The structured
//! cursor is marked `known: false` whenever the two observations disagree on
//! position, never invented.
//!
//! ## Alternate screen
//!
//! While the pane displays the alternate screen, scrollback belongs to the
//! main screen and mixing it into the visible capture would show a screen
//! that is not displayed. History is therefore omitted (`history_omitted`)
//! and only the visible alternate screen is captured.
//!
//! ## Limits
//!
//! Validated before any allocation or transport:
//! history ≤ [`MAX_HISTORY_LINES`], text ≤ [`MAX_TEXT_BYTES`] (oldest history
//! is dropped at a row boundary; a visible screen that alone exceeds the
//! bound is an explicit error, never cropped), image ≤
//! [`MAX_IMAGE_PIXELS`] and ≤ [`MAX_IMAGE_BYTES`] encoded.
//!
//! Invalid UTF-8 in the captured bytes is decoded with `U+FFFD` replacement:
//! deterministic, visible, and never a silent truncation.

mod ansi;
mod png;

use anyhow::Result;
use base64::Engine;
use nession_protocol::contracts::session::v1::{
    is_scoped_session_id, validate_session_capture_request, SessionCaptureCursor,
    SessionCaptureImage, SessionCaptureMode, SessionCapturePayload, SessionCaptureResponse,
    SessionCaptureText, SESSION_CAPTURE_MAX_IMAGE_BYTES as MAX_IMAGE_BYTES,
    SESSION_CAPTURE_MAX_IMAGE_PIXELS as MAX_IMAGE_PIXELS,
    SESSION_CAPTURE_MAX_TEXT_BYTES as MAX_TEXT_BYTES,
};
use nession_tmux::PaneObservation;

use crate::session::metadata::{classify_session_error, require_instance};
use crate::session::tmux_query::bounded;
use crate::tmux::manager::SessionManager;

use self::ansi::{parse_grid, row_text, StyledRow};

/// How many observation/capture attempts a changed pane gets before the
/// capture refuses to describe it.
const SNAPSHOT_ATTEMPTS: usize = 3;

/// Validate the capture's own request bounds before touching tmux.
pub(crate) fn validate_request(mode: SessionCaptureMode, history_lines: u32) -> Result<()> {
    validate_session_capture_request(mode, history_lines)
        .map_err(|error| anyhow::anyhow!("invalid: {error}"))
}

/// Capture may only use an existing durable instance. A missing or invalid
/// identity cannot authorize observing a same-name successor.
async fn observe_instance(tmux: &SessionManager, name: &str) -> Result<String> {
    let stored = tmux.observed_instance_id(name).await?;
    stored
        .and_then(|value| uuid::Uuid::parse_str(value.trim()).ok())
        .map(|id| id.to_string())
        .ok_or_else(|| anyhow::anyhow!("conflict: Session instance identity is unavailable"))
}

/// Capture one Session's active pane.
pub(crate) async fn capture(
    tmux: &SessionManager,
    payload: &SessionCapturePayload,
) -> Result<SessionCaptureResponse> {
    validate_request(payload.mode, payload.history_lines)?;
    if is_scoped_session_id(&payload.name) {
        anyhow::bail!(
            "invalid: this Tool addresses primary Sessions by name; the scoped external \
             Session id cannot be captured here"
        );
    }
    let ops = tmux.tmux_dep().ops();
    // Resolve the durable incarnation from the *primary* manager first. A
    // same-name replacement must be refused before a single byte is read.
    let instance = bounded(
        observe_instance(tmux, &payload.name),
        "reading the Session's instance identity",
    )
    .await
    .map_err(classify_session_error)?;
    require_instance(&instance, &payload.expected_instance_id)?;

    let mut last_mismatch = None;
    for _ in 0..SNAPSHOT_ATTEMPTS {
        let before = bounded(
            ops.pane_observation_observing(&payload.name),
            "observing the active pane",
        )
        .await
        .map_err(classify_session_error)?;
        if before.pane_width == 0 || before.pane_height == 0 {
            anyhow::bail!(
                "unavailable: tmux reported a {before_width}×{before_height} active pane; \
                 refusing to invent a screen",
                before_width = before.pane_width,
                before_height = before.pane_height
            );
        }
        // Alternate-screen content has no main-screen history to read.
        let wanted_history = if before.alternate_on {
            0
        } else {
            payload.history_lines
        };
        let from = if wanted_history == 0 {
            "0".to_string()
        } else {
            format!("-{wanted_history}")
        };
        let bytes = bounded(
            ops.capture_pane_styled_observing(&payload.name, &from),
            "capturing the active pane",
        )
        .await
        .map_err(classify_session_error)?;
        let after = bounded(
            ops.pane_observation_observing(&payload.name),
            "re-observing the active pane",
        )
        .await
        .map_err(classify_session_error)?;

        if before.pane_id != after.pane_id
            || before.pane_width != after.pane_width
            || before.pane_height != after.pane_height
            || before.alternate_on != after.alternate_on
        {
            last_mismatch = Some("the active pane changed while it was being captured");
            continue;
        }
        // The capture reads by Session name; the incarnation read after the
        // bytes proves the same Session answered for the whole snapshot.
        let current = bounded(
            observe_instance(tmux, &payload.name),
            "re-reading the Session's instance identity",
        )
        .await
        .map_err(classify_session_error)?;
        require_instance(&current, &payload.expected_instance_id)?;

        let mut grid = parse_grid(&bytes);
        if grid.len() < usize::from(before.pane_height) {
            // A short answer is tmux not describing a full screen, not a
            // smaller screen; retry within the same observation discipline.
            last_mismatch = Some("tmux returned fewer rows than the active pane has");
            continue;
        }
        let screen_rows: Vec<StyledRow> =
            grid.split_off(grid.len() - usize::from(before.pane_height));
        let history_rows = grid;
        let cursor_known = before.cursor_x == after.cursor_x && before.cursor_y == after.cursor_y;
        return assemble(
            payload,
            &instance,
            &before,
            &screen_rows,
            &history_rows,
            cursor_known,
        );
    }
    anyhow::bail!(
        "conflict: {}; the screen was not captured. Observe the Session and retry",
        last_mismatch.unwrap_or("the active pane could not be observed coherently")
    )
}

#[allow(clippy::too_many_arguments)]
fn assemble(
    payload: &SessionCapturePayload,
    instance: &str,
    observation: &PaneObservation,
    screen_rows: &[StyledRow],
    history_rows: &[StyledRow],
    cursor_known: bool,
) -> Result<SessionCaptureResponse> {
    let wanted_text = payload.mode != SessionCaptureMode::Image;
    let wanted_image = payload.mode != SessionCaptureMode::Text;

    let mut text = None;
    let mut history_lines_returned = 0u32;
    let mut history_truncated = false;
    if wanted_text {
        let alternate = observation.alternate_on;
        let history_omitted = alternate && payload.history_lines > 0;
        let built = build_text(
            screen_rows,
            if alternate { &[] } else { history_rows },
            payload.history_lines,
            usize::try_from(observation.history_size).unwrap_or(usize::MAX),
        )?;
        history_lines_returned = built.history_lines_returned;
        history_truncated = built.history_truncated;
        text = Some(SessionCaptureText {
            screen: built.screen,
            history: built.history,
            history_omitted,
        });
    }

    let mut image = None;
    if wanted_image {
        let pending_pixels = u64::from(observation.pane_width)
            .saturating_mul(8)
            .saturating_mul(u64::from(observation.pane_height))
            .saturating_mul(16);
        if pending_pixels > MAX_IMAGE_PIXELS {
            anyhow::bail!(
                "invalid: the visible {cols}×{rows} pane renders to {pending_pixels} pixels, \
                 above the {MAX_IMAGE_PIXELS}-pixel image limit; request text mode or a \
                 smaller pane",
                cols = observation.pane_width,
                rows = observation.pane_height
            );
        }
        let cursor = if cursor_known {
            Some((observation.cursor_x, observation.cursor_y))
        } else {
            None
        };
        let rendered = png::render(
            screen_rows,
            observation.pane_width,
            observation.pane_height,
            cursor,
        );
        if !matches!(rendered.bytes.get(..4), Some([0x89, b'P', b'N', b'G'])) {
            anyhow::bail!(
                "unavailable: the deterministic PNG renderer produced no image; no screenshot \
                 or other fallback is substituted"
            );
        }
        if rendered.bytes.len() > MAX_IMAGE_BYTES {
            anyhow::bail!(
                "invalid: the rendered PNG is {} bytes, above the {MAX_IMAGE_BYTES}-byte \
                 image limit; request text mode instead",
                rendered.bytes.len()
            );
        }
        let byte_length = u64::try_from(rendered.bytes.len()).unwrap_or(u64::MAX);
        image = Some(SessionCaptureImage {
            mime_type: "image/png".to_string(),
            width_px: rendered.width_px,
            height_px: rendered.height_px,
            byte_length,
            missing_glyphs: rendered.missing_glyphs,
            unsupported_styles: rendered.unsupported_styles,
            png_b64: Some(base64::engine::general_purpose::STANDARD.encode(&rendered.bytes)),
        });
    }

    let cursor = SessionCaptureCursor {
        row: observation
            .cursor_y
            .min(observation.pane_height.saturating_sub(1)),
        col: observation
            .cursor_x
            .min(observation.pane_width.saturating_sub(1)),
        known: cursor_known,
    };
    Ok(SessionCaptureResponse {
        name: payload.name.clone(),
        instance_id: instance.to_string(),
        snapshot_id: uuid::Uuid::new_v4().to_string(),
        captured_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        mode: payload.mode,
        rows: observation.pane_height,
        cols: observation.pane_width,
        cursor,
        history_lines_returned,
        history_truncated,
        text,
        image,
    })
}

#[derive(Debug)]
struct BuiltText {
    screen: String,
    history: String,
    history_lines_returned: u32,
    history_truncated: bool,
}

/// Join the parsed rows under the text bound.
///
/// The visible screen is not croppable: if it alone exceeds
/// [`MAX_TEXT_BYTES`] the capture fails explicitly. History is the part that
/// may be shortened, and it is dropped **oldest first at a row boundary**, so
/// what is returned is a contiguous most-recent window whose byte length is
/// bounded.
fn build_text(
    screen_rows: &[StyledRow],
    history_rows: &[StyledRow],
    requested_history: u32,
    history_available_above_window: usize,
) -> Result<BuiltText> {
    let screen_lines: Vec<String> = screen_rows.iter().map(row_text).collect();
    let screen = screen_lines.join("\n");
    if screen.len() > MAX_TEXT_BYTES {
        anyhow::bail!(
            "invalid: the visible screen is {} UTF-8 bytes, above the {MAX_TEXT_BYTES}-byte \
             text limit; the visible grid is never cropped silently",
            screen.len()
        );
    }

    // `requested_history == 0` means no history is wanted. Alternate-screen
    // callers pass an empty slice for the same effect.
    let mut kept: &[StyledRow] = if requested_history == 0 {
        &[]
    } else {
        history_rows
    };
    // Asking for zero history asks for no rows, so nothing about it can be
    // truncated. Otherwise, history exists above this window when tmux reports
    // more rows than the window returned.
    let mut dropped = requested_history > 0 && history_available_above_window > history_rows.len();
    // Drop oldest rows until the joined history fits. Each removed row also
    // removes its separator byte, so the search converges from the front.
    while !kept.is_empty() {
        let bytes: usize = kept.iter().map(|row| row_text(row).len()).sum::<usize>()
            + kept.len().saturating_sub(1);
        if bytes <= MAX_TEXT_BYTES.saturating_sub(screen.len()) {
            break;
        }
        kept = kept.get(1..).unwrap_or_default();
        dropped = true;
    }
    let lines: Vec<String> = kept.iter().map(row_text).collect();
    let history = lines.join("\n");
    Ok(BuiltText {
        screen,
        history,
        history_lines_returned: u32::try_from(kept.len()).unwrap_or(u32::MAX),
        history_truncated: dropped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str) -> StyledRow {
        parse_grid(format!("{text}\n").as_bytes())
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    #[test]
    fn limits_are_rejected_before_any_work() {
        use nession_protocol::contracts::session::v1::SESSION_CAPTURE_MAX_HISTORY_LINES;
        assert!(
            validate_request(SessionCaptureMode::Text, SESSION_CAPTURE_MAX_HISTORY_LINES).is_ok()
        );
        assert!(validate_request(
            SessionCaptureMode::Text,
            SESSION_CAPTURE_MAX_HISTORY_LINES + 1
        )
        .is_err());
        assert!(validate_request(SessionCaptureMode::Image, 1).is_err());
        assert!(validate_request(SessionCaptureMode::Both, 10).is_ok());
    }

    #[test]
    fn history_is_trimmed_oldest_first_at_a_row_boundary() {
        let screen = vec![row("screen")];
        // 2000 rows of ~220 bytes exceed the 256 KiB text bound, so the byte
        // policy must shorten the most-recent window it was given.
        let history: Vec<StyledRow> = (0..2000)
            .map(|index| row(&format!("history-{index:04}-{}", "x".repeat(200))))
            .collect();
        let built = build_text(&screen, &history, 2000, 2000).expect("bounded");
        assert!(built.history_truncated);
        assert!(built.history.len() <= MAX_TEXT_BYTES);
        assert!(built.history_lines_returned < 2000);
        // The kept window is contiguous and most-recent: its last row is the
        // last history row.
        assert!(built
            .history
            .ends_with(&format!("history-1999-{}", "x".repeat(200))));
        // Every kept row is whole: the paragraph has exactly the kept number
        // of newline-separated rows.
        assert_eq!(
            built.history.lines().count(),
            built.history_lines_returned as usize
        );
    }

    #[test]
    fn a_screen_above_the_text_bound_is_an_explicit_error_not_a_crop() {
        let screen = vec![row(&"x".repeat(MAX_TEXT_BYTES + 1))];
        let error = build_text(&screen, &[], 0, 0).expect_err("screen cannot be cropped");
        assert!(format!("{error:#}").contains("never cropped silently"));
    }

    #[test]
    fn a_truncated_window_reports_that_more_history_existed() {
        let screen = vec![row("s")];
        let history = vec![row("a"), row("b")];
        let built = build_text(&screen, &history, 2, 9).expect("bounded");
        assert_eq!(built.history_lines_returned, 2);
        assert!(
            built.history_truncated,
            "nine rows existed above the window"
        );
        let built = build_text(&screen, &history, 2, 2).expect("bounded");
        assert!(!built.history_truncated);
    }

    #[test]
    fn zero_requested_history_returns_none_and_never_claims_truncation() {
        let screen = vec![row("s")];
        let history = vec![row("a")];
        let built = build_text(&screen, &history, 0, 1).expect("bounded");
        assert!(built.history.is_empty());
        assert_eq!(built.history_lines_returned, 0);
        assert!(!built.history_truncated);
    }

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
}
