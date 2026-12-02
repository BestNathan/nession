//! The repository's hosting-relevant identity and physical resource identity,
//! read through [`GitCmd`] inside its authorized execution (#4457).
//!
//! `git.status` already answers the branch and its upstream, but a hosting
//! provider also needs the configured remotes and the repository's Git-native
//! directory identity, and a mutation owner needs to know *which physical*
//! worktree/index/common-dir it is ordering against. A user-visible path is
//! not that identity: two Sandbox executions can both use `/workspace`, and a
//! linked worktree's `.git` is a file pointing into another directory.
//!
//! This module therefore combines two facts in one read:
//!
//! - **execution identity** — the Agent-authorized Session/Pane/execution
//!   generation from [`GitCmd::execution`];
//! - **physical repository identity** — canonical worktree, `git_dir`,
//!   `common_git_dir` and index identity, including device/inode where the
//!   platform exposes them.
//!
//! The shape is deliberately Git-generic. It names remotes, URLs, branch and
//! upstream, and nothing about a hosting provider; URL interpretation belongs
//! to the provider that needs it (`nession-github`).

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use sha2::{Digest, Sha256};

use crate::execution::ExecutionIdentity;
use crate::runtime::cmd::GitCmd;

/// A configured Git remote and both of its URL forms.
///
/// Fetch and push can differ (a fork workflow commonly does), so both are
/// retained. The provider decides which one describes the repository it may
/// read. URLs are stored as Git reported them, which may contain credentials;
/// they are never part of a response, log line or cache key — only the
/// provider's credential-stripped identity is.
#[derive(Clone, PartialEq, Eq)]
pub struct GitRemote {
    pub name: String,
    pub fetch_url: String,
    pub push_url: String,
}

impl std::fmt::Debug for GitRemote {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Git stores the URL as configured, userinfo included. Diagnostics may
        // name the remote and its credential-stripped form, never a token.
        formatter
            .debug_struct("GitRemote")
            .field("name", &self.name)
            .field("fetch_url", &credential_stripped(&self.fetch_url))
            .field("push_url", &credential_stripped(&self.push_url))
            .finish()
    }
}

/// Filesystem identity of one repository path.
///
/// Device/inode are the physical identity; the canonical path is retained for
/// diagnostics and as the fallback on platforms without stable inode identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathIdentity {
    pub path: String,
    #[cfg(unix)]
    pub device: u64,
    #[cfg(unix)]
    pub inode: u64,
}

impl PathIdentity {
    /// Resolve one existing path to its canonical physical identity.
    pub fn from_path(path: &Path) -> Result<Self> {
        let canonical = std::fs::canonicalize(path)
            .with_context(|| format!("resolve repository path {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = std::fs::symlink_metadata(&canonical).with_context(|| {
                format!("read repository path identity {}", canonical.display())
            })?;
            Ok(Self {
                path: canonical.to_string_lossy().to_string(),
                device: metadata.dev(),
                inode: metadata.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {
                path: canonical.to_string_lossy().to_string(),
            })
        }
    }

    fn feed(&self, hasher: &mut Sha256) {
        feed(hasher, "path", self.path.as_bytes());
        #[cfg(unix)]
        {
            feed(hasher, "device", &self.device.to_le_bytes());
            feed(hasher, "inode", &self.inode.to_le_bytes());
        }
    }
}

/// Identity of one repository *file* (the index), cheap enough to read with
/// every context resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryFileIdentity {
    pub path: String,
    #[cfg(unix)]
    pub device: Option<u64>,
    #[cfg(unix)]
    pub inode: Option<u64>,
    #[cfg(unix)]
    pub size: Option<u64>,
    #[cfg(unix)]
    pub modified_nanos: Option<u128>,
}

