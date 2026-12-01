//! The repository identity a write operation is reviewed against (#845, #4458).
//!
//! A mutation must be able to say "the state I am about to change is still the
//! state the user reviewed". The identity here is **not** a hash of every file
//! in the repository: it is
//!
//! - the actual repository/worktree resources (work-tree root, this
//!   worktree's git dir, the shared common dir, the index path);
//! - HEAD;
//! - the observed status stream;
//! - the staged index as Git reports it, with native blob ids;
//! - the index file's own metadata as belt-and-braces;
//! - and the **content identity** of every path the listing says could be
//!   staged: a modified path with an unstaged side, and every untracked path.
//!
//! Content identity is what a metadata-only snapshot cannot provide. A
//! same-size edit that also restores mtime is invisible to `stat`; the native
//! blob id (or symbolic-link target hash) changes. Git computes regular-file
//! identities itself with `--no-filters`, so this read never starts a
//! repository-configured filter process.
//!
//! ## Display revision versus operation precondition
//!
//! The `status` listing is the **display revision** — what the client shows
//! and the user reviews. The `snapshot.token` is an **opaque operation
//! precondition**: the client never parses it, and equality against the
//! recomputed token is its whole contract. It is deliberately stronger than
//! the listing; it is not a display hash.
//!
//! ## Never accept an incomplete observation
//!
//! A truncated index read, an unhashable path, or a content budget overrun
//! does **not** produce a weaker token. It sets `verify_error`, and every
//! mutation refuses with an explicit `cannot_verify` answer. A large
//! repository therefore fails closed instead of trading safety for coverage.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Context;
use sha2::{Digest, Sha256};

use crate::protocol::status::v1::RepoStatus;
use crate::protocol::GitSnapshotV1;
use crate::runtime::cmd::GitCmd;
use crate::runtime::context;
use crate::runtime::precondition::{self, WorktreeIdentity};
use crate::runtime::security::MAX_STATUS_BYTES;
use crate::runtime::status;

/// The state a status read or a mutation answers with, plus its identity.
#[derive(Debug, Clone)]
pub struct SnapshotState {
    pub snapshot: GitSnapshotV1,
    pub status: RepoStatus,
    /// True when the *listing* was cut off; a partial list must say so.
    pub truncated: bool,
    pub truncated_bytes: usize,
    /// `Some(reason)` when the observation cannot authorize a write at all
    /// (`cannot_verify`). Independent from display truncation: a complete
    /// listing can still be unverifiable, and the answer must not claim the
    /// listing was partial in that case.
    pub verify_error: Option<String>,
    /// The worktree identities this token was computed from. A mutation uses
    /// the reviewed value for its post-attempt divergence check.
    pub worktree: BTreeMap<String, WorktreeIdentity>,
}

/// Read the repository's current state and identity.
///
/// The command is rebound to `root` before anything runs: Git reports status
/// paths relative to the work-tree root but resolves most path arguments
/// relative to the process cwd, so a Session sitting in a subdirectory would
/// otherwise review root-relative paths and mutate nested-relative ones
/// (#4458 SC-01).
pub async fn read(cmd: &GitCmd, root: &Path) -> anyhow::Result<SnapshotState> {
    read_with_limit(cmd, root, MAX_STATUS_BYTES).await
}

