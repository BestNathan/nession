//! Typed MCP Tools contributed by the Antigravity CLI (`agy`) Extension (#4873, #5239).
//!
//! One flat file per Tool, named identically to the MCP Tool:
//! - `nession_agy_status`
//! - `nession_agy_accounts`
//! - `nession_agy_list_conversations`
//! - `nession_agy_get_conversation`
//!
//! Every Tool delegates to the Agent's existing `AgyAgentExtension` Protocol Unit
//! handlers (zero duplicate parsers, zero ACP launch, zero stdio MCP execution,
//! zero OAuth/login/token-export Tools). Catalog membership is completely
//! independent of live Session/process activity.

pub mod nession_agy_accounts;
pub mod nession_agy_get_conversation;
pub mod nession_agy_list_conversations;
pub mod nession_agy_status;

use std::sync::Arc;

use nession_mcp::provider::{McpToolProvider, ToolProviderError};
use nession_mcp::skills::{McpSkillContribution, SkillPackageError};
use nession_mcp::tool::non_empty;
use nession_mcp::{ToolError, ToolHandler};

use crate::agent::AgyAgentExtension;

/// Validated Agent + Session target for an AGY MCP Tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgySessionTarget {
    pub agent_id: String,
    pub session_id: String,
}

/// Enforce exact Agent/Session authorization before any observation or read.
///
/// Foreign `agent_id` or malformed `session_id` (not prefixed with `agent_id:`)
/// is refused immediately and never falls back to another Agent.
pub(crate) fn validate_target(
    local_agent_id: &str,
    agent_id: &str,
    session_id: &str,
) -> Result<AgySessionTarget, ToolError> {
    non_empty(agent_id, "agent_id")?;
    non_empty(session_id, "session_id")?;
    if agent_id != local_agent_id {
        return Err(ToolError::invalid_argument(format!(
            "this AGY provider is Agent '{local_agent_id}', not '{agent_id}'"
        )));
    }
    let prefix = format!("{agent_id}:");
    if !session_id.starts_with(&prefix) || session_id.len() == prefix.len() {
        return Err(ToolError::invalid_argument(
            "`session_id` must name a Session on the named Agent as `agent_id:session_name`",
        ));
    }
    Ok(AgySessionTarget {
        agent_id: agent_id.to_string(),
        session_id: session_id.to_string(),
    })
}

/// Agent-owned MCP Tool and product Skill provider for `nession-agy`.
pub struct AgyToolProvider {
    local_agent_id: String,
    extension: Arc<AgyAgentExtension>,
}

impl AgyToolProvider {
    pub fn new(local_agent_id: impl Into<String>, extension: Arc<AgyAgentExtension>) -> Self {
        Self {
            local_agent_id: local_agent_id.into(),
            extension,
        }
    }
}

impl McpToolProvider for AgyToolProvider {
    fn provider_name(&self) -> &str {
        crate::skill_assets::AGY_SKILL_OWNER
    }

    fn skill(&self) -> Result<Option<McpSkillContribution>, SkillPackageError> {
        Ok(Some(crate::skill_assets::agy_contribution()))
    }

    fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
        Ok(vec![
            Arc::new(nession_agy_status::NessionAgyStatus::new(
                self.local_agent_id.clone(),
                Arc::clone(&self.extension),
            )),
            Arc::new(nession_agy_accounts::NessionAgyAccounts::new(
                self.local_agent_id.clone(),
                Arc::clone(&self.extension),
            )),
            Arc::new(
                nession_agy_list_conversations::NessionAgyListConversations::new(
                    self.local_agent_id.clone(),
                    Arc::clone(&self.extension),
                ),
            ),
            Arc::new(
                nession_agy_get_conversation::NessionAgyGetConversation::new(
                    self.local_agent_id.clone(),
                    Arc::clone(&self.extension),
                ),
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_context::{AgySessionContext, AgySessionSnapshot};
    use async_trait::async_trait;
    use std::collections::BTreeSet;

    struct EmptyContext;

    #[async_trait]
    impl AgySessionContext for EmptyContext {
        async fn session_snapshot(&self, _session_id: &str) -> Option<AgySessionSnapshot> {
            None
        }
    }

    #[test]
    fn provider_catalog_is_static_typed_and_free_of_auth_tools() {
        let ext = Arc::new(AgyAgentExtension::new(Arc::new(EmptyContext)));
        let provider = AgyToolProvider::new("agent-a", ext);
        assert_eq!(provider.provider_name(), "agy");

        let tools = provider.tools().expect("tools list");
        let names: BTreeSet<String> = tools.iter().map(|t| t.name().to_string()).collect();
        assert_eq!(
            names,
            BTreeSet::from([
                nession_agy_status::NAME.to_string(),
                nession_agy_accounts::NAME.to_string(),
                nession_agy_list_conversations::NAME.to_string(),
                nession_agy_get_conversation::NAME.to_string(),
            ])
        );

        for tool in &tools {
            assert!(!tool.input_schema().is_empty());
            assert!(!tool.output_schema().is_empty());
            let lower = tool.name().to_ascii_lowercase();
            assert!(!lower.contains("auth"));
            assert!(!lower.contains("login"));
            assert!(!lower.contains("token"));
            assert!(!lower.contains("profile"));
        }

        let skill = provider
            .skill()
            .expect("skill result")
            .expect("one product skill")
            .validate()
            .expect("valid skill package");
        assert_eq!(skill.root_name(), "nession-agy");
    }

    #[test]
    fn shipped_skill_mentions_only_advertised_agy_tools() {
        let mut mentioned_coding_agent = BTreeSet::new();
        for (path, bytes) in crate::skill_assets::AGY_SKILL_FILES {
            let text = std::str::from_utf8(bytes).expect("utf-8 skill file");
            for token in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                assert!(
                    !(token.starts_with("nession_agy_") && token.len() > "nession_agy_".len()),
                    "skill file {path} mentions unadvertised tool `{token}`; use nession_coding_agent_* with provider_id=\"agy\""
                );
                if token.starts_with("nession_coding_agent_")
                    && token.len() > "nession_coding_agent_".len()
                {
                    mentioned_coding_agent.insert(token.to_string());
                }
            }
        }
        for required in [
            "nession_coding_agent_status",
            "nession_coding_agent_enter",
            "nession_coding_agent_list_conversations",
            "nession_coding_agent_get_conversation",
        ] {
            assert!(
                mentioned_coding_agent.contains(required),
                "required unified tool `{required}` is missing from nession-agy skill"
            );
        }
    }

    #[test]
    fn validate_target_rejects_foreign_agent_and_unprefixed_session() {
        assert!(validate_target("agent-a", "agent-a", "agent-a:dev").is_ok());
        assert!(validate_target("agent-a", "agent-b", "agent-b:dev").is_err());
        assert!(validate_target("agent-a", "agent-a", "dev").is_err());
        assert!(validate_target("agent-a", "agent-a", "agent-a:").is_err());
    }
}