impl RepositoryFileIdentity {
    /// Read one repository file's cheap identity (missing is a signal, not an
    /// error).
    pub fn read(path: &Path) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            match std::fs::symlink_metadata(path) {
                Ok(metadata) => {
                    let modified_nanos = metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|duration| duration.as_nanos());
                    Self {
                        path: path.to_string_lossy().to_string(),
                        device: Some(metadata.dev()),
                        inode: Some(metadata.ino()),
                        size: Some(metadata.size()),
                        modified_nanos,
                    }
                }
                Err(_) => Self {
                    path: path.to_string_lossy().to_string(),
                    device: None,
                    inode: None,
                    size: None,
                    modified_nanos: None,
                },
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                path: path.to_string_lossy().to_string(),
            }
        }
    }
}

/// The physical repository resource a lock or cache key describes.
///
/// `worktree`/`git_dir`/`common_git_dir` are canonical paths in the executing
/// namespace. Device/inode make the identity survive a path alias; where the
/// platform has no stable identity the canonical path is the fallback. The
/// index file identity is the reviewed-index/path building block (#4458).
///
/// This host-view identity is the **Native** execution's identity. A future
/// in-Sandbox executor must supply identity discovered *inside* the execution
/// before Sandbox mutation support is enabled; until then `GitCmd::bind`
/// refuses Sandbox contexts, so two Sandboxes that both use `/workspace` can
/// never reach this key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryResourceIdentity {
    pub worktree: PathIdentity,
    pub git_dir: PathIdentity,
    pub common_git_dir: PathIdentity,
    pub index: RepositoryFileIdentity,
}

impl RepositoryResourceIdentity {
    /// The physical repository key a mutation lock and replay scope use.
    ///
    /// Two executions that merely share a visible path but resolve to different
    /// physical repositories never share this key. Two Native Sessions on the
    /// same physical repository do share it, which is the intended ordering.
    ///
    /// The index *file* identity is deliberately **not** part of this key: Git
    /// replaces the index (and its inode) on every stage/commit, so a lock key
    /// derived from it would change mid-operation and let two mutations that
    /// computed their keys on either side of a write miss each other. The
    /// worktree/Git directories identify the resource; the index identity is a
    /// reviewed-state fact for the mutation owner (#4458), not an ordering key.
    pub fn lock_key(&self) -> String {
        let mut hasher = Sha256::new();
        feed(&mut hasher, "version", b"nession-git/resource/v1");
        self.worktree.feed(&mut hasher);
        self.git_dir.feed(&mut hasher);
        self.common_git_dir.feed(&mut hasher);
        format!("{:x}", hasher.finalize())
    }
}

/// The repository facts a hosting resolver and mutation owner need, all read
/// from one live working directory inside one authorized execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryContext {
    /// Absolute work-tree root in the execution (the user-visible path).
    pub root: String,
    /// Absolute Git directory, in the execution.
    pub git_dir: String,
    /// Absolute common Git directory (shared by linked worktrees).
    pub common_git_dir: String,
    /// The index file's identity.
    pub index: RepositoryFileIdentity,
    /// HEAD commit, absent on an unborn branch.
    pub head: Option<String>,
    /// Current branch, absent on a detached HEAD.
    pub branch: Option<String>,
    /// Configured upstream as `<remote>/<branch>`, absent when there is none.
    pub upstream: Option<String>,
    /// Configured remotes in `git remote -v` order.
    pub remotes: Vec<GitRemote>,
    /// The bounded execution identity this context was read in.
    pub execution: ExecutionIdentity,
    /// The physical repository identity.
    pub resource: RepositoryResourceIdentity,
}

