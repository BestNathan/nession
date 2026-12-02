//! Reviewed-state identities behind Git write preconditions (#4458).
//!
//! A mutation has to answer one question honestly: *is the state I am about to
//! change still the state the user reviewed?* The answer must not depend on
//! file metadata alone — a same-size edit can leave size and even mtime
//! unchanged — and it must never be built from an observation that was cut
//! off. This module owns the two identities the mutation path uses:
//!
//! - **worktree content identity** for paths a review could stage (modified
//!   with an unstaged side, and untracked paths). Regular files are hashed by
//!   Git itself with `--no-filters`, so no repository-configured filter process
//!   runs during a read; symbolic links are identified by their target bytes;
//!   a missing path is an identity of its own because a staged deletion is a
//!   real reviewed state.
//! - **index identity** for the staged set. `ls-files --stage -z` reports the
//!   exact mode/blob/stage tuple the index holds; the digest of that stream is
//!   the full staged index the commit precondition compares before and after
//!   the commit runs.
//!
//! ## Unsupported is an answer, not a fallback
//!
//! A path this module cannot identify reversibly (a submodule directory, a
//! FIFO, an unreadable file) is marked [`WorktreeIdentity::Unsupported`] and
//! carried in the token by its metadata only. A mutation targeting that path
//! refuses explicitly. A repository whose *whole* observation cannot be
//! completed — the content budget would be exceeded, a hash failed, an output
//! was truncated — reports that separately, and the mutation refuses rather
//! than degrading the safety of every path (`cannot_verify`).
//!
//! ## Bounds are the point
//!
//! `MAX_CONTENT_BYTES` is a wall-clock and I/O bound: a status listing is
//! already capped at 512 KiB, and hashing every listed path is affordable for
//! the working directories this capability serves. Past the bound the answer is
//! an explicit refusal, never a token computed from a partial scan.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::runtime::cmd::GitCmd;

/// Total worktree bytes one observation will hash.
///
/// Reaching it does not truncate the answer silently; it produces
/// `cannot_verify`, and every mutation refuses until the observation fits.
pub const MAX_CONTENT_BYTES: u64 = 32 * 1024 * 1024;

/// Ceiling on the full staged-index stream used by a commit precondition.
///
/// Large enough for a few hundred thousand index entries; a repository past it
/// gets an explicit `cannot_verify` instead of a digest over a prefix.
pub const MAX_INDEX_BYTES: usize = 8 * 1024 * 1024;

/// Ceiling on the per-path index-entry answer. Entries are short lines.
pub const MAX_INDEX_ENTRY_BYTES: usize = 256 * 1024;

/// One path's worktree identity, as the review saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeIdentity {
    /// A regular file, identified by the native blob id of its exact bytes.
    Regular { mode: u32, size: u64, blob: String },
    /// A symbolic link, identified by its target bytes (Git stages the target
    /// string as the blob, not the file it points at).
    Symlink { mode: u32, target_blob: String },
    /// No path exists; a reviewed deletion.
    Missing,
    /// A path whose content identity cannot be represented safely. The token
    /// still binds what could be observed, and a mutation of this path refuses.
    Unsupported {
        mode: u32,
        size: u64,
        reason: String,
        metadata: String,
    },
}

impl WorktreeIdentity {
    /// Whether a stage/unstage precondition can be honored for this path.
    pub fn is_supported(&self) -> bool {
        !matches!(self, Self::Unsupported { .. })
    }

    /// Feed this identity into the snapshot token stream.
    pub fn feed(&self, hasher: &mut Sha256, path: &str) {
        feed(hasher, "worktree-path", path.as_bytes());
        match self {
            Self::Regular { mode, size, blob } => {
                feed(hasher, "worktree-kind", b"regular");
                feed(hasher, "worktree-mode", &mode.to_le_bytes());
                feed(hasher, "worktree-size", &size.to_le_bytes());
                feed(hasher, "worktree-blob", blob.as_bytes());
            }
            Self::Symlink { mode, target_blob } => {
                feed(hasher, "worktree-kind", b"symlink");
                feed(hasher, "worktree-mode", &mode.to_le_bytes());
                feed(hasher, "worktree-target", target_blob.as_bytes());
            }
            Self::Missing => {
                feed(hasher, "worktree-kind", b"missing");
            }
            Self::Unsupported {
                mode,
                size,
                reason,
                metadata,
            } => {
                feed(hasher, "worktree-kind", b"unsupported");
                feed(hasher, "worktree-mode", &mode.to_le_bytes());
                feed(hasher, "worktree-size", &size.to_le_bytes());
                feed(hasher, "worktree-reason", reason.as_bytes());
                feed(hasher, "worktree-metadata", metadata.as_bytes());
            }
        }
    }
}

