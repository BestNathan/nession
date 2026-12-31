//! The `nession-agy` product Skill bundle (#4873 SC-06 / SC-09).
//!
//! Source of truth: `crates/nession-agy/skills/nession-agy/`. Every published
//! file is explicitly allowlisted here and embedded with `include_bytes!`, so
//! the Agent carrying this Extension publishes its own capability knowledge
//! without requiring a repository checkout, and nothing outside this list can
//! reach an MCP client.

use nession_mcp::skills::{McpSkillContribution, McpSkillFile};

/// Published root directory name of the AGY product Skill.
pub const AGY_SKILL_ROOT: &str = "nession-agy";

/// Stable owner identity shared by `AgyToolProvider` and this Skill bundle.
pub const AGY_SKILL_OWNER: &str = "agy";

/// Every file published by the `nession-agy` Skill, embedded at build time.
pub const AGY_SKILL_FILES: &[(&str, &[u8])] = &[
    ("SKILL.md", include_bytes!("../skills/nession-agy/SKILL.md")),
    (
        "references/capability-boundaries.md",
        include_bytes!("../skills/nession-agy/references/capability-boundaries.md"),
    ),
    (
        "references/history-and-transcripts.md",
        include_bytes!("../skills/nession-agy/references/history-and-transcripts.md"),
    ),
    (
        "references/troubleshooting.md",
        include_bytes!("../skills/nession-agy/references/troubleshooting.md"),
    ),
];

/// Build the `nession-agy` product Skill contribution for `McpToolProvider`.
pub fn agy_contribution() -> McpSkillContribution {
    McpSkillContribution::from_static(
        AGY_SKILL_OWNER,
        env!("CARGO_PKG_VERSION"),
        AGY_SKILL_ROOT,
        AGY_SKILL_FILES,
    )
}

/// Packaged files as `(path, bytes)` for validation tests.
pub fn agy_files() -> Vec<McpSkillFile> {
    AGY_SKILL_FILES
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
        Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/nession-agy")
    }

    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .map(|entry| entry.expect("readable entry"))
            .collect();
        entries.sort_by_key(std::fs::DirEntry::path);
        for entry in entries {
            let path = entry.path();
            let ft = entry
                .file_type()
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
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
                let bytes = fs::read(&path).expect("readable skill file");
                out.insert(rel, bytes);
            }
        }
    }

    #[test]
    fn embedded_skill_bundle_is_valid_and_matches_disk_exactly() {
        let pkg = agy_contribution()
            .validate()
            .expect("nession-agy skill bundle validates under SEP-2640");
        assert_eq!(pkg.root_name(), AGY_SKILL_ROOT);
        assert_eq!(pkg.owner_id(), AGY_SKILL_OWNER);
        let entry = pkg.entry("skill://nession-agy/SKILL.md").expect("entry");
        let guidance = std::str::from_utf8(&entry.bytes).expect("UTF-8");
        assert!(guidance.contains("Capture → Input → Capture"));
        assert!(guidance.contains("skill://nession/references/session.md"));

        for (rel, bytes) in AGY_SKILL_FILES {
            let text = std::str::from_utf8(bytes).expect("UTF-8");
            assert!(
                !text.contains("nession_agy_"),
                "skill file {rel} must not reference unadvertised nession_agy_* tools"
            );
            assert!(
                !text.contains("ACP-only"),
                "skill file {rel} must not claim ACP-only native control"
            );
        }

        let mut on_disk = BTreeMap::new();
        let root = source_dir();
        walk(&root, &root, &mut on_disk);

        let embedded: BTreeMap<String, Vec<u8>> = AGY_SKILL_FILES
            .iter()
            .map(|(p, b)| ((*p).to_string(), b.to_vec()))
            .collect();
        assert_eq!(
            on_disk, embedded,
            "every file under skills/nession-agy/ must be listed in AGY_SKILL_FILES"
        );
    }
}
