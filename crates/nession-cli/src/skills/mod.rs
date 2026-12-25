//! Canonical local product Skill/Plugin synchronization (`#5700`).
//!
//! Installs, updates/syncs, reports drift for, and uninstalls the 5 canonical
//! product Skills (`nession`, `nession-coding-agent`, `nession-claude`,
//! `nession-agy`, `nession-chrome`) into supported local AI client discovery
//! roots:
//!
//! * `agy` — Antigravity CLI native plugin root (`~/.gemini/config/plugins/nession/`)
//! * `agents` — cross-agent skills root (`~/.agents/skills/<skill>/`)
//! * `claude` — Claude Code skills-dir plugin root (`$CLAUDE_CONFIG_DIR/skills/nession/`
//!   or `~/.claude/skills/nession/`)
//!
//! Bytes come strictly from the 5 owning crates' embedded `skill_assets`
//! bundles and `plugins/product/nession/metadata.json`. No duplicate Skill
//! copies, no credential writes, no mutation of unrelated client files, and
//! fail-closed refusal on conflicting non-Nession directories, symlinks, or
//! malformed markers/manifests/sibling configs.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use nession_mcp::skills::{compose, McpSkillCatalog, McpSkillPackage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Provenance marker written inside every CLI-managed directory.
pub const PROVENANCE_FILE: &str = ".nession-skill-sync.json";
/// Current schema version for [`PROVENANCE_FILE`].
pub const PROVENANCE_SCHEMA_VERSION: u32 = 1;
/// Ownership identifier persisted in [`PROVENANCE_FILE`].
pub const MANAGED_BY: &str = "nession-cli";
/// The canonical product plugin name.
pub const PLUGIN_NAME: &str = "nession";
/// The 5 canonical product Skill root names.
pub const EXPECTED_SKILL_ROOTS: &[&str] = &[
    "nession",
    "nession-agy",
    "nession-chrome",
    "nession-claude",
    "nession-coding-agent",
];

const PRODUCT_METADATA_JSON: &str =
    include_str!("../../../../plugins/product/nession/metadata.json");

/// A supported local client discovery target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillTarget {
    Agy,
    Agents,
    Claude,
}

impl SkillTarget {
    /// All supported targets in deterministic order.
    pub const ALL: [Self; 3] = [Self::Agy, Self::Agents, Self::Claude];

    /// Stable CLI/JSON identifier.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::Agents => "agents",
            Self::Claude => "claude",
        }
    }
}

/// Optional explicit root overrides so tests and isolated profiles never touch
/// global user directories.
#[derive(Clone, Debug, Default)]
pub struct RootOverrides {
    pub agy_root: Option<PathBuf>,
    pub agents_root: Option<PathBuf>,
    pub claude_root: Option<PathBuf>,
}

/// Canonical product plugin metadata from `plugins/product/nession/metadata.json`.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct ProductMetadata {
    name: String,
    description: String,
    author: ProductAuthor,
    homepage: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct ProductAuthor {
    name: String,
}

/// Per-skill provenance entry recorded inside [`PROVENANCE_FILE`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillProvenance {
    pub owner_id: String,
    pub owner_version: String,
    pub root_name: String,
    pub content_digest: String,
    pub files: BTreeMap<String, String>,
}

/// On-disk provenance marker proving ownership and version/content state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceMarker {
    pub schema_version: u32,
    pub managed_by: String,
    pub target: SkillTarget,
    pub version: String,
    pub bundle_digest: String,
    pub skills: Vec<SkillProvenance>,
}

/// Observed state for one target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetState {
    UpToDate,
    Drifted,
    NotInstalled,
    Conflict,
}

impl TargetState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UpToDate => "up_to_date",
            Self::Drifted => "drifted",
            Self::NotInstalled => "not_installed",
            Self::Conflict => "conflict",
        }
    }
}

