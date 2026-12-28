//! Skills-only adapter trait and registry (`#3251`).
//!
//! Adding a new Skill harness adapter implements [`SkillAdapter`] and registers
//! in [`SkillAdapterRegistry`] without touching MCP Management or any shared
//! generic resource layer.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nession_protocol::contracts::skills::v1::{
    SkillAdapterId, SkillAdapterInfo, SkillAdapterStatus, SkillErrorKind, SkillShareMode,
    SKILL_MAX_FILES, SKILL_MAX_TOTAL_BYTES,
};

use crate::ai_context::context::AuthorizedSessionContext;
use crate::ai_context::fs_util::{check_no_symlink_cycle, compute_directory_digest, sha256_hex};
use crate::skills::error::SkillDomainError;

/// Raw discovered entry inside one Skill adapter's user-level directory.
#[derive(Debug, Clone)]
pub struct DiscoveredSkillEntry {
    pub name: String,
    pub description: String,
    pub directory_path: PathBuf,
    pub resolved_path: Option<PathBuf>,
    pub is_symlink: bool,
    pub broken_symlink: bool,
    pub malformed: bool,
    pub error: Option<String>,
    pub revision: String,
    pub content_hash: String,
    pub file_count: u32,
    pub total_bytes: u64,
    pub writable: bool,
}

/// Domain-specific adapter contract implemented independently by each Harness.
pub trait SkillAdapter: Send + Sync {
    fn id(&self) -> SkillAdapterId;
    fn display_name(&self) -> &str;
    fn native_discovers_global(&self) -> bool {
        false
    }
    fn supported_share_modes(&self) -> Vec<SkillShareMode>;
    fn note(&self) -> Option<String> {
        None
    }

    /// Resolve the adapter's user-level Skills root directory for `ctx`.
    fn resolve_root(&self, ctx: &AuthorizedSessionContext) -> PathBuf;

    /// Report honest availability/permissions for `ctx` (distinct from empty).
    fn inspect(&self, ctx: &AuthorizedSessionContext) -> SkillAdapterInfo {
        let root = self.resolve_root(ctx);
        let (status, readable, writable, error) =
            probe_skill_root(&root, self.is_writable_adapter());
        SkillAdapterInfo {
            id: self.id(),
            display_name: self.display_name().to_string(),
            status,
            root_path: root.to_string_lossy().into_owned(),
            readable,
            writable,
            native_discovers_global: self.native_discovers_global(),
            supported_share_modes: self.supported_share_modes(),
            note: self.note(),
            error,
        }
    }

    fn is_writable_adapter(&self) -> bool {
        true
    }

    /// Discover all non-hidden Skill directories in this adapter's root.
    fn list_entries(
        &self,
        ctx: &AuthorizedSessionContext,
    ) -> Result<Vec<DiscoveredSkillEntry>, SkillDomainError> {
        let info = self.inspect(ctx);
        if matches!(
            info.status,
            SkillAdapterStatus::Unavailable
                | SkillAdapterStatus::Error
                | SkillAdapterStatus::Unsupported
        ) {
            return Err(SkillDomainError::for_adapter(
                match info.status {
                    SkillAdapterStatus::Unsupported => SkillErrorKind::AdapterUnsupported,
                    SkillAdapterStatus::Unavailable => SkillErrorKind::PermissionDenied,
                    _ => SkillErrorKind::IoError,
                },
                self.id(),
                info.error
                    .unwrap_or_else(|| format!("{} skills root unavailable", self.display_name())),
            ));
        }
        let root = self.resolve_root(ctx);
        scan_skill_root(self.id(), &root, info.writable)
    }
}

/// Registry holding only [`SkillAdapter`] implementations.
#[derive(Default)]
pub struct SkillAdapterRegistry {
    adapters: BTreeMap<SkillAdapterId, Arc<dyn SkillAdapter>>,
}

impl SkillAdapterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_default_adapters() -> Self {
        let mut reg = Self::new();
        reg.register(Arc::new(
            crate::skills::adapters::global::GlobalSkillAdapter,
        ));
        reg.register(Arc::new(
            crate::skills::adapters::claude::ClaudeSkillAdapter,
        ));
        reg.register(Arc::new(crate::skills::adapters::codex::CodexSkillAdapter));
        reg.register(Arc::new(crate::skills::adapters::agy::AgySkillAdapter));
        reg
    }

    pub fn register(&mut self, adapter: Arc<dyn SkillAdapter>) {
        self.adapters.insert(adapter.id(), adapter);
    }

    pub fn get(&self, id: &SkillAdapterId) -> Option<Arc<dyn SkillAdapter>> {
        self.adapters.get(id).cloned()
    }

    pub fn all(&self) -> Vec<Arc<dyn SkillAdapter>> {
        self.adapters.values().cloned().collect()
    }
}

