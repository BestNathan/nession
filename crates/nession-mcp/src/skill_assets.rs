//! The core product Skill bundle embedded in this build (`#4579`).
//!
//! Source of truth: `skills/nession/` at the repository root. This module is the
//! **approval and packaging site**: it names every published file and binds it to
//! the exact bytes `include_bytes!` put in the binary, so a release container
//! serves the product knowledge with no repository checkout, no mounted volume and
//! no network fetch.
//!
//! The list below *is* the allowlist. Nothing else under `skills/` is published —
//! a file that is not named here cannot reach a client, which is what keeps
//! development instruction assets (`.claude/skills`, `.agents/skills`, Superpowers,
//! Impeccable, user or project Skills), secrets and arbitrary files out of the
//! product surface. `crate::skills` derives the frontmatter, the URI set, every
//! `sha256:` digest and every byte size from these bytes, so there is no second
//! manifest that could disagree with them.
//!
//! The owner of this bundle is the core, so its owner identity is the one the
//! baseline Tools use and its version is this crate's version — the version the
//! endpoint reports in `initialize`.

use crate::skills::{McpSkillContribution, McpSkillFile};

/// The published root directory name of the core Skill.
pub const CORE_SKILL_ROOT: &str = "nession";

/// The stable owner identity of the core Skill.
///
/// It matches [`crate::protocol::SERVER_NAME`] because the core bundle belongs to
/// the same owner as the baseline Tools.
pub const CORE_SKILL_OWNER: &str = "nession";

/// Every file the core Skill publishes, with the bytes embedded at build time.
///
/// Paths are relative to `skills/nession/`. `SKILL.md` must be first so the
/// published manifest reads in the order a client consumes it.
pub const CORE_SKILL_FILES: &[(&str, &[u8])] = &[
    (
        "SKILL.md",
        include_bytes!("../../../skills/nession/SKILL.md"),
    ),
    (
        "references/architecture.md",
        include_bytes!("../../../skills/nession/references/architecture.md"),
    ),
    (
        "references/installation.md",
        include_bytes!("../../../skills/nession/references/installation.md"),
    ),
    (
        "references/upgrade.md",
        include_bytes!("../../../skills/nession/references/upgrade.md"),
    ),
    (
        "references/configuration.md",
        include_bytes!("../../../skills/nession/references/configuration.md"),
    ),
    (
        "references/deployment.md",
        include_bytes!("../../../skills/nession/references/deployment.md"),
    ),
    (
        "references/agent.md",
        include_bytes!("../../../skills/nession/references/agent.md"),
    ),
    (
        "references/session.md",
        include_bytes!("../../../skills/nession/references/session.md"),
    ),
    (
        "references/project.md",
        include_bytes!("../../../skills/nession/references/project.md"),
    ),
    (
        "references/work.md",
        include_bytes!("../../../skills/nession/references/work.md"),
    ),
    (
        "references/worker.md",
        include_bytes!("../../../skills/nession/references/worker.md"),
    ),
    (
        "references/timer.md",
        include_bytes!("../../../skills/nession/references/timer.md"),
    ),
    (
        "references/memory.md",
        include_bytes!("../../../skills/nession/references/memory.md"),
    ),
    (
        "references/environment.md",
        include_bytes!("../../../skills/nession/references/environment.md"),
    ),
    (
        "references/mcp.md",
        include_bytes!("../../../skills/nession/references/mcp.md"),
    ),
    (
        "references/security.md",
        include_bytes!("../../../skills/nession/references/security.md"),
    ),
    (
        "references/troubleshooting.md",
        include_bytes!("../../../skills/nession/references/troubleshooting.md"),
    ),
];

/// The core product Skill this build publishes.
///
/// Called once per catalog generation, never per request. Validation happens in
/// [`crate::catalog`], so a malformed bundle fails the generation instead of
/// publishing a partial one.
pub fn core_contribution() -> McpSkillContribution {
    McpSkillContribution::from_static(
        CORE_SKILL_OWNER,
        env!("CARGO_PKG_VERSION"),
        CORE_SKILL_ROOT,
        CORE_SKILL_FILES,
    )
}