/// The identities observed for one reviewed listing, plus whether the
/// observation is complete enough to authorize writes.
#[derive(Debug, Clone, Default)]
pub struct WorktreeScan {
    pub identities: BTreeMap<String, WorktreeIdentity>,
    /// `Some(reason)` means the observation cannot authorize *any* write.
    pub cannot_verify: Option<String>,
}

/// Identify the worktree state of every path the review lists.
///
/// The caller has already rebound the command to the repository root, so the
/// paths are work-tree-relative on both the Git and filesystem sides.
pub async fn scan_worktree(cmd: &GitCmd, root: &Path, paths: &[String]) -> Result<WorktreeScan> {
    let unique: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
    let mut scan = WorktreeScan::default();
    let mut regular: Vec<(String, u32, u64)> = Vec::new();
    let mut total = 0u64;

    for path in unique {
        let full = match path_without_parent_symlinks(root, path) {
            Ok(full) => full,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                scan.identities
                    .insert(path.to_string(), WorktreeIdentity::Missing);
                continue;
            }
            Err(error) => {
                let reason = format!("`{path}` cannot be resolved inside the repository: {error}");
                scan.identities.insert(
                    path.to_string(),
                    WorktreeIdentity::Unsupported {
                        mode: 0,
                        size: 0,
                        reason: "path is not a plain repository-relative path".to_string(),
                        metadata: format!("resolve-error:{}", error.kind() as i32),
                    },
                );
                scan.cannot_verify.get_or_insert(reason);
                continue;
            }
        };

        match std::fs::symlink_metadata(&full) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let mode = unix_mode(&metadata);
                match std::fs::read_link(&full) {
                    Ok(target) => {
                        let mut target_hasher = Sha256::new();
                        target_hasher.update(link_target_bytes(&target));
                        scan.identities.insert(
                            path.to_string(),
                            WorktreeIdentity::Symlink {
                                mode,
                                target_blob: hex(&target_hasher.finalize()),
                            },
                        );
                    }
                    Err(error) => {
                        insert_unsupported(
                            &mut scan,
                            path,
                            mode,
                            metadata.len(),
                            format!("could not read the symbolic link target: {error}"),
                            &metadata,
                        );
                    }
                }
            }
            Ok(metadata) if metadata.is_file() => {
                let mode = unix_mode(&metadata);
                let size = metadata.len();
                total = total.saturating_add(size);
                regular.push((path.to_string(), mode, size));
            }
            Ok(metadata) => {
                // A directory here is a submodule (git never lists an ordinary
                // untracked directory with `--untracked-files=all`) or an
                // unsupported filesystem object.
                insert_unsupported(
                    &mut scan,
                    path,
                    unix_mode(&metadata),
                    metadata.len(),
                    "not a regular file or symbolic link".to_string(),
                    &metadata,
                );
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                scan.identities
                    .insert(path.to_string(), WorktreeIdentity::Missing);
            }
            Err(error) => {
                let reason = format!("could not stat the path: {error}");
                scan.identities.insert(
                    path.to_string(),
                    WorktreeIdentity::Unsupported {
                        mode: 0,
                        size: 0,
                        reason: reason.clone(),
                        metadata: format!("stat-error:{}", error.kind() as i32),
                    },
                );
                scan.cannot_verify
                    .get_or_insert_with(|| format!("`{path}`: {reason}"));
            }
        }
    }

    if total > MAX_CONTENT_BYTES {
        let reason = format!(
            "the changed worktree content is larger than the {MAX_CONTENT_BYTES}-byte verification \
             budget"
        );
        for (path, mode, size) in regular {
            scan.identities.insert(
                path,
                WorktreeIdentity::Unsupported {
                    mode,
                    size,
                    reason: "content budget exceeded".to_string(),
                    metadata: String::new(),
                },
            );
        }
        scan.cannot_verify.get_or_insert(reason);
        return Ok(scan);
    }

    let (batch, singles): (Vec<_>, Vec<_>) = regular
        .into_iter()
        .partition(|(path, _, _)| !path.contains(['\n', '\r']));

    if !batch.is_empty() {
        let mut input = String::new();
        for (path, _, _) in &batch {
            input.push_str(path);
            input.push('\n');
        }
        let cap = batch.len().saturating_mul(65).saturating_add(64 * 1024);
        match cmd.hash_worktree_paths(&input, cap).await {
            Ok(out) if !out.truncated() => {
                let stdout = out.stdout_string();
                let ids: Vec<&str> = stdout.lines().collect();
                if ids.len() != batch.len() || !ids.iter().all(|id| is_object_id(id)) {
                    let reason =
                        "git returned an unexpected worktree content identity list".to_string();
                    mark_regular_unsupported(&mut scan, &batch, &reason);
                    scan.cannot_verify.get_or_insert(reason);
                } else {
                    for ((path, mode, size), blob) in batch.into_iter().zip(ids) {
                        scan.identities.insert(
                            path,
                            WorktreeIdentity::Regular {
                                mode,
                                size,
                                blob: blob.to_string(),
                            },
                        );
                    }
                }
            }
            Ok(_) => {
                let reason =
                    format!("the worktree content identity answer exceeded its {cap}-byte ceiling");
                mark_regular_unsupported(&mut scan, &batch, &reason);
                scan.cannot_verify.get_or_insert(reason);
            }
            Err(error) => {
                let reason = format!("could not hash changed worktree content: {error}");
                mark_regular_unsupported(&mut scan, &batch, &reason);
                scan.cannot_verify.get_or_insert(reason);
            }
        }
    }

    for (path, mode, size) in singles {
        match cmd.hash_worktree_path(&path).await {
            Ok(blob) if is_object_id(&blob) => {
                scan.identities
                    .insert(path, WorktreeIdentity::Regular { mode, size, blob });
            }
            Ok(blob) => {
                let reason =
                    format!("git returned an invalid content identity for `{path}`: {blob}");
                mark_single_unsupported(&mut scan, &path, mode, size, &reason);
                scan.cannot_verify.get_or_insert(reason);
            }
            Err(error) => {
                let reason = format!("could not hash `{path}`: {error}");
                mark_single_unsupported(&mut scan, &path, mode, size, &reason);
                scan.cannot_verify.get_or_insert(reason);
            }
        }
    }

    Ok(scan)
}

