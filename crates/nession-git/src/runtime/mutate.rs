//! Local, additive repository mutations: stage, unstage, create-commit (#845).
//!
//! Each mutation is conditional on the snapshot the caller reviewed, runs one
//! narrowly typed Git command, and re-reads the repository afterwards. A
//! failure is never reported as "unchanged": hooks and signing can have
//! side effects before they fail, so the post-attempt state is returned with
//! the failure.
//!
//! ## The precondition is stronger than the listing (#4458)
//!
//! The reviewed token binds the repository resources, HEAD, the staged index
//! and the *content* of every path the review could stage. A mutation refuses
//! before anything runs when that observation was incomplete (`cannot_verify`)
//! or no longer matches (`repository_changed`).
//!
//! Check-then-execute is not atomic: a terminal-side `git add` or an editor
//! writing the file can land between the check and Git's own index lock. Nession
//! therefore does not claim transaction isolation; it observes the state
//! immediately before and after the command and reports a divergence as a
//! failure with an explicit "outcome unknown" message and the actual state,
//! rather than a success the reviewed content did not earn.

use std::path::Path;

use crate::protocol::create_commit::v1::CommitCreatedV1;
use crate::protocol::status::v1::RepoStatus;
use crate::protocol::{GitMutationResponseV1, MutationStateOkV1};
use crate::runtime::cmd::GitCmd;
use crate::runtime::context;
use crate::runtime::execution::execution_error;
use crate::runtime::precondition::{self, IndexDigest, WorktreeIdentity};
use crate::runtime::security::{validate_repo_relative_path, MAX_COMMIT_MESSAGE_BYTES};
use crate::runtime::snapshot::{self, SnapshotState};

/// A commit that Git reported as created, with the state read afterwards.
#[derive(Debug)]
pub struct CommitApplied {
    pub commit: CommitCreatedV1,
    pub state: SnapshotState,
}

/// Why a mutation did not produce a successful post-state.
///
/// The conflict classes are **typed**, not recovered from message text. The
/// telemetry owner (#4459) emits
/// `nession_git_mutation_conflicts_total{reason}` from exactly these variants:
///
/// ```text
/// RepositoryChanged → repository_changed
/// StalePrecondition → stale_precondition
/// ExternalChange    → external_change
/// MissingIdentity   → missing_identity
/// Unsupported       → unsupported
/// ```
///
/// `Refused` (an ordinary validation refusal) and `Failed` (a command that
/// ran and failed on its own) are not precondition conflicts and carry no
/// reason. This mapping is the whole interface; do not parse `message`.
#[derive(Debug)]
pub enum MutationFailure {
    /// The repository no longer matches the token the caller reviewed.
    ///
    /// Boxed because a `SnapshotState` carries the full reviewed listing,
    /// identities and token; keeping it inline makes every `Result` in the
    /// crate pay for the rare failure path.
    RepositoryChanged(Box<SnapshotState>),
    /// The Session's repository identity changed while the write waited for
    /// its resource lock; nothing ran.
    StalePrecondition(String),
    /// The observation cannot be proven complete enough to authorize the
    /// write (`cannot_verify`, an unsupported path identity, unreadable index
    /// entries). Nothing ran.
    Unsupported(String),
    /// The command ran, but the observed state diverged at the barrier (a
    /// worktree edit, index write or HEAD move between the check and the
    /// command) or the post-state cannot be identified. The outcome is
    /// reported as unknown, never as success.
    ExternalChange {
        message: String,
        state: Option<Box<SnapshotState>>,
    },
    /// The request was rejected before any mutating command ran.
    Refused(String),
    /// A mutating command ran and failed on its own (hook, signing, Git).
    Failed {
        message: String,
        state: Option<Box<SnapshotState>>,
    },
    /// A mutating command was terminated at the operation deadline (#4456).
    ///
    /// Git may have applied the change before it was killed, so the outcome is
    /// unknown. This is deliberately not `Failed` ("it ran and failed") and
    /// never `Refused` ("nothing ran"): the answer must not read as "the
    /// repository is unchanged".
    Unconfirmed {
        message: String,
        state: Option<Box<SnapshotState>>,
    },
    /// Commit could not determine the author identity.
    MissingIdentity(String),
}

impl MutationFailure {
    /// The wire answer, in the mutation contract's vocabulary.
    pub fn into_response<T>(self) -> GitMutationResponseV1<T> {
        match self {
            Self::RepositoryChanged(state) => GitMutationResponseV1::RepositoryChanged {
                message: "The repository changed after it was reviewed. Nothing was applied; \
                          refresh the change list and try again."
                    .to_string(),
                snapshot: state.snapshot,
                status: state.status,
                truncated: state.truncated,
                truncated_bytes: state.truncated_bytes,
            },
            Self::StalePrecondition(message)
            | Self::Unsupported(message)
            | Self::Refused(message) => GitMutationResponseV1::Refused { message },
            Self::ExternalChange { message, state }
            | Self::Failed { message, state }
            | Self::Unconfirmed { message, state } => GitMutationResponseV1::Failed {
                message,
                snapshot: state.as_ref().map(|state| state.snapshot.clone()),
                status: state.map(|state| state.status),
            },
            Self::MissingIdentity(message) => GitMutationResponseV1::MissingIdentity { message },
        }
    }

