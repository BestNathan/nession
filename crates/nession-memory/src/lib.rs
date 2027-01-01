//! Memory P0 (`#5860`) and P1 (`#5861`): durable, lossless-by-default,
//! incremental conversation sync, pluggable storage adapters, tiered retrieval,
//! versioned provenance-backed curated Memory records, and local SQLite FTS5.
//!
//! Builds strictly on [`nession_coding_agent`] canonical conversation types
//! (`#5709`) without forking provider transcript schemas.

pub mod adapter;
pub mod checkpoint;
pub mod config;
pub mod credentials;
pub mod discovery;
pub mod error;
pub mod extraction;
pub mod fts;
pub mod identity;
pub mod record;
pub mod redaction;
pub mod retrieval;
pub mod segmenter;
pub mod shard;
pub mod store;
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
pub use extraction::{
    utc_month_key, ExtractionBudgetLedger, ExtractionCadence, ExtractionCoordinator,
    ExtractionCycleReport, ExtractionCycleRequest, ExtractionCycleStatus, ExtractionDeltaSegment,
    ExtractionOutput, ExtractionRequest, ExtractionTrigger, ExtractionUsage,
    MemoryExtractionConfig, MemoryExtractor, MonthlyBudgetUsage, PromotionDecision,
    PromotionPolicy, DEFAULT_AUTO_PROMOTE_MIN_CONFIDENCE, DEFAULT_EXTRACTION_MAX_DELTA_WINDOW_DAYS,
    DEFAULT_EXTRACTION_MODEL_TIER, DEFAULT_MONTHLY_COST_MICROS_BUDGET,
    DEFAULT_MONTHLY_TOKEN_BUDGET,
};
pub use fts::{
    FtsRebuildReport, FtsSearchHit, FtsSearchQuery, IndexedTombstone, LocalMemoryFtsIndex,
    DEFAULT_FTS_SEARCH_LIMIT,
};
pub use identity::{
    CanonicalConversationIdentity, ConversationManifest, LineageMetadata, LosslessPolicySnapshot,
    PruningGapMarker, SealedSegmentMeta, SegmentIdempotencyKey, TombstoneRecord, TranscriptRole,
};
pub use record::{
    MemoryBranch, MemoryKind, MemoryProvenance, MemoryRecord, MemoryScope, MemoryStatus,
    RecordRange, RetractionMetadata, CURATED_FILE_MAX_BYTES, CURATED_FILE_TARGET_MAX_BYTES,
    CURATED_FILE_TARGET_MIN_BYTES, MEMORY_RECORD_SCHEMA_VERSION,
};
pub use redaction::{
    is_denied_credential_path, RedactedSegment, RedactionGate, RedactionReport, SecretKind,
};
pub use retrieval::{
    AbsentConversationItem, ColdArchivePointer, ColdFetchRequest, ColdFetchResult,
    ColdFetchTrigger, ConversationCoverageState, DefaultRetrievalRequest, DefaultRetrievalResponse,
    HotConversationItem, PrunedConversationItem, RetrievalCoverageSummary, ShardAdapterRegistry,
    TieredRetrievalPolicy, TieredRetriever, DEFAULT_HOT_WINDOW_DAYS, DEFAULT_MAX_CURATED_RECORDS,
    DEFAULT_MAX_HOT_BYTES, DEFAULT_MAX_HOT_TOKENS,
};
pub use segmenter::{seal_delta_segments, SealOptions, SealedSegment};
pub use shard::{
    ShardAction, ShardCatalog, ShardDecision, ShardEntry, ShardRolloverPolicy,
    DEFAULT_SHARD_HARD_ROLLOVER_BYTES, DEFAULT_SHARD_SOFT_WARN_BYTES,
};
pub use store::{
    verify_provenance_anchors, CuratedMemoryStore, MemoryBranchLayout, PhysicalPurgeReceipt,
    PromoteOutcome, ResolutionOutcome, ResolveConflictRequest, RetractRecordRequest,
    RetractionOutcome,
};
pub use sync::{
    BatchOutcome, MemorySyncCoordinator, SyncCycleReport, SyncCycleRequest, SyncCycleStats,
    SyncErrorSummary,
};
