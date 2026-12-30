//! Agent-owned Project Location observation and Git Worktree isolation (#5787).
//!
//! Enforces every non-negotiable owner invariant:
//! - Default managed worktree root lives **outside** the repository at
//!   `~/.nession/worktrees/<location_id>/<slug>` (customizable via
//!   `checkout_policy.worktree_base_dir`).
//! - `fetch_before_worktree` fails closed when `git fetch` fails — never forks
//!   a stale base silently.
//! - Non-Git locations refuse worktree creation.
//! - 4-gate safe removal refuses `direct`, `attached_existing`, and
//!   `external_discovered`, and for `nession_managed` requires ALL 4 gates:
//!   1. `active_sibling_session_count == 0` (`retained_active_sibling`)
//!   2. clean `git status --porcelain` (`retained_dirty`)
//!   3. no unpushed/unmerged orphan commits (`retained_unpushed`)
//!   4. canonical path strictly inside authorized `worktree_base_dir` with no
//!      symlink escape (`path_escape`)
//! - On clean removal, invokes `WorkspaceTrustRegistry::untrust_all` with
//!   `is_linked_worktree = true`.
//! - Managed Location observation NEVER exposes a physical host cache path.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use nession_protocol::contracts::project::v1::{
    validate_checkout_policy, validate_worktree_branch, validate_worktree_slug,
    AgentLocationObservePayload, AgentLocationWorktreeCreatePayload,
    AgentLocationWorktreeListPayload, AgentLocationWorktreeRemovePayload, LocationAvailability,
    LocationCheckoutPolicy, LocationGitTopology, LocationKind, LocationManagedTelemetry,
    ObservedWorktree, ProjectLocationObservation, WorktreeOwnership, WorktreeRemovalStatus,
};
use nession_protocol::contracts::workspace::v1::AgentWorkspaceStatus;
use tokio::process::Command;

use crate::workspace_manager::{WorkspaceManager, WorkspaceStatus};
use crate::workspace_trust::WorkspaceTrustRegistry;

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Resolve the default external worktree base directory for `location_id`.
pub fn default_worktree_base_dir(location_id: &str) -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set; cannot derive default worktree root".to_string())?;
    Ok(home.join(".nession").join("worktrees").join(location_id))
}

/// Resolve the effective authorized `worktree_base_dir` for one Location.
pub fn resolve_worktree_base_dir(
    location_id: &str,
    repo_root: &Path,
    policy: &LocationCheckoutPolicy,
) -> Result<PathBuf, String> {
    let policy = validate_checkout_policy(policy).map_err(|e| e.message())?;
    match policy.worktree_base_dir {
        None => default_worktree_base_dir(location_id),
        Some(raw) => {
            let expanded = if let Some(rest) = raw.strip_prefix("~/") {
                let home = std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
                    .ok_or_else(|| {
                        "HOME is not set; cannot expand `~/` in worktree_base_dir".to_string()
                    })?;
                home.join(rest)
            } else {
                let p = PathBuf::from(&raw);
                if p.is_absolute() {
                    p
                } else {
                    repo_root.join(p)
                }
            };
            if expanded
                .components()
                .any(|c| matches!(c, Component::ParentDir))
            {
                return Err("worktree_base_dir must not contain '..'".to_string());
            }
            Ok(expanded)
        }
    }
}

/// Derive a safe directory slug from an explicit slug or branch name.
pub fn derive_slug(requested: Option<&str>, branch: &str) -> Result<String, String> {
    if let Some(raw) = requested {
        return validate_worktree_slug(raw).map_err(|e| e.message());
    }
    let sanitized: String = branch
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches(['-', '.']);
    let candidate = if trimmed.is_empty() {
        "session"
    } else if trimmed.len() > 80 {
        &trimmed[..80]
    } else {
        trimmed
    };
    validate_worktree_slug(candidate).map_err(|e| e.message())
}

async fn run_git(cwd: &Path, args: &[&str]) -> Result<(bool, String, String), String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| format!("failed to run git {}: {e}", args.join(" ")))?;
    let stdout = String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string();
    let stderr = String::from_utf8_lossy(&output.stderr)
        .trim_end()
        .to_string();
    Ok((output.status.success(), stdout, stderr))
}