/// Status report for one client target.
#[derive(Clone, Debug, Serialize)]
pub struct TargetStatusReport {
    pub target: SkillTarget,
    pub root: String,
    pub state: TargetState,
    pub expected_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    pub expected_bundle_digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_bundle_digest: Option<String>,
    pub managed_paths: Vec<String>,
    pub skills: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Outcome report for install/sync/status/uninstall.
#[derive(Clone, Debug, Serialize)]
pub struct SkillsReport {
    pub action: String,
    pub version: String,
    pub targets: Vec<TargetStatusReport>,
}

/// A planned managed directory and its exact desired file map (relative path -> bytes).
struct DesiredDir {
    path: PathBuf,
    expected_root_name: Option<String>,
    files: BTreeMap<String, Vec<u8>>,
    marker: ProvenanceMarker,
}

/// Compose the single-sourced catalog of all 5 canonical product Skills.
pub fn canonical_skill_catalog() -> Result<McpSkillCatalog> {
    let contributions = [
        nession_mcp::skill_assets::core_contribution(),
        nession_coding_agent::skill_assets::coding_agent_contribution(),
        nession_claude_code::skill_assets::claude_contribution(),
        nession_agy::skill_assets::agy_contribution(),
        nession_chrome::skill_assets::chrome_contribution(),
    ];
    let catalog = compose(&contributions)
        .map_err(|error| anyhow::anyhow!("failed to compose canonical product Skills: {error}"))?;
    if !catalog.exclusions().is_empty() || catalog.len() != EXPECTED_SKILL_ROOTS.len() {
        bail!(
            "unexpected canonical product Skill catalog: {} published, {} excluded",
            catalog.len(),
            catalog.exclusions().len()
        );
    }
    Ok(catalog)
}

/// Resolve the local root directory for a target.
pub fn resolve_target_root(target: SkillTarget, overrides: &RootOverrides) -> Result<PathBuf> {
    if let Some(explicit) = match target {
        SkillTarget::Agy => overrides.agy_root.as_ref(),
        SkillTarget::Agents => overrides.agents_root.as_ref(),
        SkillTarget::Claude => overrides.claude_root.as_ref(),
    } {
        return Ok(explicit.clone());
    }

    match target {
        SkillTarget::Agy => {
            let home = user_home()?;
            Ok(home.join(".gemini").join("config").join("plugins"))
        }
        SkillTarget::Agents => {
            let home = user_home()?;
            Ok(home.join(".agents").join("skills"))
        }
        SkillTarget::Claude => {
            if let Some(config_dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
                if !config_dir.is_empty() {
                    return Ok(PathBuf::from(config_dir).join("skills"));
                }
            }
            let home = user_home()?;
            Ok(home.join(".claude").join("skills"))
        }
    }
}

fn user_home() -> Result<PathBuf> {
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return Ok(PathBuf::from(home));
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        if !home.is_empty() {
            return Ok(PathBuf::from(home));
        }
    }
    bail!("could not determine user home directory (HOME is unset); pass explicit root override flags")
}

fn load_metadata() -> Result<ProductMetadata> {
    let metadata: ProductMetadata = serde_json::from_str(PRODUCT_METADATA_JSON)
        .context("embedded plugins/product/nession/metadata.json is invalid")?;
    if metadata.name != PLUGIN_NAME {
        bail!(
            "embedded product plugin metadata name {:?} != {:?}",
            metadata.name,
            PLUGIN_NAME
        );
    }
    Ok(metadata)
}

