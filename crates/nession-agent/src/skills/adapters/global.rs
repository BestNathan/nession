//! Global user-level Agent Skills adapter (`<HOME>/.agents/skills`).

use std::path::PathBuf;

use nession_protocol::contracts::skills::v1::{SkillAdapterId, SkillShareMode};

use crate::ai_context::context::AuthorizedSessionContext;
use crate::skills::adapter::SkillAdapter;

pub struct GlobalSkillAdapter;

impl SkillAdapter for GlobalSkillAdapter {
    fn id(&self) -> SkillAdapterId {
        SkillAdapterId::Global
    }

    fn display_name(&self) -> &str {
        "Global"
    }

    fn supported_share_modes(&self) -> Vec<SkillShareMode> {
        vec![SkillShareMode::Symlink, SkillShareMode::Copy]
    }

    fn note(&self) -> Option<String> {
        Some("Authorized user's ~/.agents/skills/ (Agent Skills directory convention).".to_string())
    }

    fn resolve_root(&self, ctx: &AuthorizedSessionContext) -> PathBuf {
        ctx.home_dir.join(".agents").join("skills")
    }
}
