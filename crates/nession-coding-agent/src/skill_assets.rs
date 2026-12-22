//! The `nession-coding-agent` product Skill bundle.
//!
//! Source of truth: `crates/nession-coding-agent/skills/nession-coding-agent/`.
//! Every published file is explicitly allowlisted here and embedded with
//! `include_bytes!`, so runtime MCP resources and packaged plugin distributions
//! share the exact same canonical bytes.

use nession_mcp::skills::{McpSkillContribution, McpSkillFile};

/// Published root directory name of the shared Coding Agent product Skill.
pub const CODING_AGENT_SKILL_ROOT: &str = "nession-coding-agent";

/// Stable owner identity shared by `CodingAgentTools` and this Skill bundle.
pub const CODING_AGENT_SKILL_OWNER: &str = crate::protocol::OWNER;

/// Every file published by the `nession-coding-agent` Skill, embedded at build time.
pub const CODING_AGENT_SKILL_FILES: &[(&str, &[u8])] = &[(
    "SKILL.md",
    include_bytes!("../skills/nession-coding-agent/SKILL.md"),
)];

/// Build the `nession-coding-agent` product Skill contribution.
pub fn coding_agent_contribution() -> McpSkillContribution {
    McpSkillContribution::from_static(
        CODING_AGENT_SKILL_OWNER,
        env!("CARGO_PKG_VERSION"),
        CODING_AGENT_SKILL_ROOT,
        CODING_AGENT_SKILL_FILES,
    )
}

/// Packaged files as `(path, bytes)` for validation tests.
pub fn coding_agent_files() -> Vec<McpSkillFile> {
    CODING_AGENT_SKILL_FILES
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
        Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/nession-coding-agent")
    }

    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
            .map(|entry| entry.expect("readable entry"))
            .collect();
        entries.sort_by_key(std::fs::DirEntry::path);
        for entry in entries {
            let path = entry.path();
            let ft = entry
                .file_type()
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            assert!(
                !ft.is_symlink(),
                "skill bundle must not contain symlinks: {}",
                path.display()
            );
            if ft.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .expect("path inside root")
                    .to_string_lossy()
                    .replace(MAIN_SEPARATOR, "/");
                out.insert(rel, fs::read(&path).expect("readable skill file"));
            }
        }
    }

    #[test]
    fn embedded_skill_bundle_is_valid_and_matches_disk_exactly() {
        let pkg = coding_agent_contribution()
            .validate()
            .expect("nession-coding-agent skill bundle validates");
        assert_eq!(pkg.root_name(), CODING_AGENT_SKILL_ROOT);
        assert_eq!(pkg.owner_id(), CODING_AGENT_SKILL_OWNER);
        let entry = pkg
            .entry("skill://nession-coding-agent/SKILL.md")
            .expect("entry");
        let guidance = std::str::from_utf8(&entry.bytes).expect("UTF-8");
        assert!(guidance.contains("Capture → Input → Capture"));
        assert!(guidance.contains("skill://nession/references/session.md"));

        let mut on_disk = BTreeMap::new();
        let root = source_dir();
        walk(&root, &root, &mut on_disk);

        let embedded: BTreeMap<String, Vec<u8>> = CODING_AGENT_SKILL_FILES
            .iter()
            .map(|(path, bytes)| ((*path).to_string(), bytes.to_vec()))
            .collect();
        assert_eq!(
            on_disk, embedded,
            "every file under skills/nession-coding-agent/ must be listed in CODING_AGENT_SKILL_FILES"
        );
    }
}
