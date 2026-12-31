//! `GitHubRepoAdapter`: default zero-paid-storage adapter writing uncompressed
//! readable `.jsonl` (`identity` encoding) via bare Git plumbing onto isolated
//! per-node refs `refs/memory/nodes/<agent_id>` (`SC-03`, `SC-04`).
//!
//! Design properties:
//! - Uses a bare local staging repository (zero 2x working-tree disk overhead).
//! - Batches multiple segments/manifests/tombstones into a single commit.
//! - Skips no-op flushes (0 staged changes -> 0 commits, 0 pushes).
//! - Pushes exclusively to `refs/memory/nodes/<agent_id>` with expected-OID CAS
//!   (`--force-with-lease=<ref>:<expected_oid>`, never blind `--force`) and
//!   bounded fetch-reconcile-retry on transient conflict.
//! - Strips ambient `GIT_DIR` / `GIT_WORK_TREE` / `GIT_INDEX_FILE` from child
//!   `git` invocations so host git contexts can never leak into memory repos.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::adapter::{
    AdapterCapabilities, BatchFlushReceipt, ManifestFilter, MemoryStorageAdapter,
    PutManifestReceipt, PutManifestRequest, PutOutcome, PutSegmentReceipt, PutSegmentRequest,
    PutTombstoneReceipt, PutTombstoneRequest, RetrievedSegment, SegmentCompression, SegmentHead,
    SegmentLocator,
};
use crate::credentials::MemoryCredentialProvider;
use crate::error::MemoryError;
use crate::identity::{sha256_hex, ConversationManifest};

/// Configuration for [`GitHubRepoAdapter`].
#[derive(Debug, Clone)]
pub struct GitHubRepoAdapterConfig {
    /// Local bare staging repo path (owned by the Agent; never checked out).
    pub staging_bare_dir: PathBuf,
    /// Remote repository path (local bare repo in offline/fixture tests) or URL.
    pub remote_url: String,
    /// Agent identifier determining target ref `refs/memory/nodes/<agent_id>`.
    pub agent_id: String,
    /// Maximum fetch-reconcile-retry attempts on concurrent ref conflict.
    pub max_push_retries: u32,
}

impl GitHubRepoAdapterConfig {
    pub fn target_ref(&self) -> String {
        format!("refs/memory/nodes/{}", self.agent_id)
    }
}

struct PendingState {
    staged_blobs: BTreeMap<String, Vec<u8>>,
    staged_segment_shas: BTreeMap<String, String>,
    remote_initialized: bool,
}

/// Default `MemoryStorageAdapter` storing uncompressed `.jsonl` in Git trees.
pub struct GitHubRepoAdapter {
    config: GitHubRepoAdapterConfig,
    credentials: Arc<dyn MemoryCredentialProvider>,
    state: Mutex<PendingState>,
}

impl GitHubRepoAdapter {
    pub fn new(
        config: GitHubRepoAdapterConfig,
        credentials: Arc<dyn MemoryCredentialProvider>,
    ) -> Result<Self, MemoryError> {
        if config.agent_id.trim().is_empty()
            || config.agent_id.contains('/')
            || config.agent_id.contains("..")
            || config.agent_id.contains(' ')
        {
            return Err(MemoryError::InvalidInput(
                "invalid agent_id for per-node git ref".into(),
            ));
        }
        ensure_bare_repo(&config.staging_bare_dir)?;
        Ok(Self {
            config,
            credentials,
            state: Mutex::new(PendingState {
                staged_blobs: BTreeMap::new(),
                staged_segment_shas: BTreeMap::new(),
                remote_initialized: false,
            }),
        })
    }

    pub fn target_ref(&self) -> String {
        self.config.target_ref()
    }

    /// Repack the staging bare repo and return total packed + loose object size in bytes.
    pub fn measure_packed_size_bytes(&self) -> Result<u64, MemoryError> {
        let _ = git_cmd(&self.config.staging_bare_dir, &["repack", "-ad", "-q"])?;
        measure_repo_object_bytes(&self.config.staging_bare_dir)
    }