fn sha256_prefixed(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    format!("sha256:{}", hex_lower(&digest))
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn pretty_json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn compute_bundle_digest(files: &BTreeMap<String, Vec<u8>>) -> Result<String> {
    let hashes: BTreeMap<&str, String> = files
        .iter()
        .map(|(path, data)| (path.as_str(), sha256_prefixed(data)))
        .collect();
    let encoded = pretty_json_bytes(&hashes)?;
    Ok(sha256_prefixed(&encoded))
}

fn skill_provenance(package: &McpSkillPackage) -> SkillProvenance {
    let files: BTreeMap<String, String> = package
        .entries()
        .map(|entry| (entry.path.clone(), entry.digest.clone()))
        .collect();
    SkillProvenance {
        owner_id: package.owner_id().to_string(),
        owner_version: package.owner_version().to_string(),
        root_name: package.root_name().to_string(),
        content_digest: package.content_digest(),
        files,
    }
}

fn build_plugin_manifest(
    metadata: &ProductMetadata,
    version: &str,
    include_display_name: bool,
) -> Result<Vec<u8>> {
    let mut map = BTreeMap::new();
    map.insert(
        "author".to_string(),
        serde_json::to_value(&metadata.author)?,
    );
    map.insert(
        "description".to_string(),
        serde_json::Value::String(metadata.description.clone()),
    );
    if include_display_name {
        map.insert(
            "displayName".to_string(),
            serde_json::Value::String("Nession".to_string()),
        );
    }
    map.insert(
        "homepage".to_string(),
        serde_json::Value::String(metadata.homepage.clone()),
    );
    map.insert(
        "name".to_string(),
        serde_json::Value::String(metadata.name.clone()),
    );
    map.insert(
        "version".to_string(),
        serde_json::Value::String(version.to_string()),
    );
    pretty_json_bytes(&map)
}

fn build_desired_dirs(
    target: SkillTarget,
    root: &Path,
    catalog: &McpSkillCatalog,
    metadata: &ProductMetadata,
    version: &str,
) -> Result<Vec<DesiredDir>> {
    let mut packages: Vec<&McpSkillPackage> = catalog.packages().iter().collect();
    packages.sort_by(|a, b| a.root_name().cmp(b.root_name()));

    match target {
        SkillTarget::Agy | SkillTarget::Claude => {
            let mut files = BTreeMap::new();
            let (manifest_path, include_display_name) = match target {
                SkillTarget::Agy => (".antigravity-plugin/plugin.json", true),
                SkillTarget::Claude => (".claude-plugin/plugin.json", false),
                SkillTarget::Agents => unreachable!("handled in sibling arm"),
            };
            files.insert(
                manifest_path.to_string(),
                build_plugin_manifest(metadata, version, include_display_name)?,
            );
            let mut skills = Vec::with_capacity(packages.len());
            for pkg in packages {
                for entry in pkg.entries() {
                    files.insert(
                        format!("skills/{}/{}", pkg.root_name(), entry.path),
                        entry.bytes.to_vec(),
                    );
                }
                skills.push(skill_provenance(pkg));
            }
            let bundle_digest = compute_bundle_digest(&files)?;
            let marker = ProvenanceMarker {
                schema_version: PROVENANCE_SCHEMA_VERSION,
                managed_by: MANAGED_BY.to_string(),
                target,
                version: version.to_string(),
                bundle_digest,
                skills,
            };
            files.insert(PROVENANCE_FILE.to_string(), pretty_json_bytes(&marker)?);
            Ok(vec![DesiredDir {
                path: root.join(PLUGIN_NAME),
                expected_root_name: None,
                files,
                marker,
            }])
        }
        SkillTarget::Agents => {
            let mut dirs = Vec::with_capacity(packages.len());
            for pkg in packages {
                let mut files = BTreeMap::new();
                for entry in pkg.entries() {
                    files.insert(entry.path.clone(), entry.bytes.to_vec());
                }
                let bundle_digest = compute_bundle_digest(&files)?;
                let marker = ProvenanceMarker {
                    schema_version: PROVENANCE_SCHEMA_VERSION,
                    managed_by: MANAGED_BY.to_string(),
                    target,
                    version: version.to_string(),
                    bundle_digest,
                    skills: vec![skill_provenance(pkg)],
                };
                files.insert(PROVENANCE_FILE.to_string(), pretty_json_bytes(&marker)?);
                dirs.push(DesiredDir {
                    path: root.join(pkg.root_name()),
                    expected_root_name: Some(pkg.root_name().to_string()),
                    files,
                    marker,
                });
            }
            Ok(dirs)
        }
    }
}

/// Read-only validation of sibling client config files to fail closed when a
/// target client config is malformed (never modifying those files).
fn validate_sibling_configs(target: SkillTarget, root: &Path) -> Option<String> {
    let parent = root.parent()?;
    let files: &[&str] = match target {
        SkillTarget::Agy => &["mcp_config.json", "config.json"],
        SkillTarget::Claude => &["settings.json"],
        SkillTarget::Agents => &[],
    };
    for name in files {
        let path = parent.join(name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Some(format!(
                    "cannot inspect client config {}: {error}",
                    path.display()
                ));
            }
        };
        if !meta.file_type().is_file() && !meta.file_type().is_symlink() {
            return Some(format!(
                "client config {} is not a regular file",
                path.display()
            ));
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                return Some(format!(
                    "cannot read client config {}: {error}",
                    path.display()
                ));
            }
        };
        if let Err(error) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            return Some(format!(
                "client config {} is malformed JSON: {error}",
                path.display()
            ));
        }
    }
    None
}