/// Resolve canonical `repo_root` and `common_dir` if `path` is inside a Git repo.
pub async fn probe_git_identity(path: &Path) -> Result<Option<(PathBuf, PathBuf)>, String> {
    let (ok_top, top, _) = run_git(path, &["rev-parse", "--show-toplevel"]).await?;
    if !ok_top || top.is_empty() {
        return Ok(None);
    }
    let (ok_common, common, _) = run_git(path, &["rev-parse", "--git-common-dir"]).await?;
    if !ok_common || common.is_empty() {
        return Ok(None);
    }
    let top_path = fs::canonicalize(top.trim()).unwrap_or_else(|_| PathBuf::from(top.trim()));
    let common_raw = PathBuf::from(common.trim());
    let common_joined = if common_raw.is_absolute() {
        common_raw
    } else {
        path.join(common_raw)
    };
    let common_path = fs::canonicalize(&common_joined).unwrap_or(common_joined);
    Ok(Some((top_path, common_path)))
}

async fn is_worktree_dirty(path: &Path) -> bool {
    match run_git(path, &["status", "--porcelain"]).await {
        Ok((true, stdout, _)) => !stdout.is_empty(),
        _ => true, // Fail conservative when status cannot be read.
    }
}

async fn is_worktree_unpushed(path: &Path, base_sha: Option<&str>) -> bool {
    let (ok_head, head, _) = match run_git(path, &["rev-parse", "HEAD"]).await {
        Ok(res) => res,
        Err(_) => return true,
    };
    if !ok_head || head.is_empty() {
        return true;
    }
    if let Some(base) = base_sha {
        if head.eq_ignore_ascii_case(base.trim()) {
            return false;
        }
    }
    // Check upstream tracking branch if configured.
    if let Ok((true, _, _)) = run_git(path, &["merge-base", "--is-ancestor", &head, "@{u}"]).await {
        return false;
    }
    // Check any remote-tracking branch containing HEAD.
    if let Ok((true, refs, _)) =
        run_git(path, &["for-each-ref", "--contains", &head, "refs/remotes"]).await
    {
        if !refs.trim().is_empty() {
            return false;
        }
    }
    true
}

fn classify_ownership(
    wt_canonical: &Path,
    repo_root: &Path,
    base_canonical: Option<&Path>,
) -> WorktreeOwnership {
    if let Some(base) = base_canonical {
        if wt_canonical.starts_with(base) && wt_canonical != base && wt_canonical != repo_root {
            return WorktreeOwnership::NessionManaged;
        }
    }
    WorktreeOwnership::ExternalDiscovered
}

fn canonicalize_if_exists(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok()
}

/// Strictly verify `target` lies inside `base_dir` without symlink escape.
/// Works even when `target` has already been verified to exist.
pub fn is_strictly_inside_base(target: &Path, base_dir: &Path, repo_root: &Path) -> bool {
    if target
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return false;
    }
    let Ok(canonical_base) = fs::canonicalize(base_dir) else {
        return false;
    };
    let Ok(canonical_target) = fs::canonicalize(target) else {
        return false;
    };
    if !canonical_target.starts_with(&canonical_base) || canonical_target == canonical_base {
        return false;
    }
    let canonical_repo = fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
    if canonical_target == canonical_repo {
        return false;
    }
    true
}