    /// Repack and measure a remote bare repository on disk (local harness only).
    pub fn measure_bare_repo_bytes(repo_dir: &Path) -> Result<u64, MemoryError> {
        let _ = git_cmd(repo_dir, &["repack", "-ad", "-q"])?;
        measure_repo_object_bytes(repo_dir)
    }

    /// List commit count on `refs/memory/nodes/<agent_id>` in the remote bare repo.
    pub fn count_commits_on_ref(repo_dir: &Path, git_ref: &str) -> Result<u64, MemoryError> {
        let Some(_oid) = rev_parse_opt(repo_dir, git_ref)? else {
            return Ok(0);
        };
        let out = git_cmd(repo_dir, &["rev-list", "--count", git_ref])?;
        out.trim()
            .parse::<u64>()
            .map_err(|e| MemoryError::Storage(format!("parse commit count: {e}")))
    }

    fn fetch_target_ref_if_remote_exists(&self) -> Result<Option<String>, MemoryError> {
        let target_ref = self.config.target_ref();
        let ls_out = git_cmd(
            &self.config.staging_bare_dir,
            &["ls-remote", &self.config.remote_url, &target_ref],
        )?;
        let remote_oid = ls_out
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().next())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        if remote_oid.is_some() {
            let refspec = format!("{target_ref}:{target_ref}");
            let _ = git_cmd(
                &self.config.staging_bare_dir,
                &["fetch", "--quiet", &self.config.remote_url, &refspec],
            )?;
        }
        Ok(remote_oid)
    }

    fn current_head_oid(&self) -> Result<Option<String>, MemoryError> {
        rev_parse_opt(&self.config.staging_bare_dir, &self.config.target_ref())
    }

    fn read_blob_from_commit(
        &self,
        commit_oid: &str,
        rel_path: &str,
    ) -> Result<Option<Vec<u8>>, MemoryError> {
        let spec = format!("{commit_oid}:{rel_path}");
        let output = base_git_cmd(&self.config.staging_bare_dir)
            .args(["cat-file", "blob", &spec])
            .output()
            .map_err(|e| MemoryError::io("run git cat-file", e))?;
        if !output.status.success() {
            return Ok(None);
        }
        Ok(Some(output.stdout))
    }

    fn resolve_existing_blob(
        &self,
        state: &PendingState,
        rel_path: &str,
    ) -> Result<Option<Vec<u8>>, MemoryError> {
        if let Some(staged) = state.staged_blobs.get(rel_path) {
            return Ok(Some(staged.clone()));
        }
        let Some(head_oid) = self.current_head_oid()? else {
            return Ok(None);
        };
        self.read_blob_from_commit(&head_oid, rel_path)
    }

    fn commit_entries(
        &self,
        parent_oid: Option<&str>,
        entries: &BTreeMap<String, Vec<u8>>,
        message: &str,
    ) -> Result<String, MemoryError> {
        let tmp_index = self.config.staging_bare_dir.join(format!(
            "nession-mem-index-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let result = (|| {
            if let Some(parent) = parent_oid {
                let mut cmd = base_git_cmd(&self.config.staging_bare_dir);
                cmd.env("GIT_INDEX_FILE", &tmp_index)
                    .args(["read-tree", parent]);
                run_checked(&mut cmd, "git read-tree")?;
            }

            for (path, bytes) in entries {
                let blob_oid = hash_object_write(&self.config.staging_bare_dir, bytes)?;
                let cacheinfo = format!("100644,{blob_oid},{path}");
                let mut cmd = base_git_cmd(&self.config.staging_bare_dir);
                cmd.env("GIT_INDEX_FILE", &tmp_index).args([
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &cacheinfo,
                ]);
                run_checked(&mut cmd, "git update-index")?;
            }

            let mut write_tree = base_git_cmd(&self.config.staging_bare_dir);
            write_tree
                .env("GIT_INDEX_FILE", &tmp_index)
                .arg("write-tree");
            let tree_oid = run_stdout(&mut write_tree, "git write-tree")?
                .trim()
                .to_string();

            let mut commit = base_git_cmd(&self.config.staging_bare_dir);
            commit
                .env("GIT_AUTHOR_NAME", "Nession Memory Sync")
                .env("GIT_AUTHOR_EMAIL", "memory-sync@nession.local")
                .env("GIT_COMMITTER_NAME", "Nession Memory Sync")
                .env("GIT_COMMITTER_EMAIL", "memory-sync@nession.local")
                .args(["commit-tree", &tree_oid, "-m", message]);
            if let Some(parent) = parent_oid {
                commit.args(["-p", parent]);
            }
            let commit_oid = run_stdout(&mut commit, "git commit-tree")?
                .trim()
                .to_string();
            Ok(commit_oid)
        })();
        let _ = std::fs::remove_file(&tmp_index);
        result
    }
}