fn mark_regular_unsupported(scan: &mut WorktreeScan, batch: &[(String, u32, u64)], reason: &str) {
    for (path, mode, size) in batch {
        mark_single_unsupported(scan, path, *mode, *size, reason);
    }
}

fn mark_single_unsupported(
    scan: &mut WorktreeScan,
    path: &str,
    mode: u32,
    size: u64,
    reason: &str,
) {
    scan.identities.insert(
        path.to_string(),
        WorktreeIdentity::Unsupported {
            mode,
            size,
            reason: "content identity unavailable".to_string(),
            metadata: format!("{reason}|{mode}|{size}"),
        },
    );
}

fn insert_unsupported(
    scan: &mut WorktreeScan,
    path: &str,
    mode: u32,
    size: u64,
    reason: String,
    metadata: &std::fs::Metadata,
) {
    scan.identities.insert(
        path.to_string(),
        WorktreeIdentity::Unsupported {
            mode,
            size,
            reason: reason.clone(),
            metadata: stat_signature(metadata),
        },
    );
    scan.cannot_verify
        .get_or_insert_with(|| format!("`{path}`: {reason}"));
}

/// Identify one path's current worktree state.
///
/// Used by a mutation to compare the state *immediately before* the command
/// with the state after it; the reviewed identity itself comes from the
/// snapshot token.
pub async fn worktree_identity(cmd: &GitCmd, root: &Path, path: &str) -> Result<WorktreeIdentity> {
    let paths = [path.to_string()];
    let mut scan = scan_worktree(cmd, root, &paths).await?;
    Ok(scan
        .identities
        .remove(path)
        .unwrap_or_else(|| WorktreeIdentity::Unsupported {
            mode: 0,
            size: 0,
            reason: "the path was not observed".to_string(),
            metadata: String::new(),
        }))
}

/// One exact index entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    pub mode: String,
    pub oid: String,
    pub stage: String,
    pub path: String,
}

/// Read the exact index entries for `paths`.
///
/// `Ok(None)` means the answer was cut off, so it cannot be used as proof; the
/// caller must refuse the mutation.
pub async fn index_entries(
    cmd: &GitCmd,
    paths: &[&str],
) -> Result<Option<BTreeMap<String, IndexEntry>>> {
    let out = cmd.ls_files_stage(paths, MAX_INDEX_ENTRY_BYTES).await?;
    if out.truncated() {
        return Ok(None);
    }
    let mut entries = BTreeMap::new();
    for record in out.stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let text = std::str::from_utf8(record).with_context(|| {
            "git ls-files returned an index entry whose path is not valid UTF-8"
        })?;
        let Some((fields, path)) = text.split_once('\t') else {
            anyhow::bail!("malformed git ls-files entry: {text:?}");
        };
        let mut parts = fields.splitn(3, ' ');
        let (Some(mode), Some(oid), Some(stage)) = (parts.next(), parts.next(), parts.next())
        else {
            anyhow::bail!("malformed git ls-files entry: {text:?}");
        };
        if !is_object_id(oid) {
            anyhow::bail!("git ls-files returned an invalid object id: {oid}");
        }
        entries.insert(
            path.to_string(),
            IndexEntry {
                mode: mode.to_string(),
                oid: oid.to_string(),
                stage: stage.to_string(),
                path: path.to_string(),
            },
        );
    }
    Ok(Some(entries))
}

