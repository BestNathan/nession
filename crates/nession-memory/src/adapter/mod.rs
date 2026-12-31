//! Pluggable [`MemoryStorageAdapter`] isolating compression policy per backend
//! (`SC-03`, `SC-04`).

pub mod github_repo;
pub mod local_cas;
pub mod s3;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::MemoryError;
use crate::identity::{
    CanonicalConversationIdentity, ConversationManifest, SegmentIdempotencyKey, TombstoneRecord,
};

pub use github_repo::{promote_node_refs, GitHubRepoAdapter, GitHubRepoAdapterConfig};
pub use local_cas::LocalCasAdapter;
pub use s3::{S3AdapterConfig, S3CompatibleAdapter};

/// Compression format controlled strictly by each storage adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "encoding", rename_all = "snake_case")]
pub enum SegmentCompression {
    /// Uncompressed readable `.jsonl` (default for `GitHubRepoAdapter`).
    Identity,
    /// `zstd`-compressed blobs (default for `LocalCasAdapter` and `S3CompatibleAdapter`).
    Zstd { level: i32 },
}

impl SegmentCompression {
    pub fn content_encoding_label(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Zstd { .. } => "zstd",
        }
    }
}

/// Declared adapter capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterCapabilities {
    pub adapter_name: String,
    pub compression: SegmentCompression,
    pub supports_conditional_put: bool,
    pub supports_batch_commit: bool,
    pub supports_per_node_refs: bool,
    pub supports_client_aead: bool,
}

/// Locator addressing one sealed immutable segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentLocator {
    pub identity: CanonicalConversationIdentity,
    pub source_generation: u64,
    pub segment_seq: u32,
    pub year: i32,
    pub month: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
}

impl SegmentLocator {
    pub fn relative_path(&self) -> String {
        format!(
            "{}/gen-{}/seg-{:04}.jsonl",
            self.identity.storage_path_prefix(self.year, self.month),
            self.source_generation,
            self.segment_seq
        )
    }
}

/// Request to persist one sealed immutable segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutSegmentRequest {
    pub key: SegmentIdempotencyKey,
    pub year: i32,
    pub month: u32,
    pub logical_bytes: Vec<u8>,
    pub line_count: u64,
    pub created_at: DateTime<Utc>,
}

impl PutSegmentRequest {
    pub fn locator(&self) -> SegmentLocator {
        SegmentLocator {
            identity: self.key.identity.clone(),
            source_generation: self.key.source_generation,
            segment_seq: self.key.segment_seq,
            year: self.year,
            month: self.month,
            expected_sha256: Some(self.key.segment_sha256.clone()),
        }
    }
}

/// Idempotent write outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PutOutcome {
    Created,
    AlreadyExists,
}

/// Receipt returned by [`MemoryStorageAdapter::put_segment`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutSegmentReceipt {
    pub outcome: PutOutcome,
    pub object_path: String,
    pub logical_sha256: String,
    pub logical_bytes: u64,
    pub stored_bytes: u64,
    pub compression: SegmentCompression,
}

/// Metadata returned by [`MemoryStorageAdapter::head_segment`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentHead {
    pub object_path: String,
    pub logical_sha256: String,
    pub stored_bytes: u64,
    pub compression: SegmentCompression,
}

/// Decoded segment payload returned by [`MemoryStorageAdapter::get_segment`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetrievedSegment {
    pub logical_bytes: Vec<u8>,
    pub logical_sha256: String,
    pub stored_bytes: u64,
    pub compression: SegmentCompression,
}

/// Request to store/update a conversation manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutManifestRequest {
    pub manifest: ConversationManifest,
}

/// Receipt returned by [`MemoryStorageAdapter::put_manifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutManifestReceipt {
    pub object_path: String,
    pub manifest_sha256: String,
}

/// Optional filter for [`MemoryStorageAdapter::list_manifests`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManifestFilter {
    pub provider_id: Option<String>,
    pub storage_scope_id: Option<String>,
    pub conversation_id: Option<String>,
}

impl ManifestFilter {
    pub fn matches(&self, manifest: &ConversationManifest) -> bool {
        if let Some(ref p) = self.provider_id {
            if manifest.identity.provider_id != *p {
                return false;
            }
        }
        if let Some(ref s) = self.storage_scope_id {
            if manifest.identity.storage_scope_id != *s {
                return false;
            }
        }
        if let Some(ref c) = self.conversation_id {
            if manifest.identity.conversation_id != *c {
                return false;
            }
        }
        true
    }
}

/// Request to record a tombstone for deletion/redaction/expiration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutTombstoneRequest {
    pub tombstone: TombstoneRecord,
}

/// Receipt returned by [`MemoryStorageAdapter::put_tombstone`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutTombstoneReceipt {
    pub object_path: String,
}

/// Receipt returned by [`MemoryStorageAdapter::flush_batch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchFlushReceipt {
    pub committed: bool,
    pub entries_written: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<String>,
}

/// Canonical pluggable storage adapter trait owned by `nession-memory`.
#[async_trait]
pub trait MemoryStorageAdapter: Send + Sync {
    fn capabilities(&self) -> AdapterCapabilities;

    async fn put_segment(&self, req: PutSegmentRequest) -> Result<PutSegmentReceipt, MemoryError>;

    async fn put_manifest(
        &self,
        req: PutManifestRequest,
    ) -> Result<PutManifestReceipt, MemoryError>;

    async fn get_segment(&self, locator: &SegmentLocator) -> Result<RetrievedSegment, MemoryError>;

    async fn head_segment(
        &self,
        locator: &SegmentLocator,
    ) -> Result<Option<SegmentHead>, MemoryError>;

    async fn list_manifests(
        &self,
        filter: &ManifestFilter,
    ) -> Result<Vec<ConversationManifest>, MemoryError>;

    async fn put_tombstone(
        &self,
        req: PutTombstoneRequest,
    ) -> Result<PutTombstoneReceipt, MemoryError>;

    /// Commit/push any staged batch writes. Default is a no-op for immediate
    /// object/CAS adapters.
    async fn flush_batch(&self, _message: &str) -> Result<BatchFlushReceipt, MemoryError> {
        Ok(BatchFlushReceipt {
            committed: false,
            entries_written: 0,
            commit_oid: None,
            target_ref: None,
        })
    }
}
