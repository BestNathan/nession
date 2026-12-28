//! Durable, `0600` Skills-only binding and provenance metadata store (`#3251`).
//!
//! Stored at `<HOME>/.config/nession/ai-skills-bindings.json`.
//! Strictly separate from MCP bindings (`ai-mcp-bindings.json`).

use std::fs;
use std::path::PathBuf;

use nession_protocol::contracts::skills::v1::{
    SkillAdapterId, SkillErrorKind, SkillProvenance, SkillShareMode,
};
use serde::{Deserialize, Serialize};

use crate::ai_context::context::AuthorizedSessionContext;
use crate::ai_context::fs_util::{write_file_atomic, AdvisoryFileLock};
use crate::skills::error::SkillDomainError;

pub const SKILLS_BINDINGS_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillBindingRecord {
    pub binding_id: String,
    pub source_adapter: SkillAdapterId,
    pub source_name: String,
    pub target_adapter: SkillAdapterId,
    pub target_name: String,
    pub mode: SkillShareMode,
    pub last_source_revision: String,
    pub last_target_revision: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillManagedMeta {
    pub adapter: SkillAdapterId,
    pub name: String,
    pub provenance: SkillProvenance,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillBindingsFile {
    pub schema_version: u32,
    #[serde(default)]
    pub bindings: Vec<SkillBindingRecord>,
    #[serde(default)]
    pub managed: Vec<SkillManagedMeta>,
}

impl Default for SkillBindingsFile {
    fn default() -> Self {
        Self {
            schema_version: SKILLS_BINDINGS_VERSION,
            bindings: Vec::new(),
            managed: Vec::new(),
        }
    }
}

pub fn bindings_path(ctx: &AuthorizedSessionContext) -> PathBuf {
    ctx.home_dir
        .join(".config")
        .join("nession")
        .join("ai-skills-bindings.json")
}

pub fn lock_path(ctx: &AuthorizedSessionContext) -> PathBuf {
    ctx.home_dir
        .join(".config")
        .join("nession")
        .join("ai-skills-bindings.lock")
}

pub fn load_bindings(
    ctx: &AuthorizedSessionContext,
) -> Result<SkillBindingsFile, SkillDomainError> {
    let path = bindings_path(ctx);
    if !path.exists() {
        return Ok(SkillBindingsFile::default());
    }
    let bytes = fs::read(&path).map_err(|err| {
        SkillDomainError::new(
            SkillErrorKind::IoError,
            format!("Failed to read {}: {err}", path.display()),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|err| {
        SkillDomainError::new(
            SkillErrorKind::MalformedSkill,
            format!("Malformed Skills bindings store {}: {err}", path.display()),
        )
    })
}

pub fn with_bindings_lock<T, F>(ctx: &AuthorizedSessionContext, f: F) -> Result<T, SkillDomainError>
where
    F: FnOnce(&mut SkillBindingsFile) -> Result<(T, bool), SkillDomainError>,
{
    let _lock = AdvisoryFileLock::acquire(&lock_path(ctx))
        .map_err(|err| SkillDomainError::new(SkillErrorKind::IoError, err))?;
    let mut data = load_bindings(ctx)?;
    let (result, dirty) = f(&mut data)?;
    if dirty {
        let bytes = serde_json::to_vec_pretty(&data).map_err(|err| {
            SkillDomainError::new(
                SkillErrorKind::IoError,
                format!("Failed to serialize Skills bindings: {err}"),
            )
        })?;
        write_file_atomic(&bindings_path(ctx), &bytes, Some(0o600))
            .map_err(|err| SkillDomainError::new(SkillErrorKind::IoError, err))?;
    }
    Ok(result)
}