/// The full staged index identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexDigest {
    Complete(String),
    CannotVerify(String),
}

/// Digest every index entry exactly as Git reports it.
///
/// This is read immediately before and after a commit, so a concurrent index
/// writer at the barrier is observable instead of silently included in (or
/// excluded from) the created commit.
pub async fn index_digest(cmd: &GitCmd) -> Result<IndexDigest> {
    let out = cmd.ls_files_stage(&[], MAX_INDEX_BYTES).await?;
    if out.truncated() {
        return Ok(IndexDigest::CannotVerify(format!(
            "the staged index is larger than the {MAX_INDEX_BYTES}-byte verification ceiling"
        )));
    }
    let mut hasher = Sha256::new();
    feed(&mut hasher, "index-stage-stream", &out.stdout);
    Ok(IndexDigest::Complete(hex(&hasher.finalize())))
}

/// A length-delimited label/value pair, so two different field sequences
/// cannot produce the same digest stream.
pub(crate) fn feed(hasher: &mut Sha256, label: &str, value: &[u8]) {
    hasher.update(label.as_bytes());
    hasher.update([0u8]);
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value);
    hasher.update([0u8]);
}

/// A stable spelling of one filesystem object's metadata.
pub(crate) fn stat_signature(metadata: &std::fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}:{}:{}",
            metadata.mode(),
            metadata.size(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
    }
    #[cfg(not(unix))]
    {
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_nanos());
        format!(
            "{}:{}:{modified}",
            metadata.len(),
            metadata.permissions().readonly()
        )
    }
}

/// Resolve a repository-relative path without walking through a symbolic link
/// in any **parent** component.
///
/// Git refuses a pathspec that is beyond a symbolic link, and this capability
/// must not read outside the repository to identify one. The final component
/// may be a symbolic link: Git stages the link itself, and this module
/// identifies it by its target bytes rather than the file it points at.
fn path_without_parent_symlinks(root: &Path, relative: &str) -> std::io::Result<PathBuf> {
    let components: Vec<Component<'_>> = Path::new(relative).components().collect();
    let mut current = root.to_path_buf();
    for (index, component) in components.iter().enumerate() {
        match component {
            Component::Normal(part) => {
                current.push(part);
                if index + 1 == components.len() {
                    break;
                }
                let metadata = std::fs::symlink_metadata(&current)?;
                if metadata.file_type().is_symlink() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "a parent path component is a symbolic link",
                    ));
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "path is not repository-relative",
                ));
            }
        }
    }
    Ok(current)
}

fn unix_mode(metadata: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.mode()
    }
    #[cfg(not(unix))]
    {
        u32::from(metadata.is_dir()) * 0o040000 | u32::from(metadata.is_file()) * 0o100000
    }
}

fn link_target_bytes(target: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        target.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        target.to_string_lossy().as_bytes().to_vec()
    }
}

fn is_object_id(candidate: &str) -> bool {
    matches!(candidate.len(), 40 | 64) && candidate.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_ids_are_limited_to_the_two_git_formats() {
        assert!(is_object_id(&"a".repeat(40)));
        assert!(is_object_id(&"b".repeat(64)));
        assert!(!is_object_id("abc"));
        assert!(!is_object_id(&"z".repeat(40)));
        assert!(!is_object_id(&"a".repeat(41)));
    }

    #[test]
    fn a_missing_identity_is_supported_and_a_directory_is_not() {
        assert!(WorktreeIdentity::Missing.is_supported());
        assert!(!WorktreeIdentity::Unsupported {
            mode: 0o040000,
            size: 0,
            reason: "directory".to_string(),
            metadata: String::new(),
        }
        .is_supported());
    }

    #[test]
    fn different_identities_produce_different_tokens() {
        let one = WorktreeIdentity::Regular {
            mode: 0o100644,
            size: 3,
            blob: "a".repeat(40),
        };
        let two = WorktreeIdentity::Regular {
            mode: 0o100644,
            size: 3,
            blob: "b".repeat(40),
        };
        let mut first = Sha256::new();
        one.feed(&mut first, "a.txt");
        let mut second = Sha256::new();
        two.feed(&mut second, "a.txt");
        assert_ne!(hex(&first.finalize()), hex(&second.finalize()));
    }
}
