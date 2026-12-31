//! Memory P0: durable, lossless-by-default, incremental conversation sync and
//! pluggable storage adapters (`#5860`).
//!
//! Builds strictly on [`nession_coding_agent`] canonical conversation types
//! (`#5709`) without forking provider transcript schemas.

pub mod adapter;
pub mod checkpoint;
pub mod config;
pub mod credentials;
pub mod discovery;
pub mod error;
pub mod identity;
pub mod redaction;
pub mod segmenter;
pub mod shard;
pub mod sync;

pub use adapter::{
    AdapterCapabilities, BatchFlushReceipt, GitHubRepoAdapter, LocalCasAdapter, ManifestFilter,
    MemoryStorageAdapter, PutManifestReceipt, PutManifestRequest, PutOutcome, PutSegmentReceipt,
    PutSegmentRequest, PutTombstoneReceipt, PutTombstoneRequest, RetrievedSegment, S3AdapterConfig,
    S3CompatibleAdapter, SegmentCompression, SegmentHead, SegmentLocator,
};
pub use checkpoint::{CheckpointRecord, CheckpointStatus, CheckpointStore, SourceDelta};
pub use config::{
    AttributionDecision, AttributionPolicy, ExclusionReason, MemorySyncConfig,
    DEFAULT_BATCH_INTERVAL_SECS, DEFAULT_SEGMENT_MAX_BYTES,
};
pub use credentials::{
    MemoryCredential, MemoryCredentialProvider, NoopLocalCredentialProvider, S3Credential,
    StaticMockCredentialProvider,
};
pub use discovery::{
    discover_agy, discover_claude, discover_codex, AgyDesktopSummaryRow, DiscoveredSource,
    DiscoveryOptions, DiscoveryReport, DiscoveryStatus,
};
pub use error::MemoryError;
pub use identity::{
    CanonicalConversationIdentity, ConversationManifest, LineageMetadata, LosslessPolicySnapshot,
    PruningGapMarker, SealedSegmentMeta, SegmentIdempotencyKey, TombstoneRecord, TranscriptRole,
};
pub use redaction::{
    is_denied_credential_path, RedactedSegment, RedactionGate, RedactionReport, SecretKind,
};
pub use segmenter::{seal_delta_segments, SealOptions, SealedSegment};
pub use shard::{
    ShardAction, ShardCatalog, ShardDecision, ShardEntry, ShardRolloverPolicy,
    DEFAULT_SHARD_HARD_ROLLOVER_BYTES, DEFAULT_SHARD_SOFT_WARN_BYTES,
};
pub use sync::{
    BatchOutcome, MemorySyncCoordinator, SyncCycleReport, SyncCycleRequest, SyncCycleStats,
    SyncErrorSummary,
};
