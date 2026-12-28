//! Skills Management domain manager (`#3251`).
//!
//! Strictly independent from `crate::mcp_config::McpManager`.
//! Aggregates [`SkillAdapter`] instances, enforces physical/symlink/binding
//! grouping (never merging by name or hash alone), manages durable bindings,
//! runs SHA-pinned native Git installs, and guards all mutations with CAS,
//! cycle/traversal checks, and incarnation-scoped preview tokens.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use nession_protocol::contracts::skills::v1::{
    SkillAdapterId, SkillAdapterInfo, SkillAdapterPartialError, SkillAffectedLocation,
    SkillBindingSummary, SkillDetail, SkillErrorKind, SkillFileEntry, SkillGroup,
    SkillInstallSource, SkillInstanceSummary, SkillOwnership, SkillProvenance,
    SkillRequestedShareMode, SkillShareMode, SkillSharePreview, SkillsAdaptersResponse,
    SkillsFileReadResponse, SkillsFilesListResponse, SkillsGetResponse, SkillsListResponse,
    SkillsMutationResponse, SkillsRemoveResponse, SkillsSharePreviewResponse, SKILL_MAX_FILES,
    SKILL_MAX_FILE_READ_BYTES, SKILL_MAX_TOTAL_BYTES,
};
use tempfile::TempDir;
use uuid::Uuid;

use crate::ai_context::context::AuthorizedSessionContext;
use crate::ai_context::fs_util::{
    check_no_symlink_cycle, compute_directory_digest, copy_dir_bounded, ensure_dir,
    ensure_within_root, replace_dir_atomic, sha256_hex, validate_relative_path,
    validate_resource_name, write_file_atomic, ScopedPreviewTokenStore, PREVIEW_TOKEN_TTL,
};
use crate::skills::adapter::{parse_skill_frontmatter, DiscoveredSkillEntry, SkillAdapterRegistry};
use crate::skills::bindings::{
    load_bindings, with_bindings_lock, SkillBindingRecord, SkillBindingsFile, SkillManagedMeta,
};
use crate::skills::error::SkillDomainError;
use crate::skills::git_install::fetch_and_stage_git_skill;

type SkillsInventoryScan = (
    Vec<SkillAdapterInfo>,
    Vec<SkillInstanceSummary>,
    Vec<SkillAdapterPartialError>,
    SkillBindingsFile,
);

#[derive(Debug, Clone)]
pub struct SkillSharePreviewRecord {
    pub source_adapter: SkillAdapterId,
    pub source_name: String,
    pub source_path: PathBuf,
    pub source_revision: String,
    pub target_adapter: SkillAdapterId,
    pub target_name: String,
    pub resolved_mode: SkillShareMode,
    pub conflict: bool,
    pub unsupported_reason: Option<String>,
}

pub struct SkillManager {
    registry: SkillAdapterRegistry,
    previews: ScopedPreviewTokenStore<SkillSharePreviewRecord, SkillsMutationResponse>,
}

impl Default for SkillManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SkillManager {
    pub fn new() -> Self {
        Self::with_registry(SkillAdapterRegistry::with_default_adapters())
    }

    pub fn with_registry(registry: SkillAdapterRegistry) -> Self {
        Self {
            registry,
            previews: ScopedPreviewTokenStore::new(PREVIEW_TOKEN_TTL),
        }
    }

    #[cfg(test)]
    pub fn expire_preview_for_test(&self, token: &str) {
        self.previews.expire_for_test(token);
    }

    pub fn list_adapters(&self, ctx: &AuthorizedSessionContext) -> SkillsAdaptersResponse {
        let adapters = self
            .registry
            .all()
            .into_iter()
            .map(|a| a.inspect(ctx))
            .collect();
        SkillsAdaptersResponse {
            session_id: ctx.session_id.clone(),
            instance_id: ctx.instance_id.clone(),
            ok: true,
            context_key: Some(ctx.context_key.clone()),
            os_user: Some(ctx.os_user.clone()),
            adapters,
            error: None,
        }
    }

    pub fn list_skills(&self, ctx: &AuthorizedSessionContext) -> SkillsListResponse {
        let (adapters, summaries, partial_errors, bindings) = match self.collect_inventory(ctx) {
            Ok(data) => data,
            Err(err) => {
                return SkillsListResponse {
                    session_id: ctx.session_id.clone(),
                    instance_id: ctx.instance_id.clone(),
                    ok: false,
                    context_key: Some(ctx.context_key.clone()),
                    os_user: Some(ctx.os_user.clone()),
                    adapters: Vec::new(),
                    groups: Vec::new(),
                    partial_errors: Vec::new(),
                    error: Some(err.into_proto()),
                };
            }
        };
        let groups = group_skill_instances(summaries, &bindings);
        SkillsListResponse {
            session_id: ctx.session_id.clone(),
            instance_id: ctx.instance_id.clone(),
            ok: true,
            context_key: Some(ctx.context_key.clone()),
            os_user: Some(ctx.os_user.clone()),
            adapters,
            groups,
            partial_errors,
            error: None,
        }
    }