enum DirCheck {
    Absent,
    OwnedUpToDate(ProvenanceMarker),
    OwnedDrifted {
        marker: ProvenanceMarker,
        reason: String,
    },
    Conflict(String),
}

fn check_target_root(root: &Path) -> Option<String> {
    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                Some(format!(
                    "target root {} exists and is not a directory",
                    root.display()
                ))
            } else {
                None
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => Some(format!(
            "cannot inspect target root {}: {error}",
            root.display()
        )),
    }
}

fn read_dir_tree(base: &Path, current: &Path, out: &mut BTreeMap<String, Vec<u8>>) -> Result<()> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(current)? {
        entries.push(entry?);
    }
    entries.sort_by_key(fs::DirEntry::path);
    for entry in entries {
        let path = entry.path();
        let file_type = fs::symlink_metadata(&path)?.file_type();
        if file_type.is_symlink() {
            bail!(
                "unexpected symlink inside managed directory: {}",
                path.display()
            );
        }
        if file_type.is_dir() {
            read_dir_tree(base, &path, out)?;
        } else if file_type.is_file() {
            let rel = path
                .strip_prefix(base)
                .map_err(|error| anyhow::anyhow!("path strip failed: {error}"))?
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, fs::read(&path)?);
        } else {
            bail!("unexpected non-regular entry: {}", path.display());
        }
    }
    Ok(())
}

fn validate_plugin_manifest_ownership(target: SkillTarget, dir: &Path) -> Option<String> {
    let manifest_rel = match target {
        SkillTarget::Agy => ".antigravity-plugin/plugin.json",
        SkillTarget::Claude => ".claude-plugin/plugin.json",
        SkillTarget::Agents => return None,
    };
    let path = dir.join(manifest_rel);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) => {
            return Some(format!(
                "missing or unreadable plugin manifest {}: {error}",
                path.display()
            ));
        }
    };
    if !meta.file_type().is_file() {
        return Some(format!(
            "plugin manifest {} is not a regular file",
            path.display()
        ));
    }
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return Some(format!(
                "cannot read plugin manifest {}: {error}",
                path.display()
            ));
        }
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) => {
            return Some(format!(
                "malformed plugin manifest {}: {error}",
                path.display()
            ));
        }
    };
    if value.get("name").and_then(serde_json::Value::as_str) != Some(PLUGIN_NAME) {
        return Some(format!(
            "plugin manifest {} does not belong to {:?}",
            path.display(),
            PLUGIN_NAME
        ));
    }
    None
}

fn inspect_dir(target: SkillTarget, desired: &DesiredDir) -> DirCheck {
    let meta = match fs::symlink_metadata(&desired.path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return DirCheck::Absent,
        Err(error) => {
            return DirCheck::Conflict(format!(
                "cannot inspect {}: {error}",
                desired.path.display()
            ));
        }
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return DirCheck::Conflict(format!(
            "refusing to touch non-directory or symlink at {}",
            desired.path.display()
        ));
    }

    let marker_path = desired.path.join(PROVENANCE_FILE);
    let marker_meta = match fs::symlink_metadata(&marker_path) {
        Ok(meta) => meta,
        Err(_) => {
            return DirCheck::Conflict(format!(
                "existing directory {} is not managed by nession-cli (missing {PROVENANCE_FILE})",
                desired.path.display()
            ));
        }
    };
    if !marker_meta.file_type().is_file() {
        return DirCheck::Conflict(format!(
            "provenance marker {} is not a regular file",
            marker_path.display()
        ));
    }
    let marker_bytes = match fs::read(&marker_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return DirCheck::Conflict(format!(
                "cannot read provenance marker {}: {error}",
                marker_path.display()
            ));
        }
    };
    let marker: ProvenanceMarker = match serde_json::from_slice(&marker_bytes) {
        Ok(marker) => marker,
        Err(error) => {
            return DirCheck::Conflict(format!(
                "malformed provenance marker {}: {error}",
                marker_path.display()
            ));
        }
    };
    if marker.schema_version != PROVENANCE_SCHEMA_VERSION
        || marker.managed_by != MANAGED_BY
        || marker.target != target
    {
        return DirCheck::Conflict(format!(
            "provenance marker {} has unexpected ownership or schema",
            marker_path.display()
        ));
    }
    if let Some(expected_root) = &desired.expected_root_name {
        if marker.skills.len() != 1
            || marker
                .skills
                .first()
                .is_none_or(|skill| &skill.root_name != expected_root)
        {
            return DirCheck::Conflict(format!(
                "provenance marker {} does not match expected Skill {:?}",
                marker_path.display(),
                expected_root
            ));
        }
    }
    if let Some(problem) = validate_plugin_manifest_ownership(target, &desired.path) {
        return DirCheck::Conflict(problem);
    }

    let mut actual_files = BTreeMap::new();
    if let Err(error) = read_dir_tree(&desired.path, &desired.path, &mut actual_files) {
        return DirCheck::Conflict(format!(
            "failed to inspect managed directory {}: {error}",
            desired.path.display()
        ));
    }
    if marker.version != desired.marker.version {
        return DirCheck::OwnedDrifted {
            reason: format!(
                "version drift (installed {}, expected {})",
                marker.version, desired.marker.version
            ),
            marker,
        };
    }
    if marker.bundle_digest != desired.marker.bundle_digest {
        return DirCheck::OwnedDrifted {
            reason: "bundle digest drift".to_string(),
            marker,
        };
    }
    let expected_keys: BTreeSet<&str> = desired.files.keys().map(String::as_str).collect();
    let actual_keys: BTreeSet<&str> = actual_files.keys().map(String::as_str).collect();
    if expected_keys != actual_keys || actual_files != desired.files {
        return DirCheck::OwnedDrifted {
            reason: "managed files differ from canonical package bytes".to_string(),
            marker,
        };
    }
    DirCheck::OwnedUpToDate(marker)
}

