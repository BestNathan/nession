//! Native Git commit-pinned Skill installer (`#3251`).
//!
//! Uses system `git` directly — zero Node/npm prerequisite.
//! Security rules:
//! - Requires an exact 40-character hexadecimal `commit_sha`.
//! - Allows only `https://` or `file://` URLs (rejects leading `-`, ext::, ssh/git shell hazards).
//! - Runs with `core.hooksPath=/dev/null`, `protocol.ext.allow=never`,
//!   `core.symlinks=false`, `GIT_TERMINAL_PROMPT=0`, and a bounded timeout.
//! - Validates `subdir` against traversal, strips `.git`, rejects symlinks
//!   and size/count overflow, validates `SKILL.md` frontmatter, and never
//!   executes any script inside the downloaded repository.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nession_protocol::contracts::skills::v1::{
    SkillErrorKind, SKILL_MAX_FILES, SKILL_MAX_TOTAL_BYTES,
};
use tempfile::TempDir;
use tokio::process::Command;

use crate::ai_context::fs_util::{
    copy_dir_bounded, ensure_within_root, validate_relative_path, validate_resource_name,
};
use crate::skills::adapter::parse_skill_frontmatter;
use crate::skills::error::SkillDomainError;

pub const GIT_FETCH_TIMEOUT: Duration = Duration::from_secs(45);

/// Staged, validated Skill directory fetched from a pinned Git commit.
pub struct StagedGitSkill {
    _temp: TempDir,
    pub staged_dir: PathBuf,
    pub skill_name: String,
    pub description: String,
}

pub fn validate_commit_sha(sha: &str) -> Result<String, SkillDomainError> {
    let trimmed = sha.trim();
    if trimmed.len() != 40 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(SkillDomainError::new(
            SkillErrorKind::InvalidRequest,
            "commit_sha must be a full 40-character hexadecimal SHA",
        ));
    }
    Ok(trimmed.to_ascii_lowercase())
}

pub fn validate_repo_url(url: &str) -> Result<String, SkillDomainError> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.contains('\0') {
        return Err(SkillDomainError::new(
            SkillErrorKind::InvalidRequest,
            "Invalid Git repository URL",
        ));
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("file://") {
        Ok(trimmed.to_string())
    } else {
        Err(SkillDomainError::new(
            SkillErrorKind::InvalidRequest,
            "Git repository URL must use https:// or file://",
        ))
    }
}