/// Parse `git worktree list --porcelain` and enrich with dirty/unpushed/ownership.
async fn list_observed_worktrees(
    location_id: &str,
    repo_root: &Path,
    policy: &LocationCheckoutPolicy,
) -> Result<Vec<ObservedWorktree>, String> {
    let (ok, stdout, stderr) = run_git(repo_root, &["worktree", "list", "--porcelain"]).await?;
    if !ok {
        return Err(format!("git worktree list failed: {stderr}"));
    }
    let base_dir = resolve_worktree_base_dir(location_id, repo_root, policy).ok();
    let base_canonical = base_dir.as_deref().and_then(canonicalize_if_exists);

    let mut raw: Vec<ObservedWorktree> = Vec::new();
    for line in stdout.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        let (key, value) = match line.split_once(' ') {
            Some((k, v)) => (k, v),
            None => (line, ""),
        };
        match key {
            "worktree" => {
                raw.push(ObservedWorktree {
                    worktree_id: value.to_string(),
                    path: value.to_string(),
                    branch: None,
                    head_sha: None,
                    detached: false,
                    bare: false,
                    locked: None,
                    prunable: None,
                    dirty: false,
                    unpushed: false,
                    ownership: WorktreeOwnership::ExternalDiscovered,
                    bound_session_ids: Vec::new(),
                });
            }
            _ => {
                let Some(entry) = raw.last_mut() else {
                    continue;
                };
                match key {
                    "HEAD" => entry.head_sha = Some(value.to_string()),
                    "branch" => {
                        entry.branch = Some(
                            value
                                .strip_prefix("refs/heads/")
                                .unwrap_or(value)
                                .to_string(),
                        );
                    }
                    "detached" => entry.detached = true,
                    "bare" => entry.bare = true,
                    "locked" => entry.locked = Some(value.to_string()),
                    "prunable" => entry.prunable = Some(value.to_string()),
                    _ => {}
                }
            }
        }
    }

    let canonical_repo = fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
    for entry in &mut raw {
        let wt_path = PathBuf::from(&entry.path);
        let wt_canonical = fs::canonicalize(&wt_path).unwrap_or_else(|_| wt_path.clone());
        entry.path = wt_canonical.to_string_lossy().into_owned();
        entry.worktree_id = entry.path.clone();
        entry.ownership =
            classify_ownership(&wt_canonical, &canonical_repo, base_canonical.as_deref());
        if !entry.bare && entry.prunable.is_none() && wt_canonical.is_dir() {
            entry.dirty = is_worktree_dirty(&wt_canonical).await;
            entry.unpushed = is_worktree_unpushed(&wt_canonical, None).await;
        }
    }
    Ok(raw)
}