pub fn probe_skill_root(
    root: &Path,
    adapter_writable: bool,
) -> (SkillAdapterStatus, bool, bool, Option<String>) {
    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                match check_no_symlink_cycle(root) {
                    Ok(Some(resolved)) if resolved.is_dir() => {
                        let readable = fs::read_dir(&resolved).is_ok();
                        if !readable {
                            return (
                                SkillAdapterStatus::Unavailable,
                                false,
                                false,
                                Some(format!("Permission denied reading {}", root.display())),
                            );
                        }
                        let writable = adapter_writable && !is_dir_readonly(&resolved);
                        let status = if writable {
                            SkillAdapterStatus::Available
                        } else {
                            SkillAdapterStatus::ReadOnly
                        };
                        (status, true, writable, None)
                    }
                    Ok(None) => (
                        SkillAdapterStatus::Error,
                        false,
                        false,
                        Some(format!("Broken symlink at skills root {}", root.display())),
                    ),
                    Ok(Some(_)) => (
                        SkillAdapterStatus::Error,
                        false,
                        false,
                        Some(format!("Skills root {} is not a directory", root.display())),
                    ),
                    Err(err) => (SkillAdapterStatus::Error, false, false, Some(err)),
                }
            } else if !meta.is_dir() {
                (
                    SkillAdapterStatus::Error,
                    false,
                    false,
                    Some(format!("Skills root {} is not a directory", root.display())),
                )
            } else {
                match fs::read_dir(root) {
                    Ok(_) => {
                        let writable = adapter_writable && !is_dir_readonly(root);
                        let status = if writable {
                            SkillAdapterStatus::Available
                        } else {
                            SkillAdapterStatus::ReadOnly
                        };
                        (status, true, writable, None)
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => (
                        SkillAdapterStatus::Unavailable,
                        false,
                        false,
                        Some(format!("Permission denied reading {}", root.display())),
                    ),
                    Err(err) => (
                        SkillAdapterStatus::Error,
                        false,
                        false,
                        Some(format!("Failed to read {}: {err}", root.display())),
                    ),
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if !adapter_writable {
                (SkillAdapterStatus::ReadOnly, true, false, None)
            } else {
                (SkillAdapterStatus::Available, true, true, None)
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => (
            SkillAdapterStatus::Unavailable,
            false,
            false,
            Some(format!("Permission denied accessing {}", root.display())),
        ),
        Err(err) => (
            SkillAdapterStatus::Error,
            false,
            false,
            Some(format!("Failed to inspect {}: {err}", root.display())),
        ),
    }
}

fn is_dir_readonly(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return true;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o222 == 0
    }
    #[cfg(not(unix))]
    {
        meta.permissions().readonly()
    }
}

pub fn scan_skill_root(
    adapter_id: SkillAdapterId,
    root: &Path,
    adapter_writable: bool,
) -> Result<Vec<DiscoveredSkillEntry>, SkillDomainError> {
    if !root.exists() && fs::symlink_metadata(root).is_err() {
        return Ok(Vec::new());
    }
    let read_dir = fs::read_dir(root).map_err(|err| {
        let kind = if err.kind() == std::io::ErrorKind::PermissionDenied {
            SkillErrorKind::PermissionDenied
        } else {
            SkillErrorKind::IoError
        };
        SkillDomainError::for_adapter(
            kind,
            adapter_id.clone(),
            format!("Failed to read skills directory {}: {err}", root.display()),
        )
    })?;

    let mut entries: Vec<fs::DirEntry> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(fs::DirEntry::file_name);

    let mut out = Vec::new();
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) => {
                out.push(error_skill_entry(
                    name,
                    path,
                    false,
                    false,
                    format!("Failed to inspect entry: {err}"),
                ));
                continue;
            }
        };

        let is_symlink = meta.file_type().is_symlink();
        if is_symlink {
            match check_no_symlink_cycle(&path) {
                Ok(Some(resolved)) => {
                    if !resolved.is_dir() {
                        continue;
                    }
                    out.push(inspect_skill_dir(
                        name,
                        path,
                        Some(resolved),
                        true,
                        adapter_writable,
                    ));
                }
                Ok(None) => {
                    out.push(error_skill_entry(
                        name,
                        path,
                        true,
                        true,
                        "Broken symlink target does not exist".to_string(),
                    ));
                }
                Err(err) => {
                    out.push(error_skill_entry(name, path, true, true, err));
                }
            }
        } else if meta.is_dir() {
            let resolved = fs::canonicalize(&path).ok();
            out.push(inspect_skill_dir(
                name,
                path,
                resolved,
                false,
                adapter_writable,
            ));
        }
    }

    Ok(out)
}

