//! Path and output boundaries for the git capability (#750 C2, C3).
//!
//! The repository is chosen **agent-side**, from the Session's working
//! directory. The client never supplies it: a request that could name its own
//! `-C` would turn a Workspace view into a filesystem browser with the agent's
//! uid. So the only thing the client may name is a *relative* path inside that
//! repository, and this module is where that claim is checked.

use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Result};

/// Ceiling on `git status --porcelain=v2 -z` output. A status line is ~100
/// bytes; this is room for a few thousand changed paths, well past any working
/// directory a person is reading by eye.
pub const MAX_STATUS_BYTES: usize = 512 * 1024;

/// Ceiling on one file's diff. Reached routinely — a lockfile or a generated
/// bundle passes it in one file — which is why truncation is reported rather
/// than treated as an error.
pub const MAX_DIFF_BYTES: usize = 1024 * 1024;

/// Ceiling on `rev-parse` style one-line answers.
pub const MAX_LINE_BYTES: usize = 8 * 1024;

/// How many commits one `log` answer may carry.
///
/// A count rather than only a byte cap, because the interesting failure of a
/// history view is not a huge answer — it is an answer that is *arbitrarily*
/// long. A repository with a decade of commits returns megabytes of subjects
/// nobody scrolled to, so the request states how many it wants and the default
/// is what a person reads on one screen before asking for more.
pub const DEFAULT_LOG_LIMIT: usize = 50;

/// Hard ceiling on the requested count, whatever the client asks for.
///
/// The limit arrives from the client, so it is a request and not a guarantee:
/// this is the number the agent will not go past.
pub const MAX_LOG_LIMIT: usize = 500;

/// Ceiling on `git log` output, alongside the count. Subjects are one line by
/// construction, but author names and encodings are not bounded by anything.
pub const MAX_LOG_BYTES: usize = 512 * 1024;

/// How many branches one listing may carry.
///
/// Larger than the commit default because a branch row is one short line that
/// is *scanned* rather than read — a person looks for a name, not for content —
/// and because a branch listing is the thing people actually have a hundred of.
/// The count, not the byte cap, is what makes the answer have a size at all.
pub const DEFAULT_BRANCH_LIMIT: usize = 100;

/// Hard ceiling on the requested branch count, whatever the client asks for.
pub const MAX_BRANCH_LIMIT: usize = 500;

/// Ceiling on the branch listing's output, alongside the count. Branch names
/// and upstream names are arbitrary strings; the count does not bound their
/// length.
pub const MAX_BRANCH_BYTES: usize = 256 * 1024;

/// Ceiling on `git worktree list --porcelain`.
///
/// No count to go with it: a worktree is a directory someone made by hand, so
/// the number of them is small in a way a branch count is not, and inventing a
/// limit for it would be a bound that never fires. The byte cap is still here
/// because a path and a lock reason are unbounded strings.
pub const MAX_WORKTREES_BYTES: usize = 256 * 1024;

/// How many changed paths one commit detail may list.
pub const MAX_COMMIT_FILES: usize = 500;

/// Ceiling on commit message body bytes in one answer.
pub const MAX_COMMIT_MESSAGE_BYTES: usize = 64 * 1024;

/// Ceiling on `diff-tree` / `show` output for the file list.
pub const MAX_COMMIT_FILES_BYTES: usize = 512 * 1024;

/// Validate a client-supplied repository-relative path.
///
/// Returns the path normalised to forward slashes, suitable for handing to git.
/// Rejects anything that could name a location outside the repository: absolute
/// paths, any `..` component, and Windows-style prefixes. `git` itself would
/// also refuse most of these, but the point is that this capability is not
/// allowed to *try* — the boundary is checked before a process is spawned.
/// Validate a client-supplied git object name before it reaches argv.
///
/// Only lowercase hex, length 4–40, no leading `-` — enough for `rev-parse` to
/// resolve without accepting option-like tokens.
pub fn validate_object_name(candidate: &str) -> Result<String> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        bail!("invalid revision");
    }
    if trimmed.len() < 4 || trimmed.len() > 40 {
        bail!("invalid revision");
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f' | 'A'..='F'))
    {
        bail!("invalid revision");
    }
    Ok(trimmed.to_ascii_lowercase())
}

