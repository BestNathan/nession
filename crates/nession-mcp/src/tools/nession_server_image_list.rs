//! `nession_server_image_list` — Server-owned image catalog list/inspect (#4930).
//!
//! Strictly read-only: never pulls, prepares, or mounts an image.

use async_trait::async_trait;
use nession_protocol::contracts::image::v1::{ImageDescriptor, ImageGetPayload, ImageListPayload};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, schema_for, ToolContext, ToolHandler};

pub struct NessionServerImageList;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Optional image digest (`sha256:...`) or alias to inspect a single image.
    /// Omit to list images in the Server catalog.
    #[serde(default)]
    image_ref: Option<String>,
    /// Optional substring query when listing images.
    #[serde(default)]
    query: Option<String>,
    /// Maximum number of images to return when listing (default 100).
    #[serde(default)]
    limit: Option<u32>,
}

/// Typed summary of one catalog image returned by `nession_server_image_list` (#4930).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ImageCatalogEntry {
    /// Immutable image digest (`sha256:...`), if published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// Optional logical alias or tag assigned in the Server catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Total image byte size in the Server blob store.
    pub size_bytes: u64,
    /// Unix timestamp (seconds) when the image was created.
    pub created_at: u64,
}

impl From<ImageDescriptor> for ImageCatalogEntry {
    fn from(d: ImageDescriptor) -> Self {
        Self {
            digest: d.digest,
            alias: d.alias,
            size_bytes: d.size_bytes,
            created_at: d.created_at,
        }
    }
}

/// Stabilized MCP output for `nession_server_image_list` (#4930).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ImageCatalogOutput {
    /// Whether the catalog query succeeded.
    pub success: bool,
    /// List of catalog image entries returned in list mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<ImageCatalogEntry>>,
    /// Single inspected image entry returned in inspect mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageCatalogEntry>,
    /// Error message when the query failed or the image was not found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[async_trait]
impl ToolHandler for NessionServerImageList {
    fn name(&self) -> &'static str {
        "nession_server_image_list"
    }

    fn description(&self) -> &'static str {
        "Read-only list or inspect of EROFS images in the Nession Server catalog. Pass image_ref \
         (sha256 digest or alias) to inspect one image, or omit it to list available images. \
         Never triggers a pull or mount."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<Arguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<ImageCatalogOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        if let Some(raw_ref) = args
            .image_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let (digest, alias) = if raw_ref.starts_with("sha256:") {
                (Some(raw_ref.to_string()), None)
            } else {
                (None, Some(raw_ref.to_string()))
            };
            let reply = context
                .cluster
                .image_get(ImageGetPayload { digest, alias })
                .await?;
            let out = ImageCatalogOutput {
                success: reply.success,
                images: None,
                image: reply.image.map(ImageCatalogEntry::from),
                error: reply.error,
            };
            return reply_value(&out);
        }
        let reply = context
            .cluster
            .image_list(ImageListPayload {
                query: args.query.unwrap_or_default(),
                limit: args.limit.unwrap_or(100),
                offset: 0,
            })
            .await?;
        let out = ImageCatalogOutput {
            success: reply.error.is_none(),
            images: Some(
                reply
                    .images
                    .into_iter()
                    .map(ImageCatalogEntry::from)
                    .collect(),
            ),
            image: None,
            error: reply.error,
        };
        reply_value(&out)
    }
}