#[async_trait]
impl MemoryStorageAdapter for GitHubRepoAdapter {
    fn capabilities(&self) -> AdapterCapabilities {
        AdapterCapabilities {
            adapter_name: "github_repo".into(),
            compression: SegmentCompression::Identity,
            supports_conditional_put: true,
            supports_batch_commit: true,
            supports_per_node_refs: true,
            supports_client_aead: false,
        }
    }

    async fn put_segment(&self, req: PutSegmentRequest) -> Result<PutSegmentReceipt, MemoryError> {
        let locator = req.locator();
        let rel_path = locator.relative_path();
        let logical_sha256 = sha256_hex(&req.logical_bytes);
        if logical_sha256 != req.key.segment_sha256 {
            return Err(MemoryError::InvalidInput(
                "segment_sha256 does not match logical_bytes".into(),
            ));
        }

        let mut state = self.state.lock().await;
        if !state.remote_initialized {
            let _ = self.fetch_target_ref_if_remote_exists()?;
            state.remote_initialized = true;
        }

        if let Some(existing) = self.resolve_existing_blob(&state, &rel_path)? {
            let existing_sha = sha256_hex(&existing);
            if existing_sha == logical_sha256 {
                return Ok(PutSegmentReceipt {
                    outcome: PutOutcome::AlreadyExists,
                    object_path: rel_path,
                    logical_sha256,
                    logical_bytes: u64::try_from(existing.len()).unwrap_or(u64::MAX),
                    stored_bytes: u64::try_from(existing.len()).unwrap_or(u64::MAX),
                    compression: SegmentCompression::Identity,
                });
            }
            return Err(MemoryError::ImmutableSegmentConflict {
                key: req.key.display_key(),
                reason: "git blob at segment path has different SHA-256".into(),
            });
        }

        let byte_len = u64::try_from(req.logical_bytes.len()).unwrap_or(u64::MAX);
        state
            .staged_blobs
            .insert(rel_path.clone(), req.logical_bytes);
        state
            .staged_segment_shas
            .insert(rel_path.clone(), logical_sha256.clone());

        Ok(PutSegmentReceipt {
            outcome: PutOutcome::Created,
            object_path: rel_path,
            logical_sha256,
            logical_bytes: byte_len,
            stored_bytes: byte_len,
            compression: SegmentCompression::Identity,
        })
    }

    async fn put_manifest(
        &self,
        req: PutManifestRequest,
    ) -> Result<PutManifestReceipt, MemoryError> {
        let rel_path = req.manifest.manifest_path();
        let bytes = serde_json::to_vec_pretty(&req.manifest)
            .map_err(|e| MemoryError::Storage(format!("serialize manifest: {e}")))?;
        let manifest_sha256 = sha256_hex(&bytes);
        let mut state = self.state.lock().await;
        if !state.remote_initialized {
            let _ = self.fetch_target_ref_if_remote_exists()?;
            state.remote_initialized = true;
        }
        state.staged_blobs.insert(rel_path.clone(), bytes);
        Ok(PutManifestReceipt {
            object_path: rel_path,
            manifest_sha256,
        })
    }

    async fn get_segment(&self, locator: &SegmentLocator) -> Result<RetrievedSegment, MemoryError> {
        let rel_path = locator.relative_path();
        let mut state = self.state.lock().await;
        if !state.remote_initialized {
            let _ = self.fetch_target_ref_if_remote_exists()?;
            state.remote_initialized = true;
        }
        let Some(bytes) = self.resolve_existing_blob(&state, &rel_path)? else {
            return Err(MemoryError::Storage(format!(
                "segment not found in git repo: {rel_path}"
            )));
        };
        let actual_sha = sha256_hex(&bytes);
        if let Some(ref expected) = locator.expected_sha256 {
            if &actual_sha != expected {
                return Err(MemoryError::Storage(format!(
                    "segment SHA-256 mismatch for {rel_path}"
                )));
            }
        }
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        Ok(RetrievedSegment {
            logical_bytes: bytes,
            logical_sha256: actual_sha,
            stored_bytes: len,
            compression: SegmentCompression::Identity,
        })
    }

