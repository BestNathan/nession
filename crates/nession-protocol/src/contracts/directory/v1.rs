//! `agent.directory.list` v1 — explicit-Agent, bounded directory navigation.
//!
//! The Server addresses one Agent and relays one request. The Agent resolves the
//! path through its own filesystem policy, returns only immediate child
//! directories, and states whether the result was truncated. There is no
//! recursion, no file content, no mutation, and no Server-side inventory.

use serde::{Deserialize, Serialize};

use crate::contracts::file::v1::FileEntry;

/// Directories returned when the caller does not choose a limit.
pub const DIRECTORY_LIST_DEFAULT_LIMIT: u32 = 200;
/// Largest directory result one request may ask for.
pub const DIRECTORY_LIST_MAX_LIMIT: u32 = 500;

/// The Server client's request. `agent_id` is the only routing authority.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientDirectoryListPayload {
    pub agent_id: String,
    /// Empty asks the Agent for its configured file root.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// The Server→Agent command payload. The Server inserts `request_id`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDirectoryListPayload {
    /// Request repository identity for cross-worktree Project suggestions.
    #[serde(default)]
    pub observe_repository: bool,
    pub request_id: String,
    /// Empty asks the Agent for its configured file root.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// The bounded failure vocabulary both ends share.
///
/// `Offline` and `Timeout` are produced by the Server when no Agent answer can
/// exist; an Agent never reports them about itself. The rest are the Agent's
/// filesystem answer.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryErrorKind {
    /// The request itself is unusable (empty Agent, malformed path).
    InvalidRequest,
    /// The path does not exist.
    NotFound,
    /// The path exists but is not a directory.
    NotADirectory,
    /// The host refused the read.
    PermissionDenied,
    /// The Agent does not serve this unit (older build) or has no filesystem.
    Unsupported,
    /// The Agent has no live control connection.
    Offline,
    /// The Agent did not answer before the Server's deadline.
    Timeout,
    /// The Agent answered, but the read or the answer was unusable.
    Failed,
}

/// An observation made in the same Agent filesystem view as the listing.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DirectoryRepository {
    Outside,
    Worktree { root: String, common_dir: String },
}

/// The Agent's answer, also the Server's client-facing answer.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryListResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<DirectoryRepository>,
    pub success: bool,
    /// Canonical absolute directory the Agent listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Immediate child directories, sorted by name. Never files.
    #[serde(default)]
    pub entries: Vec<FileEntry>,
    /// True when the Agent stopped at the requested limit.
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<DirectoryErrorKind>,
}

impl DirectoryListResponse {
    pub fn refused(kind: DirectoryErrorKind, message: impl Into<String>) -> Self {
        Self {
            repository: None,
            success: false,
            path: None,
            entries: Vec::new(),
            truncated: false,
            error: Some(message.into()),
            error_kind: Some(kind),
        }
    }
}

/// The effective request limit. Zero and oversized requests are clamped rather
/// than refused: a caller asking for "as much as possible" is not malformed.
pub fn effective_directory_limit(limit: Option<u32>) -> u32 {
    limit
        .unwrap_or(DIRECTORY_LIST_DEFAULT_LIMIT)
        .clamp(1, DIRECTORY_LIST_MAX_LIMIT)
}

/// Whether `path` is absolute in a syntax the Agent may return.
///
/// POSIX (`/`), Windows drive (`C:\` or `C:/`) and UNC (`\\host\share`) roots
/// are accepted. The UI never derives a host path from the browser's OS; this
/// is a shape check on the Agent's answer, not a local path interpretation.
pub fn is_absolute_agent_path(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with("\\\\") {
        return true;
    }
    matches!(
        path.as_bytes(),
        [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic()
    )
}