impl RepositoryContext {
    /// A stable, auth-and-context-scoped cache identity.
    ///
    /// Includes the execution generation (so two Sessions never share a cached
    /// answer merely because they point at the same repository) and the
    /// physical resource identity (so a rebuilt checkout is not mistaken for
    /// the older one). Remote URLs are credential-stripped before hashing;
    /// a token never enters a cache key.
    pub fn cache_identity(&self) -> String {
        let mut hasher = Sha256::new();
        feed(&mut hasher, "version", b"nession-git/context-cache/v1");
        feed(&mut hasher, "execution", self.execution.key().as_bytes());
        feed(&mut hasher, "resource", self.resource.lock_key().as_bytes());
        feed(&mut hasher, "root", self.root.as_bytes());
        feed(
            &mut hasher,
            "head",
            self.head.as_deref().unwrap_or("unborn").as_bytes(),
        );
        feed(
            &mut hasher,
            "branch",
            self.branch.as_deref().unwrap_or("detached").as_bytes(),
        );
        feed(
            &mut hasher,
            "upstream",
            self.upstream.as_deref().unwrap_or("none").as_bytes(),
        );
        for remote in &self.remotes {
            feed(&mut hasher, "remote", remote.name.as_bytes());
            feed(
                &mut hasher,
                "remote-fetch",
                credential_stripped(&remote.fetch_url).as_bytes(),
            );
            feed(
                &mut hasher,
                "remote-push",
                credential_stripped(&remote.push_url).as_bytes(),
            );
        }
        format!("{:x}", hasher.finalize())
    }

    /// The physical resource key a mutation lock uses.
    pub fn lock_key(&self) -> String {
        self.resource.lock_key()
    }
}

/// Directories and physical identities discovered by one `rev-parse`.
///
/// Separate from [`RepositoryContext`] because a mutation lock needs the
/// physical identity without paying for a status scan: the cheap probe is one
/// `rev-parse` plus metadata, and it is the same code [`read`] uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryDirectories {
    pub root: PathBuf,
    pub git_dir: PathBuf,
    pub common_git_dir: PathBuf,
    pub resource: RepositoryResourceIdentity,
}

/// Resolve the worktree, Git directories and physical resource identity.
///
/// `Ok(None)` is the "not a work tree" answer, including a bare repository.
pub async fn probe_directories(cmd: &GitCmd) -> Result<Option<RepositoryDirectories>> {
    let Some(root) = cmd.resolve_root().await? else {
        return Ok(None);
    };
    let directories = cmd
        .run(
            &["rev-parse", "--absolute-git-dir", "--git-common-dir"],
            8192,
        )
        .await
        .context("resolving the repository directories")?;
    let directory_output = directories.stdout_string();
    let mut lines = directory_output.lines();
    let git_dir = lines
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .context("git rev-parse did not report an absolute git directory")?;
    let common_git_dir = lines
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .context("git rev-parse did not report a common git directory")?;

    let git_dir_path = PathBuf::from(git_dir);
    // `--git-common-dir` is relative to the working directory on Git versions
    // that predate `--path-format=absolute`; resolve it ourselves so the
    // context does not depend on a newer Git than the rest of the capability.
    let common_git_dir_path = PathBuf::from(common_git_dir);
    let common_dir_path = if common_git_dir_path.is_absolute() {
        common_git_dir_path
    } else {
        cmd.workdir().join(common_git_dir_path)
    };
    let worktree_identity = PathIdentity::from_path(&root)?;
    let git_dir_identity = PathIdentity::from_path(&git_dir_path)?;
    let common_dir_identity = PathIdentity::from_path(&common_dir_path)?;
    let resource = RepositoryResourceIdentity {
        worktree: worktree_identity,
        git_dir: git_dir_identity,
        common_git_dir: common_dir_identity,
        index: RepositoryFileIdentity::read(&git_dir_path.join("index")),
    };
    Ok(Some(RepositoryDirectories {
        root,
        git_dir: git_dir_path,
        common_git_dir: common_dir_path,
        resource,
    }))
}