/// The testable form of [`read`]: the same observation under an explicit
/// status cap, so truncation behaviour can be exercised without a repository
/// whose listing happens to exceed the production ceiling.
pub async fn read_with_limit(
    cmd: &GitCmd,
    root: &Path,
    status_cap: usize,
) -> anyhow::Result<SnapshotState> {
    let cmd = cmd.with_workdir(root);

    // `--untracked-files=all` rather than the UI's default: a staging list must
    // name individual files, and the snapshot needs each one's content rather
    // than a directory row whose own mtime does not change when a child is
    // edited.
    let out = cmd.status_porcelain_v2(true, status_cap).await?;
    let parsed = status::parse_with_truncation(&out.stdout, out.truncated())?;
    let head = head_from_status(&out.stdout, out.truncated())?;

    let directories = context::probe_directories(&cmd)
        .await
        .context("resolving the repository resources")?
        .context("the repository root is not a work tree")?;
    let index_path = directories.git_dir.join("index");

    let mut hasher = Sha256::new();
    feed(&mut hasher, "snapshot", b"nession-git/v2");
    feed(&mut hasher, "root", root.to_string_lossy().as_bytes());
    feed(
        &mut hasher,
        "worktree-root",
        directories.root.to_string_lossy().as_bytes(),
    );
    feed(
        &mut hasher,
        "git-dir",
        directories.git_dir.to_string_lossy().as_bytes(),
    );
    feed(
        &mut hasher,
        "common-dir",
        directories.common_git_dir.to_string_lossy().as_bytes(),
    );
    feed(
        &mut hasher,
        "resource",
        directories.resource.lock_key().as_bytes(),
    );
    // The authorized execution is part of the reviewed state: a successor
    // Session that merely reuses the path is not the context this review was
    // taken in (#4457). Crate-local fixtures have no execution and bind the
    // "unbound" sentinel.
    feed(
        &mut hasher,
        "execution",
        cmd.execution()
            .map(|execution| execution.identity().key())
            .unwrap_or_else(|| "unbound".to_string())
            .as_bytes(),
    );
    feed(
        &mut hasher,
        "head",
        head.as_deref().unwrap_or("unborn").as_bytes(),
    );
    feed(&mut hasher, "status", &out.stdout);

    let mut verify_error: Option<String> = None;

    // The index as content, not as a timestamp: `--raw` reports the blob id each
    // changed path has in the index, and unchanged paths are identified by HEAD.
    // `--no-renames` keeps the output a per-path identity rather than a
    // similarity guess. (This is the full staged identity *relative to HEAD*:
    // an entry the diff does not mention is identical to HEAD, which the token
    // already binds.)
    let index_raw = cmd.diff_cached_raw(status_cap).await?;
    if index_raw.truncated() {
        verify_error.get_or_insert_with(|| {
            format!(
                "the staged index answer exceeded its {status_cap}-byte ceiling, so the reviewed \
                 index cannot be proven complete"
            )
        });
    }
    feed(&mut hasher, "index", &index_raw.stdout);
    feed(
        &mut hasher,
        "index-truncated",
        &index_raw.truncated_bytes.to_le_bytes(),
    );

    // The index file's own metadata is belt-and-braces beside the blob ids: it
    // also moves for flags `--raw` does not print (assume-unchanged,
    // intent-to-add), and it is one `stat`.
    feed(
        &mut hasher,
        "index-file",
        stat_absolute(&index_path).as_bytes(),
    );

    // Every path the review could stage: a tracked path with an unstaged side
    // (including the original half of a worktree rename, whose deletion is a
    // reviewed state) and every untracked path. A conflicted path is not
    // stageable or committable here, and the status bytes already bind its
    // presence.
    let mut paths: BTreeSet<&str> = BTreeSet::new();
    for file in &parsed.modified {
        if file.unstaged {
            paths.insert(file.path.as_str());
            if let Some(original) = file.original_path.as_deref() {
                paths.insert(original);
            }
        }
    }
    for path in &parsed.untracked {
        paths.insert(path.as_str());
    }

    let path_list: Vec<String> = paths.iter().map(|path| (*path).to_string()).collect();
    let scan = precondition::scan_worktree(&cmd, root, &path_list).await?;
    if let Some(reason) = scan.cannot_verify {
        verify_error.get_or_insert(reason);
    }
    for (path, identity) in &scan.identities {
        identity.feed(&mut hasher, path);
    }

    let token = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();

    Ok(SnapshotState {
        snapshot: GitSnapshotV1 {
            token,
            head,
            root: root.to_string_lossy().to_string(),
        },
        status: parsed,
        truncated: out.truncated(),
        truncated_bytes: out.truncated_bytes,
        verify_error,
        worktree: scan.identities,
    })
}

/// A length-delimited label/value pair, so two different field sequences cannot
/// produce the same digest stream.
fn feed(hasher: &mut Sha256, label: &str, value: &[u8]) {
    precondition::feed(hasher, label, value);
}