pub fn validate_repo_relative_path(candidate: &str) -> Result<String> {
    // Deliberately no trimming: leading and trailing whitespace are part of a
    // Git pathname, and the parser round-trips them exactly. Trimming here
    // would retarget `notes.md\n` to the sibling `notes.md` (#4458 SC-01).
    if candidate.is_empty() {
        bail!("path is empty");
    }
    if candidate.contains('\0') {
        bail!("path contains a NUL byte");
    }

    let path = Path::new(candidate);
    if path.is_absolute() {
        bail!("path must be relative to the repository, got an absolute path");
    }

    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir => bail!("path must not contain `..`"),
            Component::RootDir | Component::Prefix(_) => {
                bail!("path must be relative to the repository")
            }
        }
    }

    // Normalise separators so the same file is one string whatever the client
    // sent, and so `a//b` and `./a/b` do not look like three different paths.
    let parts: Vec<&str> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        bail!("path does not name a file");
    }
    Ok(parts.join("/"))
}

/// Spell a validated repository-relative path as a literal Git pathspec.
///
/// The literal rule is applied **per argument** with pathspec magic, not with
/// `--literal-pathspecs` or `GIT_LITERAL_PATHSPECS`. That environment is
/// inherited by commit hooks and clean/smudge filters, and would silently
/// change their legitimate glob semantics — measured: a pre-commit hook's
/// `git add '*.txt'` fails when the flag leaks into it. `:(literal)` affects
/// only the argument this capability constructs.
pub fn literal_pathspec(path: &str) -> String {
    format!(":(literal){path}")
}

/// Join a relative path onto the repository root, asserting the result is
/// still inside it. Defence in depth: the check above is the real boundary,
/// this catches a caller that skipped it.
///
/// The join is **lexical**, not `Path::join`: joining and then asking
/// `starts_with` is not a check at all, because `/repo/../escape` still starts
/// with `/repo` as a sequence of components. `..` is therefore resolved here,
/// popping one component at a time and refusing to pop past the root — which is
/// what makes the assertion meaningful.
pub fn resolve_within(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut out = PathBuf::from(root);
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                // `pop` returning false means we were already at the filesystem
                // root, and the `starts_with` guard covers the case where it
                // succeeded but climbed above the repository.
                if !out.pop() || !out.starts_with(root) {
                    bail!("resolved path escapes the repository root");
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                bail!("path must be relative to the repository")
            }
        }
    }
    if !out.starts_with(root) {
        bail!("resolved path escapes the repository root");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_relative_paths() {
        assert_eq!(
            validate_repo_relative_path("src/main.rs").unwrap(),
            "src/main.rs"
        );
        assert_eq!(validate_repo_relative_path("./a/b.txt").unwrap(), "a/b.txt");
        assert_eq!(validate_repo_relative_path("a//b.txt").unwrap(), "a/b.txt");
    }

    #[test]
    fn rejects_escapes_and_absolutes() {
        for bad in ["/etc/passwd", "../outside", "a/../../b", "", "a\0b"] {
            assert!(
                validate_repo_relative_path(bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn leading_and_trailing_whitespace_are_part_of_the_path() {
        // The status parser keeps these exactly; validation must not retarget
        // them to a sibling with the whitespace stripped.
        assert_eq!(
            validate_repo_relative_path(" notes.md").unwrap(),
            " notes.md"
        );
        assert_eq!(
            validate_repo_relative_path("notes.md\n").unwrap(),
            "notes.md\n"
        );
        assert_eq!(
            validate_repo_relative_path("notes.md ").unwrap(),
            "notes.md "
        );
        assert_eq!(validate_repo_relative_path("   ").unwrap(), "   ");
    }

    #[test]
    fn non_ascii_names_survive() {
        // Paths are handed to git as bytes, not re-encoded; a name that is not
        // ASCII must come back unchanged rather than lossily converted.
        let name = "文档/笔记.md";
        assert_eq!(validate_repo_relative_path(name).unwrap(), name);
    }

    #[test]
    fn a_literal_pathspec_does_not_treat_metacharacters_as_patterns() {
        assert_eq!(
            literal_pathspec("star*name?.txt"),
            ":(literal)star*name?.txt"
        );
        assert_eq!(literal_pathspec("a file.txt"), ":(literal)a file.txt");
        assert_eq!(literal_pathspec("-dash"), ":(literal)-dash");
    }

    #[test]
    fn resolve_within_stays_under_root() {
        let root = Path::new("/repo");
        assert_eq!(
            resolve_within(root, "a/b").unwrap(),
            PathBuf::from("/repo/a/b")
        );
        assert!(resolve_within(root, "../escape").is_err());
    }
}