/// Read the repository context for `cmd`'s bound execution.
///
/// `Ok(None)` is the "not a work tree" answer (including a bare repository),
/// distinct from a failed read.
///
/// The identity path is status-free (#4456): `probe_directories` supplies the
/// physical resource identity, `symbolic-ref -q HEAD` supplies the branch
/// (including an unborn branch, which `rev-parse` cannot resolve),
/// `for-each-ref` supplies the configured upstream,
/// `rev-parse --verify HEAD^{commit}` supplies the HEAD object and
/// `remote -v` supplies the remotes. None of these scans the working tree, so
/// resolving which GitHub repository a Session addresses does not pay for a
/// full `git status`.
pub async fn read(cmd: &GitCmd) -> Result<Option<RepositoryContext>> {
    let Some(execution) = cmd.execution() else {
        anyhow::bail!(
            "repository context requires a GitCmd bound to an authorized execution; \
             call GitCmd::bind"
        );
    };
    let Some(directories) = probe_directories(cmd).await? else {
        return Ok(None);
    };
    // Status paths and mutation paths are root-relative; rebind once so this
    // read and the mutation path agree on the root.
    let cmd = cmd.with_workdir(&directories.root);

    // `symbolic-ref -q` reads HEAD's symref even when the branch has no commit
    // yet, which `rev-parse --symbolic-full-name HEAD` cannot: an unborn HEAD
    // is an ambiguous revision. Detached HEAD exits non-zero quietly, so the
    // absence of a symref is the whole detached distinction. This is a ref
    // read, not a worktree scan.
    let branch = match cmd.run(&["symbolic-ref", "-q", "HEAD"], 4096).await {
        Ok(out) => {
            let refname = out.stdout_string().trim().to_string();
            refname
                .strip_prefix("refs/heads/")
                .map(str::to_string)
                .filter(|branch| !branch.is_empty())
        }
        // `symbolic-ref -q` exits 1 for a detached HEAD: that is an answer,
        // not a failed read. Any other failure still propagates.
        Err(err) if is_detached_head(&err) => None,
        Err(err) => return Err(err),
    };
    let upstream = match branch.as_deref() {
        Some(branch) => read_upstream(&cmd, branch).await?,
        None => None,
    };
    // An unborn branch has no commit; that is the expected failure here. The
    // branch identity above still answers, and no mutation precondition uses
    // this field.
    let head = match cmd
        .run(&["rev-parse", "--verify", "HEAD^{commit}"], 4096)
        .await
    {
        Ok(out) => {
            let oid = out.stdout_string().trim().to_string();
            if oid.is_empty() {
                None
            } else {
                Some(oid)
            }
        }
        Err(_) => None,
    };

    let remotes_out = cmd.run(&["remote", "-v"], 64 * 1024).await?;
    let remotes = parse_remotes(&remotes_out.stdout_string());

    Ok(Some(RepositoryContext {
        root: directories.resource.worktree.path.clone(),
        git_dir: directories.resource.git_dir.path.clone(),
        common_git_dir: directories.resource.common_git_dir.path.clone(),
        index: directories.resource.index.clone(),
        head,
        branch,
        upstream,
        remotes,
        execution: execution.identity(),
        resource: directories.resource,
    }))
}

/// Whether a failed `symbolic-ref -q HEAD` is the detached-HEAD answer.
///
/// `-q` exits 1 for a detached HEAD. The exact status token is required: a
/// substring match on `"exit status: 1"` would also match git's usual fatal
/// code 128 (`"exit status: 128"`), turning a failed repository read into a
/// valid "detached" identity.
fn is_detached_head(error: &anyhow::Error) -> bool {
    error.to_string().contains("(exit status: 1):")
}

/// The configured upstream of one local branch, as a bounded ref query.
///
/// The returned refname is compared in full, so a tag that shares the branch
/// name cannot hide a configured upstream (#4456).
async fn read_upstream(cmd: &GitCmd, branch: &str) -> Result<Option<String>> {
    let reference = format!("refs/heads/{branch}");
    let out = cmd
        .run(
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)%09%(upstream:short)",
                &reference,
            ],
            4096,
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

