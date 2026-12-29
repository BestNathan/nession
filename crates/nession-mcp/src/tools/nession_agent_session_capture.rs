//! `nession_agent_session_capture` — Agent-owned terminal observation (#4860).
//!
//! The Agent resolves the Session's durable incarnation, reads its active pane
//! through the canonical tmux SDK, and derives both halves of one snapshot:
//! normalized text and a deterministic PNG. This Tool is read-only and never
//! attaches, resizes or takes the ControlLease.
//!
//! The structured reply is a Tool-owned projection of
//! [`SessionCaptureResponse`] plus the explicitly named `agent_id`; its
//! `png_b64` wire carrier never reaches MCP. The bytes travel as a native MCP
//! image content block, and text mode also contributes the screen/history as a
//! readable text block rather than only JSON-escaped data. A caller that asked
//! for an image and did not receive one gets an explicit renderer failure,
//! never a text-only result presented as success.

use async_trait::async_trait;
use base64::Engine;
use nession_protocol::contracts::session::v1::{
    validate_session_capture_request, SessionCaptureCursor, SessionCaptureImage,
    SessionCaptureMode, SessionCapturePayload, SessionCaptureResponse, SessionCaptureText,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ToolError;
use crate::tool::{
    non_empty, parse_arguments, reply_value, schema_for, ToolContent, ToolContext, ToolHandler,
    ToolReply,
};

/// The Tool definition.
pub struct NessionAgentSessionCapture;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// The Agent node that owns the Session.
    agent_id: String,
    /// The Session (tmux session) name.
    name: String,
    /// The durable instance the caller last observed (from create/list/get).
    expected_instance_id: String,
    /// `text` (default), `image`, or `both` derived from the same snapshot.
    #[serde(default)]
    mode: SessionCaptureMode,
    /// Scrollback rows above the visible screen, 0..=2000. Must be 0 for
    /// image-only mode, which renders the visible screen.
    #[serde(default)]
    history_lines: u32,
}

/// The success `structuredContent` this Tool returns.
///
/// This is [`SessionCaptureResponse`] under the MCP edge's own name: it adds
/// the explicit `agent_id` the caller addressed and omits the `png_b64` wire
/// carrier, which becomes a native image block instead.
#[derive(Debug, Serialize, schemars::JsonSchema)]
struct CaptureOutput {
    /// The Agent node that owns the captured Session.
    agent_id: String,
    /// The Session's display name, as the caller addressed it.
    name: String,
    /// The durable tmux incarnation that was captured.
    instance_id: String,
    /// Opaque identity of this observation; it names the snapshot, not a lock.
    snapshot_id: String,
    /// RFC 3339 UTC timestamp of the capture.
    captured_at: String,
    /// Which halves this snapshot carries.
    mode: SessionCaptureMode,
    /// The visible pane's height in terminal rows.
    rows: u16,
    /// The visible pane's width in terminal columns.
    cols: u16,
    /// Cursor position and whether it belongs to this snapshot.
    cursor: SessionCaptureCursor,
    /// How many history rows the reply actually carries.
    history_lines_returned: u32,
    /// True when more history existed above the returned window.
    history_truncated: bool,
    /// The normalized text half, when requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<CaptureTextOutput>,
    /// The rendered image descriptor, when requested. The PNG bytes are a
    /// separate native MCP image block.
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<CaptureImageOutput>,
}

/// The text half of [`CaptureOutput`].
#[derive(Debug, Serialize, schemars::JsonSchema)]
struct CaptureTextOutput {
    /// The visible pane, physical row breaks preserved, ANSI/OSC/control
    /// sequences removed.
    screen: String,
    /// Bounded scrollback above the visible pane, oldest first.
    history: String,
    /// True when history was requested but the alternate screen has none.
    history_omitted: bool,
}

