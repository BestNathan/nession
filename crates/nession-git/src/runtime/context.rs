//! The repository's hosting-relevant identity, read through [`GitCmd`].
//!
//! `git.status` already answers the branch and its upstream, but a hosting
//! provider needs those facts plus the configured remotes: which remote a
//! branch follows decides *which* GitHub repository the Session is working
//! with. This module composes them from bounded Git-native queries, so a
//! GitHub identity read never scans the working tree (#4456).
//!
//! ```text
//! root       rev-parse --show-toplevel
//! branch     branch --show-current          (empty on a detached HEAD)
//! upstream   for-each-ref refs/heads/<b>    (empty when none is configured)
//! remotes    remote -v
//! ```
//!
//! None of these is a worktree scan, and none is an arbitrary command surface:
//! the branch name comes from Git itself and is embedded in one ref path.
//!
//! The shape is deliberately Git-generic. It names remotes, URLs, branch and
//! upstream, and nothing about a hosting provider; URL interpretation belongs
//! to the provider that needs it (`nession-github`).

use anyhow::Result;

use crate::runtime::cmd::GitCmd;
use crate::runtime::security::MAX_LINE_BYTES;

const MAX_REMOTES_BYTES: usize = 64 * 1024;

/// A configured Git remote and both of its URL forms.
///
/// Fetch and push can differ (a fork workflow commonly does), so both are
/// retained. The provider decides which one describes the repository it may
/// read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRemote {
    pub name: String,
    pub fetch_url: String,
    pub push_url: String,
}

/// The repository facts a hosting resolver needs, all read from one live
/// working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryContext {
    /// Absolute work-tree root.
    pub root: String,
    /// Current branch, absent on a detached HEAD.
    pub branch: Option<String>,
    /// Configured upstream as `<remote>/<branch>`, absent when there is none.
    pub upstream: Option<String>,
    /// Configured remotes in `git remote -v` order.
    pub remotes: Vec<GitRemote>,
}

/// Read the repository context for `cmd`'s working directory.
///
/// `Ok(None)` is the "not a repository" answer, distinct from a failed read:
/// the caller can say so without confusing it with a missing git or a
/// permission error.
pub async fn read(cmd: &GitCmd) -> Result<Option<RepositoryContext>> {
    let Some(root) = cmd.resolve_root().await? else {
        return Ok(None);
    };

    // `branch --show-current` is a ref read: it answers the branch name on a
    // normal or unborn branch, and an empty string on a detached HEAD. It does
    // not look at the index or the worktree, unlike the status scan this
    // replaces.
    let branch_out = cmd
        .run(&["branch", "--show-current"], MAX_LINE_BYTES)
        .await?;
    let branch = branch_out.stdout_string().trim().to_string();
    let branch = if branch.is_empty() {
        None
    } else {
        Some(branch)
    };

    let upstream = match branch.as_deref() {
        Some(branch) => read_upstream(cmd, branch).await?,
        None => None,
    };

    let remotes_out = cmd.run(&["remote", "-v"], MAX_REMOTES_BYTES).await?;
    let remotes = parse_remotes(&remotes_out.stdout_string());

    Ok(Some(RepositoryContext {
        root: root.to_string_lossy().to_string(),
        branch,
        upstream,
        remotes,
    }))
}

/// The configured upstream of one local branch, through a bounded ref query.
///
/// `for-each-ref` with an exact ref path answers empty when the branch exists
/// without an upstream and exits successfully either way. The returned line is
/// verified against the requested branch name, so a prefix-matched neighbouring
/// ref can never be mistaken for it.
async fn read_upstream(cmd: &GitCmd, branch: &str) -> Result<Option<String>> {
    let reference = format!("refs/heads/{branch}");
    let out = cmd
        .run(
            &[
                "for-each-ref",
                "--count=1",
                // Full refnames: with a tag sharing the branch name, the short
                // spelling can be `heads/foo`, and comparing it to `foo` would
                // silently drop a real upstream (#4456 review).
                "--format=%(refname)%09%(upstream:short)",
                &reference,
            ],
            MAX_LINE_BYTES,
        )
        .await?;
    let text = out.stdout_string();
    let Some((name, upstream)) = text.trim_end().split_once('\t') else {
        return Ok(None);
    };
    if name != reference || upstream.is_empty() {
        return Ok(None);
    }
    Ok(Some(upstream.to_string()))
}