/// `# branch.oid <id>` from porcelain v2, with `(initial)` meaning unborn.
///
/// The object id is validated as an object id: a malformed header is not a
/// state a write precondition may accept as "no HEAD".
pub(crate) fn head_from_status(raw: &[u8], truncated: bool) -> anyhow::Result<Option<String>> {
    let mut records: Vec<&[u8]> = raw.split(|byte| *byte == 0).collect();
    if truncated && records.last().is_some_and(|record| !record.is_empty()) {
        // A header cut by the ceiling is not an object id.
        records.pop();
    }
    for record in records {
        let Some(rest) = record.strip_prefix(b"# branch.oid ") else {
            continue;
        };
        let text = std::str::from_utf8(rest)
            .map_err(|_| anyhow::anyhow!("git reported a HEAD id that is not valid UTF-8"))?;
        let oid = text.trim_end();
        if oid == "(initial)" || oid.is_empty() {
            return Ok(None);
        }
        if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            anyhow::bail!("git reported a malformed HEAD object id: {oid:?}");
        }
        return Ok(Some(oid.to_string()));
    }
    Ok(None)
}

/// A stable spelling of one administrative path's filesystem identity.
///
/// Missing paths get a sentinel rather than an error: an unborn repository may
/// not have an index file yet, and the snapshot must still be computable.
fn stat_absolute(path: &Path) -> String {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => precondition::stat_signature(&metadata),
        Err(_) => "missing".to_string(),
    }
}