/// Handle `agent.location.observe`.
pub async fn observe_location(
    payload: &AgentLocationObservePayload,
    workspace_manager: Option<&WorkspaceManager>,
) -> ProjectLocationObservation {
    let observed_at = unix_now();
    match &payload.kind {
        LocationKind::Existing { path, .. } => {
            let p = Path::new(path);
            let meta = match fs::metadata(p) {
                Ok(m) => m,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return ProjectLocationObservation {
                        location_id: payload.location_id.clone(),
                        availability: LocationAvailability::Missing,
                        detail: Some(format!("directory `{path}` does not exist")),
                        git: None,
                        managed: None,
                        observed_at,
                    };
                }
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                    return ProjectLocationObservation {
                        location_id: payload.location_id.clone(),
                        availability: LocationAvailability::PermissionDenied,
                        detail: Some(format!("permission denied reading `{path}`")),
                        git: None,
                        managed: None,
                        observed_at,
                    };
                }
                Err(err) => {
                    return ProjectLocationObservation {
                        location_id: payload.location_id.clone(),
                        availability: LocationAvailability::Missing,
                        detail: Some(err.to_string()),
                        git: None,
                        managed: None,
                        observed_at,
                    };
                }
            };
            if !meta.is_dir() {
                return ProjectLocationObservation {
                    location_id: payload.location_id.clone(),
                    availability: LocationAvailability::NotADirectory,
                    detail: Some(format!("`{path}` is not a directory")),
                    git: None,
                    managed: None,
                    observed_at,
                };
            }
            let git = match probe_git_identity(p).await {
                Ok(Some((repo_root, common_dir))) => {
                    let head_branch = run_git(&repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])
                        .await
                        .ok()
                        .filter(|(ok, _, _)| *ok)
                        .map(|(_, out, _)| out);
                    let dirty = is_worktree_dirty(&repo_root).await;
                    let worktrees = list_observed_worktrees(
                        &payload.location_id,
                        &repo_root,
                        &payload.checkout_policy,
                    )
                    .await
                    .unwrap_or_default();
                    LocationGitTopology {
                        is_git_repo: true,
                        repo_root: Some(repo_root.to_string_lossy().into_owned()),
                        common_dir: Some(common_dir.to_string_lossy().into_owned()),
                        head_branch,
                        dirty,
                        worktrees,
                    }
                }
                Ok(None) | Err(_) => LocationGitTopology::default(),
            };
            ProjectLocationObservation {
                location_id: payload.location_id.clone(),
                availability: LocationAvailability::Verified,
                detail: None,
                git: Some(git),
                managed: None,
                observed_at,
            }
        }
        LocationKind::Managed { workspace_id, .. } => {
            let Some(manager) = workspace_manager else {
                return ProjectLocationObservation {
                    location_id: payload.location_id.clone(),
                    availability: LocationAvailability::Missing,
                    detail: Some("Agent WorkspaceManager is not configured".to_string()),
                    git: None,
                    managed: None,
                    observed_at,
                };
            };
            let list = match manager.list(None).await {
                Ok(list) => list,
                Err(err) => {
                    return ProjectLocationObservation {
                        location_id: payload.location_id.clone(),
                        availability: LocationAvailability::Missing,
                        detail: Some(err.to_string()),
                        git: None,
                        managed: None,
                        observed_at,
                    };
                }
            };
            let Some(ws) = list.into_iter().find(|w| w.workspace_id == *workspace_id) else {
                return ProjectLocationObservation {
                    location_id: payload.location_id.clone(),
                    availability: LocationAvailability::Missing,
                    detail: Some(format!("managed workspace `{workspace_id}` not found")),
                    git: None,
                    managed: None,
                    observed_at,
                };
            };
            let status = match ws.status {
                WorkspaceStatus::Available => AgentWorkspaceStatus::Available,
                WorkspaceStatus::InUse => AgentWorkspaceStatus::InUse,
                WorkspaceStatus::Missing => AgentWorkspaceStatus::Missing,
                WorkspaceStatus::Error => AgentWorkspaceStatus::Error,
            };
            let availability = match ws.status {
                WorkspaceStatus::Missing => LocationAvailability::Missing,
                _ => LocationAvailability::Verified,
            };
            ProjectLocationObservation {
                location_id: payload.location_id.clone(),
                availability,
                detail: ws.detail,
                git: None,
                // Strictly NO host cache path exposed here.
                managed: Some(LocationManagedTelemetry {
                    workspace_id: ws.workspace_id,
                    status,
                    mounted: ws.mounted,
                    lease_count: ws.lease_count,
                    used_bytes: ws.used_bytes,
                    lower_digests: ws.lower_digests,
                    overlay_storage: ws.overlay_storage,
                    consumers: ws.consumers,
                }),
                observed_at,
            }
        }
    }
}

/// Handle `agent.location.worktree.list`.
pub async fn list_worktrees(
    payload: &AgentLocationWorktreeListPayload,
) -> Result<Vec<ObservedWorktree>, String> {
    let p = Path::new(&payload.path);
    let Some((repo_root, _)) = probe_git_identity(p).await? else {
        return Err("location is not a Git repository".to_string());
    };
    list_observed_worktrees(&payload.location_id, &repo_root, &payload.checkout_policy).await
}

/// Result of creating a new Nession-managed Git worktree.
#[derive(Debug, Clone)]
pub struct CreatedWorktree {
    pub worktree: ObservedWorktree,
    pub base_ref: String,
    pub base_sha: String,
}