/// The packaged files as `(path, bytes)`, for the packaging Gate's own checks.
pub fn core_files() -> Vec<McpSkillFile> {
    CORE_SKILL_FILES
        .iter()
        .map(|(path, bytes)| McpSkillFile::new(*path, bytes.to_vec()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// The repository source directory of the core bundle.
    fn source_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/nession")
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
            // A symlink is never publishable, whatever it points at.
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
                .replace('\\', "/");
            out.insert(relative, fs::read(&path).expect("readable file"));
        }
    }

    #[test]
    fn the_allowlist_is_exactly_the_bundle_directory() {
        // A file added to `skills/nession/` without naming it here is not
        // published; a path named here that no longer exists fails the build.
        // Either way this check is what stops the two from drifting silently.
        let mut on_disk: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let root = source_dir();
        walk(&root, &root, &mut on_disk);
        let approved: BTreeMap<String, Vec<u8>> = CORE_SKILL_FILES
            .iter()
            .map(|(path, bytes)| ((*path).to_string(), bytes.to_vec()))
            .collect();
        let missing: Vec<&String> = on_disk
            .keys()
            .filter(|path| !approved.contains_key(*path))
            .collect();
        let stale: Vec<&String> = approved
            .keys()
            .filter(|path| !on_disk.contains_key(*path))
            .collect();
        assert!(
            missing.is_empty(),
            "unapproved files in the bundle: {missing:?}"
        );
        assert!(
            stale.is_empty(),
            "approved files missing from the bundle: {stale:?}"
        );
        for (path, bytes) in &approved {
            assert_eq!(
                &on_disk[path], bytes,
                "{path} differs from its embedded bytes"
            );
        }
    }

    #[test]
    fn the_core_bundle_publishes_in_this_build() {
        let package = core_contribution().validate().expect("core bundle");
        assert_eq!(package.root_name(), "nession");
        assert_eq!(package.owner_id(), "nession");
        assert_eq!(package.entry_uri(), "skill://nession/SKILL.md");
        assert_eq!(package.file_count(), CORE_SKILL_FILES.len());
        assert_eq!(package.owner_version(), env!("CARGO_PKG_VERSION"));
        assert!(package.byte_size() < crate::skills::MAX_SKILL_BYTES);
        assert!(package.file_count() <= crate::skills::MAX_SKILL_FILES);
        // The entry point routes; it must not become the whole document.
        let entry = package
            .entry("skill://nession/SKILL.md")
            .expect("entry point");
        let text = std::str::from_utf8(&entry.bytes).expect("UTF-8");
        assert!(
            text.lines().count() <= crate::skills::MAX_ENTRY_LINES,
            "SKILL.md must stay a routing entry point"
        );
    }

    #[test]
    fn every_core_reference_is_routed_from_the_entry_point() {
        // A file nothing links to is dead weight a client will never read, and a
        // link to a file that is not packaged is a broken route. Both are bugs.
        let package = core_contribution().validate().expect("core bundle");
        let entry = package
            .entry("skill://nession/SKILL.md")
            .expect("entry point");
        let text = std::str::from_utf8(&entry.bytes).expect("UTF-8");
        for file in package.entries() {
            let relative = &file.path;
            if relative == "SKILL.md" {
                continue; // the entry point is the router, not a route target
            }
            assert!(
                text.contains(relative.as_str()),
                "SKILL.md never routes {relative}"
            );
        }
    }

    #[test]
    fn the_core_bundle_teaches_only_the_baseline_tool_inventory() {
        // The core bundle ships with every host, so it may only teach Tools
        // every host has. A renamed or invented Tool name — or a contributed
        // capability Tool that leaked into the core knowledge — fails here
        // (#4768 SC-04).
        let package = core_contribution().validate().expect("core bundle");
        let baseline = crate::tools::TOOL_NAMES;
        for tool in package.tool_references() {
            assert!(
                baseline.contains(&tool.as_str()),
                "the core bundle teaches `{tool}`, which is not a baseline Tool"
            );
        }
        // And the knowledge must mention the core Tool surface at all, so a
        // rename that empties the inventory cannot pass silently.
        let references = package.tool_references();
        let referenced: Vec<&str> = references.iter().map(String::as_str).collect();
        for required in ["nession_server_list_agents", "nession_agent_list_sessions"] {
            assert!(
                referenced.contains(&required),
                "the core bundle no longer mentions `{required}`"
            );
        }
    }

    #[test]
    fn terminal_dispatch_guidance_requires_readback_and_bounded_recovery() {
        use crate::tool::ToolHandler;
        use crate::tools::nession_agent_session_capture::NessionAgentSessionCapture;
        use crate::tools::nession_agent_session_input::NessionAgentSessionInput;

        let guide = include_str!("../../../skills/nession/references/session.md");
        for required in [
            "Capture → Input → Capture",
            "after every state-changing input batch",
            "at most one such recovery",
            "Never blindly resend text",
            "queued",
            "Unknown",
        ] {
            assert!(guide.contains(required), "missing guidance: {required}");
        }
        for description in [
            NessionAgentSessionCapture.description(),
            NessionAgentSessionInput.description(),
        ] {
            assert!(description.contains("before"));
            assert!(description.contains("after every state-changing"));
            assert!(description.contains("submission"));
        }
    }

    #[test]
    fn every_json_example_in_the_core_bundle_parses() {
        // A malformed example is worse than no example: an agent may copy it
        // verbatim into a Tool call.
        let package = core_contribution().validate().expect("core bundle");
        for file in package.entries() {
            let text = std::str::from_utf8(&file.bytes).expect("UTF-8");
            for block in fenced_json_blocks(text) {
                serde_json::from_str::<serde_json::Value>(&block).unwrap_or_else(|error| {
                    panic!("{}: a ```json example does not parse: {error}", file.path)
                });
            }
        }
    }

    fn fenced_json_blocks(text: &str) -> Vec<String> {
        let mut blocks = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find("```json") {
            let after = &rest[open + "```json".len()..];
            let Some(close) = after.find("```") else {
                break;
            };
            blocks.push(after[..close].to_string());
            rest = &after[close + 3..];
        }
        blocks
    }

    #[test]
    fn no_core_reference_links_outside_the_bundle() {
        // A relative link that leaves the root, or a link to an unpublished file,
        // would make the bundle unreadable without a source checkout. A remote URL
        // is allowed as a citation but never as the only way to read a route.
        let package = core_contribution().validate().expect("core bundle");
        for file in package.entries() {
            let text = std::str::from_utf8(&file.bytes).expect("UTF-8");
            for link in markdown_targets(text) {
                if link.starts_with("http://") || link.starts_with("https://") {
                    continue;
                }
                assert!(
                    !link.contains(".."),
                    "{} escapes the bundle: {link:?}",
                    file.path
                );
                assert!(
                    !link.starts_with('/') && !link.contains(':'),
                    "{} uses a non-relative target: {link:?}",
                    file.path
                );
                if link.ends_with(".md") {
                    let target = link.trim_start_matches("./");
                    let under_root = format!("{}/{}", file.path.trim_start_matches("./"), target)
                        .replace("/./", "/");
                    let sibling = format!("references/{target}");
                    let in_bundle = package
                        .entry(&format!("skill://nession/{target}"))
                        .is_some()
                        || package
                            .entry(&format!("skill://nession/{under_root}"))
                            .is_some()
                        || package
                            .entry(&format!("skill://nession/{sibling}"))
                            .is_some();
                    assert!(
                        in_bundle,
                        "{} links to an unpublished file: {link:?}",
                        file.path
                    );
                }
            }
        }
    }

    fn markdown_targets(text: &str) -> Vec<String> {
        let mut targets = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find("](") {
            let after = &rest[open + 2..];
            let Some(close) = after.find(')') else { break };
            targets.push(after[..close].to_string());
            rest = &after[close..];
        }
        targets
    }
}