/// Parse `git remote -v`.
///
/// Lines are `<name>\t<url> (fetch|push)`. Duplicate names are one remote with
/// both URL forms; a remote configured only for one direction keeps the other
/// empty rather than inventing a value.
pub fn parse_remotes(text: &str) -> Vec<GitRemote> {
    let mut remotes: Vec<GitRemote> = Vec::new();
    for line in text.lines() {
        let mut fields = line.splitn(2, '\t');
        let Some(name) = fields.next().filter(|name| !name.is_empty()) else {
            continue;
        };
        let Some(rest) = fields.next() else {
            continue;
        };
        let (url, kind) = if let Some(url) = rest.strip_suffix(" (fetch)") {
            (url, "fetch")
        } else if let Some(url) = rest.strip_suffix(" (push)") {
            (url, "push")
        } else {
            continue;
        };
        if url.is_empty() {
            continue;
        }
        match remotes.iter_mut().find(|remote| remote.name == name) {
            Some(remote) if kind == "fetch" => remote.fetch_url = url.to_string(),
            Some(remote) => remote.push_url = url.to_string(),
            None => remotes.push(GitRemote {
                name: name.to_string(),
                fetch_url: if kind == "fetch" {
                    url.to_string()
                } else {
                    String::new()
                },
                push_url: if kind == "push" {
                    url.to_string()
                } else {
                    String::new()
                },
            }),
        }
    }
    remotes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(root: &std::path::Path, args: &[&str]) {
        let mut command = std::process::Command::new("git");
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

    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        git(dir.path(), &["config", "user.name", "Nession Test"]);
        git(dir.path(), &["config", "user.email", "test@example.com"]);
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git(dir.path(), &["add", "a.txt"]);
        git(dir.path(), &["commit", "-qm", "initial"]);
        dir
    }

    #[test]
    fn merges_fetch_and_push_urls_by_remote_name() {
        let remotes = parse_remotes(
            "origin\thttps://github.com/o/r.git (fetch)\n\
             origin\tgit@github.com:o/r.git (push)\n\
             upstream\thttps://github.com/u/r.git (fetch)\n",
        );
        assert_eq!(
            remotes,
            vec![
                GitRemote {
                    name: "origin".into(),
                    fetch_url: "https://github.com/o/r.git".into(),
                    push_url: "git@github.com:o/r.git".into(),
                },
                GitRemote {
                    name: "upstream".into(),
                    fetch_url: "https://github.com/u/r.git".into(),
                    push_url: String::new(),
                },
            ]
        );
    }

    #[test]
    fn ignores_malformed_lines_rather_than_inventing_a_url() {
        assert!(parse_remotes("origin\nnot-a-remote line\n\t(url) (fetch)\n").is_empty());
    }

    #[tokio::test]
    async fn reads_branch_upstream_and_remotes_from_a_real_repository() {
        let dir = repository();
        git(
            dir.path(),
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/repo.git",
            ],
        );
        git(
            dir.path(),
            &[
                "remote",
                "add",
                "upstream",
                "git@github.com:upstream/repo.git",
            ],
        );
        git(dir.path(), &["checkout", "-q", "-b", "feature/x"]);
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/feature/x", "HEAD"],
        );
        git(
            dir.path(),
            &["branch", "--set-upstream-to=origin/feature/x", "feature/x"],
        );

        let context = read(&GitCmd::new("git", dir.path()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(context.branch.as_deref(), Some("feature/x"));
        assert_eq!(context.upstream.as_deref(), Some("origin/feature/x"));
        assert_eq!(context.remotes.len(), 2);
        assert_eq!(context.remotes[0].name, "origin");
        assert_eq!(
            context.remotes[0].fetch_url,
            "https://github.com/acme/repo.git"
        );
    }

    #[tokio::test]
    async fn a_branch_without_an_upstream_answers_none() {
        let dir = repository();
        let context = read(&GitCmd::new("git", dir.path()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(context.branch.as_deref(), Some("main"));
        assert_eq!(context.upstream, None);
    }

    #[tokio::test]
    async fn a_same_named_tag_does_not_hide_the_upstream() {
        let dir = repository();
        git(
            dir.path(),
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/repo.git",
            ],
        );
        git(dir.path(), &["checkout", "-q", "-b", "foo"]);
        git(dir.path(), &["tag", "foo"]);
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/foo", "HEAD"],
        );
        git(
            dir.path(),
            &["branch", "--set-upstream-to=origin/foo", "foo"],
        );

        let context = read(&GitCmd::new("git", dir.path()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(context.branch.as_deref(), Some("foo"));
        assert_eq!(
            context.upstream.as_deref(),
            Some("origin/foo"),
            "a same-named tag must not be mistaken for the branch"
        );
    }

    #[tokio::test]
    async fn a_detached_head_has_no_branch_and_no_upstream() {
        let dir = repository();
        git(dir.path(), &["checkout", "-q", "--detach"]);
        let context = read(&GitCmd::new("git", dir.path()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(context.branch, None);
        assert_eq!(context.upstream, None);
    }

    #[tokio::test]
    async fn an_unborn_branch_still_has_an_identity() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        let context = read(&GitCmd::new("git", dir.path()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(context.branch.as_deref(), Some("main"));
        assert_eq!(context.upstream, None);
    }

    #[tokio::test]
    async fn outside_a_repository_is_an_answer_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(&GitCmd::new("git", dir.path())).await.unwrap(), None);
    }
}