/// Handle `agent.location.worktree.create`.
pub async fn create_worktree(
    payload: &AgentLocationWorktreeCreatePayload,
) -> Result<CreatedWorktree, String> {
    let loc_path = Path::new(&payload.location_path);
    if !loc_path.is_dir() {
        return Err(format!(
            "location directory `{}` does not exist",
            loc_path.display()
        ));
    }
    let Some((repo_root, _)) = probe_git_identity(loc_path).await? else {
        return Err("worktree creation requires a Git repository location".to_string());
    };
    let branch = validate_worktree_branch(&payload.branch).map_err(|e| e.message())?;
    let slug = derive_slug(payload.slug.as_deref(), &branch)?;
    let policy = validate_checkout_policy(&payload.checkout_policy).map_err(|e| e.message())?;

    let base_ref = payload
        .base_ref
        .as_deref()
        .or(policy.default_base_ref.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("HEAD")
        .to_string();

    if policy.fetch_before_worktree {
        let fetch_args: Vec<&str> = match base_ref.split_once('/') {
            Some((remote, _)) if !remote.is_empty() && !remote.starts_with('-') => {
                vec!["fetch", "--prune", remote]
            }
            _ => vec!["fetch", "--prune"],
        };
        let (ok, _, stderr) = run_git(&repo_root, &fetch_args).await?;
        if !ok {
            return Err(format!(
                "fetch_before_worktree failed (fail-closed): {stderr}"
            ));
        }
    }

    let commit_spec = format!("{base_ref}^{{commit}}");
    let (ok_sha, base_sha, stderr_sha) =
        run_git(&repo_root, &["rev-parse", "--verify", &commit_spec]).await?;
    if !ok_sha || base_sha.is_empty() {
        return Err(format!(
            "could not resolve base_ref `{base_ref}`: {stderr_sha}"
        ));
    }

    let base_dir = resolve_worktree_base_dir(&payload.location_id, &repo_root, &policy)?;
    fs::create_dir_all(&base_dir).map_err(|e| {
        format!(
            "cannot create worktree_base_dir `{}`: {e}",
            base_dir.display()
        )
    })?;
    let canonical_base = fs::canonicalize(&base_dir).map_err(|e| {
        format!(
            "cannot canonicalize worktree_base_dir `{}`: {e}",
            base_dir.display()
        )
    })?;
    let target = canonical_base.join(&slug);
    if target.exists() {
        return Err(format!(
            "worktree target `{}` already exists",
            target.display()
        ));
    }

    let target_str = target.to_string_lossy().into_owned();
    let (ok_add, _, stderr_add) = run_git(
        &repo_root,
        &["worktree", "add", "-b", &branch, &target_str, &base_sha],
    )
    .await?;
    if !ok_add {
        return Err(format!("git worktree add failed: {stderr_add}"));
    }

    let canonical_target = fs::canonicalize(&target).unwrap_or(target);
    if !canonical_target.starts_with(&canonical_base) || canonical_target == canonical_base {
        let _ = run_git(&repo_root, &["worktree", "remove", "--force", &target_str]).await;
        return Err("created worktree escaped authorized worktree_base_dir".to_string());
    }
    let path_str = canonical_target.to_string_lossy().into_owned();

    Ok(CreatedWorktree {
        worktree: ObservedWorktree {
            worktree_id: path_str.clone(),
            path: path_str,
            branch: Some(branch),
            head_sha: Some(base_sha.clone()),
            detached: false,
            bare: false,
            locked: None,
            prunable: None,
            dirty: false,
            unpushed: false,
            ownership: WorktreeOwnership::NessionManaged,
            bound_session_ids: Vec::new(),
        },
        base_ref,
        base_sha,
    })
}

/// Outcome of 4-gate safe worktree removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveWorktreeOutcome {
    pub status: WorktreeRemovalStatus,
    pub reason: String,
}

