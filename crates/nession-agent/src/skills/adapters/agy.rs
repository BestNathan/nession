//! Antigravity CLI (AGY) user-level Skills adapter (`<HOME>/.gemini/config/skills`).
//!
//! Verified from AGY customization specification (`agy-customizations`).
//! Prefers `Copy` as `auto` default so AGY remains self-contained.

use std::path::PathBuf;

use nession_protocol::contracts::skills::v1::{SkillAdapterId, SkillShareMode};

use crate::ai_context::context::AuthorizedSessionContext;
use crate::skills::adapter::SkillAdapter;

pub struct AgySkillAdapter;

impl SkillAdapter for AgySkillAdapter {
    fn id(&self) -> SkillAdapterId {
        SkillAdapterId::Agy
    }

    fn display_name(&self) -> &str {
        "AGY"
    }

    fn supported_share_modes(&self) -> Vec<SkillShareMode> {
        vec![SkillShareMode::Copy, SkillShareMode::Symlink]
    }

    fn note(&self) -> Option<String> {
        Some("AGY global customization directory (~/.gemini/config/skills/).".to_string())
    }

    fn resolve_root(&self, ctx: &AuthorizedSessionContext) -> PathBuf {
        ctx.agy_config_dir.join("skills")
    }
}