fn target_report(
    target: SkillTarget,
    root: &Path,
    desired_dirs: &[DesiredDir],
    version: &str,
) -> TargetStatusReport {
    let managed_paths: Vec<String> = desired_dirs
        .iter()
        .map(|d| d.path.display().to_string())
        .collect();
    let skills: Vec<String> = EXPECTED_SKILL_ROOTS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let expected_bundle_digest = combined_digest(desired_dirs);

    if let Some(problem) = check_target_root(root) {
        return TargetStatusReport {
            target,
            root: root.display().to_string(),
            state: TargetState::Conflict,
            expected_version: version.to_string(),
            installed_version: None,
            expected_bundle_digest,
            installed_bundle_digest: None,
            managed_paths,
            skills,
            detail: Some(problem),
        };
    }
    if let Some(problem) = validate_sibling_configs(target, root) {
        return TargetStatusReport {
            target,
            root: root.display().to_string(),
            state: TargetState::Conflict,
            expected_version: version.to_string(),
            installed_version: None,
            expected_bundle_digest,
            installed_bundle_digest: None,
            managed_paths,
            skills,
            detail: Some(problem),
        };
    }

    let mut absent_count = 0usize;
    let mut up_to_date_count = 0usize;
    let mut drift_reasons = Vec::new();
    let mut conflicts = Vec::new();
    let mut versions = BTreeSet::new();
    let mut digests = BTreeSet::new();

    for desired in desired_dirs {
        match inspect_dir(target, desired) {
            DirCheck::Absent => absent_count += 1,
            DirCheck::OwnedUpToDate(marker) => {
                up_to_date_count += 1;
                versions.insert(marker.version);
                digests.insert(marker.bundle_digest);
            }
            DirCheck::OwnedDrifted { marker, reason } => {
                versions.insert(marker.version);
                digests.insert(marker.bundle_digest);
                drift_reasons.push(format!("{}: {reason}", desired.path.display()));
            }
            DirCheck::Conflict(problem) => conflicts.push(problem),
        }
    }

    let installed_version = if versions.len() == 1 {
        versions.into_iter().next()
    } else if versions.is_empty() {
        None
    } else {
        Some("mixed".to_string())
    };
    let installed_bundle_digest = if desired_dirs.len() == 1 {
        digests.into_iter().next()
    } else {
        None
    };

    if !conflicts.is_empty() {
        return TargetStatusReport {
            target,
            root: root.display().to_string(),
            state: TargetState::Conflict,
            expected_version: version.to_string(),
            installed_version,
            expected_bundle_digest,
            installed_bundle_digest,
            managed_paths,
            skills,
            detail: Some(conflicts.join("; ")),
        };
    }
    if absent_count == desired_dirs.len() {
        return TargetStatusReport {
            target,
            root: root.display().to_string(),
            state: TargetState::NotInstalled,
            expected_version: version.to_string(),
            installed_version: None,
            expected_bundle_digest,
            installed_bundle_digest: None,
            managed_paths,
            skills,
            detail: None,
        };
    }
    if up_to_date_count == desired_dirs.len() {
        return TargetStatusReport {
            target,
            root: root.display().to_string(),
            state: TargetState::UpToDate,
            expected_version: version.to_string(),
            installed_version,
            installed_bundle_digest: Some(expected_bundle_digest.clone()),
            expected_bundle_digest,
            managed_paths,
            skills,
            detail: None,
        };
    }
    if absent_count > 0 {
        drift_reasons.push(format!(
            "{absent_count} of {} managed directories missing",
            desired_dirs.len()
        ));
    }
    TargetStatusReport {
        target,
        root: root.display().to_string(),
        state: TargetState::Drifted,
        expected_version: version.to_string(),
        installed_version,
        expected_bundle_digest,
        installed_bundle_digest,
        managed_paths,
        skills,
        detail: Some(drift_reasons.join("; ")),
    }
}

