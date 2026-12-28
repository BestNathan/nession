//! Claude Code user-level Skills adapter (`<CLAUDE_CONFIG_DIR or HOME/.claude>/skills`).

use std::path::PathBuf;

use nession_protocol::contracts::skills::v1::{SkillAdapterId, SkillShareMode};

use crate::ai_context::context::AuthorizedSessionContext;
use crate::skills::adapter::SkillAdapter;

pub struct ClaudeSkillAdapter;

impl SkillAdapter for ClaudeSkillAdapter {
    fn id(&self) -> SkillAdapterId {
        SkillAdapterId::Claude
    }

    fn display_name(&self) -> &str {
        "Claude"
    }

    fn supported_share_modes(&self) -> Vec<SkillShareMode> {
        vec![SkillShareMode::Symlink, SkillShareMode::Copy]
    }

    fn resolve_root(&self, ctx: &AuthorizedSessionContext) -> PathBuf {
        ctx.claude_config_dir.join("skills")
    }
}
