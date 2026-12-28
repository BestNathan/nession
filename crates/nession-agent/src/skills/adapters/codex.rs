//! Codex user-level Skills adapter (`#3251`).
//!
//! Codex natively discovers `<HOME>/.agents/skills/`. It does not claim a
//! separate writable private Skills directory: sharing to Codex from Global is
//! a no-write `Native` discovery, while private Harness Skills must first be
//! shared to Global.

use std::path::PathBuf;

use nession_protocol::contracts::skills::v1::{SkillAdapterId, SkillShareMode};

use crate::ai_context::context::AuthorizedSessionContext;
use crate::skills::adapter::SkillAdapter;

pub struct CodexSkillAdapter;

impl SkillAdapter for CodexSkillAdapter {
    fn id(&self) -> SkillAdapterId {
        SkillAdapterId::Codex
    }

    fn display_name(&self) -> &str {
        "Codex"
    }

    fn native_discovers_global(&self) -> bool {
        true
    }

    fn is_writable_adapter(&self) -> bool {
        false
    }

    fn supported_share_modes(&self) -> Vec<SkillShareMode> {
        vec![SkillShareMode::Native]
    }

    fn note(&self) -> Option<String> {
        Some(
            "Natively discovers ~/.agents/skills/; share private Skills to Global first."
                .to_string(),
        )
    }

    fn resolve_root(&self, ctx: &AuthorizedSessionContext) -> PathBuf {
        ctx.home_dir.join(".agents").join("skills")
    }
}