/// The image descriptor half of [`CaptureOutput`].
#[derive(Debug, Serialize, schemars::JsonSchema)]
struct CaptureImageOutput {
    /// Always `image/png` in this version.
    mime_type: String,
    /// The rendered image's width in pixels.
    width_px: u32,
    /// The rendered image's height in pixels.
    height_px: u32,
    /// The encoded PNG's byte length.
    byte_length: u64,
    /// Glyphs the deterministic renderer had no bitmap for.
    missing_glyphs: u32,
    /// Style attributes the renderer could not represent.
    unsupported_styles: u32,
}

impl CaptureOutput {
    fn new(agent_id: &str, capture: &SessionCaptureResponse) -> Self {
        Self {
            agent_id: agent_id.to_string(),
            name: capture.name.clone(),
            instance_id: capture.instance_id.clone(),
            snapshot_id: capture.snapshot_id.clone(),
            captured_at: capture.captured_at.clone(),
            mode: capture.mode,
            rows: capture.rows,
            cols: capture.cols,
            cursor: capture.cursor,
            history_lines_returned: capture.history_lines_returned,
            history_truncated: capture.history_truncated,
            text: capture.text.as_ref().map(text_output),
            image: capture.image.as_ref().map(image_output),
        }
    }
}

fn text_output(text: &SessionCaptureText) -> CaptureTextOutput {
    CaptureTextOutput {
        screen: text.screen.clone(),
        history: text.history.clone(),
        history_omitted: text.history_omitted,
    }
}

fn image_output(image: &SessionCaptureImage) -> CaptureImageOutput {
    CaptureImageOutput {
        mime_type: image.mime_type.clone(),
        width_px: image.width_px,
        height_px: image.height_px,
        byte_length: image.byte_length,
        missing_glyphs: image.missing_glyphs,
        unsupported_styles: image.unsupported_styles,
    }
}

#[async_trait]
impl ToolHandler for NessionAgentSessionCapture {
    fn name(&self) -> &'static str {
        "nession_agent_session_capture"
    }

    fn description(&self) -> &'static str {
        "Capture one tmux Session's active pane on an explicitly named Agent node. \
         `agent_id`, `name` and `expected_instance_id` are required. `mode` is `text` \
         (default normalized text), `image` (a deterministic PNG of the visible screen) or \
         `both` (same snapshot; choose this for human screen viewing). `history_lines` returns bounded scrollback above the visible \
         screen; it must be 0 for image-only mode and is omitted while an alternate screen is \
         active. The image is returned as a native MCP image block and its base64 never appears \
         in structuredContent. The call is read-only: it never attaches to, resizes or takes \
         control of the Session. Capture before terminal input and after every state-changing \
         batch to verify actual interaction state; an input delivery receipt alone cannot prove submission."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<Arguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<CaptureOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        self.call_reply(context, arguments)
            .await
            .map(|reply| reply.structured)
    }

    async fn call_reply(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<ToolReply, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        non_empty(&arguments.agent_id, "agent_id")?;
        non_empty(&arguments.name, "name")?;
        crate::tool::reject_undeclared_scoped_session_id(&arguments.name)?;
        non_empty(&arguments.expected_instance_id, "expected_instance_id")?;
        validate_session_capture_request(arguments.mode, arguments.history_lines)
            .map_err(ToolError::invalid_argument)?;
        let agent_id = arguments.agent_id;
        let capture = context
            .node
            .capture_session(
                &agent_id,
                SessionCapturePayload {
                    name: arguments.name,
                    expected_instance_id: arguments.expected_instance_id,
                    mode: arguments.mode,
                    history_lines: arguments.history_lines,
                },
            )
            .await?;
        render(&agent_id, capture)
    }
}

