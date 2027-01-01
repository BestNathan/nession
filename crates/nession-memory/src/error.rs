//! Error types for `nession-memory`.
//!
//! Security invariant: no error variant or formatted message may ever embed
//! raw secret bytes or credential payloads.

use thiserror::Error;

/// Canonical error surface for Memory P0 discovery, checkpointing, redaction,
/// segmentation, shard management, and storage adapters.
#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("invalid memory input: {0}")]
    InvalidInput(String),

    #[error("conversation discovery failed: {0}")]
    Discovery(String),

    #[error("checkpoint store error: {0}")]
    Checkpoint(String),

    #[error("credential file access denied: {reason}")]
    CredentialDenied { reason: String },

    #[error("pre-upload redaction blocked upload: {reason}")]
    RedactionBlocked { reason: String },

    #[error("fail-closed redactor error: {reason}")]
    FailClosedRedactorError { reason: String },

    #[error("immutable segment conflict for {key}: {reason}")]
    ImmutableSegmentConflict { key: String, reason: String },

    #[error("segment size {actual_bytes} exceeds cap {max_bytes}: {reason}")]
    SegmentSizeExceeded {
        actual_bytes: usize,
        max_bytes: usize,
        reason: String,
    },

    #[error("storage adapter error: {0}")]
    Storage(String),

    #[error("concurrency conflict after bounded retries: {0}")]
    ConcurrencyConflict(String),

    #[error("shard budget exceeded for {shard}: {projected_bytes} >= {hard_limit_bytes}")]
    ShardBudgetExceeded {
        shard: String,
        projected_bytes: u64,
        hard_limit_bytes: u64,
    },

    #[error("memory validation failed: {0}")]
    Validation(String),

    #[error("curated memory file {path} size {actual_bytes} must be strictly less than {max_bytes} bytes")]
    CuratedFileTooLarge {
        actual_bytes: usize,
        max_bytes: usize,
        path: String,
    },

    #[error("memory branch policy violation: {0}")]
    BranchPolicyViolation(String),

    #[error("memory conflict state error: {0}")]
    ConflictState(String),

    #[error("memory record not found: {0}")]
    NotFound(String),

    #[error("memory index error: {0}")]
    Index(String),

    #[error("extraction budget exceeded for {month}: {reason}")]
    BudgetExceeded { month: String, reason: String },

    #[error("io error: {context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
}

impl MemoryError {
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}
