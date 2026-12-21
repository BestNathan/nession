//! The `nession-claude` product Skill bundle (`#4579`).
//!
//! The Claude capability owns these bytes. Source of truth:
//! `crates/nession-claude-code/skills/nession-claude/`. This module is the
//! approval and packaging site: it names every published file and binds it to the
//! exact bytes `include_bytes!` placed in the binary, so the Agent that carries
//! this Extension publishes its own capability knowledge without a repository
//! checkout, and nothing outside this list can reach an MCP client.
//!
//! `owner_id` is the **existing stable provider identity** the Claude Tools use
//! ([`crate::tools::ClaudeCodeToolProvider::provider_name`]), so one owner binds
//! one Skill package and one set of Tools. `nession-mcp` rejects a Skill declared
//! under a different owner than the provider that declared it.

use nession_mcp::skills::{McpSkillContribution, McpSkillFile};

/// The published root directory name of the Claude Skill.
pub const CLAUDE_SKILL_ROOT: &str = "nession-claude";

/// The stable owner identity: the same label every Claude Tool carries.
pub const CLAUDE_SKILL_OWNER: &str = "claude-code";

/// Every file the Claude Skill publishes, with the bytes embedded at build time.
///
/// `SKILL.md` first, then its references in routing order. This list is the
/// allowlist: an unlisted file is not published, and a listed file that no longer
/// exists fails the build.
pub const CLAUDE_SKILL_FILES: &[(&str, &[u8])] = &[
    (
        "SKILL.md",
        include_bytes!("../skills/nession-claude/SKILL.md"),
    ),
    (
        "references/architecture.md",
        include_bytes!("../skills/nession-claude/references/architecture.md"),
    ),
    (
        "references/capability-boundaries.md",
        include_bytes!("../skills/nession-claude/references/capability-boundaries.md"),
    ),
    (
        "references/configuration.md",
        include_bytes!("../skills/nession-claude/references/configuration.md"),
    ),
    (
        "references/session.md",
        include_bytes!("../skills/nession-claude/references/session.md"),
    ),
    (
        "references/interaction.md",
        include_bytes!("../skills/nession-claude/references/interaction.md"),
    ),
    (
        "references/lifecycle.md",
        include_bytes!("../skills/nession-claude/references/lifecycle.md"),
    ),
    (
        "references/recovery.md",
        include_bytes!("../skills/nession-claude/references/recovery.md"),
    ),
    (
        "references/mcp.md",
        include_bytes!("../skills/nession-claude/references/mcp.md"),
    ),
    (
        "references/skills.md",
        include_bytes!("../skills/nession-claude/references/skills.md"),
    ),
    (
        "references/troubleshooting.md",
        include_bytes!("../skills/nession-claude/references/troubleshooting.md"),
    ),
];

/// The Claude product Skill this build publishes.
///
/// The version is this crate's workspace version, which is the release the
/// Agent's binary was built from — a receiver compares it, together with
/// [`McpSkillPackage::content_digest`][nession_mcp::McpSkillPackage::content_digest],
/// against the bytes it holds before publishing anything on this owner's behalf.
pub fn claude_contribution() -> McpSkillContribution {
    McpSkillContribution::from_static(
        CLAUDE_SKILL_OWNER,
        env!("CARGO_PKG_VERSION"),
        CLAUDE_SKILL_ROOT,
        CLAUDE_SKILL_FILES,
    )
}

/// The packaged files as `(path, bytes)`, for the packaging checks below.
pub fn claude_files() -> Vec<McpSkillFile> {
    CLAUDE_SKILL_FILES
        .iter()
        .map(|(path, bytes)| McpSkillFile::new(*path, bytes.to_vec()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf, MAIN_SEPARATOR};

    fn source_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/nession-claude")
    }

    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
            .map(|entry| entry.expect("readable entry"))
            .collect();
        entries.sort_by_key(std::fs::DirEntry::path);
        for entry in entries {
            let path = entry.path();
            let file_type = entry
                .file_type()
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            assert!(
                file_type.is_file() || file_type.is_dir(),
                "{} is not a regular file or directory",
                path.display()
            );
            if file_type.is_dir() {
                walk(root, &path, out);
                continue;
            }
            let relative = path
                .strip_prefix(root)
                .expect("inside the bundle")
                .to_string_lossy()
                .replace(MAIN_SEPARATOR, "/");
            out.insert(relative, fs::read(&path).expect("readable file"));
        }
    }

    #[test]
    fn the_allowlist_is_exactly_the_bundle_directory() {
        let mut on_disk: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let root = source_dir();
        walk(&root, &root, &mut on_disk);
        let approved: BTreeMap<String, Vec<u8>> = CLAUDE_SKILL_FILES
            .iter()
            .map(|(path, bytes)| ((*path).to_string(), bytes.to_vec()))
            .collect();
        let unapproved: Vec<&String> = on_disk
            .keys()
            .filter(|path| !approved.contains_key(*path))
            .collect();
        let stale: Vec<&String> = approved
            .keys()
            .filter(|path| !on_disk.contains_key(*path))
            .collect();
        assert!(
            unapproved.is_empty(),
            "unapproved files in the bundle: {unapproved:?}"
        );
        assert!(
            stale.is_empty(),
            "approved files missing from the bundle: {stale:?}"
        );
        for (path, bytes) in &approved {
            assert_eq!(
                &on_disk[path], bytes,
                "{path} differs from its bytes on disk"
            );
        }
    }

    #[test]
    fn the_claude_bundle_publishes_in_this_build() {
        let package = claude_contribution().validate().expect("claude bundle");
        assert_eq!(package.root_name(), "nession-claude");
        assert_eq!(package.owner_id(), "claude-code");
        assert_eq!(package.entry_uri(), "skill://nession-claude/SKILL.md");
        assert_eq!(package.file_count(), CLAUDE_SKILL_FILES.len());
        assert_eq!(package.owner_version(), env!("CARGO_PKG_VERSION"));
        let entry = package
            .entry("skill://nession-claude/SKILL.md")
            .expect("entry");
        let guidance = std::str::from_utf8(&entry.bytes).expect("UTF-8");
        assert!(guidance.contains("Capture → Input → Capture"));
        assert!(guidance.contains("skill://nession/references/session.md"));
    }

    #[test]
    fn every_claude_reference_is_routed_from_the_entry_point() {
        let package = claude_contribution().validate().expect("claude bundle");
        let entry = package
            .entry("skill://nession-claude/SKILL.md")
            .expect("entry point");
        let text = std::str::from_utf8(&entry.bytes).expect("UTF-8");
        for file in package.entries() {
            assert!(
                text.contains(file.path.as_str()),
                "SKILL.md never routes {}",
                file.path
            );
        }
    }

    #[test]
    fn no_claude_reference_leaks_the_development_skill_tree() {
        // This bundle teaches Claude *within Nession*. It must not publish or
        // instruct a client to read the repository's own development Skills.
        let package = claude_contribution().validate().expect("claude bundle");
        for file in package.entries() {
            let text = std::str::from_utf8(&file.bytes).expect("UTF-8");
            for forbidden in [
                ".claude/skills",
                ".agents/skills",
                "Superpowers",
                "Impeccable",
            ] {
                assert!(
                    !text.contains(forbidden),
                    "{} names the development asset surface {forbidden:?}",
                    file.path
                );
            }
        }
    }
}