/// Split the PNG carrier from the structured reply and add readable content.
fn render(agent_id: &str, capture: SessionCaptureResponse) -> Result<ToolReply, ToolError> {
    let wants_image = capture.mode != SessionCaptureMode::Text;
    let mut image_content = None;
    if wants_image {
        let image = capture.image.as_ref().ok_or_else(|| {
            ToolError::backend(
                "the Agent reported a successful image capture without image metadata; \
                 no image is substituted",
            )
        })?;
        let encoded = image.png_b64.as_deref().ok_or_else(|| {
            ToolError::backend(
                "the deterministic renderer produced no PNG bytes; no screenshot or other \
                 fallback is substituted",
            )
        })?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|error| {
                ToolError::backend(format!(
                    "the Agent's PNG bytes are not valid base64: {error}"
                ))
            })?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) != image.byte_length {
            return Err(ToolError::backend(format!(
                "the Agent's PNG byte_length ({}) does not match the decoded image ({} bytes)",
                image.byte_length,
                bytes.len()
            )));
        }
        image_content = Some(ToolContent::Image {
            data: encoded.to_string(),
            mime_type: image.mime_type.clone(),
        });
    } else if capture.image.is_some() {
        return Err(ToolError::backend(
            "the Agent returned image bytes for a text-only capture",
        ));
    }

    let mut reply = ToolReply {
        structured: reply_value(&CaptureOutput::new(agent_id, &capture))?,
        content: Vec::new(),
        is_error: false,
        hints: Vec::new(),
    };
    // Text mode's readable representation: the captured screen and its
    // history as text blocks, never only JSON-escaped terminal text.
    if let Some(text) = capture.text.as_ref() {
        reply = reply.with_content(ToolContent::Text(readable_text(text)));
    }
    if let Some(image_content) = image_content {
        reply = reply.with_content(image_content);
    }
    Ok(reply)
}