/// Remove userinfo, query and fragment from a remote URL before it
/// participates in a key or a redacted diagnostic.
///
/// `https://user:token@host/path?access_token=secret` →
/// `https://host/path`; the scp-like `user@host:path` → `host:path`. Query
/// parameters are dropped because tokens commonly ride there (`?access_token=`,
/// `#token`), and the remaining host/path is the identity a key needs. A value
/// that cannot be recognised is returned unchanged.
fn credential_stripped(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or(url);
    if let Some(scheme_end) = url.find("://") {
        let authority_start = scheme_end + 3;
        let authority_end = url[authority_start..]
            .find('/')
            .map(|offset| authority_start + offset)
            .unwrap_or(url.len());
        let authority = &url[authority_start..authority_end];
        if let Some(userinfo_end) = authority.rfind('@') {
            let mut stripped = String::new();
            stripped.push_str(&url[..authority_start]);
            stripped.push_str(&authority[userinfo_end + 1..]);
            stripped.push_str(&url[authority_end..]);
            return stripped;
        }
        return url.to_string();
    }
    // scp-like: the user, if any, is before the first `@` that precedes the
    // colon separating host from path.
    if let Some(colon) = url.find(':') {
        let authority = &url[..colon];
        if let Some(at) = authority.rfind('@') {
            return format!("{}{}", &authority[at + 1..], &url[colon..]);
        }
    }
    url.to_string()
}