fn combined_digest(desired_dirs: &[DesiredDir]) -> String {
    if let [single] = desired_dirs {
        return single.marker.bundle_digest.clone();
    }
    let map: BTreeMap<&str, &str> = desired_dirs
        .iter()
        .filter_map(|d| {
            d.expected_root_name
                .as_deref()
                .map(|root| (root, d.marker.bundle_digest.as_str()))
        })
        .collect();
    let encoded = serde_json::to_vec(&map).unwrap_or_default();
    sha256_prefixed(&encoded)
}

fn stage_dir_atomically(desired: &DesiredDir, root: &Path) -> Result<()> {
    let dir_name = desired
        .path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| PLUGIN_NAME.to_string());
    let nonce = format!("{}-{}", std::process::id(), Uuid::new_v4().simple());
    let stage = root.join(format!(".nession-stage-{dir_name}-{nonce}"));
    let backup = root.join(format!(".nession-backup-{dir_name}-{nonce}"));

    if let Err(error) = write_staged_tree(&stage, &desired.files) {
        let _ = fs::remove_dir_all(&stage);
        return Err(error);
    }

    let existed = match fs::symlink_metadata(&desired.path) {
        Ok(_) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => {
            let _ = fs::remove_dir_all(&stage);
            return Err(error.into());
        }
    };

    if existed {
        if let Err(error) = fs::rename(&desired.path, &backup) {
            let _ = fs::remove_dir_all(&stage);
            return Err(error).with_context(|| {
                format!(
                    "failed to stage backup of existing {}",
                    desired.path.display()
                )
            });
        }
        if let Err(error) = fs::rename(&stage, &desired.path) {
            let _ = fs::rename(&backup, &desired.path);
            let _ = fs::remove_dir_all(&stage);
            return Err(error).with_context(|| {
                format!(
                    "failed to atomically replace {}; restored previous copy",
                    desired.path.display()
                )
            });
        }
        let _ = fs::remove_dir_all(&backup);
    } else if let Err(error) = fs::rename(&stage, &desired.path) {
        let _ = fs::remove_dir_all(&stage);
        return Err(error)
            .with_context(|| format!("failed to atomically install {}", desired.path.display()));
    }
    Ok(())
}

fn write_staged_tree(stage: &Path, files: &BTreeMap<String, Vec<u8>>) -> Result<()> {
    fs::create_dir(stage)
        .with_context(|| format!("failed to create staging directory {}", stage.display()))?;
    for (rel, bytes) in files {
        let dest = stage.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, bytes)
            .with_context(|| format!("failed to write staged file {}", dest.display()))?;
    }
    let mut verified = BTreeMap::new();
    read_dir_tree(stage, stage, &mut verified)?;
    if &verified != files {
        bail!(
            "staged directory verification mismatch at {}",
            stage.display()
        );
    }
    Ok(())
}

