//! Agent creation receipt used by internal transport adapters.
//! External clients create Sessions through the Server's scoped MCP tool.

use nession_protocol::contracts::session::v1::{SessionMetadata, SessionRef};
use serde::{Deserialize, Serialize};

/// Agent-owned receipt for an internal create.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionCreatedOutput {
    /// The created tmux Session name, as the owning Agent reports it.
    pub name: String,
    /// Non-fatal warnings produced while materializing the Session.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// The durable tmux instance identity of the created Session (#4081).
    /// Absent only for a legacy route that cannot report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// The initial work context committed with this create (#4081). Present
    /// only when the request supplied `metadata`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SessionMetadata>,
    /// The parent association committed with this create (#4729). Present only
    /// when the request supplied `parent`, and only after the owning Agent
    /// confirmed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
}