fn feed(hasher: &mut Sha256, label: &str, value: &[u8]) {
    hasher.update(label.as_bytes());
    hasher.update([0u8]);
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value);
    hasher.update([0u8]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::{
        ExecutionBackend, ExecutionToolchain, SessionExecution, ToolchainSource,
    };
    use std::collections::BTreeMap;

    pub(crate) fn native_execution(workdir: &Path, session: &str) -> SessionExecution {
        SessionExecution::new(
            session,
            "instance-1",
            "%1",
            Some(1234),
            ExecutionBackend::Native,
            workdir,
            BTreeMap::new(),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        )
    }

    fn git(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]);
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        git(dir.path(), &["add", "a.txt"]);
        git(dir.path(), &["commit", "-q", "-m", "initial"]);
        dir
    }

    #[tokio::test]
    async fn reads_branch_upstream_remotes_and_identity_from_a_real_repository() {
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
        let execution = native_execution(dir.path(), "agent1:s");
        let cmd = GitCmd::bind(execution, "git").unwrap();
        let context = read(&cmd).await.unwrap().unwrap();
        assert_eq!(context.branch.as_deref(), Some("feature/x"));
        assert_eq!(context.upstream, None);
        assert_eq!(context.remotes.len(), 2);
        assert_eq!(context.remotes[0].name, "origin");
        assert_eq!(
            context.remotes[0].fetch_url,
            "https://github.com/acme/repo.git"
        );
        assert!(context.head.is_some());
        assert_eq!(context.execution.session_id, "agent1:s");
        assert!(context.git_dir.ends_with(".git"));
        assert_eq!(context.git_dir, context.common_git_dir);
        assert_eq!(context.root, context.resource.worktree.path);
    }

    /// Only the real detached-HEAD exit (status 1) is an answer; a fatal
    /// status such as 128 must stay a failed read.
    #[test]
    fn only_exit_status_one_is_a_detached_head_answer() {
        let detached = anyhow::anyhow!("`git symbolic-ref -q HEAD` failed (exit status: 1): ");
        assert!(is_detached_head(&detached));
        let fatal = anyhow::anyhow!(
            "`git symbolic-ref -q HEAD` failed (exit status: 128): fatal: bad object HEAD"
        );
        assert!(!is_detached_head(&fatal));
        let missing = anyhow::anyhow!("failed to spawn `git symbolic-ref -q HEAD`");
        assert!(!is_detached_head(&missing));
    }

    #[tokio::test]
    async fn a_detached_head_answers_no_branch_but_keeps_the_head_object() {
        let dir = repository();
        git(dir.path(), &["checkout", "-q", "--detach"]);
        let execution = native_execution(dir.path(), "agent1:s");
        let cmd = GitCmd::bind(execution, "git").unwrap();
        let context = read(&cmd).await.unwrap().unwrap();
        assert_eq!(context.branch, None);
        assert!(context.head.is_some());
    }

    #[tokio::test]
    async fn discovers_the_worktree_root_from_a_nested_cwd() {
        let dir = repository();
        let nested = dir.path().join("src/deep");
        std::fs::create_dir_all(&nested).unwrap();
        let execution = native_execution(&nested, "agent1:s");
        let cmd = GitCmd::bind(execution, "git").unwrap();
        let context = read(&cmd).await.unwrap().unwrap();
        assert_eq!(
            std::fs::canonicalize(&context.root).unwrap(),
            std::fs::canonicalize(dir.path()).unwrap()
        );
    }

    #[tokio::test]
    async fn linked_worktrees_expose_a_distinct_git_dir_and_a_shared_common_dir() {
        let main = repository();
        let linked_root = tempfile::tempdir().unwrap();
        let linked = linked_root.path().join("worktree");
        git(
            main.path(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "linked",
                linked.to_str().unwrap(),
            ],
        );
        let execution = native_execution(&linked, "agent1:s");
        let cmd = GitCmd::bind(execution, "git").unwrap();
        let context = read(&cmd).await.unwrap().unwrap();
        assert_eq!(
            std::fs::canonicalize(&context.root).unwrap(),
            std::fs::canonicalize(&linked).unwrap()
        );
        assert_ne!(context.git_dir, context.common_git_dir);
        assert_eq!(
            std::fs::canonicalize(&context.common_git_dir).unwrap(),
            std::fs::canonicalize(main.path().join(".git")).unwrap()
        );
        assert!(context.index.path.ends_with("index"));
    }

    #[tokio::test]
    async fn outside_a_repository_and_bare_repositories_are_answers_not_errors() {
        let outside = tempfile::tempdir().unwrap();
        let execution = native_execution(outside.path(), "agent1:s");
        let cmd = GitCmd::bind(execution, "git").unwrap();
        assert_eq!(read(&cmd).await.unwrap(), None);

        let bare = tempfile::tempdir().unwrap();
        git(bare.path(), &["init", "-q", "--bare"]);
        let execution = native_execution(bare.path(), "agent1:s");
        let cmd = GitCmd::bind(execution, "git").unwrap();
        assert_eq!(read(&cmd).await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_context_requires_a_bound_execution() {
        let dir = repository();
        let cmd = GitCmd::new("git", dir.path());
        let error = read(&cmd).await.unwrap_err().to_string();
        assert!(error.contains("GitCmd::bind"), "{error}");
    }

    #[test]
    fn credential_bearing_urls_are_stripped_before_keying() {
        assert_eq!(
            credential_stripped("https://user:token@github.com/o/r.git"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            credential_stripped("git@github.com:o/r.git"),
            "github.com:o/r.git"
        );
        assert_eq!(
            credential_stripped("https://github.com/o/r.git"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            credential_stripped("https://github.com/o/r.git?access_token=SECRET"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            credential_stripped("https://user:token@github.com/o/r.git#SECRET"),
            "https://github.com/o/r.git"
        );
    }

    #[test]
    fn debug_output_redacts_credentials_in_remote_urls() {
        let remote = GitRemote {
            name: "origin".to_string(),
            fetch_url: "https://user:secret-token@github.com/o/r.git?access_token=query-secret"
                .to_string(),
            push_url: "git@github.com:o/r.git".to_string(),
        };
        let debug = format!("{remote:?}");
        assert!(debug.contains("origin"));
        assert!(!debug.contains("secret-token"));
        assert!(!debug.contains("query-secret"));
        assert!(!debug.contains("user:"));
    }

    #[test]
    fn same_path_with_different_physical_identity_does_not_share_a_lock_key() {
        let first = RepositoryContext {
            root: "/workspace".to_string(),
            git_dir: "/workspace/.git".to_string(),
            common_git_dir: "/workspace/.git".to_string(),
            index: RepositoryFileIdentity::read(Path::new("/nonexistent/index")),
            head: None,
            branch: Some("main".to_string()),
            upstream: None,
            remotes: Vec::new(),
            execution: native_execution(Path::new("/workspace"), "agent1:s").identity(),
            resource: RepositoryResourceIdentity {
                worktree: path_identity("/workspace", 1, 1),
                git_dir: path_identity("/workspace/.git", 1, 2),
                common_git_dir: path_identity("/workspace/.git", 1, 2),
                index: RepositoryFileIdentity::read(Path::new("/nonexistent/index")),
            },
        };
        let second = RepositoryContext {
            resource: RepositoryResourceIdentity {
                worktree: path_identity("/workspace", 2, 1),
                git_dir: path_identity("/workspace/.git", 2, 2),
                common_git_dir: path_identity("/workspace/.git", 2, 2),
                index: RepositoryFileIdentity::read(Path::new("/nonexistent/index")),
            },
            ..first.clone()
        };
        assert_ne!(first.lock_key(), second.lock_key());
        assert_ne!(first.cache_identity(), second.cache_identity());
    }

    #[test]
    fn an_index_write_does_not_change_the_lock_key() {
        // Git replaces the index file on every stage/commit. If the lock key
        // tracked that file's identity, two mutations that computed their keys
        // on either side of a write would never serialize against each other.
        let dir = tempfile::tempdir().unwrap();
        let first_index = dir.path().join("index-one");
        let second_index = dir.path().join("index-two");
        std::fs::write(&first_index, "a").unwrap();
        std::fs::write(&second_index, "a longer index").unwrap();
        let base = RepositoryResourceIdentity {
            worktree: path_identity("/workspace", 1, 1),
            git_dir: path_identity("/workspace/.git", 1, 2),
            common_git_dir: path_identity("/workspace/.git", 1, 2),
            index: RepositoryFileIdentity::read(&first_index),
        };
        let changed = RepositoryResourceIdentity {
            index: RepositoryFileIdentity::read(&second_index),
            ..base.clone()
        };
        assert_ne!(base.index, changed.index);
        assert_eq!(base.lock_key(), changed.lock_key());
    }

    #[test]
    fn same_physical_repository_shares_the_lock_key_across_executions() {
        let resource = RepositoryResourceIdentity {
            worktree: path_identity("/workspace", 1, 1),
            git_dir: path_identity("/workspace/.git", 1, 2),
            common_git_dir: path_identity("/workspace/.git", 1, 2),
            index: RepositoryFileIdentity::read(Path::new("/nonexistent/index")),
        };
        let base = RepositoryContext {
            root: "/workspace".to_string(),
            git_dir: "/workspace/.git".to_string(),
            common_git_dir: "/workspace/.git".to_string(),
            index: RepositoryFileIdentity::read(Path::new("/nonexistent/index")),
            head: None,
            branch: Some("main".to_string()),
            upstream: None,
            remotes: Vec::new(),
            execution: native_execution(Path::new("/workspace"), "agent1:one").identity(),
            resource,
        };
        let other = RepositoryContext {
            execution: native_execution(Path::new("/workspace"), "agent1:two").identity(),
            ..base.clone()
        };
        assert_eq!(base.lock_key(), other.lock_key());
        assert_ne!(base.cache_identity(), other.cache_identity());
    }

    fn path_identity(path: &str, device: u64, inode: u64) -> PathIdentity {
        #[cfg(unix)]
        {
            PathIdentity {
                path: path.to_string(),
                device,
                inode,
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (device, inode);
            PathIdentity {
                path: path.to_string(),
            }
        }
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
}