fn remove_dir_atomically(path: &Path, root: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    }
    let dir_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| PLUGIN_NAME.to_string());
    let nonce = format!("{}-{}", std::process::id(), Uuid::new_v4().simple());
    let trash = root.join(format!(".nession-remove-{dir_name}-{nonce}"));
    fs::rename(path, &trash)
        .with_context(|| format!("failed to stage removal of {}", path.display()))?;
    fs::remove_dir_all(&trash)
        .with_context(|| format!("failed to remove staged trash {}", trash.display()))?;
    Ok(true)
}

struct TargetPlan {
    target: SkillTarget,
    root: PathBuf,
    desired_dirs: Vec<DesiredDir>,
    report: TargetStatusReport,
}

fn plan_targets(
    targets: &[SkillTarget],
    overrides: &RootOverrides,
    version: &str,
) -> Result<Vec<TargetPlan>> {
    let catalog = canonical_skill_catalog()?;
    let metadata = load_metadata()?;
    let mut plans = Vec::with_capacity(targets.len());
    for &target in targets {
        let root = resolve_target_root(target, overrides)?;
        let desired_dirs = build_desired_dirs(target, &root, &catalog, &metadata, version)?;
        let report = target_report(target, &root, &desired_dirs, version);
        plans.push(TargetPlan {
            target,
            root,
            desired_dirs,
            report,
        });
    }
    Ok(plans)
}

fn fail_on_conflicts(action: &str, plans: &[TargetPlan]) -> Result<()> {
    let conflicts: Vec<String> = plans
        .iter()
        .filter(|plan| plan.report.state == TargetState::Conflict)
        .map(|plan| {
            format!(
                "{}: {}",
                plan.target.as_str(),
                plan.report
                    .detail
                    .as_deref()
                    .unwrap_or("conflicting target state")
            )
        })
        .collect();
    if !conflicts.is_empty() {
        bail!(
            "refusing to {action} local product Skills (fail-closed): {}",
            conflicts.join(" | ")
        );
    }
    Ok(())
}

/// Inspect status/drift for selected targets without modifying anything.
pub fn status(targets: &[SkillTarget], overrides: &RootOverrides) -> Result<SkillsReport> {
    let version = env!("CARGO_PKG_VERSION");
    let plans = plan_targets(targets, overrides, version)?;
    Ok(SkillsReport {
        action: "status".to_string(),
        version: version.to_string(),
        targets: plans.into_iter().map(|p| p.report).collect(),
    })
}

/// Idempotently install or refresh canonical product Skills across selected targets.
pub fn install_or_sync(
    action: &str,
    targets: &[SkillTarget],
    overrides: &RootOverrides,
) -> Result<SkillsReport> {
    let version = env!("CARGO_PKG_VERSION");
    let plans = plan_targets(targets, overrides, version)?;
    // Preflight all targets before any filesystem mutation.
    fail_on_conflicts(action, &plans)?;

    let mut reports = Vec::with_capacity(plans.len());
    for plan in plans {
        if plan.report.state == TargetState::UpToDate {
            reports.push(plan.report);
            continue;
        }
        fs::create_dir_all(&plan.root)
            .with_context(|| format!("failed to create target root {}", plan.root.display()))?;
        for desired in &plan.desired_dirs {
            if !matches!(
                inspect_dir(plan.target, desired),
                DirCheck::OwnedUpToDate(_)
            ) {
                stage_dir_atomically(desired, &plan.root)?;
            }
        }
        reports.push(target_report(
            plan.target,
            &plan.root,
            &plan.desired_dirs,
            version,
        ));
    }
    Ok(SkillsReport {
        action: action.to_string(),
        version: version.to_string(),
        targets: reports,
    })
}

/// Remove only CLI-managed product Skill/Plugin directories across selected targets.
pub fn uninstall(targets: &[SkillTarget], overrides: &RootOverrides) -> Result<SkillsReport> {
    let version = env!("CARGO_PKG_VERSION");
    let plans = plan_targets(targets, overrides, version)?;
    // Preflight all targets before removing anything.
    fail_on_conflicts("uninstall", &plans)?;

    let mut reports = Vec::with_capacity(plans.len());
    for plan in plans {
        if plan.report.state != TargetState::NotInstalled {
            for desired in &plan.desired_dirs {
                let _ = remove_dir_atomically(&desired.path, &plan.root)?;
            }
        }
        reports.push(target_report(
            plan.target,
            &plan.root,
            &plan.desired_dirs,
            version,
        ));
    }
    Ok(SkillsReport {
        action: "uninstall".to_string(),
        version: version.to_string(),
        targets: reports,
    })
}