    /// Whether this outcome may be replayed for the same commit request id.
    ///
    /// An attempt that reached Git is replayed so a lost response cannot
    /// repeat it; a deadline-truncated attempt is **not**, because its outcome
    /// is unknown and a retry is both safe (the snapshot precondition protects
    /// the landed case) and necessary (the user must be able to learn what is
    /// true now).
    pub fn should_replay(&self) -> bool {
        matches!(self, Self::Failed { .. } | Self::MissingIdentity(_))
    }
}

impl From<SnapshotState> for MutationStateOkV1 {
    fn from(state: SnapshotState) -> Self {
        Self {
            snapshot: state.snapshot,
            status: state.status,
            truncated: state.truncated,
            truncated_bytes: state.truncated_bytes,
        }
    }
}

/// Read the current state and refuse the mutation unless it is the reviewed one.
///
/// Three refusals, deliberately distinct:
/// - a truncated listing is not a complete review of the changed set;
/// - an observation that could not be completed (`verify_error`) is not a
///   weaker token, it is no authorization at all (`cannot_verify`);
/// - a different token means the repository moved after review.
async fn verify(
    cmd: &GitCmd,
    root: &Path,
    expected: &str,
) -> Result<SnapshotState, MutationFailure> {
    if expected.is_empty() {
        return Err(MutationFailure::Refused(
            "The reviewed repository state is missing. Refresh Git Changes and try again."
                .to_string(),
        ));
    }
    let state = match snapshot::read(cmd, root).await {
        Ok(state) => state,
        // An execution-budget failure happened before any mutating command
        // ran, so it is a refusal rather than an attempted change (#4456).
        Err(err) => {
            return Err(match execution_error(&err) {
                Some(execution) => {
                    MutationFailure::Refused(format!("{execution}; nothing was applied."))
                }
                None => MutationFailure::Unsupported(format!(
                    "could not read the repository state: {err}"
                )),
            })
        }
    };
    authorize(state, expected)
}

/// The authorization decision itself.
///
/// Split from the read so the refusal rules can be exercised with the exact
/// observation shapes they describe — especially a truncated or incompletely
/// verified one — without constructing a repository large enough to produce
/// them (`#4458` SC-02).
fn authorize(state: SnapshotState, expected: &str) -> Result<SnapshotState, MutationFailure> {
    if state.truncated {
        return Err(MutationFailure::Unsupported(format!(
            "The repository has more changed paths than this capability can list completely \
             ({} bytes were not read). Narrow the set of changed files before mutating.",
            state.truncated_bytes
        )));
    }
    if let Some(reason) = state.verify_error.as_deref() {
        return Err(MutationFailure::Unsupported(format!(
            "The repository state cannot be verified completely, so nothing was applied: \
             {reason}. Refresh Git Changes and try again."
        )));
    }
    if state.snapshot.token != expected {
        return Err(MutationFailure::RepositoryChanged(Box::new(state)));
    }
    Ok(state)
}

/// Stage one validated repository-relative path.
///
/// The named path is the whole request. A `2` rename row with an unstaged half
/// (`X=R`, `Y=M`) already records the source deletion in the index; adding the
/// absent source as an `add` pathspec would fail or resurrect unreviewed
/// content. A hypothetical worktree-side rename (`Y=R`) stages the new half and
/// the post-check refuses the still-unstaged row instead of claiming success.
pub async fn stage(
    cmd: &GitCmd,
    root: &Path,
    path: &str,
    expected_snapshot: &str,
) -> Result<SnapshotState, MutationFailure> {
    let path = validate_repo_relative_path(path)
        .map_err(|err| MutationFailure::Refused(err.to_string()))?;
    let state = verify(cmd, root, expected_snapshot).await?;
    ensure_stageable(&state.status, &path)?;

    let reviewed = reviewed_identity(&state, &path)?.clone();

    let cmd = cmd.with_workdir(root);
    if let Err(err) = cmd.stage_paths(&[path.as_str()]).await {
        return Err(mutation_command_failure(err, &cmd, root, "stage").await);
    }

    let after = reconcile_required(&cmd, root, "stage").await?;

    // The command completed, but did it stage the content the user reviewed?
    // Git hashed whatever was on disk when it ran; compare against the
    // identity the token bound, not against what Git happened to store.
    let current = precondition::worktree_identity(&cmd, root, &path)
        .await
        .map_err(|err| MutationFailure::ExternalChange {
            message: format!(
                "The staging command completed, but `{path}` could not be re-identified, so the \
                 outcome is unknown: {err}"
            ),
            state: Some(Box::new(after.clone())),
        })?;
    if current != reviewed {
        return Err(MutationFailure::ExternalChange {
            message: format!(
                "The staging command completed, but `{path}` changed while it was being staged. \
                 The index may not contain the content that was reviewed. Inspect the repository \
                 before retrying."
            ),
            state: Some(Box::new(after)),
        });
    }
    if still_unstaged(&after.status, &path) {
        return Err(MutationFailure::ExternalChange {
            message: format!(
                "The staging command completed, but `{path}` is still reported as unstaged. The \
                 outcome does not match the review; inspect the repository before retrying."
            ),
            state: Some(Box::new(after)),
        });
    }
    Ok(after)
}