/// Fetch a pinned commit into a disposable staging directory and validate its
/// contents without modifying any installed Skill.
pub async fn fetch_and_stage_git_skill(
    repo_url: &str,
    commit_sha: &str,
    subdir: Option<&str>,
    explicit_name: Option<&str>,
    stage_parent: Option<&Path>,
) -> Result<StagedGitSkill, SkillDomainError> {
    let url = validate_repo_url(repo_url)?;
    let sha = validate_commit_sha(commit_sha)?;

    let fetch_temp = TempDir::new().map_err(|err| {
        SkillDomainError::new(
            SkillErrorKind::IoError,
            format!("Failed to create staging directory: {err}"),
        )
    })?;
    let checkout_dir = fetch_temp.path().join("repo");
    fs::create_dir_all(&checkout_dir).map_err(|err| {
        SkillDomainError::new(
            SkillErrorKind::IoError,
            format!("Failed to create checkout directory: {err}"),
        )
    })?;

    run_git(&checkout_dir, &["init", "-q"]).await?;
    run_git(
        &checkout_dir,
        &["fetch", "--depth", "1", "--no-tags", "--", &url, &sha],
    )
    .await?;
    run_git(&checkout_dir, &["checkout", "--detach", "-q", "FETCH_HEAD"]).await?;

    let canonical_checkout = fs::canonicalize(&checkout_dir).map_err(|err| {
        SkillDomainError::new(
            SkillErrorKind::GitInstallFailed,
            format!("Failed to canonicalize checkout dir: {err}"),
        )
    })?;

    let source_dir = match subdir.map(str::trim).filter(|s| !s.is_empty()) {
        Some(rel) => {
            let clean = validate_relative_path(rel)
                .map_err(|msg| SkillDomainError::new(SkillErrorKind::PathTraversal, msg))?;
            let candidate = canonical_checkout.join(clean);
            let canonical_candidate = fs::canonicalize(&candidate).map_err(|_| {
                SkillDomainError::new(
                    SkillErrorKind::PathTraversal,
                    format!("Subdirectory does not exist or escapes repository: {rel}"),
                )
            })?;
            ensure_within_root(&canonical_checkout, &canonical_candidate)
                .map_err(|msg| SkillDomainError::new(SkillErrorKind::PathTraversal, msg))?;
            if !canonical_candidate.is_dir() {
                return Err(SkillDomainError::new(
                    SkillErrorKind::MalformedSkill,
                    format!("Subdirectory is not a directory: {rel}"),
                ));
            }
            canonical_candidate
        }
        None => canonical_checkout,
    };

    let skill_md_path = source_dir.join("SKILL.md");
    let skill_md_content = fs::read_to_string(&skill_md_path).map_err(|err| {
        SkillDomainError::new(
            SkillErrorKind::MalformedSkill,
            format!("Fetched Skill is missing readable SKILL.md: {err}"),
        )
    })?;
    let (fm_name, description) = parse_skill_frontmatter(&skill_md_content)
        .map_err(|msg| SkillDomainError::new(SkillErrorKind::MalformedSkill, msg))?;

    let skill_name = explicit_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or(fm_name)
        .ok_or_else(|| {
            SkillDomainError::new(
                SkillErrorKind::InvalidName,
                "Skill name must be provided explicitly or in SKILL.md frontmatter",
            )
        })?;
    validate_resource_name(&skill_name)
        .map_err(|msg| SkillDomainError::new(SkillErrorKind::InvalidName, msg))?;

    let staged_temp = match stage_parent {
        Some(parent) => {
            fs::create_dir_all(parent).map_err(|err| {
                SkillDomainError::new(
                    SkillErrorKind::IoError,
                    format!("Failed to create target parent {}: {err}", parent.display()),
                )
            })?;
            TempDir::new_in(parent)
        }
        None => TempDir::new(),
    }
    .map_err(|err| {
        SkillDomainError::new(
            SkillErrorKind::IoError,
            format!("Failed to create final staging dir: {err}"),
        )
    })?;
    let staged_dir = staged_temp.path().join(&skill_name);

    copy_dir_bounded(
        &source_dir,
        &staged_dir,
        SKILL_MAX_FILES,
        SKILL_MAX_TOTAL_BYTES,
    )
    .map_err(|msg| {
        let kind = if msg.contains("max ") {
            SkillErrorKind::SizeLimitExceeded
        } else if msg.contains("symlink") {
            SkillErrorKind::SymlinkEscape
        } else {
            SkillErrorKind::GitInstallFailed
        };
        SkillDomainError::new(kind, msg)
    })?;

    Ok(StagedGitSkill {
        _temp: staged_temp,
        staged_dir,
        skill_name,
        description,
    })
}

async fn run_git(cwd: &Path, args: &[&str]) -> Result<(), SkillDomainError> {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "core.symlinks=false",
            "-c",
            "advice.detachedHead=false",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", "https:file");

    let output = tokio::time::timeout(GIT_FETCH_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            SkillDomainError::new(SkillErrorKind::GitInstallFailed, "Git operation timed out")
        })?
        .map_err(|err| {
            SkillDomainError::new(
                SkillErrorKind::GitInstallFailed,
                format!("Failed to execute git binary: {err}"),
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        let truncated = detail.get(..512).unwrap_or(detail);
        return Err(SkillDomainError::new(
            SkillErrorKind::GitInstallFailed,
            format!(
                "git {} failed: {truncated}",
                args.first().copied().unwrap_or("")
            ),
        ));
    }
    Ok(())
}