    async fn head_segment(
        &self,
        locator: &SegmentLocator,
    ) -> Result<Option<SegmentHead>, MemoryError> {
        let rel_path = locator.relative_path();
        let mut state = self.state.lock().await;
        if !state.remote_initialized {
            let _ = self.fetch_target_ref_if_remote_exists()?;
            state.remote_initialized = true;
        }
        let Some(bytes) = self.resolve_existing_blob(&state, &rel_path)? else {
            return Ok(None);
        };
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        Ok(Some(SegmentHead {
            object_path: rel_path,
            logical_sha256: sha256_hex(&bytes),
            stored_bytes: len,
            compression: SegmentCompression::Identity,
        }))
    }

    async fn list_manifests(
        &self,
        filter: &ManifestFilter,
    ) -> Result<Vec<ConversationManifest>, MemoryError> {
        let mut state = self.state.lock().await;
        if !state.remote_initialized {
            let _ = self.fetch_target_ref_if_remote_exists()?;
            state.remote_initialized = true;
        }

        let mut merged: BTreeMap<String, ConversationManifest> = BTreeMap::new();
        if let Some(head_oid) = self.current_head_oid()? {
            let tree_out = git_cmd(
                &self.config.staging_bare_dir,
                &["ls-tree", "-r", "--name-only", &head_oid],
            )?;
            for path in tree_out.lines().filter(|p| p.ends_with("/manifest.json")) {
                if let Some(bytes) = self.read_blob_from_commit(&head_oid, path)? {
                    if let Ok(manifest) = serde_json::from_slice::<ConversationManifest>(&bytes) {
                        if filter.matches(&manifest) {
                            merged.insert(path.to_string(), manifest);
                        }
                    }
                }
            }
        }
        for (path, bytes) in &state.staged_blobs {
            if path.ends_with("/manifest.json") {
                if let Ok(manifest) = serde_json::from_slice::<ConversationManifest>(bytes) {
                    if filter.matches(&manifest) {
                        merged.insert(path.clone(), manifest);
                    }
                }
            }
        }
        Ok(merged.into_values().collect())
    }

    async fn put_tombstone(
        &self,
        req: PutTombstoneRequest,
    ) -> Result<PutTombstoneReceipt, MemoryError> {
        let rel_path = format!(
            "tombstones/{}/{}.json",
            req.tombstone.identity.provider_id,
            req.tombstone.identity.scope_key_hash()
        );
        let bytes = serde_json::to_vec_pretty(&req.tombstone)
            .map_err(|e| MemoryError::Storage(format!("serialize tombstone: {e}")))?;
        let mut state = self.state.lock().await;
        if !state.remote_initialized {
            let _ = self.fetch_target_ref_if_remote_exists()?;
            state.remote_initialized = true;
        }
        state.staged_blobs.insert(rel_path.clone(), bytes);
        Ok(PutTombstoneReceipt {
            object_path: rel_path,
        })
    }