/// The identity the review bound for `path`, or an explicit refusal.
fn reviewed_identity<'a>(
    state: &'a SnapshotState,
    path: &str,
) -> Result<&'a WorktreeIdentity, MutationFailure> {
    let identity = state.worktree.get(path).ok_or_else(|| {
        MutationFailure::Unsupported(format!(
            "The reviewed state did not include a content identity for `{path}`, so staging it \
             cannot be verified. Refresh Git Changes and try again."
        ))
    })?;
    if !identity.is_supported() {
        return Err(MutationFailure::Unsupported(format!(
            "`{path}` cannot be identified safely for staging (symbolic-link targets, regular \
             files and deletions are supported). Nothing was applied."
        )));
    }
    Ok(identity)
}

fn ensure_stageable(status: &RepoStatus, path: &str) -> Result<(), MutationFailure> {
    if status.unmerged.iter().any(|conflicted| conflicted == path) {
        return Err(MutationFailure::Refused(format!(
            "`{path}` is conflicted. Resolve the conflict before staging it."
        )));
    }
    let untracked = status.untracked.iter().any(|candidate| candidate == path);
    let unstaged = status
        .modified
        .iter()
        .any(|file| file.path == path && file.unstaged);
    if untracked || unstaged {
        Ok(())
    } else {
        Err(MutationFailure::Refused(format!(
            "`{path}` has no unstaged change to stage."
        )))
    }
}

/// Whether the post-attempt listing still says this path has an unstaged side.
fn still_unstaged(status: &RepoStatus, path: &str) -> bool {
    status.untracked.iter().any(|candidate| candidate == path)
        || status
            .modified
            .iter()
            .any(|file| file.path == path && file.unstaged)
}

/// Restore one path's index entry without touching its worktree bytes.
pub async fn unstage(
    cmd: &GitCmd,
    root: &Path,
    path: &str,
    expected_snapshot: &str,
) -> Result<SnapshotState, MutationFailure> {
    let path = validate_repo_relative_path(path)
        .map_err(|err| MutationFailure::Refused(err.to_string()))?;
    let state = verify(cmd, root, expected_snapshot).await?;
    let original = ensure_unstageable(&state.status, &path)?;
    let has_head = state.snapshot.head.is_some();
    let reviewed_head = state.snapshot.head.clone();

    let cmd = cmd.with_workdir(root);

    let mut watch_paths: Vec<&str> = vec![path.as_str()];
    if let Some(original) = original.as_deref() {
        watch_paths.push(original);
    }

    // The exact entries the review saw, and the worktree bytes that unstage
    // must leave untouched. Both are compared after the command. An absent
    // stage-0 entry is a valid reviewed state: a staged deletion has no entry
    // to read, and the status row from `ensure_unstageable` is the authority
    // that something is staged.
    let _before_entries = match precondition::index_entries(&cmd, &watch_paths).await {
        Ok(Some(entries)) => entries,
        Ok(None) => {
            return Err(MutationFailure::Unsupported(
                "The staged index entries for this path could not be read completely, so \
                 unstaging it cannot be verified."
                    .to_string(),
            ))
        }
        Err(err) => {
            return Err(MutationFailure::Unsupported(format!(
                "The staged index entries for this path could not be read: {err}"
            )))
        }
    };
    let before_worktree = precondition::worktree_identity(&cmd, root, &path)
        .await
        .map_err(|err| {
            MutationFailure::Refused(format!(
                "The worktree bytes for `{path}` could not be identified: {err}"
            ))
        })?;

    let mut paths = vec![path.as_str()];
    if let Some(original) = original.as_deref() {
        paths.push(original);
    }

    if let Err(err) = cmd.unstage_paths(&paths, has_head).await {
        return Err(mutation_command_failure(err, &cmd, root, "unstage").await);
    }

    let after = reconcile_required(&cmd, root, "unstage").await?;

    if after.snapshot.head != reviewed_head {
        return Err(MutationFailure::ExternalChange {
            message: "The unstage command completed, but HEAD changed while it ran. The index was \
                      restored from a different baseline than the one that was reviewed; inspect \
                      the repository before retrying."
                .to_string(),
            state: Some(Box::new(after)),
        });
    }
    let after_worktree = precondition::worktree_identity(&cmd, root, &path)
        .await
        .map_err(|err| MutationFailure::ExternalChange {
            message: format!(
                "The unstage command completed, but `{path}` could not be re-identified, so the \
                 worktree outcome is unknown: {err}"
            ),
            state: Some(Box::new(after.clone())),
        })?;
    if after_worktree != before_worktree {
        return Err(MutationFailure::ExternalChange {
            message: format!(
                "The unstage command completed, but `{path}` changed in the worktree while it ran. \
                 Unstaging must never discard worktree content; inspect the repository before \
                 retrying."
            ),
            state: Some(Box::new(after)),
        });
    }
    for watched in std::iter::once(path.as_str()).chain(original.as_deref()) {
        if still_staged(&after.status, watched) {
            return Err(MutationFailure::ExternalChange {
                message: format!(
                    "The unstage command completed, but `{watched}` is still reported as staged. \
                     The outcome does not match the review; inspect the repository before retrying."
                ),
                state: Some(Box::new(after)),
            });
        }
    }
    Ok(after)
}

