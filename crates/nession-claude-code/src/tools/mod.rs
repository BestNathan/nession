//! Typed MCP Tools contributed by the Claude Code Extension (`#3779`,
//! resource-first in `#4767`).
//!
//! One flat file per Tool, named exactly like the MCP Tool. The module owns its
//! contract and validation; execution is delegated to the Agent-supplied
//! [`crate::control::ClaudeControl`] for live control, and to the Agent's
//! existing Conversation Protocol Units / resource resolver through
//! [`crate::conversation_reader::ClaudeConversationReader`] for reads.
//!
//! The exposed conversation surface is deliberately five Tools — status,
//! enter, submit, list, get. The raw transcript Tool was removed by the #4767
//! owner decision; the internal JSONL/Transcript Protocol Units and the Web/App
//! raw inspector remain, but are not MCP capabilities.
//!
//! The same provider also declares the capability's **one product Skill**
//! (`#4579`): the Claude owner publishes `nession-claude` from the bundle owned by
//! [`crate::skill_assets`], bound to this same stable provider identity. Five
//! Tools, one Skill — the number of Tools says nothing about the number of Skills.

pub mod nession_claude_enter;
pub mod nession_claude_get_conversation;
pub mod nession_claude_list_conversations;
pub mod nession_claude_status;
pub mod nession_claude_submit;

use std::sync::Arc;

use nession_mcp::provider::{McpToolProvider, ToolProviderError};
use nession_mcp::skills::{McpSkillContribution, SkillPackageError};
use nession_mcp::tool::non_empty;
use nession_mcp::{ToolError, ToolHandler};

use crate::control::{ClaudeControl, ClaudeSessionTarget};
use crate::conversation_reader::ClaudeConversationReader;
use crate::workspace_trust::WorkspaceTrust;

/// Validate the Agent/Session target every Claude Tool names.
///
/// One owner for the rule: the local Agent must be the named one, and the
/// Session id must be this Agent's `agent_id:session_name` spelling. A foreign
/// target is refused before any tmux or CLI observation.
pub(crate) fn validate_target(
    local_agent_id: &str,
    agent_id: &str,
    session_id: &str,
) -> Result<ClaudeSessionTarget, ToolError> {
    non_empty(agent_id, "agent_id")?;
    non_empty(session_id, "session_id")?;
    if agent_id != local_agent_id {
        return Err(ToolError::invalid_argument(format!(
            "this Claude provider is Agent '{local_agent_id}', not '{agent_id}'"
        )));
    }
    let prefix = format!("{agent_id}:");
    if !session_id.starts_with(&prefix) || session_id.len() == prefix.len() {
        return Err(ToolError::invalid_argument(
            "`session_id` must name a Session on the named Agent as `agent_id:session_name`",
        ));
    }
    Ok(ClaudeSessionTarget {
        agent_id: agent_id.to_string(),
        session_id: session_id.to_string(),
    })
}

/// Every Claude control and read Tool, composed explicitly by the owning Agent.
pub struct ClaudeCodeToolProvider {
    local_agent_id: String,
    control: Arc<dyn ClaudeControl>,
    reader: Arc<dyn ClaudeConversationReader>,
    trust: Arc<WorkspaceTrust>,
}

impl ClaudeCodeToolProvider {
    /// Build the provider for one Agent's control backend and Unit readers.
    pub fn new(
        local_agent_id: impl Into<String>,
        control: Arc<dyn ClaudeControl>,
        reader: Arc<dyn ClaudeConversationReader>,
        trust: Arc<WorkspaceTrust>,
    ) -> Self {
        Self {
            local_agent_id: local_agent_id.into(),
            control,
            reader,
            trust,
        }
    }
}

impl McpToolProvider for ClaudeCodeToolProvider {
    fn provider_name(&self) -> &str {
        crate::skill_assets::CLAUDE_SKILL_OWNER
    }

    /// The Claude capability's one product Skill (`#4579`).
    ///
    /// It is declared here, by the owner of the Tools, under the same identity —
    /// there is no second registration path a host could forget to wire. The bytes
    /// are this build's packaged bundle, so an Agent that carries this Extension
    /// also carries the knowledge that explains how to use it correctly.
    fn skill(&self) -> Result<Option<McpSkillContribution>, SkillPackageError> {
        Ok(Some(crate::skill_assets::claude_contribution()))
    }

    fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
        Ok(vec![
            Arc::new(nession_claude_status::NessionClaudeStatus::new(
                self.local_agent_id.clone(),
                Arc::clone(&self.control),
            )),
            Arc::new(nession_claude_enter::NessionClaudeEnter::new(
                self.local_agent_id.clone(),
                Arc::clone(&self.control),
                Arc::clone(&self.trust),
            )),
            Arc::new(nession_claude_submit::NessionClaudeSubmit::new(
                self.local_agent_id.clone(),
                Arc::clone(&self.control),
            )),
            Arc::new(
                nession_claude_list_conversations::NessionClaudeListConversations::new(
                    self.local_agent_id.clone(),
                    Arc::clone(&self.reader),
                ),
            ),
            Arc::new(
                nession_claude_get_conversation::NessionClaudeGetConversation::new(
                    self.local_agent_id.clone(),
                    Arc::clone(&self.reader),
                    Arc::clone(&self.control),
                ),
            ),
        ])
    }
}
