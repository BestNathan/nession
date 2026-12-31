//! Canonical conversation identity, lineage, segment idempotency keys, and
//! manifest contracts (`#5860`).
//!
//! Strictly reuses [`nession_coding_agent`] types (`#5709`) as the single
//! canonical conversation model.

use chrono::{DateTime, Utc};
use nession_coding_agent::read_model::Coverage;
use nession_coding_agent::read_pagination::{RetentionBoundary, SnapshotWatermark};
use nession_coding_agent::{ConversationRef, HistoryScope};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::MemoryError;

/// Canonical 3-tuple conversation identity `(provider_id, storage_scope_id, conversation_id)`
/// backed directly by [`nession_coding_agent::ConversationRef`].
#[derive(Debug, Clone, PartialEq, Eq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct CanonicalConversationIdentity {
    pub provider_id: String,
    pub storage_scope_id: String,
    pub conversation_id: String,
}

impl CanonicalConversationIdentity {
    pub fn new(
        provider_id: impl Into<String>,
        storage_scope_id: impl Into<String>,
        conversation_id: impl Into<String>,
    ) -> Result<Self, MemoryError> {
        let provider_id = validate_path_component("provider_id", provider_id.into())?;
        let storage_scope_id =
            validate_path_component("storage_scope_id", storage_scope_id.into())?;
        let conversation_id = validate_path_component("conversation_id", conversation_id.into())?;
        Ok(Self {
            provider_id,
            storage_scope_id,
            conversation_id,
        })
    }

    pub fn from_conversation_ref(conv: &ConversationRef) -> Result<Self, MemoryError> {
        Self::new(
            conv.scope.provider_id.clone(),
            conv.scope.storage_scope_id.clone(),
            conv.provider_conversation_id.clone(),
        )
    }

    pub fn to_conversation_ref(&self, agent_id: &str) -> ConversationRef {
        ConversationRef {
            scope: HistoryScope {
                agent_id: agent_id.to_string(),
                provider_id: self.provider_id.clone(),
                storage_scope_id: self.storage_scope_id.clone(),
            },
            provider_conversation_id: self.conversation_id.clone(),
        }
    }

    pub fn key_tuple(&self) -> (&str, &str, &str) {
        (
            &self.provider_id,
            &self.storage_scope_id,
            &self.conversation_id,
        )
    }

    /// 2-hex-char fanout prefix (`<= 256` buckets) derived deterministically
    /// from the conversation ID so directory fanout never exceeds Git/FS limits.
    pub fn fanout_prefix(&self) -> String {
        let digest = Sha256::digest(self.conversation_id.as_bytes());
        format!("{:02x}", digest.first().copied().unwrap_or(0))
    }

    /// Canonical storage layout prefix:
    /// `YYYY/MM/<provider>/<fanout_2hex>/<conversation_id>`.
    pub fn storage_path_prefix(&self, year: i32, month: u32) -> String {
        let prefix = self.fanout_prefix();
        format!(
            "{year:04}/{month:02}/{}/{prefix}/{}",
            self.provider_id, self.conversation_id
        )
    }

    /// Deterministic scope-safe key digest for flat CAS/manifest indexing.
    pub fn scope_key_hash(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.provider_id.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.storage_scope_id.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.conversation_id.as_bytes());
        hex::encode(hasher.finalize())
    }
}

fn validate_path_component(label: &str, value: String) -> Result<String, MemoryError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(MemoryError::InvalidInput(format!(
            "{label} must not be empty"
        )));
    }
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(MemoryError::InvalidInput(format!(
            "{label} must not contain traversal segments"
        )));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err(MemoryError::InvalidInput(format!(
            "{label} must not contain path separators or NUL bytes"
        )));
    }
    Ok(trimmed.to_string())
}

/// Idempotent write key for one sealed segment:
/// `(identity, source_generation, segment_seq, segment_sha256)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentIdempotencyKey {
    pub identity: CanonicalConversationIdentity,
    pub source_generation: u64,
    pub segment_seq: u32,
    pub segment_sha256: String,
}

impl SegmentIdempotencyKey {
    pub fn segment_filename(&self) -> String {
        format!("seg-{:04}.jsonl", self.segment_seq)
    }

    pub fn display_key(&self) -> String {
        format!(
            "{}/{}/{}:gen-{}:seq-{:04}:{}",
            self.identity.provider_id,
            self.identity.storage_scope_id,
            self.identity.conversation_id,
            self.source_generation,
            self.segment_seq,
            self.segment_sha256
        )
    }
}

/// Role of a transcript within a provider conversation tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptRole {
    Primary,
    Sidechain,
    Subthread,
}

/// Preserved parent/spawner lineage and attribution metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageMetadata {
    pub role: TranscriptRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawner_conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_origin_url: Option<String>,
}

impl Default for LineageMetadata {
    fn default() -> Self {
        Self {
            role: TranscriptRole::Primary,
            parent_conversation_id: None,
            spawner_conversation_id: None,
            cwd: None,
            git_origin_url: None,
        }
    }
}

/// Marker emitted when a provider history index or Nession binding references
/// a conversation whose backing transcript file was pruned on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PruningGapMarker {
    pub conversation_id: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_cwd: Option<String>,
    pub detected_at: DateTime<Utc>,
}

/// Snapshot of lossless-by-default retention flags applied during sealing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LosslessPolicySnapshot {
    pub strip_telemetry: bool,
    pub strip_encrypted_content: bool,
}

/// Metadata entry for one sealed immutable segment listed in a manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedSegmentMeta {
    pub source_generation: u64,
    pub segment_seq: u32,
    pub filename: String,
    pub segment_sha256: String,
    pub logical_bytes: u64,
    pub line_count: u64,
    pub byte_start: u64,
    pub byte_end: u64,
    pub created_at: DateTime<Utc>,
}

/// Canonical manifest persisted alongside sealed segments in every storage adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationManifest {
    pub schema_version: u32,
    pub identity: CanonicalConversationIdentity,
    pub agent_id: String,
    pub source_generation: u64,
    pub year: i32,
    pub month: u32,
    pub lineage: LineageMetadata,
    pub segments: Vec<SealedSegmentMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pruning_gap: Option<PruningGapMarker>,
    pub coverage: Coverage,
    pub watermark: SnapshotWatermark,
    pub boundary: RetentionBoundary,
    pub lossless_policy: LosslessPolicySnapshot,
    pub empty_no_transcript: bool,
    pub updated_at: DateTime<Utc>,
}

impl ConversationManifest {
    pub fn manifest_path(&self) -> String {
        format!(
            "{}/manifest.json",
            self.identity.storage_path_prefix(self.year, self.month)
        )
    }

    pub fn generation_prefix(&self, generation: u64) -> String {
        format!(
            "{}/gen-{generation}",
            self.identity.storage_path_prefix(self.year, self.month)
        )
    }
}

/// Tombstone marker emitted for explicit deletion/redaction/expiration requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TombstoneRecord {
    pub identity: CanonicalConversationIdentity,
    pub agent_id: String,
    pub reason: String,
    pub recorded_at: DateTime<Utc>,
}

/// Lowercase SHA-256 hex digest helper.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