fn still_staged(status: &RepoStatus, path: &str) -> bool {
    status
        .modified
        .iter()
        .any(|file| file.path == path && file.staged)
}

/// The original path of a staged rename, whose other half must be unstaged too.
fn ensure_unstageable(status: &RepoStatus, path: &str) -> Result<Option<String>, MutationFailure> {
    if status.unmerged.iter().any(|conflicted| conflicted == path) {
        return Err(MutationFailure::Refused(format!(
            "`{path}` is conflicted. Resolve the conflict instead of unstaging it."
        )));
    }
    match status
        .modified
        .iter()
        .find(|file| file.path == path && file.staged)
    {
        Some(file) => Ok(file.original_path.clone()),
        None => Err(MutationFailure::Refused(format!(
            "`{path}` has no staged change to unstage."
        ))),
    }
}

/// Create one normal local commit from the current index.
pub async fn create_commit(
    cmd: &GitCmd,
    root: &Path,
    message: &str,
    expected_snapshot: &str,
) -> Result<CommitApplied, MutationFailure> {
    if message.trim().is_empty() {
        return Err(MutationFailure::Refused(
            "A commit needs a message.".to_string(),
        ));
    }
    if message.contains('\0') {
        return Err(MutationFailure::Refused(
            "A commit message must not contain a NUL byte.".to_string(),
        ));
    }
    if message.len() > MAX_COMMIT_MESSAGE_BYTES {
        return Err(MutationFailure::Refused(format!(
            "The commit message is longer than the {MAX_COMMIT_MESSAGE_BYTES}-byte limit."
        )));
    }

    let state = verify(cmd, root, expected_snapshot).await?;
    if !state.status.unmerged.is_empty() {
        return Err(MutationFailure::Refused(
            "The index has unresolved conflicts. Resolve them before committing.".to_string(),
        ));
    }
    if !state.status.modified.iter().any(|file| file.staged) {
        return Err(MutationFailure::Refused(
            "There are no staged changes to commit.".to_string(),
        ));
    }

    // Ask Git for the identity it would use, rather than guessing from config.
    let author = match cmd.author_identity().await {
        Ok(author) => author,
        Err(err) => {
            return Err(match execution_error(&err) {
                // The question itself could not be answered before any
                // mutating command ran; this is not a missing identity.
                Some(_) => MutationFailure::Refused(format!("{err}; nothing was applied.")),
                None => MutationFailure::MissingIdentity(format!(
                    "Git could not determine the Agent host's author identity: {err}. Set \
                     user.name and user.email for this repository or host, then try again."
                )),
            });
        }
    };

    let cmd = cmd.with_workdir(root);

    // This capability creates only a *normal* commit. A merge, cherry-pick,
    // revert or rebase state would make `git commit` create a different kind
    // of commit from the same argv, so refuse before running it.
    // The per-worktree git dir, resolved by the same Git-native probe the
    // repository context uses; it deliberately avoids `--path-format=absolute`
    // so a Git version that predates that option can still commit (#4458).
    let directories = context::probe_directories(&cmd)
        .await
        .map_err(|err| {
            MutationFailure::Unsupported(format!(
                "The repository's administrative paths could not be read: {err}"
            ))
        })?
        .ok_or_else(|| {
            MutationFailure::Unsupported(
                "The repository's administrative paths could not be read: the work tree root \
                 is not available."
                    .to_string(),
            )
        })?;
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ] {
        if directories.git_dir.join(marker).exists() {
            return Err(MutationFailure::Refused(format!(
                "A merge, cherry-pick, revert or rebase is in progress ({marker}). Finish or                  abort it before creating a normal commit."
            )));
        }
    }

    // The full staged index, read immediately before the commit. Comparing the
    // same digest afterwards makes a concurrent index writer at the barrier
    // observable instead of silently including (or excluding) its content.
    let reviewed_index = match precondition::index_digest(&cmd).await {
        Ok(IndexDigest::Complete(digest)) => digest,
        Ok(IndexDigest::CannotVerify(reason)) => {
            return Err(MutationFailure::Unsupported(format!(
                "The staged index cannot be verified completely, so nothing was committed: \
                 {reason}."
            )))
        }
        Err(err) => {
            return Err(MutationFailure::Unsupported(format!(
                "The staged index could not be read, so nothing was committed: {err}"
            )))
        }
    };

    if let Err(err) = cmd.commit_staged(message).await {
        // A hook may have changed the index before failing; report what is
        // actually there instead of claiming nothing happened. A deadline
        // additionally makes the commit's own outcome unknown (#4456).
        return Err(mutation_command_failure(err, &cmd, root, "commit").await);
    }

    let new_state = reconcile_required(&cmd, root, "commit").await?;
    let Some(oid) = new_state.snapshot.head.clone() else {
        return Err(MutationFailure::ExternalChange {
            message: "Git reported a successful commit but HEAD could not be read. The repository \
                      needs inspection."
                .to_string(),
            state: Some(Box::new(new_state)),
        });
    };
    if Some(oid.as_str()) == state.snapshot.head.as_deref() {
        return Err(MutationFailure::ExternalChange {
            message: "Git reported a successful commit but HEAD did not move. The repository \
                      needs inspection."
                .to_string(),
            state: Some(Box::new(new_state)),
        });
    }

    // The new HEAD must be exactly one commit on the reviewed HEAD. Without
    // this, an external commit/ref move at the barrier could leave `ok` naming
    // a commit this request did not create on the base it reviewed.
    let parents = cmd
        .commit_parents(&oid)
        .await
        .map_err(|err| MutationFailure::ExternalChange {
            message: format!(
                "The commit command completed, but the new HEAD's parents could not be read, so \
                 the commit cannot be attributed to this request: {err}. Inspect the repository                  before retrying."
            ),
            state: Some(Box::new(new_state.clone())),
        })?;
    let base_matches = match state.snapshot.head.as_deref() {
        // Exactly one parent: an external MERGE_HEAD written between the
        // marker check and the command would make `git commit` create a merge
        // commit whose *first* parent is still the reviewed HEAD.
        Some(base) => parents.len() == 1 && parents.first().map(String::as_str) == Some(base),
        None => parents.is_empty(),
    };
    if !base_matches {
        return Err(MutationFailure::ExternalChange {
            message: "The commit command completed, but the new HEAD is not a single commit on \
                      the reviewed HEAD. An external commit or ref move happened at the barrier,                       so this request cannot claim the commit. Inspect the repository before                       retrying."
                .to_string(),
            state: Some(Box::new(new_state)),
        });
    }

    // Did the index change while the commit ran? If so the commit may not
    // contain exactly the reviewed staged content, and claiming success would
    // be a transaction guarantee Nession does not have.
    match precondition::index_digest(&cmd).await {
        Ok(IndexDigest::Complete(digest)) if digest == reviewed_index => {}
        Ok(IndexDigest::Complete(_)) => {
            return Err(MutationFailure::ExternalChange {
                message: "The commit command completed, but the index changed while it ran. The \
                          created commit may not contain exactly the staged content that was \
                          reviewed. Inspect the repository before retrying."
                    .to_string(),
                state: Some(Box::new(new_state)),
            })
        }
        Ok(IndexDigest::CannotVerify(reason)) => {
            return Err(MutationFailure::ExternalChange {
                message: format!(
                    "The commit command completed, but the resulting index could not be verified \
                     ({reason}), so whether the commit matches the reviewed content is unknown. \
                     Inspect the repository before retrying."
                ),
                state: Some(Box::new(new_state)),
            })
        }
        Err(err) => {
            return Err(MutationFailure::ExternalChange {
                message: format!(
                    "The commit command completed, but the resulting index could not be read \
                     ({err}), so whether the commit matches the reviewed content is unknown. \
                     Inspect the repository before retrying."
                ),
                state: Some(Box::new(new_state)),
            })
        }
    }

    Ok(CommitApplied {
        commit: CommitCreatedV1 { oid, author },
        state: new_state,
    })
}