    async fn flush_batch(&self, message: &str) -> Result<BatchFlushReceipt, MemoryError> {
        let mut state = self.state.lock().await;
        if state.staged_blobs.is_empty() {
            return Ok(BatchFlushReceipt {
                committed: false,
                entries_written: 0,
                commit_oid: None,
                target_ref: Some(self.config.target_ref()),
            });
        }

        // Resolve credential through abstract provider (always `None` for local bare repos).
        let _credential = self
            .credentials
            .resolve_git_credential(&self.config.remote_url, &self.config.agent_id)
            .await?;

        let target_ref = self.config.target_ref();
        let staged_snapshot = state.staged_blobs.clone();
        let entries_written = staged_snapshot.len();
        let attempts = self.config.max_push_retries.max(1);

        for attempt in 0..attempts {
            let expected_remote_oid = self.fetch_target_ref_if_remote_exists()?;
            let commit_oid =
                self.commit_entries(expected_remote_oid.as_deref(), &staged_snapshot, message)?;

            let lease_arg = match expected_remote_oid.as_deref() {
                Some(oid) => format!("--force-with-lease={target_ref}:{oid}"),
                None => format!("--force-with-lease={target_ref}:"),
            };
            let refspec = format!("{commit_oid}:{target_ref}");

            let push_output = base_git_cmd(&self.config.staging_bare_dir)
                .args([
                    "push",
                    "--quiet",
                    &lease_arg,
                    &self.config.remote_url,
                    &refspec,
                ])
                .output()
                .map_err(|e| MemoryError::io("run git push", e))?;

            if push_output.status.success() {
                let _ = git_cmd(
                    &self.config.staging_bare_dir,
                    &["update-ref", &target_ref, &commit_oid],
                )?;
                state.staged_blobs.clear();
                state.staged_segment_shas.clear();
                state.remote_initialized = true;
                return Ok(BatchFlushReceipt {
                    committed: true,
                    entries_written,
                    commit_oid: Some(commit_oid),
                    target_ref: Some(target_ref),
                });
            }

            if attempt + 1 == attempts {
                let stderr = String::from_utf8_lossy(&push_output.stderr);
                return Err(MemoryError::ConcurrencyConflict(format!(
                    "failed pushing {target_ref} after {attempts} attempts: {}",
                    stderr.trim()
                )));
            }
        }

        Err(MemoryError::ConcurrencyConflict(format!(
            "failed pushing {target_ref}"
        )))
    }
}

/// Deterministic promoter/merger combining all `refs/memory/nodes/*` trees in a
/// bare repository onto `target_ref` (e.g. `refs/heads/main`) without losing
/// data from concurrent writers (`SC-04`).
pub fn promote_node_refs(
    remote_bare_dir: &Path,
    target_ref: &str,
) -> Result<Option<String>, MemoryError> {
    let refs_out = git_cmd(
        remote_bare_dir,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/memory/nodes/",
        ],
    )?;
    let mut node_refs: Vec<(String, String)> = refs_out
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts.next()?;
            let oid = parts.next()?;
            Some((name.to_string(), oid.to_string()))
        })
        .collect();
    if node_refs.is_empty() {
        return Ok(None);
    }
    node_refs.sort_by(|a, b| a.0.cmp(&b.0));

    let tmp_index = remote_bare_dir.join(format!(
        "nession-mem-promote-{}",
        uuid::Uuid::new_v4().simple()
    ));

    let result = (|| {
        let mut combined_entries: BTreeMap<String, String> = BTreeMap::new();
        let mut parents: Vec<String> = Vec::new();
        if let Some(existing_target) = rev_parse_opt(remote_bare_dir, target_ref)? {
            collect_tree_entries(remote_bare_dir, &existing_target, &mut combined_entries)?;
            parents.push(existing_target);
        }

        for (_ref_name, oid) in &node_refs {
            collect_tree_entries(remote_bare_dir, oid, &mut combined_entries)?;
            if !parents.contains(oid) {
                parents.push(oid.clone());
            }
        }

        for (path, blob_oid) in &combined_entries {
            let cacheinfo = format!("100644,{blob_oid},{path}");
            let mut cmd = base_git_cmd(remote_bare_dir);
            cmd.env("GIT_INDEX_FILE", &tmp_index).args([
                "update-index",
                "--add",
                "--cacheinfo",
                &cacheinfo,
            ]);
            run_checked(&mut cmd, "git update-index (promote)")?;
        }

        let mut write_tree = base_git_cmd(remote_bare_dir);
        write_tree
            .env("GIT_INDEX_FILE", &tmp_index)
            .arg("write-tree");
        let tree_oid = run_stdout(&mut write_tree, "git write-tree (promote)")?
            .trim()
            .to_string();

        let mut commit = base_git_cmd(remote_bare_dir);
        commit
            .env("GIT_AUTHOR_NAME", "Nession Memory Promoter")
            .env("GIT_AUTHOR_EMAIL", "memory-promoter@nession.local")
            .env("GIT_COMMITTER_NAME", "Nession Memory Promoter")
            .env("GIT_COMMITTER_EMAIL", "memory-promoter@nession.local")
            .args([
                "commit-tree",
                &tree_oid,
                "-m",
                "chore(memory): promote per-node refs",
            ]);
        for parent in &parents {
            commit.args(["-p", parent]);
        }
        let commit_oid = run_stdout(&mut commit, "git commit-tree (promote)")?
            .trim()
            .to_string();
        let _ = git_cmd(remote_bare_dir, &["update-ref", target_ref, &commit_oid])?;
        Ok(Some(commit_oid))
    })();

    let _ = std::fs::remove_file(&tmp_index);
    result
}

