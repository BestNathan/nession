//! The `nession-chrome` product Skill bundle.
//!
//! Source of truth: `crates/nession-chrome/skills/nession-chrome/`. Every
//! published file is explicitly allowlisted here and embedded with
//! `include_bytes!`, so runtime MCP resources and packaged plugin distributions
//! share the exact same canonical bytes.

use nession_mcp::skills::{McpSkillContribution, McpSkillFile};

/// Published root directory name of the Chrome product Skill.
pub const CHROME_SKILL_ROOT: &str = "nession-chrome";

/// Stable owner identity shared by `ChromeTools` and this Skill bundle.
pub const CHROME_SKILL_OWNER: &str = crate::protocol::OWNER;

/// Every file published by the `nession-chrome` Skill, embedded at build time.
pub const CHROME_SKILL_FILES: &[(&str, &[u8])] = &[
    (
        "SKILL.md",
        include_bytes!("../skills/nession-chrome/SKILL.md"),
    ),
    (
        "references/workflow.md",
        include_bytes!("../skills/nession-chrome/references/workflow.md"),
    ),
];

/// Build the `nession-chrome` product Skill contribution.
pub fn chrome_contribution() -> McpSkillContribution {
    McpSkillContribution::from_static(
        CHROME_SKILL_OWNER,
        env!("CARGO_PKG_VERSION"),
        CHROME_SKILL_ROOT,
        CHROME_SKILL_FILES,
    )
}

/// Packaged files as `(path, bytes)` for validation tests.
pub fn chrome_files() -> Vec<McpSkillFile> {
    CHROME_SKILL_FILES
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
        Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/nession-chrome")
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
        let pkg = chrome_contribution()
            .validate()
            .expect("nession-chrome skill bundle validates");
        assert_eq!(pkg.root_name(), CHROME_SKILL_ROOT);
        assert_eq!(pkg.owner_id(), CHROME_SKILL_OWNER);

        let entry = pkg
            .entry("skill://nession-chrome/SKILL.md")
            .expect("entry point");
        let text = std::str::from_utf8(&entry.bytes).expect("UTF-8");
        for file in pkg.entries() {
            if file.path != "SKILL.md" {
                assert!(
                    text.contains(file.path.as_str()),
                    "SKILL.md never routes {}",
                    file.path
                );
            }
        }

        let mut on_disk = BTreeMap::new();
        let root = source_dir();
        walk(&root, &root, &mut on_disk);

        let embedded: BTreeMap<String, Vec<u8>> = CHROME_SKILL_FILES
            .iter()
            .map(|(path, bytes)| ((*path).to_string(), bytes.to_vec()))
            .collect();
        assert_eq!(
            on_disk, embedded,
            "every file under skills/nession-chrome/ must be listed in CHROME_SKILL_FILES"
        );
    }
}