/// Handle `agent.location.worktree.remove` enforcing all 4 safety gates.
pub async fn remove_worktree(
    payload: &AgentLocationWorktreeRemovePayload,
    trust_registry: Option<&WorkspaceTrustRegistry>,
) -> RemoveWorktreeOutcome {
    // Only nession_managed worktrees may be removed automatically.
    if payload.ownership != WorktreeOwnership::NessionManaged {
        return RemoveWorktreeOutcome {
            status: WorktreeRemovalStatus::NotManaged,
            reason: format!(
                "only nession_managed worktrees may be removed (ownership: {:?})",
                payload.ownership
            ),
        };
    }

    // Gate 1: zero active sibling Sessions bound (1:N refcount == 0).
    if payload.active_sibling_session_count > 0 {
        return RemoveWorktreeOutcome {
            status: WorktreeRemovalStatus::RetainedActiveSibling,
            reason: format!(
                "Gate 1 failed: {} active Session(s) remain bound to this worktree",
                payload.active_sibling_session_count
            ),
        };
    }

    let loc_path = Path::new(&payload.location_path);
    let repo_root = match probe_git_identity(loc_path).await {
        Ok(Some((root, _))) => root,
        Ok(None) => {
            return RemoveWorktreeOutcome {
                status: WorktreeRemovalStatus::PathEscape,
                reason: "location is not a Git repository".to_string(),
            };
        }
        Err(err) => {
            return RemoveWorktreeOutcome {
                status: WorktreeRemovalStatus::PathEscape,
                reason: err,
            };
        }
    };

    let base_dir =
        match resolve_worktree_base_dir(&payload.location_id, &repo_root, &payload.checkout_policy)
        {
            Ok(dir) => dir,
            Err(err) => {
                return RemoveWorktreeOutcome {
                    status: WorktreeRemovalStatus::PathEscape,
                    reason: err,
                };
            }
        };

    // Gate 4 (checked before any mutation): canonical path lies strictly inside
    // authorized worktree_base_dir with no symlink escape.
    let wt_path = Path::new(&payload.worktree_path);
    if !is_strictly_inside_base(wt_path, &base_dir, &repo_root) {
        return RemoveWorktreeOutcome {
            status: WorktreeRemovalStatus::PathEscape,
            reason:
                "Gate 4 failed: canonical worktree path is outside authorized worktree_base_dir"
                    .to_string(),
        };
    }
    let canonical_base = fs::canonicalize(&base_dir).unwrap_or(base_dir);
    let canonical_wt = fs::canonicalize(wt_path).unwrap_or_else(|_| wt_path.to_path_buf());

    // Gate 2: working tree must be completely clean.
    if is_worktree_dirty(&canonical_wt).await {
        return RemoveWorktreeOutcome {
            status: WorktreeRemovalStatus::RetainedDirty,
            reason: "Gate 2 failed: working tree is dirty (uncommitted or untracked files present)"
                .to_string(),
        };
    }

    // Gate 3: no unpushed / unmerged orphan commits.
    if is_worktree_unpushed(&canonical_wt, payload.base_sha.as_deref()).await {
        return RemoveWorktreeOutcome {
            status: WorktreeRemovalStatus::RetainedUnpushed,
            reason: "Gate 3 failed: branch has unpushed or unmerged commits".to_string(),
        };
    }

    // All 4 gates passed — remove the worktree.
    let wt_str = canonical_wt.to_string_lossy().into_owned();
    let (ok, _, stderr) = run_git(&repo_root, &["worktree", "remove", &wt_str])
        .await
        .unwrap_or((
            false,
            String::new(),
            "failed to spawn git worktree remove".to_string(),
        ));
    if !ok {
        return RemoveWorktreeOutcome {
            status: WorktreeRemovalStatus::RetainedDirty,
            reason: format!("git worktree remove refused: {stderr}"),
        };
    }

    if payload.rollback_empty_create {
        if let Some(branch) = payload.rollback_branch.as_deref() {
            if validate_worktree_branch(branch).is_ok() {
                let _ = run_git(&repo_root, &["branch", "-d", branch]).await;
            }
        }
    }

    // Automatically invoke provider-neutral untrust_workspace across all adapters.
    if let Some(registry) = trust_registry {
        let trust_ctx = WorkspaceTrustRegistry::host_untrust_context(
            &canonical_wt,
            Some(canonical_base),
            true,
            0,
        );
        for res in registry.untrust_all(&trust_ctx).await {
            if let Err((provider_id, err)) = res {
                tracing::warn!(
                    provider_id,
                    worktree = %canonical_wt.display(),
                    "untrust_workspace after managed worktree removal failed: {err}"
                );
            }
        }
    }

    RemoveWorktreeOutcome {
        status: WorktreeRemovalStatus::Removed,
        reason: "All 4 safety gates passed; worktree cleanly removed".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = StdCommand::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@nession.local")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@nession.local")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo(dir: &Path) -> String {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-b", "main"]);
        fs::write(dir.join("README.md"), "hello\n").unwrap();
        git(dir, &["add", "README.md"]);
        git(dir, &["commit", "-m", "initial"]);
        git(dir, &["rev-parse", "HEAD"])
    }

    #[tokio::test]
    async fn create_observe_and_four_gate_removal_work_end_to_end() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let base_dir = tmp.path().join("wt-base");
        let base_sha = init_repo(&repo);
        let policy = LocationCheckoutPolicy {
            worktree_base_dir: Some(base_dir.to_string_lossy().into_owned()),
            default_base_ref: Some("main".to_string()),
            fetch_before_worktree: false,
            ..LocationCheckoutPolicy::default()
        };

        // Create managed worktree.
        let created = create_worktree(&AgentLocationWorktreeCreatePayload {
            request_id: "r1".to_string(),
            location_id: "loc-12345678-1234-4234-8234-123456789abc".to_string(),
            location_path: repo.to_string_lossy().into_owned(),
            branch: "feat/test".to_string(),
            base_ref: None,
            slug: Some("feat-test".to_string()),
            checkout_policy: policy.clone(),
        })
        .await
        .unwrap();
        assert_eq!(created.base_sha, base_sha);
        assert_eq!(
            created.worktree.ownership,
            WorktreeOwnership::NessionManaged
        );
        let wt_path = PathBuf::from(&created.worktree.path);
        assert!(wt_path.exists());

        // Observe detects both main (external_discovered) and feat-test (nession_managed).
        let obs = observe_location(
            &AgentLocationObservePayload {
                request_id: "r2".to_string(),
                location_id: "loc-12345678-1234-4234-8234-123456789abc".to_string(),
                kind: LocationKind::Existing {
                    agent_id: "a1".to_string(),
                    path: repo.to_string_lossy().into_owned(),
                },
                checkout_policy: policy.clone(),
            },
            None,
        )
        .await;
        assert_eq!(obs.availability, LocationAvailability::Verified);
        let git_info = obs.git.unwrap();
        assert!(git_info.is_git_repo);
        assert!(git_info
            .worktrees
            .iter()
            .any(|w| w.ownership == WorktreeOwnership::NessionManaged));

        // Refuse non-managed removal.
        let nm = remove_worktree(
            &AgentLocationWorktreeRemovePayload {
                request_id: "r3".to_string(),
                location_id: "loc-12345678-1234-4234-8234-123456789abc".to_string(),
                location_path: repo.to_string_lossy().into_owned(),
                worktree_path: created.worktree.path.clone(),
                ownership: WorktreeOwnership::AttachedExisting,
                checkout_policy: policy.clone(),
                active_sibling_session_count: 0,
                rollback_empty_create: false,
                rollback_branch: None,
                base_sha: Some(base_sha.clone()),
            },
            None,
        )
        .await;
        assert_eq!(nm.status, WorktreeRemovalStatus::NotManaged);

        // Gate 1: active sibling blocks removal.
        let g1 = remove_worktree(
            &AgentLocationWorktreeRemovePayload {
                request_id: "r4".to_string(),
                location_id: "loc-12345678-1234-4234-8234-123456789abc".to_string(),
                location_path: repo.to_string_lossy().into_owned(),
                worktree_path: created.worktree.path.clone(),
                ownership: WorktreeOwnership::NessionManaged,
                checkout_policy: policy.clone(),
                active_sibling_session_count: 1,
                rollback_empty_create: false,
                rollback_branch: None,
                base_sha: Some(base_sha.clone()),
            },
            None,
        )
        .await;
        assert_eq!(g1.status, WorktreeRemovalStatus::RetainedActiveSibling);

        // Gate 2: dirty tree blocks removal.
        fs::write(wt_path.join("dirty.txt"), "x").unwrap();
        let g2 = remove_worktree(
            &AgentLocationWorktreeRemovePayload {
                request_id: "r5".to_string(),
                location_id: "loc-12345678-1234-4234-8234-123456789abc".to_string(),
                location_path: repo.to_string_lossy().into_owned(),
                worktree_path: created.worktree.path.clone(),
                ownership: WorktreeOwnership::NessionManaged,
                checkout_policy: policy.clone(),
                active_sibling_session_count: 0,
                rollback_empty_create: false,
                rollback_branch: None,
                base_sha: Some(base_sha.clone()),
            },
            None,
        )
        .await;
        assert_eq!(g2.status, WorktreeRemovalStatus::RetainedDirty);

        // Gate 3: unpushed commit blocks removal.
        git(&wt_path, &["add", "dirty.txt"]);
        git(&wt_path, &["commit", "-m", "unpushed"]);
        let g3 = remove_worktree(
            &AgentLocationWorktreeRemovePayload {
                request_id: "r6".to_string(),
                location_id: "loc-12345678-1234-4234-8234-123456789abc".to_string(),
                location_path: repo.to_string_lossy().into_owned(),
                worktree_path: created.worktree.path.clone(),
                ownership: WorktreeOwnership::NessionManaged,
                checkout_policy: policy.clone(),
                active_sibling_session_count: 0,
                rollback_empty_create: false,
                rollback_branch: None,
                base_sha: Some(base_sha.clone()),
            },
            None,
        )
        .await;
        assert_eq!(g3.status, WorktreeRemovalStatus::RetainedUnpushed);

        // Gate 4: path outside base_dir blocks removal.
        let g4 = remove_worktree(
            &AgentLocationWorktreeRemovePayload {
                request_id: "r7".to_string(),
                location_id: "loc-12345678-1234-4234-8234-123456789abc".to_string(),
                location_path: repo.to_string_lossy().into_owned(),
                worktree_path: repo.to_string_lossy().into_owned(),
                ownership: WorktreeOwnership::NessionManaged,
                checkout_policy: policy.clone(),
                active_sibling_session_count: 0,
                rollback_empty_create: false,
                rollback_branch: None,
                base_sha: Some(base_sha.clone()),
            },
            None,
        )
        .await;
        assert_eq!(g4.status, WorktreeRemovalStatus::PathEscape);

        // Clean back to base_sha and confirm removal passes all 4 gates.
        git(&wt_path, &["reset", "--hard", &base_sha]);
        let ok = remove_worktree(
            &AgentLocationWorktreeRemovePayload {
                request_id: "r8".to_string(),
                location_id: "loc-12345678-1234-4234-8234-123456789abc".to_string(),
                location_path: repo.to_string_lossy().into_owned(),
                worktree_path: created.worktree.path.clone(),
                ownership: WorktreeOwnership::NessionManaged,
                checkout_policy: policy,
                active_sibling_session_count: 0,
                rollback_empty_create: false,
                rollback_branch: None,
                base_sha: Some(base_sha),
            },
            None,
        )
        .await;
        assert_eq!(ok.status, WorktreeRemovalStatus::Removed);
        assert!(!wt_path.exists());
    }

    #[tokio::test]
    async fn fetch_before_worktree_fails_closed_when_remote_unavailable() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let base_dir = tmp.path().join("wt-base");
        init_repo(&repo);
        let err = create_worktree(&AgentLocationWorktreeCreatePayload {
            request_id: "r1".to_string(),
            location_id: "loc-12345678-1234-4234-8234-123456789abc".to_string(),
            location_path: repo.to_string_lossy().into_owned(),
            branch: "feat/fetch-fail".to_string(),
            base_ref: Some("origin/main".to_string()),
            slug: None,
            checkout_policy: LocationCheckoutPolicy {
                worktree_base_dir: Some(base_dir.to_string_lossy().into_owned()),
                fetch_before_worktree: true,
                ..LocationCheckoutPolicy::default()
            },
        })
        .await
        .unwrap_err();
        assert!(err.contains("fetch_before_worktree failed"));
    }

    #[tokio::test]
    async fn non_git_location_refuses_worktree_creation() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain");
        fs::create_dir_all(&plain).unwrap();
        let err = create_worktree(&AgentLocationWorktreeCreatePayload {
            request_id: "r1".to_string(),
            location_id: "loc-12345678-1234-4234-8234-123456789abc".to_string(),
            location_path: plain.to_string_lossy().into_owned(),
            branch: "feat/no-git".to_string(),
            base_ref: None,
            slug: None,
            checkout_policy: LocationCheckoutPolicy::default(),
        })
        .await
        .unwrap_err();
        assert!(err.contains("Git repository"));
    }
}