/// Format a [`SkillsReport`] for stdout (JSON or concise human summary).
pub fn print_report(report: &SkillsReport, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(report)?);
        return Ok(());
    }
    println!(
        "nession skills {} (version {})",
        report.action, report.version
    );
    for target in &report.targets {
        let mut line = format!(
            "  {:<6} {:<13} {}",
            target.target.as_str(),
            target.state.as_str(),
            target.root
        );
        if let Some(detail) = &target.detail {
            line.push_str(&format!(" ({detail})"));
        }
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUIRED_ENTRY_TOOLS: &[&str] = &[
        "nession_session_create",
        "nession_agent_session_input",
        "nession_coding_agent_enter",
        "nession_coding_agent_list_providers",
        "nession_claude_enter",
        "nession_chrome_start",
        "nession_chrome_navigate",
    ];

    fn extract_skill_uris(text: &str) -> Vec<String> {
        let mut uris = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find("skill://") {
            let after = &rest[start..];
            let end = after
                .find(|ch: char| {
                    !(ch.is_ascii_alphanumeric() || matches!(ch, ':' | '/' | '-' | '_' | '.'))
                })
                .unwrap_or(after.len());
            let candidate = after[..end].trim_end_matches('.');
            if candidate.len() > "skill://".len() && !candidate.ends_with('/') {
                uris.push(candidate.to_string());
            }
            rest = &after[end..];
        }
        uris
    }

    fn assert_no_skill_docs_or_help_tool(name: &str) {
        let lower = name.to_ascii_lowercase();
        for exact in ["nession_skill_read", "nession_docs", "nession_help"] {
            assert_ne!(lower, exact, "forbidden MCP tool exposed: {name}");
        }
        for needle in [
            "_skill",
            "_docs",
            "_help",
            "skill_read",
            "read_skill",
            "list_skill",
            "get_skill",
        ] {
            assert!(
                !lower.contains(needle),
                "forbidden skill/docs/help MCP tool exposed: {name} (matched {needle:?})"
            );
        }
    }

    #[test]
    fn canonical_skill_catalog_contains_all_five_product_skills() {
        let catalog = canonical_skill_catalog().expect("canonical catalog");
        let mut roots: Vec<&str> = catalog
            .packages()
            .iter()
            .map(McpSkillPackage::root_name)
            .collect();
        roots.sort_unstable();
        assert_eq!(roots, EXPECTED_SKILL_ROOTS);
    }

    #[test]
    fn all_entry_tool_skill_uris_resolve_and_no_skill_tools_exist() {
        let catalog = canonical_skill_catalog().expect("canonical catalog");
        let baseline = nession_mcp::McpCatalog::baseline().expect("baseline catalog");
        let mut descriptions = BTreeMap::new();
        for tool in baseline.snapshot().tools() {
            assert_no_skill_docs_or_help_tool(&tool.name);
            descriptions.insert(
                tool.name.to_string(),
                tool.description.as_deref().unwrap_or("").to_string(),
            );
        }

        let owners: nession_mcp::OwnerContractsDocument =
            serde_json::from_str(nession_mcp::canonical::OWNER_CONTRACTS_JSON)
                .expect("owner contracts JSON");
        for owner in owners.owners {
            for tool in owner.tools {
                assert_no_skill_docs_or_help_tool(&tool.name);
                descriptions.insert(tool.name, tool.description);
            }
        }

        for required in REQUIRED_ENTRY_TOOLS {
            let desc = descriptions
                .get(*required)
                .unwrap_or_else(|| panic!("missing required entry tool {required}"));
            let uris = extract_skill_uris(desc);
            assert!(
                !uris.is_empty(),
                "entry tool {required} must cite a canonical skill:// URI: {desc}"
            );
        }

        for (name, desc) in descriptions {
            for uri in extract_skill_uris(&desc) {
                let pkg = catalog
                    .package_for_uri(&uri)
                    .unwrap_or_else(|| panic!("{name} cites unresolvable URI {uri}"));
                assert!(
                    pkg.entry(&uri).is_some() && pkg.read_result(&uri).is_some(),
                    "{name} cites unreadable URI {uri}"
                );
            }
        }
    }
}
