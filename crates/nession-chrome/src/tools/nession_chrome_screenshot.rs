//! `nession_chrome_screenshot` — bounded PNG screenshot returning a native MCP
//! image content block with NO `image_b64` in `structuredContent` (#5309 SC-05).

use std::sync::Arc;

use async_trait::async_trait;
use nession_mcp::tool::{
    parse_arguments, reply_value, schema_for, ToolContent, ToolContext, ToolHandler, ToolReply,
};
use nession_mcp::ToolError;
use nession_protocol::contracts::mcp::v1::McpToolDescriptor;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::manager::ChromeManager;
use crate::model::{ChromeOutcomeCode, ChromeTabHandle, ChromeViewportMetrics};
use crate::protocol::screenshot::v1::ChromeScreenshotRequestV1;

const NAME: &str = "nession_chrome_screenshot";
const DESCRIPTION: &str = "Capture a bounded PNG screenshot of an authorized Chrome tab; bytes travel as a native MCP image block and never appear in structuredContent.";

#[derive(Debug, Serialize, schemars::JsonSchema)]
struct ScreenshotMetadataOutput {
    /// Typed operation outcome code.
    outcome: ChromeOutcomeCode,
    /// Owning Agent identifier.
    agent_id: String,
    /// Handle of the captured tab.
    handle: ChromeTabHandle,
    /// Document epoch observed during screenshot capture.
    document_epoch: u64,
    /// Current URL of the captured tab.
    url: String,
    /// Origin of the captured tab.
    origin: String,
    /// Image MIME type (`image/png`).
    mime_type: String,
    /// Rendered PNG width in pixels.
    width_px: u32,
    /// Rendered PNG height in pixels.
    height_px: u32,
    /// Encoded PNG byte length (image bytes travel as a native MCP image content block).
    byte_length: u64,
    /// Optional CSS viewport metrics captured with the screenshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    viewport: Option<ChromeViewportMetrics>,
}

pub(super) struct Tool(pub Arc<ChromeManager>);

pub(super) fn descriptor() -> McpToolDescriptor {
    super::descriptor::<ChromeScreenshotRequestV1, ScreenshotMetadataOutput>(NAME, DESCRIPTION)
}

#[async_trait]
impl ToolHandler for Tool {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Map<String, Value> {
        super::mcp_input_schema::<ChromeScreenshotRequestV1>(NAME)
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<ScreenshotMetadataOutput>()
    }

    async fn call(
        &self,
        _context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let (meta, _) = self.execute(arguments).await?;
        reply_value(&meta)
    }

    async fn call_reply(
        &self,
        _context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<ToolReply, ToolError> {
        let (meta, image_b64) = self.execute(arguments).await?;
        let structured = reply_value(&meta)?;
        Ok(
            ToolReply::from_value(structured).with_content(ToolContent::Image {
                data: image_b64,
                mime_type: meta.mime_type,
            }),
        )
    }
}

impl Tool {
    async fn execute(
        &self,
        arguments: Map<String, Value>,
    ) -> Result<(ScreenshotMetadataOutput, String), ToolError> {
        super::require_agent_id(&arguments)?;
        let req = parse_arguments::<ChromeScreenshotRequestV1>(arguments)?;
        self.0
            .check_agent(req.agent_id.as_deref())
            .map_err(super::map_fault)?;
        let shot = self
            .0
            .screenshot(
                &req.chrome_id,
                &req.expected_instance_id,
                &req.tab_id,
                req.full_page,
            )
            .await
            .map_err(super::map_fault)?;
        let meta = ScreenshotMetadataOutput {
            outcome: ChromeOutcomeCode::Ok,
            agent_id: self.0.agent_id().to_owned(),
            handle: shot.handle,
            document_epoch: shot.document_epoch,
            url: shot.url,
            origin: shot.origin,
            mime_type: shot.mime_type,
            width_px: shot.width_px,
            height_px: shot.height_px,
            byte_length: shot.byte_length,
            viewport: shot.viewport,
        };
        Ok((meta, shot.image_b64))
    }
}