    pub fn get_skill(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
    ) -> SkillsGetResponse {
        match self.build_detail(ctx, skill_instance_id) {
            Ok(detail) => SkillsGetResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                detail: Some(detail),
                error: None,
            },
            Err(err) => SkillsGetResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                detail: None,
                error: Some(err.into_proto()),
            },
        }
    }

    pub async fn install_skill(
        &self,
        ctx: &AuthorizedSessionContext,
        adapter_id: SkillAdapterId,
        source: SkillInstallSource,
    ) -> SkillsMutationResponse {
        let result = self.install_skill_inner(ctx, adapter_id, source).await;
        match result {
            Ok(detail) => {
                let message = format!(
                    "Installed Skill '{}' in {}",
                    detail.instance.name,
                    detail.instance.adapter.as_str()
                );
                SkillsMutationResponse {
                    session_id: ctx.session_id.clone(),
                    instance_id: ctx.instance_id.clone(),
                    ok: true,
                    affected_locations: detail.affected_locations.clone(),
                    detail: Some(detail),
                    message: Some(message),
                    error: None,
                }
            }
            Err(err) => SkillsMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                detail: None,
                affected_locations: Vec::new(),
                message: None,
                error: Some(err.into_proto()),
            },
        }
    }

    async fn install_skill_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        adapter_id: SkillAdapterId,
        source: SkillInstallSource,
    ) -> Result<SkillDetail, SkillDomainError> {
        let adapter = self.require_writable_adapter(ctx, &adapter_id)?;
        let root = adapter.resolve_root(ctx);
        ensure_dir(&root, None).map_err(|msg| {
            SkillDomainError::for_adapter(SkillErrorKind::IoError, adapter_id.clone(), msg)
        })?;

        let (name, provenance, staged_temp_opt, staged_dir_path) = match source {
            SkillInstallSource::GitPinned {
                repo_url,
                commit_sha,
                subdir,
                name,
            } => {
                let staged = fetch_and_stage_git_skill(
                    &repo_url,
                    &commit_sha,
                    subdir.as_deref(),
                    name.as_deref(),
                    Some(&root),
                )
                .await?;
                let target = root.join(&staged.skill_name);
                if fs::symlink_metadata(&target).is_ok() {
                    return Err(SkillDomainError::for_adapter(
                        SkillErrorKind::AlreadyExists,
                        adapter_id,
                        format!(
                            "Skill '{}' already exists in {}",
                            staged.skill_name,
                            adapter.display_name()
                        ),
                    ));
                }
                let prov = SkillProvenance {
                    source_type: "git_pinned".to_string(),
                    repo_url: Some(repo_url),
                    commit_sha: Some(commit_sha.to_ascii_lowercase()),
                    subdir,
                    installed_at: Some(Utc::now().to_rfc3339()),
                };
                let dir_path = staged.staged_dir.clone();
                let sname = staged.skill_name.clone();
                (sname, prov, Some(staged), dir_path)
            }
            SkillInstallSource::Inline {
                name,
                description,
                skill_md,
            } => {
                validate_resource_name(&name)
                    .map_err(|msg| SkillDomainError::new(SkillErrorKind::InvalidName, msg))?;
                let target = root.join(&name);
                if fs::symlink_metadata(&target).is_ok() {
                    return Err(SkillDomainError::for_adapter(
                        SkillErrorKind::AlreadyExists,
                        adapter_id,
                        format!(
                            "Skill '{name}' already exists in {}",
                            adapter.display_name()
                        ),
                    ));
                }
                let final_md = if skill_md.trim().is_empty() {
                    format!(
                        "---\nname: {name}\ndescription: {}\n---\n\n# {name}\n",
                        description.trim()
                    )
                } else {
                    skill_md
                };
                parse_skill_frontmatter(&final_md)
                    .map_err(|msg| SkillDomainError::new(SkillErrorKind::MalformedSkill, msg))?;
                let tmp = TempDir::new_in(&root).map_err(|err| {
                    SkillDomainError::new(
                        SkillErrorKind::IoError,
                        format!("Failed to create staging dir: {err}"),
                    )
                })?;
                let staged_dir = tmp.path().join(&name);
                ensure_dir(&staged_dir, None)
                    .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
                write_file_atomic(
                    &staged_dir.join("SKILL.md"),
                    final_md.as_bytes(),
                    Some(0o644),
                )
                .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
                let target_path = root.join(&name);
                replace_dir_atomic(&target_path, &staged_dir)
                    .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
                drop(tmp);
                let prov = SkillProvenance {
                    source_type: "inline".to_string(),
                    repo_url: None,
                    commit_sha: None,
                    subdir: None,
                    installed_at: Some(Utc::now().to_rfc3339()),
                };
                (name, prov, None, target_path)
            }
        };

        if let Some(staged) = staged_temp_opt {
            let target_path = root.join(&name);
            replace_dir_atomic(&target_path, &staged_dir_path)
                .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
            drop(staged);
        }

        let target_id = adapter_id.clone();
        let target_name = name.clone();
        with_bindings_lock(ctx, |file| {
            file.managed
                .retain(|m| !(m.adapter == target_id && m.name == target_name));
            file.managed.push(SkillManagedMeta {
                adapter: target_id,
                name: target_name,
                provenance,
            });
            Ok(((), true))
        })?;

        let instance_id = ctx.scoped_instance_id("skill", adapter_id.as_str(), &name);
        self.build_detail(ctx, &instance_id)
    }

    pub async fn update_skill(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
        expected_revision: &str,
        skill_md: Option<String>,
        git_commit_sha: Option<String>,
        confirm_external: bool,
    ) -> SkillsMutationResponse {
        match self
            .update_skill_inner(
                ctx,
                skill_instance_id,
                expected_revision,
                skill_md,
                git_commit_sha,
                confirm_external,
            )
            .await
        {
            Ok(detail) => SkillsMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                affected_locations: detail.affected_locations.clone(),
                message: Some(format!("Updated Skill '{}'", detail.instance.name)),
                detail: Some(detail),
                error: None,
            },
            Err(err) => SkillsMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                detail: None,
                affected_locations: Vec::new(),
                message: None,
                error: Some(err.into_proto()),
            },
        }
    }

    async fn update_skill_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
        expected_revision: &str,
        skill_md: Option<String>,
        git_commit_sha: Option<String>,
        confirm_external: bool,
    ) -> Result<SkillDetail, SkillDomainError> {
        let located = self.locate_instance(ctx, skill_instance_id)?;
        if !located.summary.writable {
            return Err(SkillDomainError::for_adapter(
                SkillErrorKind::ReadOnly,
                located.summary.adapter,
                "This Skill instance is read-only",
            ));
        }
        if located.summary.ownership == SkillOwnership::External && !confirm_external {
            return Err(SkillDomainError::new(
                SkillErrorKind::ExternalConfirmationRequired,
                "Explicit confirmation is required to modify an external Skill",
            ));
        }
        if located.summary.revision != expected_revision {
            return Err(SkillDomainError::new(
                SkillErrorKind::RevisionConflict,
                format!(
                    "Revision conflict: expected {expected_revision}, current {}",
                    located.summary.revision
                ),
            ));
        }

        let target_dir = located
            .resolved_path
            .clone()
            .unwrap_or_else(|| located.directory_path.clone());
        ensure_within_root(
            &ctx.canonical_home,
            &fs::canonicalize(&target_dir).unwrap_or_else(|_| target_dir.clone()),
        )
        .map_err(|msg| SkillDomainError::new(SkillErrorKind::SymlinkEscape, msg))?;

        if let Some(new_sha) = git_commit_sha {
            let prov = located.summary.provenance.clone().ok_or_else(|| {
                SkillDomainError::new(
                    SkillErrorKind::Unsupported,
                    "Only Git-installed Skills can be updated by commit SHA",
                )
            })?;
            let repo_url = prov.repo_url.ok_or_else(|| {
                SkillDomainError::new(
                    SkillErrorKind::Unsupported,
                    "Skill provenance has no Git repository URL",
                )
            })?;
            let parent = target_dir.parent().ok_or_else(|| {
                SkillDomainError::new(SkillErrorKind::IoError, "Target directory has no parent")
            })?;
            let staged = fetch_and_stage_git_skill(
                &repo_url,
                &new_sha,
                prov.subdir.as_deref(),
                Some(&located.summary.name),
                Some(parent),
            )
            .await?;
            replace_dir_atomic(&target_dir, &staged.staged_dir)
                .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
            let adapter_id = located.summary.adapter.clone();
            let skill_name = located.summary.name.clone();
            with_bindings_lock(ctx, |file| {
                if let Some(meta) = file
                    .managed
                    .iter_mut()
                    .find(|m| m.adapter == adapter_id && m.name == skill_name)
                {
                    meta.provenance.commit_sha = Some(new_sha.trim().to_ascii_lowercase());
                    meta.provenance.installed_at = Some(Utc::now().to_rfc3339());
                    return Ok(((), true));
                }
                Ok(((), false))
            })?;
        } else if let Some(new_md) = skill_md {
            parse_skill_frontmatter(&new_md)
                .map_err(|msg| SkillDomainError::new(SkillErrorKind::MalformedSkill, msg))?;
            write_file_atomic(&target_dir.join("SKILL.md"), new_md.as_bytes(), Some(0o644))
                .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
        } else {
            return Err(SkillDomainError::new(
                SkillErrorKind::InvalidRequest,
                "Provide either skill_md or git_commit_sha to update",
            ));
        }

        // If this was a Copy binding target and modified directly, its revision now
        // differs from binding.last_target_revision automatically (honest drift).
        self.build_detail(ctx, skill_instance_id)
    }

    pub fn remove_skill(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
        expected_revision: &str,
        confirm_external: bool,
    ) -> SkillsRemoveResponse {
        match self.remove_skill_inner(ctx, skill_instance_id, expected_revision, confirm_external) {
            Ok((removed_link_only, message)) => SkillsRemoveResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                removed_link_only,
                message: Some(message),
                error: None,
            },
            Err(err) => SkillsRemoveResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                removed_link_only: false,
                message: None,
                error: Some(err.into_proto()),
            },
        }
    }

    fn remove_skill_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
        expected_revision: &str,
        confirm_external: bool,
    ) -> Result<(bool, String), SkillDomainError> {
        let located = self.locate_instance(ctx, skill_instance_id)?;
        if !located.adapter_writable {
            return Err(SkillDomainError::for_adapter(
                SkillErrorKind::ReadOnly,
                located.summary.adapter,
                "Adapter is read-only",
            ));
        }
        if located.summary.ownership == SkillOwnership::External && !confirm_external {
            return Err(SkillDomainError::new(
                SkillErrorKind::ExternalConfirmationRequired,
                "Explicit confirmation is required to remove an external Skill",
            ));
        }
        if located.summary.revision != expected_revision {
            return Err(SkillDomainError::new(
                SkillErrorKind::RevisionConflict,
                format!(
                    "Revision conflict: expected {expected_revision}, current {}",
                    located.summary.revision
                ),
            ));
        }

        let bindings = load_bindings(ctx)?;
        let has_binding_dependents = bindings.bindings.iter().any(|b| {
            b.source_adapter == located.summary.adapter && b.source_name == located.summary.name
        });
        let has_live_incoming_symlink = !located.summary.is_symlink
            && self.has_incoming_symlink(
                ctx,
                &located.summary.adapter,
                &located.summary.name,
                &located.resolved_path,
            );

        if !located.summary.is_symlink && (has_binding_dependents || has_live_incoming_symlink) {
            return Err(SkillDomainError::new(
                SkillErrorKind::DependentBindingsExist,
                "Cannot remove original Skill while dependent shared locations or symlinks exist; remove dependent shares first",
            ));
        }

        let removed_link_only = located.summary.is_symlink;
        if removed_link_only {
            fs::remove_file(&located.directory_path).map_err(|err| {
                SkillDomainError::new(
                    SkillErrorKind::IoError,
                    format!(
                        "Failed to remove symlink {}: {err}",
                        located.directory_path.display()
                    ),
                )
            })?;
        } else {
            fs::remove_dir_all(&located.directory_path).map_err(|err| {
                SkillDomainError::new(
                    SkillErrorKind::IoError,
                    format!(
                        "Failed to remove directory {}: {err}",
                        located.directory_path.display()
                    ),
                )
            })?;
        }

        let adapter_id = located.summary.adapter.clone();
        let name = located.summary.name;
        with_bindings_lock(ctx, |file| {
            let before_b = file.bindings.len();
            let before_m = file.managed.len();
            file.bindings
                .retain(|b| !(b.target_adapter == adapter_id && b.target_name == name));
            file.managed
                .retain(|m| !(m.adapter == adapter_id && m.name == name));
            Ok((
                (),
                before_b != file.bindings.len() || before_m != file.managed.len(),
            ))
        })?;

        let msg = if removed_link_only {
            format!("Removed symlink '{name}' only; original Skill was preserved")
        } else {
            format!("Removed Skill '{name}'")
        };
        Ok((removed_link_only, msg))
    }

    pub fn list_skill_files(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
    ) -> SkillsFilesListResponse {
        match self.list_skill_files_inner(ctx, skill_instance_id) {
            Ok(files) => SkillsFilesListResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                files,
                error: None,
            },
            Err(err) => SkillsFilesListResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                files: Vec::new(),
                error: Some(err.into_proto()),
            },
        }
    }

    fn list_skill_files_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
    ) -> Result<Vec<SkillFileEntry>, SkillDomainError> {
        let located = self.locate_instance(ctx, skill_instance_id)?;
        let root = located.resolved_path.ok_or_else(|| {
            SkillDomainError::new(
                SkillErrorKind::MalformedSkill,
                "Skill directory cannot be resolved",
            )
        })?;
        ensure_within_root(&ctx.canonical_home, &root)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::SymlinkEscape, msg))?;
        let mut files = Vec::new();
        walk_list_files(&root, &root, &mut files)?;
        Ok(files)
    }

    pub fn read_skill_file(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
        relative_path: &str,
    ) -> SkillsFileReadResponse {
        match self.read_skill_file_inner(ctx, skill_instance_id, relative_path) {
            Ok((clean_rel, content, truncated, size_bytes)) => SkillsFileReadResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                relative_path: Some(clean_rel),
                content: Some(content),
                truncated,
                size_bytes,
                error: None,
            },
            Err(err) => SkillsFileReadResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                relative_path: None,
                content: None,
                truncated: false,
                size_bytes: 0,
                error: Some(err.into_proto()),
            },
        }
    }

    fn read_skill_file_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
        relative_path: &str,
    ) -> Result<(String, String, bool, u64), SkillDomainError> {
        let clean = validate_relative_path(relative_path)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::PathTraversal, msg))?;
        let located = self.locate_instance(ctx, skill_instance_id)?;
        let root = located.resolved_path.ok_or_else(|| {
            SkillDomainError::new(
                SkillErrorKind::MalformedSkill,
                "Skill directory cannot be resolved",
            )
        })?;
        ensure_within_root(&ctx.canonical_home, &root)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::SymlinkEscape, msg))?;

        let candidate = root.join(&clean);
        let resolved = check_no_symlink_cycle(&candidate)
            .map_err(|msg| {
                if msg.contains("cycle") {
                    SkillDomainError::new(SkillErrorKind::SymlinkCycle, msg)
                } else {
                    SkillDomainError::new(SkillErrorKind::PathTraversal, msg)
                }
            })?
            .ok_or_else(|| SkillDomainError::new(SkillErrorKind::NotFound, "File not found"))?;
        ensure_within_root(&root, &resolved)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::SymlinkEscape, msg))?;
        if !resolved.is_file() {
            return Err(SkillDomainError::new(
                SkillErrorKind::InvalidRequest,
                "Requested path is not a regular file",
            ));
        }
        let bytes = fs::read(&resolved).map_err(|err| {
            SkillDomainError::new(
                SkillErrorKind::IoError,
                format!("Failed to read file: {err}"),
            )
        })?;
        let size_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let truncated = bytes.len() > SKILL_MAX_FILE_READ_BYTES;
        let slice = bytes.get(..SKILL_MAX_FILE_READ_BYTES).unwrap_or(&bytes);
        let content = String::from_utf8_lossy(slice).into_owned();
        let clean_str = clean
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        Ok((clean_str, content, truncated, size_bytes))
    }

    pub fn share_preview(
        &self,
        ctx: &AuthorizedSessionContext,
        source_instance_id: &str,
        target_adapter_id: SkillAdapterId,
        requested_mode: SkillRequestedShareMode,
    ) -> SkillsSharePreviewResponse {
        match self.share_preview_inner(ctx, source_instance_id, target_adapter_id, requested_mode) {
            Ok(preview) => SkillsSharePreviewResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                preview: Some(preview),
                error: None,
            },
            Err(err) => SkillsSharePreviewResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                preview: None,
                error: Some(err.into_proto()),
            },
        }
    }

    fn share_preview_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        source_instance_id: &str,
        target_adapter_id: SkillAdapterId,
        requested_mode: SkillRequestedShareMode,
    ) -> Result<SkillSharePreview, SkillDomainError> {
        let source = self.locate_instance(ctx, source_instance_id)?;
        let target_adapter = self.registry.get(&target_adapter_id).ok_or_else(|| {
            SkillDomainError::for_adapter(
                SkillErrorKind::AdapterUnsupported,
                target_adapter_id.clone(),
                "Target Skill adapter is not registered",
            )
        })?;
        let target_info = target_adapter.inspect(ctx);
        let source_canonical = source.resolved_path.clone().ok_or_else(|| {
            SkillDomainError::new(
                SkillErrorKind::MalformedSkill,
                "Source Skill cannot be resolved",
            )
        })?;
        ensure_within_root(&ctx.canonical_home, &source_canonical)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::SymlinkEscape, msg))?;

        let target_root = target_adapter.resolve_root(ctx);
        let target_path = target_root.join(&source.summary.name);

        let mut consequences = Vec::new();
        let mut unsupported_reason: Option<String> = None;
        let mut auto_discovered_by: Vec<SkillAdapterId> = Vec::new();

        if source.summary.adapter == target_adapter_id {
            unsupported_reason = Some("Source and target adapter are identical.".to_string());
        }

        let resolved_mode = if unsupported_reason.is_some() {
            None
        } else {
            let mode = match requested_mode {
                SkillRequestedShareMode::Auto => {
                    if target_adapter.native_discovers_global()
                        && source.summary.adapter == SkillAdapterId::Global
                    {
                        SkillShareMode::Native
                    } else if target_adapter
                        .supported_share_modes()
                        .contains(&SkillShareMode::Symlink)
                        && target_adapter_id != SkillAdapterId::Agy
                    {
                        SkillShareMode::Symlink
                    } else if target_adapter
                        .supported_share_modes()
                        .contains(&SkillShareMode::Copy)
                    {
                        SkillShareMode::Copy
                    } else {
                        SkillShareMode::Native
                    }
                }
                SkillRequestedShareMode::Native => SkillShareMode::Native,
                SkillRequestedShareMode::Symlink => SkillShareMode::Symlink,
                SkillRequestedShareMode::Copy => SkillShareMode::Copy,
            };

            if !target_adapter.supported_share_modes().contains(&mode) {
                unsupported_reason = Some(format!(
                    "{} does not support {:?} sharing.",
                    target_adapter.display_name(),
                    mode
                ));
                None
            } else if mode == SkillShareMode::Native
                && !(target_adapter.native_discovers_global()
                    && source.summary.adapter == SkillAdapterId::Global)
            {
                unsupported_reason = Some(format!(
                    "{} natively discovers Global (~/.agents/skills/); share this Skill to Global first.",
                    target_adapter.display_name()
                ));
                None
            } else {
                Some(mode)
            }
        };

        let conflict = if let Some(mode) = resolved_mode {
            if mode == SkillShareMode::Native {
                false
            } else {
                fs::symlink_metadata(&target_path).is_ok()
            }
        } else {
            false
        };

        // Check symlink cycle / self-reference / ancestor-descendant cycle
        if resolved_mode == Some(SkillShareMode::Symlink) && !conflict {
            let candidate_target = fs::canonicalize(&target_root)
                .map(|cp| cp.join(&source.summary.name))
                .unwrap_or_else(|_| target_path.clone());
            if candidate_target == source_canonical
                || candidate_target.starts_with(&source_canonical)
                || source_canonical.starts_with(&candidate_target)
            {
                unsupported_reason = Some(
                    "Symlink would create a cycle (self, ancestor, or descendant reference)."
                        .to_string(),
                );
            }
        }

        if let Some(mode) = resolved_mode {
            match mode {
                SkillShareMode::Native => {
                    consequences.push(format!(
                        "{} already discovers this Global Skill natively; no files will be written.",
                        target_adapter.display_name()
                    ));
                }
                SkillShareMode::Symlink => {
                    consequences.push(format!(
                        "Creates symlink {} -> {}. Original stays in place.",
                        target_path.display(),
                        source_canonical.display()
                    ));
                    consequences.push(
                        "Editing through the symlink modifies the original and affects all linked locations."
                            .to_string(),
                    );
                }
                SkillShareMode::Copy => {
                    consequences.push(format!(
                        "Copies the entire Skill directory ({} files, {} bytes) to {}.",
                        source.file_count,
                        source.total_bytes,
                        target_path.display()
                    ));
                    consequences.push(
                        "Copies do not auto-sync; use explicit Resync later (conflicts block overwrite)."
                            .to_string(),
                    );
                }
                SkillShareMode::Original => {}
            }
            if target_adapter_id == SkillAdapterId::Global && mode != SkillShareMode::Native {
                for other in self.registry.all() {
                    if other.native_discovers_global() && other.id() != source.summary.adapter {
                        auto_discovered_by.push(other.id());
                    }
                }
                if !auto_discovered_by.is_empty() {
                    consequences.push(
                        "Adapters that natively discover Global (~/.agents/skills/) will see this Skill automatically."
                            .to_string(),
                    );
                }
            }
        }

        if matches!(
            target_info.status,
            nession_protocol::contracts::skills::v1::SkillAdapterStatus::Unavailable
                | nession_protocol::contracts::skills::v1::SkillAdapterStatus::Error
        ) && unsupported_reason.is_none()
        {
            unsupported_reason = target_info.error;
        }

        let requires_write = matches!(
            resolved_mode,
            Some(SkillShareMode::Symlink | SkillShareMode::Copy)
        );
        if conflict {
            consequences.push(format!(
                "Conflict: '{}' already exists in {}. Remove or rename the conflicting entry before sharing.",
                source.summary.name,
                target_adapter.display_name()
            ));
        }

        let (token, expires_at) = if let (Some(mode), None, false) =
            (resolved_mode, unsupported_reason.as_ref(), conflict)
        {
            self.previews.issue(
                &ctx.session_id,
                &ctx.instance_id,
                &ctx.context_key,
                SkillSharePreviewRecord {
                    source_adapter: source.summary.adapter.clone(),
                    source_name: source.summary.name.clone(),
                    source_path: source_canonical,
                    source_revision: source.summary.revision.clone(),
                    target_adapter: target_adapter_id.clone(),
                    target_name: source.summary.name.clone(),
                    resolved_mode: mode,
                    conflict,
                    unsupported_reason: None,
                },
            )
        } else {
            (String::new(), Utc::now().to_rfc3339())
        };

        Ok(SkillSharePreview {
            preview_token: token,
            expires_at,
            source_instance_id: source.summary.instance_id,
            source_adapter: source.summary.adapter,
            source_path: source.summary.directory_path,
            source_revision: source.summary.revision,
            target_adapter: target_adapter_id,
            target_path: if resolved_mode == Some(SkillShareMode::Native) {
                None
            } else {
                Some(target_path.to_string_lossy().into_owned())
            },
            requested_mode,
            resolved_mode,
            requires_write,
            conflict,
            consequences,
            unsupported_reason,
            auto_discovered_by: if auto_discovered_by.is_empty() {
                None
            } else {
                Some(auto_discovered_by)
            },
        })
    }

    pub fn share_apply(
        &self,
        ctx: &AuthorizedSessionContext,
        preview_token: &str,
        idempotency_key: &str,
    ) -> SkillsMutationResponse {
        let key = idempotency_key.trim();
        if !key.is_empty() {
            if let Some(prev) = self.previews.lookup_idempotency(
                key,
                &ctx.session_id,
                &ctx.instance_id,
                &ctx.context_key,
            ) {
                return prev;
            }
        }
        let resp = match self.share_apply_inner(ctx, preview_token) {
            Ok((detail, message)) => SkillsMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                affected_locations: detail.affected_locations.clone(),
                detail: Some(detail),
                message: Some(message),
                error: None,
            },
            Err(err) => SkillsMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                detail: None,
                affected_locations: Vec::new(),
                message: None,
                error: Some(err.into_proto()),
            },
        };
        if !key.is_empty() && resp.ok {
            self.previews.record_idempotency(
                key,
                &ctx.session_id,
                &ctx.instance_id,
                &ctx.context_key,
                resp.clone(),
            );
        }
        resp
    }

    fn share_apply_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        preview_token: &str,
    ) -> Result<(SkillDetail, String), SkillDomainError> {
        let record = self.previews.validate_and_consume(
            preview_token,
            &ctx.session_id,
            &ctx.instance_id,
            &ctx.context_key,
        )?;
        if let Some(reason) = record.unsupported_reason {
            return Err(SkillDomainError::new(SkillErrorKind::Unsupported, reason));
        }
        if record.conflict {
            return Err(SkillDomainError::new(
                SkillErrorKind::Conflict,
                "Target already exists with a conflicting entry",
            ));
        }

        // Re-verify source revision and containment inside authorized HOME
        let source_canonical = check_no_symlink_cycle(&record.source_path)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::SymlinkCycle, msg))?
            .ok_or_else(|| {
                SkillDomainError::new(SkillErrorKind::NotFound, "Source Skill no longer exists")
            })?;
        ensure_within_root(&ctx.canonical_home, &source_canonical)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::SymlinkEscape, msg))?;
        let current_digest =
            compute_directory_digest(&source_canonical, SKILL_MAX_FILES, SKILL_MAX_TOTAL_BYTES)
                .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
        if current_digest.revision != record.source_revision {
            return Err(SkillDomainError::new(
                SkillErrorKind::RevisionConflict,
                "Source Skill changed after preview was generated; please preview again",
            ));
        }

        let target_adapter = self.registry.get(&record.target_adapter).ok_or_else(|| {
            SkillDomainError::for_adapter(
                SkillErrorKind::AdapterUnsupported,
                record.target_adapter.clone(),
                "Target adapter not registered",
            )
        })?;

        let target_revision = match record.resolved_mode {
            SkillShareMode::Native => current_digest.revision.clone(),
            SkillShareMode::Symlink => {
                let target_root = target_adapter.resolve_root(ctx);
                ensure_dir(&target_root, None)
                    .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
                let target_path = target_root.join(&record.target_name);
                if fs::symlink_metadata(&target_path).is_ok() {
                    return Err(SkillDomainError::new(
                        SkillErrorKind::AlreadyExists,
                        format!("Target already exists at {}", target_path.display()),
                    ));
                }
                let candidate_target = fs::canonicalize(&target_root)
                    .map(|cp| cp.join(&record.target_name))
                    .unwrap_or_else(|_| target_path.clone());
                if candidate_target == source_canonical
                    || candidate_target.starts_with(&source_canonical)
                    || source_canonical.starts_with(&candidate_target)
                {
                    return Err(SkillDomainError::new(
                        SkillErrorKind::SymlinkCycle,
                        "Symlink would create a cycle (self, ancestor, or descendant reference)",
                    ));
                }
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(&source_canonical, &target_path).map_err(|err| {
                        SkillDomainError::new(
                            SkillErrorKind::IoError,
                            format!("Failed to create symlink {}: {err}", target_path.display()),
                        )
                    })?;
                }
                #[cfg(not(unix))]
                {
                    return Err(SkillDomainError::new(
                        SkillErrorKind::Unsupported,
                        "Symlink sharing is only supported on Unix hosts",
                    ));
                }
                // Verify no cycle was introduced
                if let Err(err) = check_no_symlink_cycle(&target_path) {
                    let _ = fs::remove_file(&target_path);
                    return Err(SkillDomainError::new(SkillErrorKind::SymlinkCycle, err));
                }
                current_digest.revision.clone()
            }
            SkillShareMode::Copy => {
                let target_root = target_adapter.resolve_root(ctx);
                ensure_dir(&target_root, None)
                    .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
                let target_path = target_root.join(&record.target_name);
                if fs::symlink_metadata(&target_path).is_ok() {
                    return Err(SkillDomainError::new(
                        SkillErrorKind::AlreadyExists,
                        format!("Target already exists at {}", target_path.display()),
                    ));
                }
                let candidate_target = fs::canonicalize(&target_root)
                    .map(|cp| cp.join(&record.target_name))
                    .unwrap_or_else(|_| target_path.clone());
                if candidate_target == source_canonical
                    || candidate_target.starts_with(&source_canonical)
                    || source_canonical.starts_with(&candidate_target)
                {
                    return Err(SkillDomainError::new(
                        SkillErrorKind::SymlinkCycle,
                        "Symlink would create a cycle (self, ancestor, or descendant reference)",
                    ));
                }
                let tmp = TempDir::new_in(&target_root).map_err(|err| {
                    SkillDomainError::new(
                        SkillErrorKind::IoError,
                        format!("Failed to create copy staging dir: {err}"),
                    )
                })?;
                let staged = tmp.path().join(&record.target_name);
                copy_dir_bounded(
                    &source_canonical,
                    &staged,
                    SKILL_MAX_FILES,
                    SKILL_MAX_TOTAL_BYTES,
                )
                .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
                let digest =
                    compute_directory_digest(&staged, SKILL_MAX_FILES, SKILL_MAX_TOTAL_BYTES)
                        .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
                replace_dir_atomic(&target_path, &staged)
                    .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
                drop(tmp);
                digest.revision
            }
            SkillShareMode::Original => current_digest.revision.clone(),
        };

        let now = Utc::now().to_rfc3339();
        let binding = SkillBindingRecord {
            binding_id: format!("sb_{}", Uuid::new_v4().simple()),
            source_adapter: record.source_adapter.clone(),
            source_name: record.source_name.clone(),
            target_adapter: record.target_adapter.clone(),
            target_name: record.target_name.clone(),
            mode: record.resolved_mode,
            last_source_revision: current_digest.revision,
            last_target_revision: target_revision,
            created_at: now.clone(),
            updated_at: now,
        };
        with_bindings_lock(ctx, |file| {
            file.bindings.retain(|b| {
                !(b.target_adapter == binding.target_adapter
                    && b.target_name == binding.target_name
                    && b.source_adapter == binding.source_adapter
                    && b.source_name == binding.source_name)
            });
            file.bindings.push(binding);
            Ok(((), true))
        })?;

        let target_instance_id =
            ctx.scoped_instance_id("skill", record.target_adapter.as_str(), &record.target_name);
        let detail = self.build_detail(ctx, &target_instance_id)?;
        let message = format!(
            "Shared '{}' to {} via {:?}",
            record.source_name,
            target_adapter.display_name(),
            record.resolved_mode
        );
        Ok((detail, message))
    }

    pub fn share_remove(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
        expected_revision: &str,
    ) -> SkillsRemoveResponse {
        self.remove_skill(ctx, skill_instance_id, expected_revision, true)
    }

    pub fn share_resync(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
        expected_revision: &str,
    ) -> SkillsMutationResponse {
        match self.share_resync_inner(ctx, skill_instance_id, expected_revision) {
            Ok(detail) => SkillsMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: true,
                affected_locations: detail.affected_locations.clone(),
                message: Some(format!("Resynced Copy '{}'", detail.instance.name)),
                detail: Some(detail),
                error: None,
            },
            Err(err) => SkillsMutationResponse {
                session_id: ctx.session_id.clone(),
                instance_id: ctx.instance_id.clone(),
                ok: false,
                detail: None,
                affected_locations: Vec::new(),
                message: None,
                error: Some(err.into_proto()),
            },
        }
    }

    fn share_resync_inner(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
        expected_revision: &str,
    ) -> Result<SkillDetail, SkillDomainError> {
        let target = self.locate_instance(ctx, skill_instance_id)?;
        if target.summary.revision != expected_revision {
            return Err(SkillDomainError::new(
                SkillErrorKind::RevisionConflict,
                "Target revision changed before resync",
            ));
        }

        let bindings = load_bindings(ctx)?;
        let binding = bindings
            .bindings
            .iter()
            .find(|b| {
                b.target_adapter == target.summary.adapter
                    && b.target_name == target.summary.name
                    && b.mode == SkillShareMode::Copy
            })
            .cloned()
            .ok_or_else(|| {
                SkillDomainError::new(
                    SkillErrorKind::NotFound,
                    "No Copy share binding exists for this Skill instance",
                )
            })?;

        if target.summary.revision != binding.last_target_revision {
            return Err(SkillDomainError::new(
                SkillErrorKind::CopyModifiedConflict,
                "Conflict: Copy was modified independently after sharing; refusing to overwrite",
            ));
        }

        let src_adapter = self.registry.get(&binding.source_adapter).ok_or_else(|| {
            SkillDomainError::new(SkillErrorKind::NotFound, "Source adapter unavailable")
        })?;
        let src_dir = src_adapter.resolve_root(ctx).join(&binding.source_name);
        let src_canonical = check_no_symlink_cycle(&src_dir)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::SymlinkCycle, msg))?
            .ok_or_else(|| {
                SkillDomainError::new(SkillErrorKind::NotFound, "Source Skill no longer exists")
            })?;
        ensure_within_root(&ctx.canonical_home, &src_canonical)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::SymlinkEscape, msg))?;

        let target_root = target.directory_path.parent().ok_or_else(|| {
            SkillDomainError::new(SkillErrorKind::IoError, "Target directory has no parent")
        })?;
        let tmp = TempDir::new_in(target_root).map_err(|err| {
            SkillDomainError::new(
                SkillErrorKind::IoError,
                format!("Failed to create staging dir: {err}"),
            )
        })?;
        let staged = tmp.path().join(&target.summary.name);
        copy_dir_bounded(
            &src_canonical,
            &staged,
            SKILL_MAX_FILES,
            SKILL_MAX_TOTAL_BYTES,
        )
        .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
        let new_digest = compute_directory_digest(&staged, SKILL_MAX_FILES, SKILL_MAX_TOTAL_BYTES)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
        replace_dir_atomic(&target.directory_path, &staged)
            .map_err(|msg| SkillDomainError::new(SkillErrorKind::IoError, msg))?;
        drop(tmp);

        let now = Utc::now().to_rfc3339();
        with_bindings_lock(ctx, |file| {
            if let Some(b) = file
                .bindings
                .iter_mut()
                .find(|item| item.binding_id == binding.binding_id)
            {
                b.last_source_revision = new_digest.revision.clone();
                b.last_target_revision = new_digest.revision.clone();
                b.updated_at = now;
                return Ok(((), true));
            }
            Ok(((), false))
        })?;

        self.build_detail(ctx, skill_instance_id)
    }

    // ── Internal helpers ────────────────────────────────────────────────

    fn require_writable_adapter(
        &self,
        ctx: &AuthorizedSessionContext,
        id: &SkillAdapterId,
    ) -> Result<Arc<dyn crate::skills::adapter::SkillAdapter>, SkillDomainError> {
        let adapter = self.registry.get(id).ok_or_else(|| {
            SkillDomainError::for_adapter(
                SkillErrorKind::AdapterUnsupported,
                id.clone(),
                "Skill adapter is not registered",
            )
        })?;
        let info = adapter.inspect(ctx);
        if !info.writable {
            return Err(SkillDomainError::for_adapter(
                SkillErrorKind::ReadOnly,
                id.clone(),
                info.error
                    .or(info.note)
                    .unwrap_or_else(|| format!("{} is read-only", adapter.display_name())),
            ));
        }
        Ok(adapter)
    }

    fn collect_inventory(
        &self,
        ctx: &AuthorizedSessionContext,
    ) -> Result<SkillsInventoryScan, SkillDomainError> {
        let bindings = load_bindings(ctx)?;
        let mut adapters_info = Vec::new();
        let mut partial_errors = Vec::new();
        let mut raw_entries: Vec<(SkillAdapterId, bool, DiscoveredSkillEntry)> = Vec::new();

        for adapter in self.registry.all() {
            let info = adapter.inspect(ctx);
            match adapter.list_entries(ctx) {
                Ok(entries) => {
                    for entry in entries {
                        raw_entries.push((adapter.id(), adapter.native_discovers_global(), entry));
                    }
                }
                Err(err) => {
                    partial_errors.push(SkillAdapterPartialError {
                        adapter: adapter.id(),
                        kind: err.kind,
                        message: err.message,
                    });
                }
            }
            adapters_info.push(info);
        }

        // Index current revisions by (adapter, name) for drift calculations.
        let rev_map: BTreeMap<(SkillAdapterId, String), String> = raw_entries
            .iter()
            .map(|(a, _, e)| ((a.clone(), e.name.clone()), e.revision.clone()))
            .collect();

        // Count dependents (bindings + incoming symlinks) per canonical path / (adapter, name).
        let mut dep_counts: BTreeMap<(SkillAdapterId, String), u32> = BTreeMap::new();
        for b in &bindings.bindings {
            *dep_counts
                .entry((b.source_adapter.clone(), b.source_name.clone()))
                .or_insert(0) += 1;
        }
        for (a, is_native_global, e) in &raw_entries {
            if *is_native_global {
                if let Some(ref resolved) = e.resolved_path {
                    if let Some((owner_a, _, owner_e)) =
                        raw_entries.iter().find(|(oa, native, oe)| {
                            *oa != *a && !*native && oe.resolved_path.as_ref() == Some(resolved)
                        })
                    {
                        *dep_counts
                            .entry((owner_a.clone(), owner_e.name.clone()))
                            .or_insert(0) += 1;
                    }
                }
            } else if e.is_symlink {
                if let Some(ref resolved) = e.resolved_path {
                    if let Some((owner_a, _, owner_e)) =
                        raw_entries.iter().find(|(oa, native, oe)| {
                            *oa != *a
                                && !*native
                                && !oe.is_symlink
                                && oe.resolved_path.as_ref() == Some(resolved)
                        })
                    {
                        let already = bindings
                            .bindings
                            .iter()
                            .any(|b| b.target_adapter == *a && b.target_name == e.name);
                        if !already {
                            *dep_counts
                                .entry((owner_a.clone(), owner_e.name.clone()))
                                .or_insert(0) += 1;
                        }
                    }
                }
            }
        }

        let mut summaries = Vec::with_capacity(raw_entries.len());
        for (adapter_id, is_native_global, entry) in raw_entries {
            let instance_id = ctx.scoped_instance_id("skill", adapter_id.as_str(), &entry.name);
            let managed_meta = bindings
                .managed
                .iter()
                .find(|m| m.adapter == adapter_id && m.name == entry.name);
            let incoming_binding = bindings
                .bindings
                .iter()
                .find(|b| b.target_adapter == adapter_id && b.target_name == entry.name);

            let (mode, source_instance_id, copy_out_of_sync, copy_modified_locally) =
                if is_native_global {
                    let src_id = incoming_binding
                        .map(|b| {
                            ctx.scoped_instance_id(
                                "skill",
                                b.source_adapter.as_str(),
                                &b.source_name,
                            )
                        })
                        .unwrap_or_else(|| {
                            ctx.scoped_instance_id(
                                "skill",
                                SkillAdapterId::Global.as_str(),
                                &entry.name,
                            )
                        });
                    (SkillShareMode::Native, Some(src_id), false, false)
                } else if let Some(b) = incoming_binding {
                    let src_id =
                        ctx.scoped_instance_id("skill", b.source_adapter.as_str(), &b.source_name);
                    let src_rev = rev_map.get(&(b.source_adapter.clone(), b.source_name.clone()));
                    let out_of_sync = b.mode == SkillShareMode::Copy
                        && src_rev.is_some_and(|r| r != &b.last_source_revision);
                    let modified_locally =
                        b.mode == SkillShareMode::Copy && entry.revision != b.last_target_revision;
                    (b.mode, Some(src_id), out_of_sync, modified_locally)
                } else if entry.is_symlink {
                    (SkillShareMode::Symlink, None, false, false)
                } else {
                    (SkillShareMode::Original, None, false, false)
                };

            let ownership = if managed_meta.is_some() || incoming_binding.is_some() {
                SkillOwnership::Managed
            } else {
                SkillOwnership::External
            };
            let dependent_count = dep_counts
                .get(&(adapter_id.clone(), entry.name.clone()))
                .copied()
                .unwrap_or(0);

            summaries.push(SkillInstanceSummary {
                instance_id,
                adapter: adapter_id,
                name: entry.name,
                description: entry.description,
                directory_path: entry.directory_path.to_string_lossy().into_owned(),
                resolved_path: entry
                    .resolved_path
                    .map(|p| p.to_string_lossy().into_owned()),
                mode,
                source_instance_id,
                ownership,
                readable: !entry.broken_symlink,
                writable: entry.writable,
                revision: entry.revision,
                content_hash: entry.content_hash,
                is_symlink: entry.is_symlink,
                broken_symlink: entry.broken_symlink,
                malformed: entry.malformed,
                error: entry.error,
                provenance: managed_meta.map(|m| m.provenance.clone()),
                dependent_count,
                name_conflict: false,
                copy_out_of_sync,
                copy_modified_locally,
            });
        }

        Ok((adapters_info, summaries, partial_errors, bindings))
    }

    fn locate_instance(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
    ) -> Result<LocatedSkill, SkillDomainError> {
        let (_, summaries, _, bindings) = self.collect_inventory(ctx)?;
        let groups = group_skill_instances(summaries, &bindings);
        let summary = groups
            .into_iter()
            .flat_map(|g| g.instances)
            .find(|i| i.instance_id == skill_instance_id)
            .ok_or_else(|| {
                SkillDomainError::new(
                    SkillErrorKind::NotFound,
                    format!("Skill instance not found: {skill_instance_id}"),
                )
            })?;
        let adapter = self.registry.get(&summary.adapter).ok_or_else(|| {
            SkillDomainError::new(SkillErrorKind::AdapterUnsupported, "Adapter unavailable")
        })?;
        let info = adapter.inspect(ctx);
        let directory_path = PathBuf::from(&summary.directory_path);
        let resolved_path = summary.resolved_path.as_ref().map(PathBuf::from);
        let (file_count, total_bytes) = if let Some(ref rp) = resolved_path {
            compute_directory_digest(rp, SKILL_MAX_FILES, SKILL_MAX_TOTAL_BYTES)
                .map(|d| (d.file_count, d.total_bytes))
                .unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        Ok(LocatedSkill {
            summary: SkillInstanceSummary {
                writable: summary.writable,
                ..summary
            },
            directory_path,
            resolved_path,
            adapter_writable: info.writable,
            file_count,
            total_bytes,
        })
    }

    fn build_detail(
        &self,
        ctx: &AuthorizedSessionContext,
        skill_instance_id: &str,
    ) -> Result<SkillDetail, SkillDomainError> {
        let (_, summaries, _, bindings) = self.collect_inventory(ctx)?;
        let groups = group_skill_instances(summaries, &bindings);
        let mut target_group = None;
        let mut target_instance = None;
        for g in groups {
            if let Some(inst) = g
                .instances
                .iter()
                .find(|i| i.instance_id == skill_instance_id)
            {
                target_instance = Some(inst.clone());
                target_group = Some(g);
                break;
            }
        }
        let instance = target_instance.ok_or_else(|| {
            SkillDomainError::new(
                SkillErrorKind::NotFound,
                format!("Skill instance not found: {skill_instance_id}"),
            )
        })?;
        let group = target_group.ok_or_else(|| {
            SkillDomainError::new(SkillErrorKind::NotFound, "Skill group missing")
        })?;

        let read_root = instance
            .resolved_path
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&instance.directory_path));
        let skill_md = fs::read_to_string(read_root.join("SKILL.md")).unwrap_or_default();
        let (file_count, total_bytes) =
            compute_directory_digest(&read_root, SKILL_MAX_FILES, SKILL_MAX_TOTAL_BYTES)
                .map(|d| (d.file_count, d.total_bytes))
                .unwrap_or((0, 0));

        let rev_by_key: BTreeMap<(SkillAdapterId, String), String> = group
            .instances
            .iter()
            .map(|i| ((i.adapter.clone(), i.name.clone()), i.revision.clone()))
            .collect();

        let to_summary = |b: &SkillBindingRecord| SkillBindingSummary {
            binding_id: b.binding_id.clone(),
            source_adapter: b.source_adapter.clone(),
            source_name: b.source_name.clone(),
            target_adapter: b.target_adapter.clone(),
            target_name: b.target_name.clone(),
            mode: b.mode,
            last_source_revision: b.last_source_revision.clone(),
            last_target_revision: b.last_target_revision.clone(),
            updated_at: b.updated_at.clone(),
            source_drifted: rev_by_key
                .get(&(b.source_adapter.clone(), b.source_name.clone()))
                .is_some_and(|r| r != &b.last_source_revision),
            target_drifted: rev_by_key
                .get(&(b.target_adapter.clone(), b.target_name.clone()))
                .is_some_and(|r| r != &b.last_target_revision),
        };

        let binding = bindings
            .bindings
            .iter()
            .find(|b| b.target_adapter == instance.adapter && b.target_name == instance.name)
            .map(to_summary);
        let dependent_bindings: Vec<SkillBindingSummary> = bindings
            .bindings
            .iter()
            .filter(|b| b.source_adapter == instance.adapter && b.source_name == instance.name)
            .map(to_summary)
            .collect();

        let affected_locations: Vec<SkillAffectedLocation> = group
            .instances
            .iter()
            .filter(|other| {
                other.instance_id != instance.instance_id
                    && (other.mode == SkillShareMode::Symlink
                        || other.mode == SkillShareMode::Native
                        || instance.mode == SkillShareMode::Symlink)
                    && other.resolved_path.is_some()
                    && other.resolved_path == instance.resolved_path
            })
            .map(|other| SkillAffectedLocation {
                instance_id: other.instance_id.clone(),
                adapter: other.adapter.clone(),
                directory_path: other.directory_path.clone(),
                mode: other.mode,
            })
            .collect();

        Ok(SkillDetail {
            instance,
            skill_md,
            binding,
            dependent_bindings,
            affected_locations,
            file_count,
            total_bytes,
        })
    }

    fn has_incoming_symlink(
        &self,
        ctx: &AuthorizedSessionContext,
        owner_adapter: &SkillAdapterId,
        _owner_name: &str,
        owner_resolved: &Option<PathBuf>,
    ) -> bool {
        let Some(ref target_canon) = owner_resolved else {
            return false;
        };
        for adapter in self.registry.all() {
            if adapter.id() == *owner_adapter {
                continue;
            }
            if adapter.native_discovers_global() {
                continue;
            }
            if let Ok(entries) = adapter.list_entries(ctx) {
                for entry in entries {
                    if entry.is_symlink && entry.resolved_path.as_ref() == Some(target_canon) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

struct LocatedSkill {
    summary: SkillInstanceSummary,
    directory_path: PathBuf,
    resolved_path: Option<PathBuf>,
    adapter_writable: bool,
    file_count: u32,
    total_bytes: u64,
}

/// Group Skill instances strictly by:
/// 1. Same canonical physical directory (including observed symlink resolution / native Global discovery), OR
/// 2. Explicit share binding in `ai-skills-bindings.json`.
///
/// Identical names or content hashes alone NEVER merge instances.
pub fn group_skill_instances(
    mut instances: Vec<SkillInstanceSummary>,
    bindings: &SkillBindingsFile,
) -> Vec<SkillGroup> {
    let n = instances.len();
    if n == 0 {
        return Vec::new();
    }

    // Union-find
    let mut parent: Vec<usize> = (0..n).collect();
    let mut reasons: Vec<String> = vec!["independent".to_string(); n];

    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while let Some(&p) = parent.get(x) {
            if p == x {
                return x;
            }
            let gp = parent.get(p).copied().unwrap_or(p);
            if let Some(slot) = parent.get_mut(x) {
                *slot = gp;
            }
            x = gp;
        }
        x
    }

    fn union(parent: &mut [usize], a: usize, b: usize) {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra != rb {
            if let Some(slot) = parent.get_mut(rb) {
                *slot = ra;
            }
        }
    }

    // 1. Physical / symlink identity
    let mut by_resolved: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, inst) in instances.iter().enumerate() {
        if let Some(ref resolved) = inst.resolved_path {
            if let Some(&first_idx) = by_resolved.get(resolved) {
                union(&mut parent, first_idx, idx);
                if let Some(r) = reasons.get_mut(first_idx) {
                    *r = "shared_path".to_string();
                }
            } else {
                by_resolved.insert(resolved.clone(), idx);
            }
        }
    }

    // 2. Explicit share binding identity
    let mut by_key: BTreeMap<(SkillAdapterId, String), usize> = BTreeMap::new();
    for (idx, inst) in instances.iter().enumerate() {
        by_key.insert((inst.adapter.clone(), inst.name.clone()), idx);
    }
    for b in &bindings.bindings {
        if let (Some(&src_idx), Some(&dst_idx)) = (
            by_key.get(&(b.source_adapter.clone(), b.source_name.clone())),
            by_key.get(&(b.target_adapter.clone(), b.target_name.clone())),
        ) {
            union(&mut parent, src_idx, dst_idx);
            let root = find(&mut parent, src_idx);
            if let Some(r) = reasons.get_mut(root) {
                if *r == "independent" {
                    *r = "explicit_binding".to_string();
                }
            }
        }
    }

    let mut buckets: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for idx in 0..n {
        let root = find(&mut parent, idx);
        buckets.entry(root).or_default().push(idx);
    }

    // Detect same-name conflicts across distinct groups
    let mut group_names: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    for (&root, members) in &buckets {
        if let Some(&first) = members.first() {
            if let Some(inst) = instances.get(first) {
                group_names
                    .entry(inst.name.clone())
                    .or_default()
                    .insert(root);
            }
        }
    }

    let mut groups = Vec::with_capacity(buckets.len());
    for (root, members) in buckets {
        let Some(&first_idx) = members.first() else {
            continue;
        };
        let name = instances
            .get(first_idx)
            .map(|i| i.name.clone())
            .unwrap_or_default();
        let conflict = group_names.get(&name).is_some_and(|set| set.len() > 1);
        let description = members
            .iter()
            .filter_map(|&idx| instances.get(idx))
            .find(|i| !i.description.is_empty())
            .map(|i| i.description.clone())
            .unwrap_or_default();
        let reason = reasons
            .get(root)
            .cloned()
            .unwrap_or_else(|| "independent".to_string());
        let group_id = format!(
            "sg_{}",
            sha256_hex(
                format!(
                    "{name}:{}",
                    members
                        .iter()
                        .filter_map(|&idx| instances.get(idx).map(|i| i.instance_id.as_str()))
                        .collect::<Vec<_>>()
                        .join(",")
                )
                .as_bytes()
            )
            .get(..16)
            .unwrap_or("0")
        );
        let mut group_instances = Vec::with_capacity(members.len());
        for idx in members {
            if let Some(inst) = instances.get_mut(idx) {
                inst.name_conflict = conflict;
                group_instances.push(inst.clone());
            }
        }
        group_instances.sort_by(|a, b| a.adapter.cmp(&b.adapter).then_with(|| a.name.cmp(&b.name)));
        groups.push(SkillGroup {
            group_id,
            name,
            description,
            group_reason: reason,
            name_conflict: conflict,
            instances: group_instances,
        });
    }
    groups.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.group_id.cmp(&b.group_id))
    });
    groups
}

fn walk_list_files(
    canonical_root: &Path,
    current: &Path,
    out: &mut Vec<SkillFileEntry>,
) -> Result<(), SkillDomainError> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(current)
        .map_err(|err| {
            SkillDomainError::new(
                SkillErrorKind::IoError,
                format!("Failed to list {}: {err}", current.display()),
            )
        })?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(fs::DirEntry::path);

    for entry in entries {
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let rel = match path.strip_prefix(canonical_root) {
            Ok(r) => r.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"),
            Err(_) => continue,
        };
        let is_symlink = meta.file_type().is_symlink();
        let is_dir = !is_symlink && meta.is_dir();
        out.push(SkillFileEntry {
            relative_path: rel,
            is_dir,
            size_bytes: if is_dir { 0 } else { meta.len() },
            is_symlink,
        });
        if is_dir && out.len() < SKILL_MAX_FILES {
            walk_list_files(canonical_root, &path, out)?;
        }
    }
    Ok(())
}
