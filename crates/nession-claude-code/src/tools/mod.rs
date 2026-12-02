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
use nession_protocol::contracts::mcp::v1::McpToolDescriptor;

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

/// Tool names this capability has retired and will never serve again.
///
/// `nession_claude_get_transcript` was removed by the `#4767` owner decision:
/// raw transcript records remain internal Protocol Units and a Web/App
/// inspector, never an MCP capability. An old Agent that still announces it is
/// recorded as unsupported, not published or routed (`#4825`).
pub const RETIRED_TOOL_NAMES: &[&str] = &["nession_claude_get_transcript"];

/// The contracts this build approves for the public catalog (`#4825`).
///
/// Derived from exactly the constants and schema types the composed handlers
/// publish — never a second hand-written schema. The checked-in owner-contract
/// inventory is generated from this function and a drift test fails when the
/// two disagree.
pub fn published_descriptors() -> Vec<McpToolDescriptor> {
    let provider = crate::skill_assets::CLAUDE_SKILL_OWNER;
    vec![
        nession_claude_status::descriptor(provider),
        nession_claude_enter::descriptor(provider),
        nession_claude_submit::descriptor(provider),
        nession_claude_list_conversations::descriptor(provider),
        nession_claude_get_conversation::descriptor(provider),
    ]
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

#[cfg(test)]
mod skill_consistency {
    //! The shipped `nession-claude` knowledge must describe exactly the Tools
    //! this capability advertises (`#4768` SC-04).
    //!
    //! The allowed inventory is derived from the Tool modules' own `NAME`
    //! constants, so removing or renaming a Tool updates both `tools()` and this
    //! check in one place — the file that must change anyway.

    use super::*;

    fn advertised_names() -> Vec<&'static str> {
        vec![
            nession_claude_status::NAME,
            nession_claude_enter::NAME,
            nession_claude_submit::NAME,
            nession_claude_list_conversations::NAME,
            nession_claude_get_conversation::NAME,
        ]
    }

    /// The checked-in inventory is the source-pinned catalog a Server reads
    /// (`#4825`). It must be exactly the contracts this build publishes.
    #[test]
    fn the_checked_in_owner_inventory_matches_this_build() {
        let text = include_str!("../../../nession-mcp/catalog/mcp-owner-contracts.v1.json");
        let document: nession_mcp::OwnerContractsDocument =
            serde_json::from_str(text).expect("owner inventory JSON");
        let section = document
            .owners
            .iter()
            .find(|owner| owner.owner_id == crate::skill_assets::CLAUDE_SKILL_OWNER)
            .expect("the claude-code owner inventory section");
        assert_eq!(
            section.tools,
            published_descriptors(),
            "regenerate crates/nession-mcp/catalog/mcp-owner-contracts.v1.json"
        );
        assert_eq!(
            section.retired_tools,
            RETIRED_TOOL_NAMES
                .iter()
                .map(|name| (*name).to_string())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_shipped_skill_teaches_only_advertised_tools() {
        let package = crate::skill_assets::claude_contribution()
            .validate()
            .expect("claude bundle");
        // The bundle may explain how to reach this capability with Nession
        // primitives, so the baseline inventory is allowed as well; what it must
        // never do is teach a Tool that exists nowhere, or one that belongs to a
        // different capability.
        let mut allowed: Vec<&str> = nession_mcp::tools::TOOL_NAMES.to_vec();
        allowed.extend(advertised_names());
        for tool in package.tool_references() {
            assert!(
                allowed.contains(&tool.as_str()),
                "the Claude Skill teaches `{tool}`, which is neither a baseline Tool nor advertised by this capability"
            );
        }
        // The bundle exists to explain this capability: it must name its read
        // and control surface, not only Nession baseline Tools.
        let referenced = package.tool_references();
        for required in ["nession_claude_status", "nession_claude_submit"] {
            assert!(
                referenced.iter().any(|tool| tool == required),
                "the Claude Skill no longer mentions `{required}`"
            );
        }
    }

    #[test]
    fn every_json_example_in_the_claude_skill_parses() {
        let package = crate::skill_assets::claude_contribution()
            .validate()
            .expect("claude bundle");
        for file in package.entries() {
            let text = std::str::from_utf8(&file.bytes).expect("UTF-8");
            let mut rest = text;
            while let Some(open) = rest.find("```json") {
                let after = &rest[open + "```json".len()..];
                let Some(close) = after.find("```") else {
                    break;
                };
                serde_json::from_str::<serde_json::Value>(&after[..close]).unwrap_or_else(
                    |error| panic!("{}: a ```json example does not parse: {error}", file.path),
                );
                rest = &after[close + 3..];
            }
        }
    }
}