fn error_skill_entry(
    name: String,
    directory_path: PathBuf,
    is_symlink: bool,
    broken_symlink: bool,
    message: String,
) -> DiscoveredSkillEntry {
    let rev = sha256_hex(format!("error:{name}:{message}").as_bytes());
    DiscoveredSkillEntry {
        name,
        description: String::new(),
        directory_path,
        resolved_path: None,
        is_symlink,
        broken_symlink,
        malformed: true,
        error: Some(message),
        revision: rev.clone(),
        content_hash: rev,
        file_count: 0,
        total_bytes: 0,
        writable: false,
    }
}

fn inspect_skill_dir(
    dir_name: String,
    directory_path: PathBuf,
    resolved_path: Option<PathBuf>,
    is_symlink: bool,
    adapter_writable: bool,
) -> DiscoveredSkillEntry {
    let target_dir = resolved_path.as_deref().unwrap_or(&directory_path);
    let skill_md_path = target_dir.join("SKILL.md");

    let (description, malformed, error) = match fs::read_to_string(&skill_md_path) {
        Ok(content) => match parse_skill_frontmatter(&content) {
            Ok((_fm_name, desc)) => (desc, false, None),
            Err(err) => (String::new(), true, Some(err)),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            (String::new(), true, Some("Missing SKILL.md".to_string()))
        }
        Err(err) => (
            String::new(),
            true,
            Some(format!("Failed to read SKILL.md: {err}")),
        ),
    };

    let (revision, file_count, total_bytes, digest_err) =
        match compute_directory_digest(target_dir, SKILL_MAX_FILES, SKILL_MAX_TOTAL_BYTES) {
            Ok(d) => (d.revision, d.file_count, d.total_bytes, None),
            Err(err) => {
                let fallback = sha256_hex(format!("unreadable:{dir_name}:{err}").as_bytes());
                (fallback, 0, 0, Some(err))
            }
        };

    let final_error = error.or(digest_err);
    let final_malformed = malformed || final_error.is_some();
    let writable = adapter_writable && !is_dir_readonly(target_dir);

    DiscoveredSkillEntry {
        name: dir_name,
        description,
        directory_path,
        resolved_path,
        is_symlink,
        broken_symlink: false,
        malformed: final_malformed,
        error: final_error,
        revision: revision.clone(),
        content_hash: revision,
        file_count,
        total_bytes,
        writable,
    }
}

/// Parse minimal YAML frontmatter from `SKILL.md` (`name`, `description`).
pub fn parse_skill_frontmatter(content: &str) -> Result<(Option<String>, String), String> {
    let trimmed = content.trim_start_matches('\u{feff}');
    if !trimmed.starts_with("---") {
        return Err("SKILL.md is missing opening YAML frontmatter fence ('---')".to_string());
    }
    let after_open = trimmed
        .strip_prefix("---")
        .and_then(|s| s.strip_prefix("\r\n").or_else(|| s.strip_prefix('\n')))
        .ok_or_else(|| "SKILL.md frontmatter opening fence must end with a newline".to_string())?;
    let Some(close_idx) = after_open.find("\n---") else {
        return Err("SKILL.md is missing closing YAML frontmatter fence ('---')".to_string());
    };
    let fm = after_open
        .get(..close_idx)
        .ok_or_else(|| "Invalid frontmatter slice".to_string())?;

    let mut name: Option<String> = None;
    let mut description = String::new();
    let mut in_multiline_desc = false;

    for raw_line in fm.lines() {
        if in_multiline_desc {
            if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
                let piece = raw_line.trim();
                if !piece.is_empty() {
                    if !description.is_empty() {
                        description.push(' ');
                    }
                    description.push_str(piece);
                }
                continue;
            }
            in_multiline_desc = false;
        }
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(val) = line.strip_prefix("name:") {
            let cleaned = unquote_yaml_scalar(val.trim());
            if !cleaned.is_empty() {
                name = Some(cleaned);
            }
        } else if let Some(val) = line.strip_prefix("description:") {
            let trimmed_val = val.trim();
            if matches!(trimmed_val, ">" | ">-" | "|" | "|-") {
                in_multiline_desc = true;
            } else {
                description = unquote_yaml_scalar(trimmed_val);
            }
        }
    }

    Ok((name, description))
}

fn unquote_yaml_scalar(val: &str) -> String {
    if val.len() >= 2 {
        if let (Some(first), Some(last)) = (val.chars().next(), val.chars().last()) {
            if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
                return val.get(1..val.len() - 1).unwrap_or(val).to_string();
            }
        }
    }
    val.to_string()
}