/// Read the post-state; a mutation that cannot be reconciled is not a success.
async fn reconcile_required(
    cmd: &GitCmd,
    root: &Path,
    operation: &str,
) -> Result<SnapshotState, MutationFailure> {
    snapshot::read(cmd, root)
        .await
        .map_err(|err| MutationFailure::Failed {
            message: format!(
                "The {operation} command completed but the new repository state could not be \
                 read: {err}"
            ),
            state: None,
        })
}

/// Best-effort post-attempt state for a failure answer.
async fn reconcile(cmd: &GitCmd, root: &Path) -> Option<SnapshotState> {
    snapshot::read(cmd, root).await.ok()
}

/// A failed mutating command, answered with what is actually knowable.
///
/// An execution-budget failure that ran nothing is a refusal. A command
/// terminated at the deadline is not: Git may have applied it before being
/// killed, so the answer says the outcome is unknown and reconciles what it
/// can — it must never read as "the repository is unchanged" (#4456).
async fn mutation_command_failure(
    error: anyhow::Error,
    cmd: &GitCmd,
    root: &Path,
    operation: &str,
) -> MutationFailure {
    match execution_error(&error) {
        Some(execution) if execution.ran_nothing() => {
            MutationFailure::Refused(format!("{execution}; nothing was applied."))
        }
        Some(_) => MutationFailure::Unconfirmed {
            message: format!(
                "The {operation} command was terminated at the git operation deadline. Whether it \
                 was applied is unknown, and the post-attempt state could not be read within the \
                 deadline. Refresh the change list before retrying."
            ),
            // This read shares the expired operation, so it normally answers
            // nothing. Keeping it lets an implementation with remaining budget
            // still return the truth; it must not be promised in the message.
            state: reconcile(cmd, root).await.map(Box::new),
        },
        None => MutationFailure::Failed {
            message: error.to_string(),
            state: reconcile(cmd, root).await.map(Box::new),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use crate::runtime::snapshot::SnapshotState;

    fn git(root: &Path, args: &[&str]) {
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

    /// Run git where a non-zero exit is expected — and inherited repository
    /// variables must not redirect the command into the caller's checkout. A
    /// pre-push hook exports `GIT_DIR`, so a fixture that did not scrub it made
    /// `git merge` run against the pushing repository (#845).
    fn git_try(root: &Path, args: &[&str]) -> std::process::Output {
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
        command.output().expect("git must be installed")
    }

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn unborn() -> Self {
            let dir = tempfile::tempdir().unwrap();
            // Pin the branch name: CI's git may default to `master`, and the
            // conflict fixture checks out `main` by name.
            git(dir.path(), &["init", "-q", "-b", "main"]);
            Self { dir }
        }

        fn committed() -> Self {
            let fixture = Self::unborn();
            git(fixture.dir.path(), &["config", "user.name", "Nession Test"]);
            git(
                fixture.dir.path(),
                &["config", "user.email", "test@example.com"],
            );
            fs::write(fixture.dir.path().join("a.txt"), "one\n").unwrap();
            git(fixture.dir.path(), &["add", "a.txt"]);
            git(fixture.dir.path(), &["commit", "-qm", "initial"]);
            fixture
        }

        fn cmd(&self) -> GitCmd {
            GitCmd::new("git", self.dir.path())
        }

        async fn state(&self) -> SnapshotState {
            snapshot::read(&self.cmd(), self.dir.path()).await.unwrap()
        }
    }

    #[tokio::test]
    async fn stage_records_the_change_and_returns_authoritative_state() {
        let fixture = Fixture::committed();
        fs::write(fixture.dir.path().join("a.txt"), "two\n").unwrap();
        let reviewed = fixture.state().await;

        let after = stage(
            &fixture.cmd(),
            fixture.dir.path(),
            "a.txt",
            &reviewed.snapshot.token,
        )
        .await
        .unwrap();

        let file = after
            .status
            .modified
            .iter()
            .find(|file| file.path == "a.txt")
            .expect("the file is still listed");
        assert!(file.staged, "the index now carries the change");
        assert!(!file.unstaged, "the worktree matches the index");
        assert_ne!(after.snapshot.token, reviewed.snapshot.token);
    }

    #[tokio::test]
    async fn a_stale_snapshot_is_refused_without_touching_the_index() {
        let fixture = Fixture::committed();
        fs::write(fixture.dir.path().join("a.txt"), "two\n").unwrap();
        let reviewed = fixture.state().await;
        // A terminal-side edit after review — the race #845 SC-03 is about.
        fs::write(fixture.dir.path().join("a.txt"), "three\n").unwrap();

        match stage(
            &fixture.cmd(),
            fixture.dir.path(),
            "a.txt",
            &reviewed.snapshot.token,
        )
        .await
        {
            Err(MutationFailure::RepositoryChanged(state)) => {
                assert!(!state.status.modified.iter().any(|file| file.staged));
            }
            other => panic!("expected a stale-snapshot refusal, got {other:?}"),
        }

        let status = fixture.state().await.status;
        assert!(
            !status.modified.iter().any(|file| file.staged),
            "the index must be untouched"
        );
    }

    #[tokio::test]
    async fn stage_refuses_a_conflicted_path_explicitly() {
        let fixture = Fixture::committed();
        git(fixture.dir.path(), &["checkout", "-qb", "other"]);
        fs::write(fixture.dir.path().join("a.txt"), "other\n").unwrap();
        git(fixture.dir.path(), &["commit", "-qam", "other"]);
        git(fixture.dir.path(), &["checkout", "-q", "main"]);
        fs::write(fixture.dir.path().join("a.txt"), "main\n").unwrap();
        git(fixture.dir.path(), &["commit", "-qam", "main"]);
        let merge = git_try(fixture.dir.path(), &["merge", "other"]);
        assert!(!merge.status.success(), "the fixture must conflict");

        let reviewed = fixture.state().await;
        assert_eq!(reviewed.status.unmerged, vec!["a.txt".to_string()]);

        match stage(
            &fixture.cmd(),
            fixture.dir.path(),
            "a.txt",
            &reviewed.snapshot.token,
        )
        .await
        {
            Err(MutationFailure::Refused(message)) => {
                assert!(message.contains("conflicted"), "got {message}");
            }
            other => panic!("expected an explicit conflict refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unstage_restores_the_index_and_keeps_worktree_bytes() {
        let fixture = Fixture::committed();
        fs::write(fixture.dir.path().join("a.txt"), "changed\n").unwrap();
        let reviewed = fixture.state().await;
        let staged = stage(
            &fixture.cmd(),
            fixture.dir.path(),
            "a.txt",
            &reviewed.snapshot.token,
        )
        .await
        .unwrap();

        let after = unstage(
            &fixture.cmd(),
            fixture.dir.path(),
            "a.txt",
            &staged.snapshot.token,
        )
        .await
        .unwrap();

        assert_eq!(
            fs::read_to_string(fixture.dir.path().join("a.txt")).unwrap(),
            "changed\n",
            "unstage must never discard worktree content"
        );
        let file = after
            .status
            .modified
            .iter()
            .find(|file| file.path == "a.txt")
            .expect("the file is still modified");
        assert!(!file.staged);
        assert!(file.unstaged);
    }

    #[tokio::test]
    async fn unstage_works_on_an_unborn_repository() {
        let fixture = Fixture::unborn();
        fs::write(fixture.dir.path().join("new.txt"), "hello\n").unwrap();
        let reviewed = fixture.state().await;
        let staged = stage(
            &fixture.cmd(),
            fixture.dir.path(),
            "new.txt",
            &reviewed.snapshot.token,
        )
        .await
        .unwrap();
        assert_eq!(staged.snapshot.head, None);

        let after = unstage(
            &fixture.cmd(),
            fixture.dir.path(),
            "new.txt",
            &staged.snapshot.token,
        )
        .await
        .unwrap();

        assert!(!after.status.untracked.is_empty());
        assert!(
            !after.status.modified.iter().any(|file| file.staged),
            "the index entry is gone"
        );
        assert_eq!(
            fs::read_to_string(fixture.dir.path().join("new.txt")).unwrap(),
            "hello\n"
        );
    }

    #[tokio::test]
    async fn commit_runs_with_the_configured_author_and_moves_head() {
        let fixture = Fixture::committed();
        fs::write(fixture.dir.path().join("a.txt"), "committed\n").unwrap();
        let reviewed = fixture.state().await;
        let staged = stage(
            &fixture.cmd(),
            fixture.dir.path(),
            "a.txt",
            &reviewed.snapshot.token,
        )
        .await
        .unwrap();

        let applied = create_commit(
            &fixture.cmd(),
            fixture.dir.path(),
            "feat: change a",
            &staged.snapshot.token,
        )
        .await
        .unwrap();

        assert_eq!(applied.commit.author, "Nession Test <test@example.com>");
        assert_eq!(
            applied.state.snapshot.head.as_deref(),
            Some(applied.commit.oid.as_str())
        );
        assert!(applied.state.status.is_clean());
    }

    #[tokio::test]
    async fn commit_refuses_a_stale_snapshot() {
        let fixture = Fixture::committed();
        fs::write(fixture.dir.path().join("a.txt"), "staged\n").unwrap();
        let reviewed = fixture.state().await;
        let staged = stage(
            &fixture.cmd(),
            fixture.dir.path(),
            "a.txt",
            &reviewed.snapshot.token,
        )
        .await
        .unwrap();
        // The user stages something else in the Terminal before confirming.
        fs::write(fixture.dir.path().join("b.txt"), "new\n").unwrap();
        git(fixture.dir.path(), &["add", "b.txt"]);

        match create_commit(
            &fixture.cmd(),
            fixture.dir.path(),
            "feat: change a",
            &staged.snapshot.token,
        )
        .await
        {
            Err(MutationFailure::RepositoryChanged(state)) => {
                assert!(state
                    .status
                    .modified
                    .iter()
                    .any(|file| file.path == "b.txt"));
            }
            other => panic!("expected a stale-snapshot refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn commit_reports_a_missing_identity_specifically() {
        let fixture = Fixture::unborn();
        // An explicitly empty name is a deterministic "no identity" state; it
        // overrides any host-wide configuration rather than depending on the
        // test machine not having one.
        git(fixture.dir.path(), &["config", "user.name", ""]);
        git(
            fixture.dir.path(),
            &["config", "user.email", "nobody@example.com"],
        );
        fs::write(fixture.dir.path().join("a.txt"), "one\n").unwrap();
        let reviewed = fixture.state().await;
        let staged = stage(
            &fixture.cmd(),
            fixture.dir.path(),
            "a.txt",
            &reviewed.snapshot.token,
        )
        .await
        .unwrap();

        match create_commit(
            &fixture.cmd(),
            fixture.dir.path(),
            "feat: change",
            &staged.snapshot.token,
        )
        .await
        {
            Err(MutationFailure::MissingIdentity(message)) => {
                assert!(
                    message.contains("user.name") && message.contains("user.email"),
                    "the failure must say what to configure, got {message}"
                );
            }
            other => panic!("expected a missing-identity failure, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_failing_hook_reports_the_post_attempt_state() {
        let fixture = Fixture::committed();
        let hooks = fixture.dir.path().join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        // The hook also mutates the index before failing: the answer must show
        // what actually happened, not "the commit failed, nothing changed".
        let hook_body = "#!/bin/sh\necho side > side.txt && git add side.txt\nexit 1\n";
        #[cfg(unix)]
        crate::runtime::testing::install_via_a_child(&hook, hook_body)
            .expect("install the fake pre-commit hook");
        #[cfg(not(unix))]
        fs::write(&hook, hook_body).unwrap();

        fs::write(fixture.dir.path().join("a.txt"), "hooked\n").unwrap();
        let reviewed = fixture.state().await;
        let staged = stage(
            &fixture.cmd(),
            fixture.dir.path(),
            "a.txt",
            &reviewed.snapshot.token,
        )
        .await
        .unwrap();

        match create_commit(
            &fixture.cmd(),
            fixture.dir.path(),
            "feat: hook",
            &staged.snapshot.token,
        )
        .await
        {
            Err(MutationFailure::Failed {
                state: Some(state), ..
            }) => {
                assert!(
                    state
                        .status
                        .modified
                        .iter()
                        .any(|file| file.path == "side.txt" && file.staged),
                    "the hook's index side effect must be visible, got {:?}",
                    state.status
                );
            }
            other => panic!("expected a failed commit with state, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn commit_refuses_a_conflicted_index() {
        let fixture = Fixture::committed();
        git(fixture.dir.path(), &["checkout", "-qb", "other"]);
        fs::write(fixture.dir.path().join("a.txt"), "other\n").unwrap();
        git(fixture.dir.path(), &["commit", "-qam", "other"]);
        git(fixture.dir.path(), &["checkout", "-q", "main"]);
        fs::write(fixture.dir.path().join("a.txt"), "main\n").unwrap();
        git(fixture.dir.path(), &["commit", "-qam", "main"]);
        let merge = git_try(fixture.dir.path(), &["merge", "other"]);
        assert!(!merge.status.success());

        let reviewed = fixture.state().await;
        match create_commit(
            &fixture.cmd(),
            fixture.dir.path(),
            "merge",
            &reviewed.snapshot.token,
        )
        .await
        {
            Err(MutationFailure::Refused(message)) => {
                assert!(message.contains("conflict"), "got {message}");
            }
            other => panic!("expected a conflict refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_empty_commit_is_refused_without_running_git() {
        let fixture = Fixture::committed();
        let reviewed = fixture.state().await;
        match create_commit(
            &fixture.cmd(),
            fixture.dir.path(),
            "   ",
            &reviewed.snapshot.token,
        )
        .await
        {
            Err(MutationFailure::Refused(message)) => assert!(message.contains("message")),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    // ── authorization over truncated / incomplete observations (#4458 SC-02) ──
    //
    // These shapes are what a large or partially readable repository produces.
    // They must refuse *before* any Git command, not fall back to a weaker
    // proof.

    fn synthetic_state(truncated: bool, verify_error: Option<&str>) -> SnapshotState {
        SnapshotState {
            snapshot: crate::protocol::GitSnapshotV1 {
                token: "reviewed-token".to_string(),
                head: None,
                root: "/repo".to_string(),
            },
            status: crate::runtime::status::parse(b"").unwrap(),
            truncated,
            truncated_bytes: usize::from(truncated) * 1024,
            verify_error: verify_error.map(std::string::ToString::to_string),
            worktree: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn a_truncated_listing_cannot_authorize_a_write() {
        match authorize(synthetic_state(true, None), "reviewed-token") {
            Err(MutationFailure::Unsupported(message)) => {
                assert!(message.contains("list completely"), "got {message}");
            }
            other => panic!("expected a truncation refusal, got {other:?}"),
        }
    }

    #[test]
    fn an_incomplete_observation_cannot_authorize_a_write() {
        match authorize(
            synthetic_state(
                false,
                Some("the changed worktree content is larger than the budget"),
            ),
            "reviewed-token",
        ) {
            Err(MutationFailure::Unsupported(message)) => {
                assert!(
                    message.contains("cannot be verified completely"),
                    "got {message}"
                );
            }
            other => panic!("expected a cannot_verify refusal, got {other:?}"),
        }
    }

    #[test]
    fn an_empty_reviewed_token_is_not_authorization() {
        // The read path refuses before reading; an absent token is not a
        // wildcard.
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let fixture = Fixture::committed();
        match runtime.block_on(async { verify(&fixture.cmd(), fixture.dir.path(), "").await }) {
            Err(MutationFailure::Refused(message)) => {
                assert!(message.contains("missing"), "got {message}");
            }
            other => panic!("expected an empty-token refusal, got {other:?}"),
        }
    }
}