fn collect_tree_entries(
    repo_dir: &Path,
    commit_oid: &str,
    out: &mut BTreeMap<String, String>,
) -> Result<(), MemoryError> {
    let listing = git_cmd(repo_dir, &["ls-tree", "-r", commit_oid])?;
    for line in listing.lines() {
        let Some((meta, path)) = line.split_once('\t') else {
            continue;
        };
        let mut fields = meta.split_whitespace();
        let _mode = fields.next();
        let kind = fields.next();
        let oid = fields.next();
        if kind == Some("blob") {
            if let Some(blob_oid) = oid {
                out.insert(path.to_string(), blob_oid.to_string());
            }
        }
    }
    Ok(())
}

fn ensure_bare_repo(path: &Path) -> Result<(), MemoryError> {
    if path.join("HEAD").is_file() && path.join("objects").is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(path).map_err(|e| MemoryError::io("create bare git dir", e))?;
    let mut cmd = base_git_cmd(path);
    cmd.args(["init", "--bare", "--quiet"]);
    run_checked(&mut cmd, "git init --bare")?;
    Ok(())
}

fn base_git_cmd(repo_dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo_dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

fn git_cmd(repo_dir: &Path, args: &[&str]) -> Result<String, MemoryError> {
    let mut cmd = base_git_cmd(repo_dir);
    cmd.args(args);
    run_stdout(&mut cmd, &format!("git {}", args.join(" ")))
}

fn run_checked(cmd: &mut Command, label: &str) -> Result<(), MemoryError> {
    let output = cmd
        .output()
        .map_err(|e| MemoryError::io(format!("spawn {label}"), e))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(MemoryError::Storage(format!(
            "{label} failed: {}",
            stderr.trim()
        )));
    }
    Ok(())
}

fn run_stdout(cmd: &mut Command, label: &str) -> Result<String, MemoryError> {
    let output = cmd
        .output()
        .map_err(|e| MemoryError::io(format!("spawn {label}"), e))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(MemoryError::Storage(format!(
            "{label} failed: {}",
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn rev_parse_opt(repo_dir: &Path, git_ref: &str) -> Result<Option<String>, MemoryError> {
    let output = base_git_cmd(repo_dir)
        .args(["rev-parse", "--verify", "--quiet", git_ref])
        .output()
        .map_err(|e| MemoryError::io("run git rev-parse", e))?;
    if !output.status.success() {
        return Ok(None);
    }
    let oid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if oid.is_empty() {
        Ok(None)
    } else {
        Ok(Some(oid))
    }
}

fn hash_object_write(repo_dir: &Path, bytes: &[u8]) -> Result<String, MemoryError> {
    let mut child = base_git_cmd(repo_dir)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| MemoryError::io("spawn git hash-object", e))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(bytes)
            .map_err(|e| MemoryError::io("write git hash-object stdin", e))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| MemoryError::io("wait git hash-object", e))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(MemoryError::Storage(format!(
            "git hash-object failed: {}",
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn measure_repo_object_bytes(repo_dir: &Path) -> Result<u64, MemoryError> {
    let out = git_cmd(repo_dir, &["count-objects", "-v"])?;
    let mut size_kib = 0u64;
    let mut size_pack_kib = 0u64;
    for line in out.lines() {
        if let Some(val) = line.strip_prefix("size: ") {
            size_kib = val.trim().parse::<u64>().unwrap_or(0);
        } else if let Some(val) = line.strip_prefix("size-pack: ") {
            size_pack_kib = val.trim().parse::<u64>().unwrap_or(0);
        }
    }
    Ok(size_kib.saturating_add(size_pack_kib).saturating_mul(1024))
}
