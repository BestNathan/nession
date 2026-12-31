//! `nession_server_image_list` — Server-owned canonical image library list/inspect (#4930, #5791).
//!
//! Backed by `server.image.library.list` and `server.image.library.get`.
//! Strictly read-only: never pulls, prepares, or mounts an image.

use async_trait::async_trait;
use nession_protocol::contracts::image::v1::{
    ImageLibraryEntry, ImageLibraryGetPayload, ImageLibraryLayer, ImageLibraryListPayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, schema_for, ToolContext, ToolHandler};

pub struct NessionServerImageList;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Optional manifest digest (`sha256:...`), layer digest, `repository:tag`,
    /// or unambiguous legacy alias to inspect a single image. Omit to list images
    /// in the canonical Server catalog library.
    #[serde(default)]
    image_ref: Option<String>,
    /// Optional exact Server Catalog repository filter (list mode) or scope
    /// for a bare tag (inspect mode).
    #[serde(default)]
    repository: Option<String>,
    /// Optional substring query when listing images.
    #[serde(default)]
    query: Option<String>,
    /// Maximum number of images to return when listing (default 100).
    #[serde(default)]
    limit: Option<u32>,
}

/// One descriptor layer of a canonical catalog image (#5791).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ImageCatalogLayer {
    /// Immutable object digest (`sha256:...`).
    pub digest: String,
    /// OCI media type of the descriptor object.
    pub media_type: String,
    /// Verified byte size of the object.
    pub size_bytes: u64,
    /// Catalog reference role (for example `layer`, `config`, or `device`).
    pub role: String,
}

impl From<ImageLibraryLayer> for ImageCatalogLayer {
    fn from(layer: ImageLibraryLayer) -> Self {
        Self {
            digest: layer.digest,
            media_type: layer.media_type,
            size_bytes: layer.size_bytes,
            role: layer.role,
        }
    }
}

/// Credential-free remote OCI registry location for a catalog image (#5845).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ImageRemoteSourceSummary {
    /// Registry origin URL (scheme + authority, no credentials).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Remote OCI repository path.
    pub repository: String,
    /// Authentication mode (`"anonymous"` in Phase 1).
    pub auth_mode: String,
}

/// Typed canonical summary of one catalog image returned by `nession_server_image_list` (#4930, #5791).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ImageCatalogEntry {
    /// Immutable OCI Manifest/Index/Composite digest, when readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_digest: Option<String>,
    /// Immutable image digest (`manifest_digest` when readable, otherwise legacy row digest).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// Server Catalog repository name, when present.
    #[serde(default)]
    pub repository: String,
    /// Mutable repository-scoped Tags resolving to `manifest_digest`, sorted.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Optional legacy alias or first catalog tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Target platform (`os/arch`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Advisory `io.nession.kind` role (`base_runtime`, `tool`, or `directory`), when readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_kind: Option<String>,
    /// Primary EROFS layer digest, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_digest: Option<String>,
    /// Descriptor edges of this catalog revision.
    #[serde(default)]
    pub layers: Vec<ImageCatalogLayer>,
    /// Original external OCI reference when imported via `server.image.pull.*`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_ref: Option<String>,
    /// Server storage mode (`"cache_on_server"` or `"reference_only"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_mode: Option<String>,
    /// Durable remote OCI distribution sources registered for this image (no credentials).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_sources: Vec<ImageRemoteSourceSummary>,
    /// Total image byte size in the Server blob store.
    pub size_bytes: u64,
    /// Unix timestamp (seconds) when the image was created.
    pub created_at: u64,
}

impl From<ImageLibraryEntry> for ImageCatalogEntry {
    fn from(entry: ImageLibraryEntry) -> Self {
        let digest = entry
            .manifest_digest
            .clone()
            .or_else(|| entry.image.digest.clone());
        let layer_digest = entry
            .layers
            .iter()
            .find(|l| l.role == "layer")
            .map(|l| l.digest.clone());
        let alias = entry
            .image
            .alias
            .clone()
            .or_else(|| entry.tags.first().cloned());
        Self {
            manifest_digest: entry.manifest_digest,
            digest,
            repository: entry.repository,
            tags: entry.tags,
            alias,
            platform: entry.platform,
            image_kind: entry.image_kind,
            layer_digest,
            layers: entry
                .layers
                .into_iter()
                .map(ImageCatalogLayer::from)
                .collect(),
            origin_ref: entry.origin_ref,
            storage_mode: entry.storage_mode.map(|m| match m {
                nession_protocol::contracts::image::v1::ImagePullStorageMode::CacheOnServer => {
                    "cache_on_server".to_string()
                }
                nession_protocol::contracts::image::v1::ImagePullStorageMode::ReferenceOnly => {
                    "reference_only".to_string()
                }
            }),
            remote_sources: entry
                .remote_sources
                .unwrap_or_default()
                .into_iter()
                .map(|s| ImageRemoteSourceSummary {
                    origin: s.origin,
                    repository: s.repository,
                    auth_mode: match s.auth_mode {
                        nession_protocol::contracts::session::v1::ImageDistributionAuthMode::ServerToken => {
                            "server_token".to_string()
                        }
                        nession_protocol::contracts::session::v1::ImageDistributionAuthMode::Anonymous => {
                            "anonymous".to_string()
                        }
                    },
                })
                .collect(),
            size_bytes: entry.image.size_bytes,
            created_at: entry.image.created_at,
        }
    }
}

/// Stabilized MCP output for `nession_server_image_list` (#4930, #5791).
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
        "Read-only list or inspect of EROFS images in the canonical Nession Server catalog \
         library (`server.image.library.*`). Pass image_ref (manifest digest, layer digest, \
         repository:tag, or unambiguous legacy alias) to inspect one image, or omit it to list \
         available images. Never triggers a pull or mount."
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
        let repository = args
            .repository
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(raw_ref) = args
            .image_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let reply = context
                .cluster
                .image_library_get(ImageLibraryGetPayload {
                    reference: raw_ref.to_string(),
                    repository,
                })
                .await?;
            let out = ImageCatalogOutput {
                success: reply.success,
                images: None,
                image: reply.entry.map(ImageCatalogEntry::from),
                error: reply.error,
            };
            return reply_value(&out);
        }
        let reply = context
            .cluster
            .image_library_list(ImageLibraryListPayload {
                query: args.query.unwrap_or_default(),
                repository: repository.unwrap_or_default(),
                limit: args.limit.unwrap_or(100),
                offset: 0,
            })
            .await?;
        let out = ImageCatalogOutput {
            success: reply.success,
            images: Some(
                reply
                    .entries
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