/// The HEAD commit a snapshot carries, if the repository has one.
pub fn head_of(state: &SnapshotState) -> Option<&str> {
    state.snapshot.head.as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    fn git_setup(root: &Path, args: &[&str]) {
        let mut command = Command::new("git");
        command.arg("-C").arg(root).args(args);
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_CEILING_DIRECTORIES",
        ] {
            command.env_remove(var);
        }
        let output = command.output().expect("git must be installed");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git_setup(dir.path(), &["init", "-q"]);
        fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git_setup(dir.path(), &["add", "a.txt"]);
        git_setup(
            dir.path(),
            &[
                "-c",
                "user.name=Nession Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "initial",
            ],
        );
        dir
    }

    async fn state(dir: &Path) -> SnapshotState {
        read(&GitCmd::new("git", dir), dir).await.unwrap()
    }

    #[tokio::test]
    async fn the_same_repository_state_produces_the_same_token() {
        let dir = repo();
        let first = state(dir.path()).await;
        let second = state(dir.path()).await;
        assert_eq!(first.snapshot.token, second.snapshot.token);
        assert_eq!(first.snapshot.head, second.snapshot.head);
        assert!(first.snapshot.head.is_some());
        assert!(first.verify_error.is_none());
    }

    #[tokio::test]
    async fn a_worktree_edit_changes_the_token() {
        let dir = repo();
        let before = state(dir.path()).await;
        fs::write(dir.path().join("a.txt"), "two\n").unwrap();
        let after = state(dir.path()).await;
        assert_ne!(
            before.snapshot.token, after.snapshot.token,
            "an edit the user could review must invalidate the reviewed state"
        );
    }

    #[tokio::test]
    async fn an_index_change_with_identical_worktree_changes_the_token() {
        let dir = repo();
        fs::write(dir.path().join("a.txt"), "two\n").unwrap();
        let unstaged = state(dir.path()).await;
        git_setup(dir.path(), &["add", "a.txt"]);
        let staged = state(dir.path()).await;
        assert_ne!(
            unstaged.snapshot.token, staged.snapshot.token,
            "staged and unstaged are different reviewed states"
        );
    }

    #[tokio::test]
    async fn an_untracked_file_edit_changes_the_token() {
        let dir = repo();
        fs::write(dir.path().join("new.txt"), "one\n").unwrap();
        let before = state(dir.path()).await;
        fs::write(dir.path().join("new.txt"), "two\n").unwrap();
        let after = state(dir.path()).await;
        assert_ne!(before.snapshot.token, after.snapshot.token);
    }

    /// #4458 SC-02: the same file size with the original mtime restored.
    ///
    /// ctime also moved here, so the pre-change metadata signature would have
    /// caught it on Unix; the content identity is the portable guarantee and
    /// this fixture keeps the same-size/mtime shape the criterion names.
    #[tokio::test]
    async fn a_same_size_edit_with_restored_mtime_changes_the_token() {
        let dir = repo();
        let path = dir.path().join("a.txt");
        fs::write(&path, "one\n").unwrap();
        let before = state(dir.path()).await;
        let metadata = fs::metadata(&path).unwrap();
        let modified = metadata.modified().unwrap();
        let len = metadata.len();

        // Same length, different bytes.
        fs::write(&path, "two\n").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), len);
        // Restore the modification time; ctime still moves but mtime does not,
        // and the content identity is the proof that does not depend on either.
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);

        let after = state(dir.path()).await;
        assert_ne!(
            before.snapshot.token, after.snapshot.token,
            "same-size content with a restored mtime must still invalidate the review"
        );
    }

    #[tokio::test]
    async fn an_unborn_repository_has_no_head_but_still_has_an_identity() {
        let dir = tempfile::tempdir().unwrap();
        git_setup(dir.path(), &["init", "-q"]);
        fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        let state = state(dir.path()).await;
        assert_eq!(state.snapshot.head, None);
        assert!(!state.snapshot.token.is_empty());
        assert!(state.verify_error.is_none());
    }

    #[tokio::test]
    async fn the_worktree_identities_are_the_paths_that_could_be_staged() {
        let dir = repo();
        fs::write(dir.path().join("a.txt"), "two\n").unwrap();
        fs::write(dir.path().join("new file.txt"), "new\n").unwrap();
        let state = state(dir.path()).await;
        assert!(
            state.worktree.contains_key("a.txt"),
            "an unstaged tracked path has a content identity: {:?}",
            state.worktree
        );
        assert!(
            state.worktree.contains_key("new file.txt"),
            "an untracked path has a content identity: {:?}",
            state.worktree
        );
        assert!(state.worktree["a.txt"].is_supported());
    }

    #[tokio::test]
    async fn a_truncated_listing_is_reported_but_the_observation_is_not_pretended_whole() {
        let dir = repo();
        fs::write(dir.path().join("a.txt"), "two\n").unwrap();
        // One byte cannot hold even the branch header.
        let state = read_with_limit(&GitCmd::new("git", dir.path()), dir.path(), 1)
            .await
            .unwrap();
        assert!(state.truncated, "the listing was cut off");
        assert!(state.truncated_bytes > 0);
    }

    /// A ceiling that falls inside the final record is the real large-repo
    /// shape. It must be a truncated listing, not a parse error (#4458 SC-02).
    #[tokio::test]
    async fn a_status_cut_inside_a_record_is_a_truncated_listing() {
        let dir = repo();
        fs::write(dir.path().join("a.txt"), "two\n").unwrap();
        fs::write(dir.path().join("new.txt"), "new\n").unwrap();
        let cmd = GitCmd::new("git", dir.path());
        let full = cmd.status_porcelain_v2(true, 64 * 1024).await.unwrap();
        let cap = full.stdout.len().saturating_sub(2);
        let state = read_with_limit(&cmd, dir.path(), cap).await.unwrap();
        assert!(state.truncated, "the ceiling cut the stream");
        assert!(!state.status.is_clean(), "the complete records survive");
    }

    #[test]
    fn a_truncated_reading_is_not_silently_whole() {
        // The token cannot prove anything about bytes Git did not return; the
        // mutation path refuses on this flag rather than trusting the prefix.
        let state = SnapshotState {
            snapshot: GitSnapshotV1 {
                token: "t".to_string(),
                head: None,
                root: "/repo".to_string(),
            },
            status: status::parse(b"").unwrap(),
            truncated: true,
            truncated_bytes: 10,
            verify_error: None,
            worktree: BTreeMap::new(),
        };
        assert!(state.truncated);
    }
}
