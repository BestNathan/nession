//! `nession_server_image_pull` — Server-owned OCI registry pull submit & status (#4930).
//!
//! Imports an external OCI EROFS image through the Server's canonical catalog
//! and credential boundary, or queries the status of an existing pull operation.

use async_trait::async_trait;
use nession_protocol::contracts::image::v1::{
    ImagePullOperation, ImagePullResolvePayload, ImagePullStorageMode, ImagePullSubmitPayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, schema_for, ToolContext, ToolHandler};

pub struct NessionServerImagePull;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// External OCI reference to pull into the Server catalog (mutually exclusive with operation_id).
    #[serde(default)]
    oci_ref: Option<String>,
    /// Existing pull operation_id to query status (mutually exclusive with oci_ref).
    #[serde(default)]
    operation_id: Option<String>,
    /// Target Linux platform (default: "linux/amd64").
    #[serde(default)]
    platform: Option<String>,
    /// Optional local catalog tag to assign on pull.
    #[serde(default)]
    local_tag: Option<String>,
    /// Explicit idempotency request_id for pull submission.
    #[serde(default)]
    request_id: Option<String>,
    /// Server storage mode: "cache_on_server" (default, downloads and caches EROFS blob in Server
    /// CAS) or "reference_only" (validates remote metadata and persists durable remote OCI source
    /// locations in SQLite without downloading the EROFS blob; Phase 1 supports public/anonymous
    /// external OCI registries only).
    #[serde(default)]
    storage_mode: Option<ImagePullStorageMode>,
}

/// Typed summary of an OCI pull operation (#4930, #5791).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct PullOperationSummary {
    /// Stable pull operation identifier.
    pub operation_id: String,
    /// Original external OCI reference.
    pub reference: String,
    /// Target local Server Catalog repository.
    pub local_repository: String,
    /// Target local Server Catalog tag.
    pub local_tag: String,
    /// Current pull lifecycle phase.
    pub phase: String,
    /// Bytes downloaded so far.
    pub bytes_downloaded: u64,
    /// Total expected bytes, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    /// Resolved immutable manifest digest once published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_digest: Option<String>,
    /// Primary EROFS layer digest once resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_digest: Option<String>,
    /// Target Linux platform string.
    pub platform: String,
    /// Whether the artifact was already cached in the Server store.
    pub already_present: bool,
    /// Server storage mode ("cache_on_server" or "reference_only").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_mode: Option<String>,
    /// Operation error message if failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl From<ImagePullOperation> for PullOperationSummary {
    fn from(op: ImagePullOperation) -> Self {
        Self {
            operation_id: op.operation_id,
            reference: op.reference,
            local_repository: op.local_repository,
            local_tag: op.local_tag,
            phase: format!("{:?}", op.phase).to_lowercase(),
            bytes_downloaded: op.bytes_downloaded,
            total_bytes: op.total_bytes,
            manifest_digest: op.manifest_digest,
            layer_digest: op.layer_digest,
            platform: op.platform,
            already_present: op.already_present,
            storage_mode: op.storage_mode.map(|m| match m {
                ImagePullStorageMode::CacheOnServer => "cache_on_server".to_string(),
                ImagePullStorageMode::ReferenceOnly => "reference_only".to_string(),
            }),
            error: op.error,
        }
    }
}

/// Stabilized MCP output for `nession_server_image_pull` (#4930).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ImagePullOutput {
    /// Whether the pull submission or status query succeeded.
    pub success: bool,
    /// Stable pull operation identifier assigned by the Server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    /// Observed state of the OCI pull operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<PullOperationSummary>,
    /// Typed error message when pull resolution, submission, or lookup failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[async_trait]
impl ToolHandler for NessionServerImagePull {
    fn name(&self) -> &'static str {
        "nession_server_image_pull"
    }

    fn description(&self) -> &'static str {
        "Submit an OCI EROFS image pull or reference-only registration into the Nession Server \
         catalog (passing oci_ref and optional storage_mode='cache_on_server'|'reference_only'), \
         or query the status of an existing pull operation (passing operation_id). Phase 1 \
         reference_only supports public/anonymous external OCI registries only. Pull credentials \
         and origin policy remain strictly on the Server."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<Arguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<ImagePullOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        let oci_ref = args
            .oci_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let op_id = args
            .operation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match (oci_ref, op_id) {
            (Some(_), Some(_)) | (None, None) => Err(ToolError::invalid_argument(
                "provide exactly one of 'oci_ref' (to submit a pull) or 'operation_id' (to query status)",
            )),
            (None, Some(operation_id)) => {
                let reply = context.cluster.image_pull_get(operation_id).await?;
                let out = ImagePullOutput {
                    success: reply.success,
                    operation_id: Some(operation_id.to_string()),
                    operation: reply.operation.map(PullOperationSummary::from),
                    error: reply.error,
                };
                reply_value(&out)
            }
            (Some(reference), None) => {
                let platform = args.platform.unwrap_or_else(|| "linux/amd64".to_string());
                let resolved = context
                    .cluster
                    .image_pull_resolve(ImagePullResolvePayload {
                        reference: reference.to_string(),
                        platform,
                        credential_ref: None,
                        local_repository: None,
                        local_tag: args.local_tag.clone(),
                    })
                    .await?;
                if !resolved.success {
                    let out = ImagePullOutput {
                        success: false,
                        operation_id: None,
                        operation: None,
                        error: resolved.error,
                    };
                    return reply_value(&out);
                }
                let Some(res) = resolved.resolution else {
                    return Err(ToolError::backend(
                        "server.image.pull.resolve returned no resolution",
                    ));
                };
                let request_id = args
                    .request_id
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let submitted = context
                    .cluster
                    .image_pull_submit(ImagePullSubmitPayload {
                        request_id,
                        resolution_id: res.resolution_id,
                        local_repository: res.suggested_repository,
                        local_tag: args.local_tag.unwrap_or(res.suggested_tag),
                        expected_tag_digest: res.existing_tag_digest,
                        storage_mode: args.storage_mode,
                    })
                    .await?;
                let out = ImagePullOutput {
                    success: submitted.success,
                    operation_id: submitted.operation_id,
                    operation: submitted.operation.map(PullOperationSummary::from),
                    error: submitted.error,
                };
                reply_value(&out)
            }
        }
    }
}