/// The human-readable text half, with explicit sections only when populated.
fn readable_text(text: &SessionCaptureText) -> String {
    let mut readable = text.screen.clone();
    if !text.history.is_empty() {
        if !readable.is_empty() {
            readable.push_str("\n\n");
        }
        readable.push_str("--- history ---\n");
        readable.push_str(&text.history);
    }
    if text.history_omitted {
        if !readable.is_empty() {
            readable.push_str("\n\n");
        }
        readable.push_str(
            "--- history omitted: the active pane is on the alternate screen, which has no \
             main-screen scrollback ---",
        );
    }
    readable
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_support::{arguments, context, Recorded, Recording};
    use std::sync::Arc;

    #[tokio::test]
    async fn it_captures_on_the_named_agent_with_the_observed_instance() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionAgentSessionCapture
            .call_reply(
                &context(&recorder),
                arguments(serde_json::json!({
                    "agent_id": "agent-1",
                    "name": "work",
                    "expected_instance_id": "instance-a"
                })),
            )
            .await
            .expect("reply");
        assert!(!reply.is_error);
        assert_eq!(reply.structured["agent_id"], "agent-1");
        assert_eq!(reply.structured["name"], "work");
        assert_eq!(
            reply.content,
            vec![ToolContent::Text("ok".to_string())],
            "text mode contributes the readable screen, never an image block"
        );
        assert_eq!(
            recorder.calls(),
            vec![Recorded::CaptureSession(
                "agent-1".to_string(),
                "work".to_string(),
                "instance-a".to_string(),
                SessionCaptureMode::Text,
                0
            )]
        );
    }

    #[tokio::test]
    async fn an_image_is_a_native_block_and_never_inside_structured_content() {
        let recorder = Arc::new(Recording::default());
        recorder.set_capture_reply(serde_json::json!({
            "name": "work",
            "instance_id": "instance-a",
            "snapshot_id": "snap",
            "captured_at": "2026-01-01T00:00:00.000Z",
            "mode": "image",
            "rows": 2,
            "cols": 2,
            "cursor": { "row": 0, "col": 0, "known": true },
            "history_lines_returned": 0,
            "history_truncated": false,
            "image": {
                "mime_type": "image/png",
                "width_px": 16,
                "height_px": 32,
                "byte_length": 4,
                "missing_glyphs": 0,
                "unsupported_styles": 0,
                "png_b64": "iVBORw=="
            }
        }));
        let reply = NessionAgentSessionCapture
            .call_reply(
                &context(&recorder),
                arguments(serde_json::json!({
                    "agent_id": "agent-1",
                    "name": "work",
                    "expected_instance_id": "instance-a",
                    "mode": "image"
                })),
            )
            .await
            .expect("reply");
        assert_eq!(
            reply.content,
            vec![ToolContent::Image {
                data: "iVBORw==".to_string(),
                mime_type: "image/png".to_string()
            }]
        );
        assert!(reply.structured["image"].get("png_b64").is_none());
        assert_eq!(reply.structured["agent_id"], "agent-1");
    }

    #[tokio::test]
    async fn both_mode_carries_the_readable_screen_and_the_same_snapshot_image() {
        let recorder = Arc::new(Recording::default());
        recorder.set_capture_reply(serde_json::json!({
            "name": "work",
            "instance_id": "instance-a",
            "snapshot_id": "snap-both",
            "captured_at": "2026-01-01T00:00:00.000Z",
            "mode": "both",
            "rows": 2,
            "cols": 4,
            "cursor": { "row": 1, "col": 0, "known": true },
            "history_lines_returned": 1,
            "history_truncated": false,
            "text": { "screen": "main", "history": "before", "history_omitted": false },
            "image": {
                "mime_type": "image/png",
                "width_px": 32,
                "height_px": 32,
                "byte_length": 4,
                "missing_glyphs": 0,
                "unsupported_styles": 0,
                "png_b64": "iVBORw=="
            }
        }));
        let reply = NessionAgentSessionCapture
            .call_reply(
                &context(&recorder),
                arguments(serde_json::json!({
                    "agent_id": "agent-1",
                    "name": "work",
                    "expected_instance_id": "instance-a",
                    "mode": "both",
                    "history_lines": 1
                })),
            )
            .await
            .expect("reply");
        assert_eq!(reply.structured["snapshot_id"], "snap-both");
        assert_eq!(reply.structured["text"]["screen"], "main");
        assert_eq!(
            reply.content,
            vec![
                ToolContent::Text("main\n\n--- history ---\nbefore".to_string()),
                ToolContent::Image {
                    data: "iVBORw==".to_string(),
                    mime_type: "image/png".to_string()
                }
            ]
        );
    }

    #[tokio::test]
    async fn image_mode_without_bytes_is_an_explicit_failure() {
        let recorder = Arc::new(Recording::default());
        recorder.set_capture_reply(serde_json::json!({
            "name": "work",
            "instance_id": "instance-a",
            "snapshot_id": "snap",
            "captured_at": "2026-01-01T00:00:00.000Z",
            "mode": "image",
            "rows": 2,
            "cols": 2,
            "cursor": { "row": 0, "col": 0, "known": true },
            "history_lines_returned": 0,
            "history_truncated": false,
            "image": {
                "mime_type": "image/png",
                "width_px": 16,
                "height_px": 32,
                "byte_length": 4,
                "missing_glyphs": 0,
                "unsupported_styles": 0
            }
        }));
        let error = NessionAgentSessionCapture
            .call_reply(
                &context(&recorder),
                arguments(serde_json::json!({
                    "agent_id": "agent-1",
                    "name": "work",
                    "expected_instance_id": "instance-a",
                    "mode": "image"
                })),
            )
            .await
            .expect_err("no bytes");
        assert_eq!(error.kind, crate::error::ToolErrorKind::Backend);
    }

    #[tokio::test]
    async fn image_only_rejects_a_history_request_before_dispatch() {
        let recorder = Arc::new(Recording::default());
        let error = NessionAgentSessionCapture
            .call_reply(
                &context(&recorder),
                arguments(serde_json::json!({
                    "agent_id": "agent-1",
                    "name": "work",
                    "expected_instance_id": "instance-a",
                    "mode": "image",
                    "history_lines": 5
                })),
            )
            .await
            .expect_err("image plus history");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());
    }

    #[test]
    fn its_schema_requires_the_binding_and_bounds_the_mode() {
        let schema = NessionAgentSessionCapture.input_schema();
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(
            schema["required"],
            serde_json::json!(["agent_id", "name", "expected_instance_id"])
        );
        assert!(schema["properties"].get("mode").is_some());
        assert!(schema["properties"].get("history_lines").is_some());
    }
}
