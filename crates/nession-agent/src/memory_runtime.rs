//! Agent-owned Memory Runtime P2a host (`#5893`).
//!
//! Responsibilities:
//! - **Default-quiet invariant (`SC-01`)**: when `config.memory.enabled == false`
//!   (the default), `MemoryRuntime` opens zero SQLite files, creates zero
//!   directories, scans zero provider directories, spawns zero background tasks,
//!   and emits zero Git/network egress.
//! - **Opt-in local persistent state (`SC-02`, `SC-03`)**: strictly under
//!   `$NESSION_HOME/agent/memory/`:
//!   - `checkpoints.sqlite` (SQLite WAL checkpoint & confirmed segment ledger)
//!   - `fts.sqlite` (offline derived SQLite FTS5 index over `< 350 KiB` `main` files)
//!   - `staging.git` (bare local Git staging repository when configured)
//!   - `curated/{main,staging,archive}` (curated Memory branch layout)
//!   - `curated/main/catalog/shards.json` (rolling shard budget catalog)
//! - **Fail-closed remote pushes**: refuses `BestNathan/nession` upstream URLs,
//!   validates credentials through [`MemoryCredentialProvider`] (defaulting to
//!   [`NoopLocalCredentialProvider`]) before touching Git, and pushes strictly
//!   to `refs/memory/nodes/<agent_id>`.
//! - **Crash-safe resume**: delegates to [`MemorySyncCoordinator`] backed by
//!   persisted `sealed_segments.confirmed_remote` so interrupted uploads never
//!   re-upload already confirmed segments.
//! - **Offline SQLite FTS5 & tiered retrieval**: deterministic rebuild and
//!   mixed Chinese/English filtered search with zero GitHub API calls.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Datelike, Utc};
use nession_memory::adapter::{
    AdapterCapabilities, GitHubRepoAdapter, GitHubRepoAdapterConfig, ManifestFilter,
    MemoryStorageAdapter, PutManifestReceipt, PutManifestRequest, PutSegmentReceipt,
    PutSegmentRequest, PutTombstoneReceipt, PutTombstoneRequest, RetrievedSegment,
    SegmentCompression, SegmentHead, SegmentLocator,
};
use nession_memory::{
    discover_agy, discover_claude, discover_codex, AttributionPolicy, BatchOutcome,
    CheckpointStore, CuratedMemoryStore, DefaultRetrievalRequest, DiscoveredSource,
    DiscoveryOptions, FtsRebuildReport, FtsSearchQuery, LocalMemoryFtsIndex, MemoryBranchLayout,
    MemoryCredentialProvider, MemoryError, MemoryKind, MemoryScope, MemoryStatus, MemorySyncConfig,
    MemorySyncCoordinator, NoopLocalCredentialProvider, RedactionGate, ShardAdapterRegistry,
    ShardCatalog, SyncCycleRequest, SyncCycleStats, TieredRetrievalPolicy, TieredRetriever,
};
use nession_protocol::contracts::memory::v1::{
    AgentMemoryError, AgentMemoryRetrievePayload, AgentMemoryRetrieveResponse,
    AgentMemorySearchPayload, AgentMemorySearchResponse, AgentMemoryStatusResponse,
    AgentMemorySyncPayload, AgentMemorySyncResponse, MemoryBatchOutcomeKind,
    MemoryColdArchivePointerDto, MemoryCuratedRecordDto, MemoryFtsRebuildSummary,
    MemoryHotConversationDto, MemoryRecordKind, MemoryRecordScope, MemoryRecordStatus,
    MemoryRetrievalCoverageDto, MemorySearchHitDto, MemorySyncStatsSummary,
};
use tokio::sync::{watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

/// Local filesystem paths owned by [`MemoryRuntime`].
///
/// Construction is pure and never touches the filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRuntimePaths {
    pub root_dir: PathBuf,
    pub checkpoints_db: PathBuf,
    pub fts_db: PathBuf,
    pub staging_bare_dir: PathBuf,
    pub curated_root: PathBuf,
    pub shard_catalog_path: PathBuf,
}

impl MemoryRuntimePaths {
    /// Resolve all Memory runtime paths under an explicit root directory.
    /// Does not create any directories or files.
    pub fn under_dir(root: impl AsRef<Path>) -> Self {
        let root_dir = root.as_ref().to_path_buf();
        let curated_root = root_dir.join("curated");
        let shard_catalog_path = curated_root
            .join("main")
            .join("catalog")
            .join("shards.json");
        Self {
            checkpoints_db: root_dir.join("checkpoints.sqlite"),
            fts_db: root_dir.join("fts.sqlite"),
            staging_bare_dir: root_dir.join("staging.git"),
            curated_root,
            shard_catalog_path,
            root_dir,
        }
    }

    /// Resolve `$NESSION_HOME/agent/memory` via the canonical path owner.
    pub fn from_nession_home() -> std::io::Result<Self> {
        nession_common::paths::agent_dir().map(|dir| Self::under_dir(dir.join("memory")))
    }

    /// Resolve `$NESSION_HOME/agent/memory` without failing pure constructors.
    pub fn from_nession_home_or_fallback() -> Self {
        Self::from_nession_home().unwrap_or_else(|_| {
            Self::under_dir(PathBuf::from(".nession").join("agent").join("memory"))
        })
    }
}

/// Provider transcript roots scanned when `config.enabled == true`.
#[derive(Debug, Clone)]
pub struct MemoryDiscoveryRoots {
    pub home_dir: Option<PathBuf>,
    pub claude_root: Option<PathBuf>,
    pub codex_root: Option<PathBuf>,
    pub agy_root: Option<PathBuf>,
    pub storage_scope_id: String,
}

impl MemoryDiscoveryRoots {
    /// Empty roots — scans nothing. Used when disabled and in isolated tests.
    pub fn empty() -> Self {
        Self {
            home_dir: None,
            claude_root: None,
            codex_root: None,
            agy_root: None,
            storage_scope_id: "local".to_string(),
        }
    }

    /// Resolve standard local provider roots from `$HOME`.
    /// Only call when `config.enabled == true`.
    pub fn from_host_env() -> Self {
        let home_dir = std::env::var_os("HOME").map(PathBuf::from);
        let (claude_root, codex_root, agy_root) = match home_dir.as_ref() {
            Some(home) => (
                Some(home.join(".claude")),
                Some(home.join(".codex")),
                Some(home.join(".gemini").join("antigravity-cli")),
            ),
            None => (None, None, None),
        };
        Self {
            home_dir,
            claude_root,
            codex_root,
            agy_root,
            storage_scope_id: "local".to_string(),
        }
    }
}

/// Construction options for [`MemoryRuntime`].
pub struct MemoryRuntimeOptions {
    pub config: MemorySyncConfig,
    pub agent_id: String,
    pub paths: MemoryRuntimePaths,
    pub discovery_roots: MemoryDiscoveryRoots,
    pub remote_url: Option<String>,
    pub credential_provider: Arc<dyn MemoryCredentialProvider>,
    pub adapter_override: Option<Arc<dyn MemoryStorageAdapter>>,
}

impl MemoryRuntimeOptions {
    pub fn disabled(agent_id: impl Into<String>, paths: MemoryRuntimePaths) -> Self {
        Self {
            config: MemorySyncConfig::default(),
            agent_id: agent_id.into(),
            paths,
            discovery_roots: MemoryDiscoveryRoots::empty(),
            remote_url: None,
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: None,
        }
    }
}

#[derive(Debug, Default)]
struct RuntimeStatusSnapshot {
    total_sync_runs: u64,
    last_sync_at: Option<DateTime<Utc>>,
    last_batch_at: Option<DateTime<Utc>>,
    last_batch_outcome: Option<MemoryBatchOutcomeKind>,
    last_commit_oid: Option<String>,
    last_fts_rebuild: Option<MemoryFtsRebuildSummary>,
    last_error: Option<String>,
}

/// Guard ensuring `background_task_running` clears even if the task exits early.
struct RunningFlagGuard {
    flag: Arc<AtomicBool>,
}

impl Drop for RunningFlagGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

/// Handle returned by [`MemoryRuntime::start_background_scheduler`] when enabled.
pub struct MemoryRuntimeShutdown {
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl MemoryRuntimeShutdown {
    /// Signal the background scheduler to stop and wait for clean exit.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
    }
}

/// Read-only empty adapter used for offline curated-only tiered retrieval when
/// no remote archive adapter is attached.
struct EmptyMemoryStorageAdapter;

#[async_trait]
impl MemoryStorageAdapter for EmptyMemoryStorageAdapter {
    fn capabilities(&self) -> AdapterCapabilities {
        AdapterCapabilities {
            adapter_name: "empty_offline".to_string(),
            compression: SegmentCompression::Identity,
            supports_conditional_put: false,
            supports_batch_commit: false,
            supports_per_node_refs: false,
            supports_client_aead: false,
        }
    }

    async fn put_segment(&self, _req: PutSegmentRequest) -> Result<PutSegmentReceipt, MemoryError> {
        Err(MemoryError::Storage(
            "empty offline adapter does not accept writes".into(),
        ))
    }

    async fn put_manifest(
        &self,
        _req: PutManifestRequest,
    ) -> Result<PutManifestReceipt, MemoryError> {
        Err(MemoryError::Storage(
            "empty offline adapter does not accept writes".into(),
        ))
    }

    async fn get_segment(&self, locator: &SegmentLocator) -> Result<RetrievedSegment, MemoryError> {
        Err(MemoryError::Storage(format!(
            "segment unavailable offline: {}",
            locator.relative_path()
        )))
    }

    async fn head_segment(
        &self,
        _locator: &SegmentLocator,
    ) -> Result<Option<SegmentHead>, MemoryError> {
        Ok(None)
    }

    async fn list_manifests(
        &self,
        _filter: &ManifestFilter,
    ) -> Result<Vec<nession_memory::ConversationManifest>, MemoryError> {
        Ok(Vec::new())
    }

    async fn put_tombstone(
        &self,
        _req: PutTombstoneRequest,
    ) -> Result<PutTombstoneReceipt, MemoryError> {
        Err(MemoryError::Storage(
            "empty offline adapter does not accept writes".into(),
        ))
    }
}

/// Agent-owned Memory Runtime host coordinating local SQLite WAL checkpoints,
/// offline FTS5 search, scheduled/on-demand sync, and typed RPC handlers.
pub struct MemoryRuntime {
    config: MemorySyncConfig,
    target_ref: String,
    paths: MemoryRuntimePaths,
    discovery_roots: MemoryDiscoveryRoots,
    remote_url: Option<String>,
    credential_provider: Arc<dyn MemoryCredentialProvider>,
    adapter_override: Option<Arc<dyn MemoryStorageAdapter>>,
    sync_gate: AsyncMutex<()>,
    fts_gate: AsyncMutex<()>,
    sqlite_opened: AtomicBool,
    background_task_running: Arc<AtomicBool>,
    discovery_scans: AtomicU64,
    status_state: std::sync::Mutex<RuntimeStatusSnapshot>,
}

impl MemoryRuntime {
    /// Pure constructor: opens zero SQLite files, creates zero directories,
    /// scans zero provider directories, and spawns zero background tasks.
    pub fn new(options: MemoryRuntimeOptions) -> Self {
        let mut config = options.config;
        let effective_agent_id = if !config.agent_id.trim().is_empty() {
            config.agent_id.trim().to_string()
        } else {
            options.agent_id.trim().to_string()
        };
        config.agent_id = effective_agent_id.clone();
        let target_ref = format!("refs/memory/nodes/{effective_agent_id}");
        Self {
            config,
            target_ref,
            paths: options.paths,
            discovery_roots: options.discovery_roots,
            remote_url: options.remote_url,
            credential_provider: options.credential_provider,
            adapter_override: options.adapter_override,
            sync_gate: AsyncMutex::new(()),
            fts_gate: AsyncMutex::new(()),
            sqlite_opened: AtomicBool::new(false),
            background_task_running: Arc::new(AtomicBool::new(false)),
            discovery_scans: AtomicU64::new(0),
            status_state: std::sync::Mutex::new(RuntimeStatusSnapshot::default()),
        }
    }

    /// Construct a default-quiet disabled runtime.
    pub fn disabled(agent_id: impl Into<String>, paths: MemoryRuntimePaths) -> Self {
        Self::new(MemoryRuntimeOptions::disabled(agent_id, paths))
    }

    /// Construct from [`AgentConfig::memory`](crate::config::AgentConfig::memory).
    ///
    /// When `config.enabled == false`, uses empty discovery roots, no remote URL,
    /// and [`NoopLocalCredentialProvider`]. When `config.enabled == true`,
    /// resolves host provider roots lazily on sync and keeps
    /// [`NoopLocalCredentialProvider`] fail-closed until a real credential
    /// provider is explicitly wired.
    pub fn from_agent_config(
        config: &MemorySyncConfig,
        agent_id: impl Into<String>,
        paths: MemoryRuntimePaths,
    ) -> Self {
        let discovery_roots = if config.enabled {
            MemoryDiscoveryRoots::from_host_env()
        } else {
            MemoryDiscoveryRoots::empty()
        };
        Self::new(MemoryRuntimeOptions {
            config: config.clone(),
            agent_id: agent_id.into(),
            paths,
            discovery_roots,
            remote_url: None,
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: None,
        })
    }

    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn target_ref(&self) -> &str {
        &self.target_ref
    }

    pub fn paths(&self) -> &MemoryRuntimePaths {
        &self.paths
    }

    pub fn sqlite_opened(&self) -> bool {
        self.sqlite_opened.load(Ordering::Acquire)
    }

    pub fn background_task_running(&self) -> bool {
        self.background_task_running.load(Ordering::Acquire)
    }

    pub fn discovery_scan_count(&self) -> u64 {
        self.discovery_scans.load(Ordering::Acquire)
    }

    /// Start the periodic background sync scheduler if and only if
    /// `config.enabled == true`.
    ///
    /// When disabled, returns `None` immediately and spawns zero tasks.
    pub fn start_background_scheduler(self: &Arc<Self>) -> Option<MemoryRuntimeShutdown> {
        if !self.config.enabled {
            return None;
        }
        let interval_secs = self.config.batch_interval_secs.max(1);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let runtime = Arc::clone(self);
        let running_flag = Arc::clone(&self.background_task_running);
        running_flag.store(true, Ordering::Release);

        let task = tokio::spawn(async move {
            let _guard = RunningFlagGuard { flag: running_flag };
            let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate t=0 tick so startup never triggers eager scans/uploads.
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            debug!("Memory runtime background scheduler shutting down");
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        let resp = runtime
                            .sync_at(
                                AgentMemorySyncPayload {
                                    force_immediate: false,
                                    rebuild_fts: false,
                                    commit_message: Some("scheduled memory sync".to_string()),
                                },
                                Utc::now(),
                            )
                            .await;
                        if resp.ok {
                            debug!(
                                batch_outcome = ?resp.batch_outcome,
                                entries_written = resp.entries_written,
                                "Scheduled memory sync cycle completed"
                            );
                        } else if let Some(err) = resp.error {
                            warn!(
                                code = %err.code,
                                message = %err.message,
                                "Scheduled memory sync cycle failed"
                            );
                        }
                    }
                }
            }
        });

        info!(
            target_ref = %self.target_ref,
            interval_secs,
            "Memory runtime background scheduler started"
        );
        Some(MemoryRuntimeShutdown { shutdown_tx, task })
    }

    /// Pure in-memory status snapshot (`agent.memory.status`).
    /// Never opens SQLite files, scans directories, or performs I/O.
    pub fn status(&self) -> AgentMemoryStatusResponse {
        let snap = self
            .status_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        AgentMemoryStatusResponse {
            enabled: self.config.enabled,
            agent_id: self.config.agent_id.clone(),
            target_ref: self.target_ref.clone(),
            background_task_running: self.background_task_running.load(Ordering::Acquire),
            sqlite_opened: self.sqlite_opened.load(Ordering::Acquire),
            batch_interval_secs: self.config.batch_interval_secs,
            storage_root: self.paths.root_dir.display().to_string(),
            checkpoints_db_path: self.paths.checkpoints_db.display().to_string(),
            fts_db_path: self.paths.fts_db.display().to_string(),
            total_sync_runs: snap.total_sync_runs,
            last_sync_at: snap.last_sync_at.map(|dt| dt.to_rfc3339()),
            last_batch_outcome: snap.last_batch_outcome,
            last_commit_oid: snap.last_commit_oid.clone(),
            last_fts_rebuild: snap.last_fts_rebuild.clone(),
            last_error: snap.last_error.clone(),
        }
    }

    /// Execute an on-demand sync cycle (`agent.memory.sync`).
    pub async fn sync(&self, req: AgentMemorySyncPayload) -> AgentMemorySyncResponse {
        self.sync_at(req, Utc::now()).await
    }

    /// Execute a sync cycle with an explicit timestamp (deterministic tests).
    pub async fn sync_at(
        &self,
        req: AgentMemorySyncPayload,
        now: DateTime<Utc>,
    ) -> AgentMemorySyncResponse {
        if !self.config.enabled {
            return AgentMemorySyncResponse {
                ok: true,
                enabled: false,
                batch_outcome: MemoryBatchOutcomeKind::Disabled,
                target_ref: self.target_ref.clone(),
                commit_oid: None,
                entries_written: 0,
                stats: MemorySyncStatsSummary::default(),
                fts_rebuild: None,
                error: None,
            };
        }

        let _sync_guard = self.sync_gate.lock().await;

        let adapter = match self.resolve_write_adapter().await {
            Ok(adapter) => adapter,
            Err(err) => {
                self.record_error(now, &err.message);
                return self.sync_error_response(err);
            }
        };

        let last_batch_at = {
            self.status_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .last_batch_at
        };

        // Honor batch interval before opening SQLite or scanning provider trees.
        if !req.force_immediate {
            if let Some(last) = last_batch_at {
                let elapsed = now.signed_duration_since(last).num_seconds();
                let min_interval =
                    i64::try_from(self.config.batch_interval_secs).unwrap_or(i64::MAX);
                if elapsed < min_interval {
                    self.record_sync_outcome(now, MemoryBatchOutcomeKind::IntervalNotElapsed, None);
                    return AgentMemorySyncResponse {
                        ok: true,
                        enabled: true,
                        batch_outcome: MemoryBatchOutcomeKind::IntervalNotElapsed,
                        target_ref: self.target_ref.clone(),
                        commit_oid: None,
                        entries_written: 0,
                        stats: MemorySyncStatsSummary::default(),
                        fts_rebuild: None,
                        error: None,
                    };
                }
            }
        }

        let sources = match self.discover_sources() {
            Ok(sources) => sources,
            Err(err) => {
                let mapped = map_memory_error(&err);
                self.record_error(now, &mapped.message);
                return self.sync_error_response(mapped);
            }
        };

        let checkpoints = match CheckpointStore::open(&self.paths.checkpoints_db) {
            Ok(store) => {
                self.sqlite_opened.store(true, Ordering::Release);
                store
            }
            Err(err) => {
                let mapped = map_memory_error(&err);
                self.record_error(now, &mapped.message);
                return self.sync_error_response(mapped);
            }
        };

        let mut catalog = match self.load_or_init_shard_catalog(now) {
            Ok(catalog) => catalog,
            Err(err) => {
                let mapped = map_memory_error(&err);
                self.record_error(now, &mapped.message);
                return self.sync_error_response(mapped);
            }
        };

        let commit_message = req
            .commit_message
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| format!("memory sync {}", now.to_rfc3339()));

        let coordinator =
            MemorySyncCoordinator::new(self.config.clone(), RedactionGate::new(), adapter);
        let report = match coordinator
            .run_cycle(
                &checkpoints,
                Some(&mut catalog),
                SyncCycleRequest {
                    sources,
                    now,
                    force_immediate: req.force_immediate,
                    last_batch_at,
                    commit_message,
                },
            )
            .await
        {
            Ok(report) => report,
            Err(err) => {
                let mapped = map_memory_error(&err);
                self.record_error(now, &mapped.message);
                return self.sync_error_response(mapped);
            }
        };

        let (batch_outcome, commit_oid, entries_written) = match report.batch_outcome {
            BatchOutcome::Disabled => (MemoryBatchOutcomeKind::Disabled, None, 0u64),
            BatchOutcome::IntervalNotElapsed => {
                (MemoryBatchOutcomeKind::IntervalNotElapsed, None, 0u64)
            }
            BatchOutcome::SkippedNoOp => (MemoryBatchOutcomeKind::SkippedNoOp, None, 0u64),
            BatchOutcome::Flushed(receipt) => {
                if let Err(err) = catalog.save_json(&self.paths.shard_catalog_path) {
                    let mapped = map_memory_error(&err);
                    self.record_error(now, &mapped.message);
                    return self.sync_error_response(mapped);
                }
                (
                    MemoryBatchOutcomeKind::Flushed,
                    receipt.commit_oid,
                    to_u64(receipt.entries_written),
                )
            }
        };

        let stats_summary = map_sync_stats(&report.stats);
        let first_error = report.stats.errors.first().map(|e| {
            AgentMemoryError::new(
                "source_sync_error",
                format!("{}: {}", e.conversation_id, e.reason),
            )
        });

        let mut fts_rebuild = None;
        if req.rebuild_fts {
            match self.rebuild_fts().await {
                Ok(r) => fts_rebuild = Some(map_fts_rebuild(&r)),
                Err(err) => {
                    let mapped = map_memory_error(&err);
                    self.record_error(now, &mapped.message);
                    return AgentMemorySyncResponse {
                        ok: false,
                        enabled: true,
                        batch_outcome,
                        target_ref: self.target_ref.clone(),
                        commit_oid,
                        entries_written,
                        stats: stats_summary,
                        fts_rebuild: None,
                        error: Some(mapped),
                    };
                }
            }
        }

        if let Some(ref err) = first_error {
            self.record_sync_outcome_with_error(
                now,
                batch_outcome,
                commit_oid.clone(),
                &err.message,
            );
        } else {
            self.record_sync_outcome(now, batch_outcome, commit_oid.clone());
        }

        AgentMemorySyncResponse {
            ok: first_error.is_none(),
            enabled: true,
            batch_outcome,
            target_ref: self.target_ref.clone(),
            commit_oid,
            entries_written,
            stats: stats_summary,
            fts_rebuild,
            error: first_error,
        }
    }

    /// Deterministically rebuild `$NESSION_HOME/agent/memory/fts.sqlite` from
    /// local `< 350 KiB` curated `main` Markdown files with zero network calls.
    pub async fn rebuild_fts(&self) -> Result<FtsRebuildReport, MemoryError> {
        if !self.config.enabled {
            return Err(MemoryError::Validation("memory runtime is disabled".into()));
        }
        let _fts_guard = self.fts_gate.lock().await;
        let index = LocalMemoryFtsIndex::open(&self.paths.fts_db)?;
        self.sqlite_opened.store(true, Ordering::Release);
        let mut index = index;
        let report = index
            .rebuild_from_main_dir(&self.paths.curated_root.join("main"), &RedactionGate::new())?;
        let summary = map_fts_rebuild(&report);
        self.status_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_fts_rebuild = Some(summary);
        Ok(report)
    }

    /// Execute an offline mixed Chinese/English filtered search (`agent.memory.search`).
    pub async fn search(&self, req: AgentMemorySearchPayload) -> AgentMemorySearchResponse {
        if !self.config.enabled {
            return AgentMemorySearchResponse {
                ok: false,
                enabled: false,
                hits: Vec::new(),
                rebuild: None,
                error: Some(AgentMemoryError::new(
                    "memory_disabled",
                    "memory runtime is disabled",
                )),
            };
        }

        let updated_after =
            match parse_optional_rfc3339(req.updated_after.as_deref(), "updated_after") {
                Ok(dt) => dt,
                Err(err) => {
                    return AgentMemorySearchResponse {
                        ok: false,
                        enabled: true,
                        hits: Vec::new(),
                        rebuild: None,
                        error: Some(err),
                    };
                }
            };
        let updated_before =
            match parse_optional_rfc3339(req.updated_before.as_deref(), "updated_before") {
                Ok(dt) => dt,
                Err(err) => {
                    return AgentMemorySearchResponse {
                        ok: false,
                        enabled: true,
                        hits: Vec::new(),
                        rebuild: None,
                        error: Some(err),
                    };
                }
            };

        let _fts_guard = self.fts_gate.lock().await;
        let mut index = match LocalMemoryFtsIndex::open(&self.paths.fts_db) {
            Ok(index) => {
                self.sqlite_opened.store(true, Ordering::Release);
                index
            }
            Err(err) => {
                return AgentMemorySearchResponse {
                    ok: false,
                    enabled: true,
                    hits: Vec::new(),
                    rebuild: None,
                    error: Some(map_memory_error(&err)),
                };
            }
        };

        let rebuild_summary = if req.rebuild_index {
            match index
                .rebuild_from_main_dir(&self.paths.curated_root.join("main"), &RedactionGate::new())
            {
                Ok(report) => {
                    let summary = map_fts_rebuild(&report);
                    self.status_state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .last_fts_rebuild = Some(summary.clone());
                    Some(summary)
                }
                Err(err) => {
                    return AgentMemorySearchResponse {
                        ok: false,
                        enabled: true,
                        hits: Vec::new(),
                        rebuild: None,
                        error: Some(map_memory_error(&err)),
                    };
                }
            }
        } else {
            None
        };

        let query = FtsSearchQuery {
            text: req.text,
            kinds: req.kinds.into_iter().map(to_memory_kind).collect(),
            scopes: req.scopes.into_iter().map(to_memory_scope).collect(),
            statuses: req.statuses.into_iter().map(to_memory_status).collect(),
            project_id: req.project_id,
            updated_after,
            updated_before,
            limit: req.limit.map_or(0, |n| n as usize),
        };

        match index.search(&query) {
            Ok(hits) => AgentMemorySearchResponse {
                ok: true,
                enabled: true,
                hits: hits
                    .into_iter()
                    .map(|hit| MemorySearchHitDto {
                        memory_id: hit.memory_id,
                        kind: from_memory_kind(hit.kind),
                        scope: from_memory_scope(hit.scope),
                        project_id: hit.project_id,
                        claim_key: hit.claim_key,
                        version: hit.version,
                        status: from_memory_status(hit.status),
                        title: hit.title,
                        updated_at: hit.updated_at.to_rfc3339(),
                        score: hit.score,
                        snippet: hit.snippet,
                    })
                    .collect(),
                rebuild: rebuild_summary,
                error: None,
            },
            Err(err) => AgentMemorySearchResponse {
                ok: false,
                enabled: true,
                hits: Vec::new(),
                rebuild: rebuild_summary,
                error: Some(map_memory_error(&err)),
            },
        }
    }

    /// Execute default tiered retrieval (`agent.memory.retrieve`).
    /// Returns only active curated Memory records plus bounded hot-window slices;
    /// cold `>7d` archive segments are never fetched automatically.
    pub async fn retrieve(&self, req: AgentMemoryRetrievePayload) -> AgentMemoryRetrieveResponse {
        if !self.config.enabled {
            return AgentMemoryRetrieveResponse {
                ok: false,
                enabled: false,
                curated_records: Vec::new(),
                hot_conversations: Vec::new(),
                cold_archive_omitted: Vec::new(),
                coverage: MemoryRetrievalCoverageDto::default(),
                error: Some(AgentMemoryError::new(
                    "memory_disabled",
                    "memory runtime is disabled",
                )),
            };
        }

        let _fts_guard = self.fts_gate.lock().await;
        let store = match CuratedMemoryStore::new(
            MemoryBranchLayout::from_root(&self.paths.curated_root),
            RedactionGate::new(),
        ) {
            Ok(store) => store,
            Err(err) => return retrieve_error_response(map_memory_error(&err)),
        };

        let fts = match LocalMemoryFtsIndex::open(&self.paths.fts_db) {
            Ok(fts) => {
                self.sqlite_opened.store(true, Ordering::Release);
                fts
            }
            Err(err) => return retrieve_error_response(map_memory_error(&err)),
        };

        let now = Utc::now();
        let catalog = match self.load_or_init_shard_catalog(now) {
            Ok(catalog) => catalog,
            Err(err) => return retrieve_error_response(map_memory_error(&err)),
        };

        let hot_adapter = match self.resolve_read_adapter().await {
            Ok(adapter) => adapter,
            Err(err) => return retrieve_error_response(err),
        };
        let registry = ShardAdapterRegistry::new(hot_adapter, catalog);
        let retriever = TieredRetriever::new(&store, Some(&fts), &registry);

        let defaults = TieredRetrievalPolicy::default();
        let policy = TieredRetrievalPolicy {
            hot_window_days: req.hot_window_days.unwrap_or(defaults.hot_window_days),
            max_hot_bytes: req
                .max_hot_bytes
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(defaults.max_hot_bytes),
            max_hot_tokens: req
                .max_hot_tokens
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(defaults.max_hot_tokens),
            max_curated_records: req
                .max_curated_records
                .map_or(defaults.max_curated_records, |v| v as usize),
        };

        let query = if req.query_text.is_some()
            || !req.kinds.is_empty()
            || !req.scopes.is_empty()
            || req.project_id.is_some()
        {
            Some(FtsSearchQuery {
                text: req.query_text.unwrap_or_default(),
                kinds: req.kinds.into_iter().map(to_memory_kind).collect(),
                scopes: req.scopes.into_iter().map(to_memory_scope).collect(),
                statuses: Vec::new(),
                project_id: req.project_id,
                updated_after: None,
                updated_before: None,
                limit: policy.max_curated_records,
            })
        } else {
            None
        };

        let default_req = DefaultRetrievalRequest {
            agent_id: self.config.agent_id.clone(),
            now,
            policy,
            query,
            manifest_filter: ManifestFilter {
                provider_id: req.provider_id,
                storage_scope_id: req.storage_scope_id,
                conversation_id: req.conversation_id,
            },
            requested_identities: Vec::new(),
        };

        match retriever.retrieve_default(&default_req).await {
            Ok(resp) => AgentMemoryRetrieveResponse {
                ok: true,
                enabled: true,
                curated_records: resp
                    .curated_records
                    .into_iter()
                    .map(|rec| MemoryCuratedRecordDto {
                        memory_id: rec.memory_id,
                        kind: from_memory_kind(rec.kind),
                        scope: from_memory_scope(rec.scope),
                        project_id: rec.project_id,
                        claim_key: rec.claim_key,
                        version: rec.version,
                        status: from_memory_status(rec.status),
                        title: rec.title,
                        tags: rec.tags,
                        body_md: rec.body_md,
                        updated_at: rec.updated_at.to_rfc3339(),
                        provenance_count: to_u64(rec.provenance.len()),
                    })
                    .collect(),
                hot_conversations: resp
                    .hot_conversations
                    .into_iter()
                    .map(|item| MemoryHotConversationDto {
                        provider_id: item.identity.provider_id,
                        storage_scope_id: item.identity.storage_scope_id,
                        conversation_id: item.identity.conversation_id,
                        last_activity_at: item.last_activity_at.to_rfc3339(),
                        bytes_returned: to_u64(item.bytes_returned),
                        estimated_tokens: to_u64(item.estimated_tokens),
                        lines: item.lines,
                    })
                    .collect(),
                cold_archive_omitted: resp
                    .cold_archive_omitted
                    .into_iter()
                    .map(|ptr| MemoryColdArchivePointerDto {
                        provider_id: ptr.identity.provider_id,
                        storage_scope_id: ptr.identity.storage_scope_id,
                        conversation_id: ptr.identity.conversation_id,
                        last_activity_at: ptr.last_activity_at.to_rfc3339(),
                        source_generation: ptr.source_generation,
                        year: ptr.year,
                        month: ptr.month,
                        resolved_shard: ptr.resolved_shard,
                    })
                    .collect(),
                coverage: MemoryRetrievalCoverageDto {
                    hot_included: to_u64(resp.coverage_summary.hot_included),
                    hot_budget_truncated: to_u64(resp.coverage_summary.hot_budget_truncated),
                    cold_filtered: to_u64(resp.coverage_summary.cold_filtered),
                    pruned_or_unavailable: to_u64(resp.coverage_summary.pruned_or_unavailable),
                    absent_or_empty: to_u64(resp.coverage_summary.absent_or_empty),
                    cold_segments_fetched: to_u64(resp.cold_segments_fetched),
                },
                error: None,
            },
            Err(err) => retrieve_error_response(map_memory_error(&err)),
        }
    }

    fn discover_sources(&self) -> Result<Vec<DiscoveredSource>, MemoryError> {
        self.discovery_scans.fetch_add(1, Ordering::Release);
        let policy =
            AttributionPolicy::from_config(&self.config, self.discovery_roots.home_dir.clone());
        let opts = DiscoveryOptions {
            storage_scope_id: self.discovery_roots.storage_scope_id.clone(),
            policy,
            ..DiscoveryOptions::default()
        };
        let mut sources = Vec::new();
        if let Some(ref root) = self.discovery_roots.claude_root {
            sources.extend(discover_claude(root, &opts)?.sources);
        }
        if let Some(ref root) = self.discovery_roots.codex_root {
            sources.extend(discover_codex(root, &opts)?.sources);
        }
        if let Some(ref root) = self.discovery_roots.agy_root {
            sources.extend(discover_agy(root, &opts)?.sources);
        }
        Ok(sources)
    }

    async fn resolve_write_adapter(
        &self,
    ) -> Result<Arc<dyn MemoryStorageAdapter>, AgentMemoryError> {
        if let Some(ref adapter) = self.adapter_override {
            return Ok(Arc::clone(adapter));
        }
        let Some(ref remote_url) = self.remote_url else {
            return Err(AgentMemoryError::new(
                "remote_not_configured",
                "no memory storage remote is configured",
            ));
        };
        if is_forbidden_upstream_repo(remote_url) {
            return Err(AgentMemoryError::new(
                "forbidden_remote",
                "memory sync must never target BestNathan/nession",
            ));
        }
        // Fail closed BEFORE initializing bare staging repo or invoking git ls-remote.
        self.credential_provider
            .resolve_git_credential(remote_url, &self.config.agent_id)
            .await
            .map_err(|err| map_memory_error(&err))?;

        let adapter = GitHubRepoAdapter::new(
            GitHubRepoAdapterConfig {
                staging_bare_dir: self.paths.staging_bare_dir.clone(),
                remote_url: remote_url.clone(),
                agent_id: self.config.agent_id.clone(),
                max_push_retries: 3,
            },
            Arc::clone(&self.credential_provider),
        )
        .map_err(|err| map_memory_error(&err))?;
        Ok(Arc::new(adapter))
    }

    async fn resolve_read_adapter(
        &self,
    ) -> Result<Arc<dyn MemoryStorageAdapter>, AgentMemoryError> {
        if self.adapter_override.is_some() || self.remote_url.is_some() {
            self.resolve_write_adapter().await
        } else {
            Ok(Arc::new(EmptyMemoryStorageAdapter))
        }
    }

    fn load_or_init_shard_catalog(&self, now: DateTime<Utc>) -> Result<ShardCatalog, MemoryError> {
        if self.paths.shard_catalog_path.is_file() {
            ShardCatalog::load_json(&self.paths.shard_catalog_path)
        } else {
            ShardCatalog::new(
                self.config.shard_policy.clone(),
                now.year(),
                now.month(),
                now,
            )
        }
    }

    fn sync_error_response(&self, error: AgentMemoryError) -> AgentMemorySyncResponse {
        AgentMemorySyncResponse {
            ok: false,
            enabled: self.config.enabled,
            batch_outcome: MemoryBatchOutcomeKind::SkippedNoOp,
            target_ref: self.target_ref.clone(),
            commit_oid: None,
            entries_written: 0,
            stats: MemorySyncStatsSummary::default(),
            fts_rebuild: None,
            error: Some(error),
        }
    }

    fn record_error(&self, now: DateTime<Utc>, message: &str) {
        let mut snap = self
            .status_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        snap.total_sync_runs = snap.total_sync_runs.saturating_add(1);
        snap.last_sync_at = Some(now);
        snap.last_error = Some(message.to_string());
    }

    fn record_sync_outcome(
        &self,
        now: DateTime<Utc>,
        outcome: MemoryBatchOutcomeKind,
        commit_oid: Option<String>,
    ) {
        let mut snap = self
            .status_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        snap.total_sync_runs = snap.total_sync_runs.saturating_add(1);
        snap.last_sync_at = Some(now);
        if outcome == MemoryBatchOutcomeKind::Flushed {
            snap.last_batch_at = Some(now);
        }
        snap.last_batch_outcome = Some(outcome);
        if commit_oid.is_some() {
            snap.last_commit_oid = commit_oid;
        }
        snap.last_error = None;
    }

    fn record_sync_outcome_with_error(
        &self,
        now: DateTime<Utc>,
        outcome: MemoryBatchOutcomeKind,
        commit_oid: Option<String>,
        message: &str,
    ) {
        let mut snap = self
            .status_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        snap.total_sync_runs = snap.total_sync_runs.saturating_add(1);
        snap.last_sync_at = Some(now);
        if outcome == MemoryBatchOutcomeKind::Flushed {
            snap.last_batch_at = Some(now);
        }
        snap.last_batch_outcome = Some(outcome);
        if commit_oid.is_some() {
            snap.last_commit_oid = commit_oid;
        }
        snap.last_error = Some(message.to_string());
    }
}

/// Refuse any URL or local path referencing the protected `BestNathan/nession` repo.
pub fn is_forbidden_upstream_repo(remote_url: &str) -> bool {
    let normalized = remote_url
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_ascii_lowercase();
    normalized.ends_with("/bestnathan/nession") || normalized.ends_with(":bestnathan/nession")
}

fn map_memory_error(err: &MemoryError) -> AgentMemoryError {
    let code = match err {
        MemoryError::CredentialDenied { .. } => "credential_denied",
        MemoryError::RedactionBlocked { .. } | MemoryError::FailClosedRedactorError { .. } => {
            "redaction_blocked"
        }
        MemoryError::CuratedFileTooLarge { .. } => "curated_file_too_large",
        MemoryError::BranchPolicyViolation(_) => "branch_policy_violation",
        MemoryError::ImmutableSegmentConflict { .. } => "immutable_segment_conflict",
        MemoryError::ShardBudgetExceeded { .. } => "shard_budget_exceeded",
        MemoryError::SegmentSizeExceeded { .. } => "segment_size_exceeded",
        MemoryError::Validation(_) | MemoryError::InvalidInput(_) => "invalid_request",
        MemoryError::Checkpoint(_) => "checkpoint_error",
        MemoryError::Index(_) => "index_error",
        MemoryError::Storage(_) => "storage_error",
        MemoryError::ConflictState(_) => "conflict_state",
        MemoryError::ConcurrencyConflict(_) => "concurrency_conflict",
        MemoryError::Discovery(_) => "discovery_error",
        MemoryError::NotFound(_) => "not_found",
        MemoryError::BudgetExceeded { .. } => "budget_exceeded",
        MemoryError::Io { .. } => "io_error",
    };
    AgentMemoryError::new(code, err.to_string())
}

fn retrieve_error_response(error: AgentMemoryError) -> AgentMemoryRetrieveResponse {
    AgentMemoryRetrieveResponse {
        ok: false,
        enabled: true,
        curated_records: Vec::new(),
        hot_conversations: Vec::new(),
        cold_archive_omitted: Vec::new(),
        coverage: MemoryRetrievalCoverageDto::default(),
        error: Some(error),
    }
}

fn parse_optional_rfc3339(
    raw: Option<&str>,
    field: &str,
) -> Result<Option<DateTime<Utc>>, AgentMemoryError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    DateTime::parse_from_rfc3339(s)
        .map(|dt| Some(dt.with_timezone(&Utc)))
        .map_err(|e| AgentMemoryError::new("invalid_request", format!("invalid {field}: {e}")))
}

fn map_sync_stats(stats: &SyncCycleStats) -> MemorySyncStatsSummary {
    MemorySyncStatsSummary {
        considered: to_u64(stats.considered),
        excluded_by_policy: to_u64(stats.excluded_by_policy),
        unchanged: to_u64(stats.unchanged),
        rewritten_generations: to_u64(stats.rewritten_generations),
        empty_no_transcript: to_u64(stats.empty_no_transcript),
        pruning_gaps: to_u64(stats.pruning_gaps),
        segments_created: to_u64(stats.segments_created),
        segments_deduplicated: to_u64(stats.segments_deduplicated),
        segments_skipped_resumed: to_u64(stats.segments_skipped_resumed),
        manifests_written: to_u64(stats.manifests_written),
        redactions_applied: to_u64(stats.redactions_applied),
        blocked_redaction: to_u64(stats.blocked_redaction),
        error_count: to_u64(stats.errors.len()),
    }
}

fn map_fts_rebuild(report: &FtsRebuildReport) -> MemoryFtsRebuildSummary {
    MemoryFtsRebuildSummary {
        files_scanned: to_u64(report.files_scanned),
        active_indexed: to_u64(report.active_indexed),
        other_status_indexed: to_u64(report.other_status_indexed),
        retracted_tombstones: to_u64(report.retracted_tombstones),
        max_file_bytes: to_u64(report.max_file_bytes),
        index_digest: report.index_digest.clone(),
        elapsed_ms: report.elapsed_ms,
    }
}

fn to_u64(val: usize) -> u64 {
    u64::try_from(val).unwrap_or(u64::MAX)
}

fn to_memory_kind(kind: MemoryRecordKind) -> MemoryKind {
    match kind {
        MemoryRecordKind::Fact => MemoryKind::Fact,
        MemoryRecordKind::Preference => MemoryKind::Preference,
        MemoryRecordKind::TechnicalDecision => MemoryKind::TechnicalDecision,
        MemoryRecordKind::DomainKnowledge => MemoryKind::DomainKnowledge,
        MemoryRecordKind::Concept => MemoryKind::Concept,
        MemoryRecordKind::Experience => MemoryKind::Experience,
    }
}

fn from_memory_kind(kind: MemoryKind) -> MemoryRecordKind {
    match kind {
        MemoryKind::Fact => MemoryRecordKind::Fact,
        MemoryKind::Preference => MemoryRecordKind::Preference,
        MemoryKind::TechnicalDecision => MemoryRecordKind::TechnicalDecision,
        MemoryKind::DomainKnowledge => MemoryRecordKind::DomainKnowledge,
        MemoryKind::Concept => MemoryRecordKind::Concept,
        MemoryKind::Experience => MemoryRecordKind::Experience,
    }
}

fn to_memory_scope(scope: MemoryRecordScope) -> MemoryScope {
    match scope {
        MemoryRecordScope::Project => MemoryScope::Project,
        MemoryRecordScope::User => MemoryScope::User,
        MemoryRecordScope::Global => MemoryScope::Global,
    }
}

fn from_memory_scope(scope: MemoryScope) -> MemoryRecordScope {
    match scope {
        MemoryScope::Project => MemoryRecordScope::Project,
        MemoryScope::User => MemoryRecordScope::User,
        MemoryScope::Global => MemoryRecordScope::Global,
    }
}

fn to_memory_status(status: MemoryRecordStatus) -> MemoryStatus {
    match status {
        MemoryRecordStatus::Active => MemoryStatus::Active,
        MemoryRecordStatus::Superseded => MemoryStatus::Superseded,
        MemoryRecordStatus::Contested => MemoryStatus::Contested,
        MemoryRecordStatus::Retracted => MemoryStatus::Retracted,
    }
}

fn from_memory_status(status: MemoryStatus) -> MemoryRecordStatus {
    match status {
        MemoryStatus::Active => MemoryRecordStatus::Active,
        MemoryStatus::Superseded => MemoryRecordStatus::Superseded,
        MemoryStatus::Contested => MemoryRecordStatus::Contested,
        MemoryStatus::Retracted => MemoryRecordStatus::Retracted,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::process::Command;
    use std::sync::atomic::AtomicBool;

    use async_trait::async_trait;
    use chrono::TimeZone;
    use nession_memory::adapter::{
        AdapterCapabilities, BatchFlushReceipt, GitHubRepoAdapter, GitHubRepoAdapterConfig,
        ManifestFilter, MemoryStorageAdapter, PutManifestReceipt, PutManifestRequest,
        PutSegmentReceipt, PutSegmentRequest, PutTombstoneReceipt, PutTombstoneRequest,
        RetrievedSegment, SegmentHead, SegmentLocator,
    };
    use nession_memory::identity::sha256_hex;
    use nession_memory::{
        CanonicalConversationIdentity, MemoryBranch, MemoryError, MemoryProvenance, MemoryRecord,
        MemoryStatus, RecordRange, RetractionMetadata, CURATED_FILE_MAX_BYTES,
        MEMORY_RECORD_SCHEMA_VERSION,
    };
    use nession_protocol::contracts::memory::v1::{
        AGENT_MEMORY_RETRIEVE_WIRE, AGENT_MEMORY_SEARCH_WIRE, AGENT_MEMORY_STATUS_WIRE,
        AGENT_MEMORY_SYNC_WIRE,
    };
    use nession_protocol::{decode_extension_command_response, CommandResponseError, SecretString};
    use serde_json::json;
    use tokio::sync::Mutex as AsyncMutex;

    use super::*;
    use crate::config::AgentConfig;
    use crate::connection::ServerClient;
    use crate::tmux::manager::SessionManager;

    fn test_ts() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2027, 1, 1, 12, 0, 0)
            .single()
            .expect("valid timestamp")
    }

    fn init_bare_repo(path: &Path) {
        let status = Command::new("git")
            .args(["init", "--bare", "--quiet"])
            .arg(path)
            .status()
            .expect("git init --bare");
        assert!(status.success(), "git init --bare failed");
    }

    fn list_refs(repo: &Path) -> Vec<String> {
        let out = Command::new("git")
            .arg("--git-dir")
            .arg(repo)
            .args(["for-each-ref", "--format=%(refname)"])
            .output()
            .expect("git for-each-ref");
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_string)
            .collect()
    }

    struct CuratedRecordSpec<'a> {
        id: &'a str,
        kind: MemoryKind,
        scope: MemoryScope,
        project_id: Option<&'a str>,
        status: MemoryStatus,
        title: &'a str,
        body: &'a str,
    }

    fn write_curated_record(store: &CuratedMemoryStore, spec: CuratedRecordSpec<'_>) {
        let CuratedRecordSpec {
            id,
            kind,
            scope,
            project_id,
            status,
            title,
            body,
        } = spec;
        let ts = test_ts();
        let retraction = (status == MemoryStatus::Retracted).then(|| RetractionMetadata {
            retracted_at: ts,
            reason: "obsolete".into(),
            retracted_by: "owner".into(),
            purge_scheduled_at: None,
            physical_purge_required: true,
        });
        let record = MemoryRecord {
            schema_version: MEMORY_RECORD_SCHEMA_VERSION,
            memory_id: id.into(),
            kind,
            scope,
            project_id: project_id.map(str::to_owned),
            claim_key: format!("claim.{id}"),
            version: 1,
            supersedes: None,
            superseded_ids: Vec::new(),
            status,
            provenance: vec![MemoryProvenance {
                conversation_identity: CanonicalConversationIdentity::new(
                    "codex", "local", "conv-p2a",
                )
                .unwrap(),
                source_generation: 1,
                segment_seq: 1,
                record_range: RecordRange {
                    start_line: 1,
                    end_line: 2,
                },
                source_sha256: sha256_hex(b"segment"),
                extracted_at: ts,
                extractor_version: "v1".into(),
                confidence: 0.95,
                year: Some(2027),
                month: Some(1),
                shard_name: None,
            }],
            conflicts_with: Vec::new(),
            tags: vec!["memory".into(), "检索".into()],
            title: Some(title.into()),
            created_at: ts,
            updated_at: ts,
            retraction,
            body_md: body.into(),
        };
        let rendered = record
            .render_and_validate_for_branch(MemoryBranch::Main, &RedactionGate::new())
            .expect("render curated record");
        let rel = record.relative_path(MemoryBranch::Main).unwrap();
        let target = store.layout().main_dir.join(rel);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, rendered).unwrap();
    }

    struct FaultInjectingAdapter {
        inner: Arc<dyn MemoryStorageAdapter>,
        fail_on_seq: Option<u32>,
        fail_once: AtomicBool,
        put_calls: AsyncMutex<BTreeMap<u32, usize>>,
    }

    impl FaultInjectingAdapter {
        fn new(inner: Arc<dyn MemoryStorageAdapter>, fail_on_seq: Option<u32>) -> Self {
            Self {
                inner,
                fail_on_seq,
                fail_once: AtomicBool::new(fail_on_seq.is_some()),
                put_calls: AsyncMutex::new(BTreeMap::new()),
            }
        }

        async fn call_count(&self, seq: u32) -> usize {
            *self.put_calls.lock().await.get(&seq).unwrap_or(&0)
        }
    }

    #[async_trait]
    impl MemoryStorageAdapter for FaultInjectingAdapter {
        fn capabilities(&self) -> AdapterCapabilities {
            self.inner.capabilities()
        }

        async fn put_segment(
            &self,
            req: PutSegmentRequest,
        ) -> Result<PutSegmentReceipt, MemoryError> {
            let seq = req.key.segment_seq;
            *self.put_calls.lock().await.entry(seq).or_insert(0) += 1;
            if self.fail_on_seq == Some(seq) && self.fail_once.swap(false, Ordering::AcqRel) {
                return Err(MemoryError::Storage(format!(
                    "injected mid-upload failure on segment {seq}"
                )));
            }
            self.inner.put_segment(req).await
        }

        async fn put_manifest(
            &self,
            req: PutManifestRequest,
        ) -> Result<PutManifestReceipt, MemoryError> {
            self.inner.put_manifest(req).await
        }

        async fn get_segment(
            &self,
            locator: &SegmentLocator,
        ) -> Result<RetrievedSegment, MemoryError> {
            self.inner.get_segment(locator).await
        }

        async fn head_segment(
            &self,
            locator: &SegmentLocator,
        ) -> Result<Option<SegmentHead>, MemoryError> {
            self.inner.head_segment(locator).await
        }

        async fn list_manifests(
            &self,
            filter: &ManifestFilter,
        ) -> Result<Vec<nession_memory::ConversationManifest>, MemoryError> {
            self.inner.list_manifests(filter).await
        }

        async fn put_tombstone(
            &self,
            req: PutTombstoneRequest,
        ) -> Result<PutTombstoneReceipt, MemoryError> {
            self.inner.put_tombstone(req).await
        }

        async fn flush_batch(&self, message: &str) -> Result<BatchFlushReceipt, MemoryError> {
            self.inner.flush_batch(message).await
        }
    }

    #[tokio::test]
    async fn sc01_default_quiet_zero_sqlite_zero_scans_zero_tasks_zero_egress() {
        let dir = tempfile::tempdir().unwrap();
        let mem_root = dir.path().join("agent-memory");
        let claude_root = dir.path().join("claude");
        let claude_proj = claude_root.join("projects/-repo");
        fs::create_dir_all(&claude_proj).unwrap();
        fs::write(
            claude_proj.join("conv-quiet.jsonl"),
            "{\"type\":\"user\",\"cwd\":\"/workspace/nession\",\"text\":\"hi\"}\n",
        )
        .unwrap();

        let cfg = AgentConfig::default();
        assert!(!cfg.memory.enabled);

        let paths = MemoryRuntimePaths::under_dir(&mem_root);
        let runtime = Arc::new(MemoryRuntime::new(MemoryRuntimeOptions {
            config: cfg.memory,
            agent_id: "agent-quiet".into(),
            paths: paths.clone(),
            discovery_roots: MemoryDiscoveryRoots {
                home_dir: Some(dir.path().join("fake-home")),
                claude_root: Some(claude_root),
                codex_root: None,
                agy_root: None,
                storage_scope_id: "local".into(),
            },
            remote_url: Some("https://github.com/example/private-memory.git".into()),
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: None,
        }));

        assert!(runtime.start_background_scheduler().is_none());
        let st = runtime.status();
        assert!(!st.enabled);
        assert!(!st.background_task_running);
        assert!(!st.sqlite_opened);

        let sync = runtime
            .sync(AgentMemorySyncPayload {
                force_immediate: true,
                rebuild_fts: true,
                commit_message: None,
            })
            .await;
        assert!(sync.ok);
        assert!(!sync.enabled);
        assert_eq!(sync.batch_outcome, MemoryBatchOutcomeKind::Disabled);

        let search = runtime
            .search(AgentMemorySearchPayload {
                text: "hi".into(),
                rebuild_index: true,
                ..Default::default()
            })
            .await;
        assert!(!search.ok);
        assert_eq!(
            search.error.as_ref().map(|e| e.code.as_str()),
            Some("memory_disabled")
        );

        let retrieve = runtime
            .retrieve(AgentMemoryRetrievePayload::default())
            .await;
        assert!(!retrieve.ok);
        assert_eq!(
            retrieve.error.as_ref().map(|e| e.code.as_str()),
            Some("memory_disabled")
        );

        assert!(!runtime.sqlite_opened());
        assert_eq!(runtime.discovery_scan_count(), 0);
        assert!(!paths.root_dir.exists());
        assert!(!paths.checkpoints_db.exists());
        assert!(!paths.fts_db.exists());

        // Example config must parse cleanly and stay default-off.
        let example: AgentConfig =
            toml::from_str(include_str!("../config.example.toml")).expect("parse config.example");
        assert!(!example.memory.enabled);
    }

    #[tokio::test]
    async fn sc02_opt_in_wal_sync_per_node_ref_fail_closed_and_crash_resume() {
        let dir = tempfile::tempdir().unwrap();
        let mem_root = dir.path().join("memory");
        let paths = MemoryRuntimePaths::under_dir(&mem_root);

        let claude_root = dir.path().join("claude");
        let claude_proj = claude_root.join("projects/-repo");
        fs::create_dir_all(&claude_proj).unwrap();
        let transcript = claude_proj.join("conv-sync.jsonl");
        fs::write(
            &transcript,
            "{\"type\":\"user\",\"cwd\":\"/workspace/nession\",\"text\":\"line one\"}\n",
        )
        .unwrap();

        let make_roots = || MemoryDiscoveryRoots {
            home_dir: Some(dir.path().join("fake-home")),
            claude_root: Some(claude_root.clone()),
            codex_root: None,
            agy_root: None,
            storage_scope_id: "local".into(),
        };

        // 1. Fail-closed credential rejection for remote HTTPS URL (zero staging repo created).
        let remote_cfg = MemorySyncConfig {
            enabled: true,
            agent_id: "agent-node-1".into(),
            allowlisted_repos: vec!["/workspace/nession".into()],
            ..Default::default()
        };
        let remote_rt = MemoryRuntime::new(MemoryRuntimeOptions {
            config: remote_cfg.clone(),
            agent_id: "agent-node-1".into(),
            paths: paths.clone(),
            discovery_roots: make_roots(),
            remote_url: Some("https://github.com/example/private-memory.git".into()),
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: None,
        });
        let denied = remote_rt
            .sync(AgentMemorySyncPayload {
                force_immediate: true,
                rebuild_fts: false,
                commit_message: None,
            })
            .await;
        assert!(!denied.ok);
        assert_eq!(
            denied.error.as_ref().map(|e| e.code.as_str()),
            Some("credential_denied")
        );
        assert!(!paths.staging_bare_dir.exists());

        // 2. Refuse BestNathan/nession upstream repo outright.
        let forbidden_rt = MemoryRuntime::new(MemoryRuntimeOptions {
            config: remote_cfg.clone(),
            agent_id: "agent-node-1".into(),
            paths: paths.clone(),
            discovery_roots: make_roots(),
            remote_url: Some("https://github.com/BestNathan/nession.git".into()),
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: None,
        });
        let forbidden = forbidden_rt
            .sync(AgentMemorySyncPayload {
                force_immediate: true,
                rebuild_fts: false,
                commit_message: None,
            })
            .await;
        assert!(!forbidden.ok);
        assert_eq!(
            forbidden.error.as_ref().map(|e| e.code.as_str()),
            Some("forbidden_remote")
        );

        // 3. Real local bare Git sync pushes strictly to refs/memory/nodes/<agent_id> with SQLite WAL.
        let remote_bare = dir.path().join("remote.git");
        init_bare_repo(&remote_bare);
        let sched_cfg = MemorySyncConfig {
            enabled: true,
            agent_id: "agent-node-1".into(),
            allowlisted_repos: vec!["/workspace/nession".into()],
            batch_interval_secs: 1,
            ..Default::default()
        };
        let rt = Arc::new(MemoryRuntime::new(MemoryRuntimeOptions {
            config: sched_cfg,
            agent_id: "agent-node-1".into(),
            paths: paths.clone(),
            discovery_roots: make_roots(),
            remote_url: Some(remote_bare.display().to_string()),
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: None,
        }));

        let first = rt
            .sync_at(
                AgentMemorySyncPayload {
                    force_immediate: true,
                    rebuild_fts: false,
                    commit_message: Some("initial".into()),
                },
                test_ts(),
            )
            .await;
        assert!(first.ok, "unexpected sync error: {:?}", first.error);
        assert_eq!(first.batch_outcome, MemoryBatchOutcomeKind::Flushed);
        assert_eq!(first.target_ref, "refs/memory/nodes/agent-node-1");
        assert!(first.stats.segments_created >= 1);

        let refs = list_refs(&remote_bare);
        assert_eq!(refs, vec!["refs/memory/nodes/agent-node-1".to_string()]);
        assert_eq!(
            GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/agent-node-1")
                .unwrap(),
            1
        );
        let cp_store = CheckpointStore::open(&paths.checkpoints_db).unwrap();
        assert_eq!(cp_store.journal_mode().unwrap().to_ascii_lowercase(), "wal");

        // 4. Periodic scheduler picks up newly appended line and shuts down cleanly.
        let shutdown = rt
            .start_background_scheduler()
            .expect("scheduler must start when enabled");
        assert!(rt.background_task_running());
        fs::write(
            &transcript,
            "{\"type\":\"user\",\"cwd\":\"/workspace/nession\",\"text\":\"line one\"}\n\
             {\"type\":\"assistant\",\"cwd\":\"/workspace/nession\",\"text\":\"line two\"}\n",
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let commits = GitHubRepoAdapter::count_commits_on_ref(
                    &remote_bare,
                    "refs/memory/nodes/agent-node-1",
                )
                .unwrap();
                if commits >= 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("scheduled sync should push appended line");
        shutdown.shutdown().await;
        assert!(!rt.background_task_running());

        // 5. Crash-safe resume: mid-upload failure skips already confirmed segment on restart.
        let resume_dir = dir.path().join("resume");
        let resume_paths = MemoryRuntimePaths::under_dir(&resume_dir);
        let resume_remote = dir.path().join("resume-remote.git");
        init_bare_repo(&resume_remote);
        let resume_claude = dir.path().join("resume-claude");
        let resume_proj = resume_claude.join("projects/-repo");
        fs::create_dir_all(&resume_proj).unwrap();
        let line_payload = "x".repeat(400);
        let mut two_seg_body = String::new();
        for i in 0..8 {
            two_seg_body.push_str(&format!(
                "{{\"type\":\"user\",\"cwd\":\"/workspace/nession\",\"i\":{i},\"text\":\"{line_payload}\"}}\n"
            ));
        }
        fs::write(resume_proj.join("conv-resume.jsonl"), &two_seg_body).unwrap();

        let small_seg_cfg = MemorySyncConfig {
            enabled: true,
            agent_id: "agent-resume".into(),
            allowlisted_repos: vec!["/workspace/nession".into()],
            segment_max_bytes: 1200,
            ..Default::default()
        };
        let git_adapter: Arc<dyn MemoryStorageAdapter> = Arc::new(
            GitHubRepoAdapter::new(
                GitHubRepoAdapterConfig {
                    staging_bare_dir: resume_paths.staging_bare_dir.clone(),
                    remote_url: resume_remote.display().to_string(),
                    agent_id: "agent-resume".into(),
                    max_push_retries: 2,
                },
                Arc::new(NoopLocalCredentialProvider),
            )
            .unwrap(),
        );
        let failing_adapter = Arc::new(FaultInjectingAdapter::new(
            Arc::clone(&git_adapter),
            Some(2),
        ));
        let resume_roots = MemoryDiscoveryRoots {
            home_dir: Some(dir.path().join("fake-home")),
            claude_root: Some(resume_claude),
            codex_root: None,
            agy_root: None,
            storage_scope_id: "local".into(),
        };

        let rt_before_crash = MemoryRuntime::new(MemoryRuntimeOptions {
            config: small_seg_cfg.clone(),
            agent_id: "agent-resume".into(),
            paths: resume_paths.clone(),
            discovery_roots: resume_roots.clone(),
            remote_url: None,
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: Some(failing_adapter.clone()),
        });
        let crashed = rt_before_crash
            .sync_at(
                AgentMemorySyncPayload {
                    force_immediate: true,
                    rebuild_fts: false,
                    commit_message: None,
                },
                test_ts(),
            )
            .await;
        assert!(!crashed.ok);
        assert!(crashed.stats.segments_created >= 1);
        assert_eq!(failing_adapter.call_count(1).await, 1);
        let conv_resume_id =
            CanonicalConversationIdentity::new("claude-code", "local", "conv-resume").unwrap();
        let pre_cp = CheckpointStore::open(&resume_paths.checkpoints_db).unwrap();
        let pre_segs = pre_cp.list_segments(&conv_resume_id, 1).unwrap();
        assert!(
            pre_segs
                .iter()
                .any(|s| s.segment_seq == 1 && s.confirmed_remote),
            "segment 1 must be marked confirmed_remote before failure"
        );
        assert!(
            pre_segs
                .iter()
                .any(|s| s.segment_seq == 2 && !s.confirmed_remote),
            "failed segment 2 must stay unconfirmed"
        );
        assert_eq!(
            pre_cp.get(&conv_resume_id).unwrap().unwrap().status,
            nession_memory::CheckpointStatus::Uploading
        );
        drop(pre_cp);

        // Simulated restart with fresh MemoryRuntime pointing at the same checkpoints.sqlite.
        let retry_adapter = Arc::new(FaultInjectingAdapter::new(git_adapter, None));
        let rt_after_restart = MemoryRuntime::new(MemoryRuntimeOptions {
            config: small_seg_cfg,
            agent_id: "agent-resume".into(),
            paths: resume_paths.clone(),
            discovery_roots: resume_roots,
            remote_url: None,
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: Some(retry_adapter.clone()),
        });
        let resumed = rt_after_restart
            .sync_at(
                AgentMemorySyncPayload {
                    force_immediate: true,
                    rebuild_fts: false,
                    commit_message: Some("resume".into()),
                },
                test_ts(),
            )
            .await;
        assert!(resumed.ok, "unexpected resume error: {:?}", resumed.error);
        assert_eq!(resumed.batch_outcome, MemoryBatchOutcomeKind::Flushed);
        assert_eq!(
            retry_adapter.call_count(1).await,
            0,
            "confirmed segment 1 must never be re-uploaded on resume"
        );
        assert!(retry_adapter.call_count(2).await >= 1);
        let post_cp = CheckpointStore::open(&resume_paths.checkpoints_db).unwrap();
        let post_segs = post_cp.list_segments(&conv_resume_id, 1).unwrap();
        assert!(post_segs.len() >= 2);
        assert!(
            post_segs.iter().all(|s| s.confirmed_remote),
            "all segments must be confirmed after resume"
        );
        assert_eq!(
            post_cp.get(&conv_resume_id).unwrap().unwrap().status,
            nession_memory::CheckpointStatus::Synced
        );
    }

    #[tokio::test]
    async fn sc03_offline_fts5_deterministic_rebuild_and_mixed_cjk_english_search() {
        let dir = tempfile::tempdir().unwrap();
        let mem_root = dir.path().join("memory");
        let paths = MemoryRuntimePaths::under_dir(&mem_root);
        let store = CuratedMemoryStore::new(
            MemoryBranchLayout::from_root(&paths.curated_root),
            RedactionGate::new(),
        )
        .unwrap();

        write_curated_record(
            &store,
            CuratedRecordSpec {
                id: "mem-active-1",
                kind: MemoryKind::TechnicalDecision,
                scope: MemoryScope::Project,
                project_id: Some("nession"),
                status: MemoryStatus::Active,
                title: "SQLite FTS5 混合检索方案",
                body: "使用 unicode61 和 trigram 支持中文检索与分片 rollover。",
            },
        );
        write_curated_record(
            &store,
            CuratedRecordSpec {
                id: "mem-active-2",
                kind: MemoryKind::Fact,
                scope: MemoryScope::Global,
                project_id: None,
                status: MemoryStatus::Active,
                title: "Hot Window Policy",
                body: "Default hot window is 7 days with cold archive pointers only.",
            },
        );
        write_curated_record(
            &store,
            CuratedRecordSpec {
                id: "mem-retracted-1",
                kind: MemoryKind::TechnicalDecision,
                scope: MemoryScope::Project,
                project_id: Some("nession"),
                status: MemoryStatus::Retracted,
                title: "Retracted FTS5 Note",
                body: "中文检索 deprecated secret-free tombstone",
            },
        );

        let rt = MemoryRuntime::new(MemoryRuntimeOptions {
            config: MemorySyncConfig {
                enabled: true,
                agent_id: "agent-fts".into(),
                ..Default::default()
            },
            agent_id: "agent-fts".into(),
            paths: paths.clone(),
            discovery_roots: MemoryDiscoveryRoots::empty(),
            remote_url: None,
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: None,
        });

        let r1 = rt.rebuild_fts().await.unwrap();
        assert_eq!(r1.files_scanned, 3);
        assert_eq!(r1.active_indexed, 2);
        assert_eq!(r1.retracted_tombstones, 1);
        assert!(r1.max_file_bytes < CURATED_FILE_MAX_BYTES);

        // Rebuild into a second fresh DB path must produce identical digest.
        let rt2 = MemoryRuntime::new(MemoryRuntimeOptions {
            config: MemorySyncConfig {
                enabled: true,
                agent_id: "agent-fts".into(),
                ..Default::default()
            },
            agent_id: "agent-fts".into(),
            paths: MemoryRuntimePaths {
                fts_db: dir.path().join("fts-copy.sqlite"),
                ..paths.clone()
            },
            discovery_roots: MemoryDiscoveryRoots::empty(),
            remote_url: None,
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: None,
        });
        let r2 = rt2.rebuild_fts().await.unwrap();
        assert_eq!(r1.index_digest, r2.index_digest);

        let search = rt
            .search(AgentMemorySearchPayload {
                text: "中文 FTS5 检索".into(),
                kinds: vec![MemoryRecordKind::TechnicalDecision],
                scopes: vec![MemoryRecordScope::Project],
                project_id: Some("nession".into()),
                ..Default::default()
            })
            .await;
        assert!(search.ok);
        assert_eq!(search.hits.len(), 1);
        assert_eq!(search.hits[0].memory_id, "mem-active-1");

        let retrieve = rt
            .retrieve(AgentMemoryRetrievePayload {
                query_text: Some("中文".into()),
                ..Default::default()
            })
            .await;
        assert!(retrieve.ok);
        assert_eq!(retrieve.curated_records.len(), 1);
        assert_eq!(retrieve.curated_records[0].memory_id, "mem-active-1");
        assert_eq!(retrieve.coverage.cold_segments_fetched, 0);

        // Oversized >= 350 KiB curated file fails closed during rebuild.
        let oversized_path = store.layout().main_dir.join("memory/fact/global/huge.md");
        fs::create_dir_all(oversized_path.parent().unwrap()).unwrap();
        fs::write(oversized_path, "a".repeat(CURATED_FILE_MAX_BYTES)).unwrap();
        let err = rt.rebuild_fts().await.unwrap_err();
        assert!(matches!(err, MemoryError::CuratedFileTooLarge { .. }));
    }

    #[tokio::test]
    async fn sc04_typed_agent_memory_rpc_canonical_extension_envelope() {
        use nession_protocol::contracts::memory::v1::{
            AgentMemoryRetrieveResponse, AgentMemorySearchResponse, AgentMemoryStatusResponse,
            AgentMemorySyncResponse,
        };

        let dir = tempfile::tempdir().unwrap();
        let paths = MemoryRuntimePaths::under_dir(dir.path().join("memory"));
        let store = CuratedMemoryStore::new(
            MemoryBranchLayout::from_root(&paths.curated_root),
            RedactionGate::new(),
        )
        .unwrap();
        write_curated_record(
            &store,
            CuratedRecordSpec {
                id: "mem-rpc-1",
                kind: MemoryKind::Fact,
                scope: MemoryScope::Project,
                project_id: Some("nession"),
                status: MemoryStatus::Active,
                title: "Typed RPC Fact",
                body: "Canonical ExtensionCommandResponse 中文测试",
            },
        );

        let runtime = Arc::new(MemoryRuntime::new(MemoryRuntimeOptions {
            config: MemorySyncConfig {
                enabled: true,
                agent_id: "agent-rpc".into(),
                ..Default::default()
            },
            agent_id: "agent-rpc".into(),
            paths,
            discovery_roots: MemoryDiscoveryRoots::empty(),
            remote_url: None,
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: None,
        }));

        let client = ServerClient::new(
            "ws://127.0.0.1:0",
            "test-token",
            "agent-rpc",
            "test-host",
            "127.0.0.1",
            0,
            None,
            vec![],
            None,
            nession_protocol::contracts::agent::v1::AgentMetadata {
                tmux_version: "test".into(),
                os_version: "test".into(),
                nession_version: "test".into(),
                image_tag: "test".into(),
                architecture: "test".into(),
                os: "test".into(),
                variant: None,
            },
            Arc::new(SessionManager::new()),
            dir.path().display().to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        )
        .with_memory_runtime(runtime);

        // status
        let frames = client
            .test_dispatch_core(AGENT_MEMORY_STATUS_WIRE, json!({ "request_id": "req-1" }))
            .await
            .unwrap();
        assert_eq!(frames.len(), 1);
        let status: AgentMemoryStatusResponse = decode_extension_command_response(
            AGENT_MEMORY_STATUS_WIRE,
            frames[0]["payload"].clone(),
        )
        .unwrap();
        assert!(status.enabled);
        assert_eq!(status.target_ref, "refs/memory/nodes/agent-rpc");

        // sync (structured AgentMemoryError when remote is absent)
        let frames = client
            .test_dispatch_core(
                AGENT_MEMORY_SYNC_WIRE,
                json!({ "request_id": "req-2", "force_immediate": true }),
            )
            .await
            .unwrap();
        let sync: AgentMemorySyncResponse =
            decode_extension_command_response(AGENT_MEMORY_SYNC_WIRE, frames[0]["payload"].clone())
                .unwrap();
        assert!(!sync.ok);
        assert_eq!(
            sync.error.as_ref().map(|e| e.code.as_str()),
            Some("remote_not_configured")
        );

        // search (rebuilds offline FTS5 and finds mixed CJK/English)
        let frames = client
            .test_dispatch_core(
                AGENT_MEMORY_SEARCH_WIRE,
                json!({ "request_id": "req-3", "text": "中文", "rebuild_index": true }),
            )
            .await
            .unwrap();
        let search: AgentMemorySearchResponse = decode_extension_command_response(
            AGENT_MEMORY_SEARCH_WIRE,
            frames[0]["payload"].clone(),
        )
        .unwrap();
        assert!(search.ok);
        assert_eq!(search.hits.len(), 1);
        assert_eq!(search.hits[0].memory_id, "mem-rpc-1");

        // retrieve
        let frames = client
            .test_dispatch_core(
                AGENT_MEMORY_RETRIEVE_WIRE,
                json!({ "request_id": "req-4", "query_text": "Typed RPC" }),
            )
            .await
            .unwrap();
        let retrieve: AgentMemoryRetrieveResponse = decode_extension_command_response(
            AGENT_MEMORY_RETRIEVE_WIRE,
            frames[0]["payload"].clone(),
        )
        .unwrap();
        assert!(retrieve.ok);
        assert_eq!(retrieve.curated_records.len(), 1);
        assert_eq!(retrieve.coverage.cold_segments_fetched, 0);

        // malformed payload maps to canonical CommandResponseError::ExtensionError
        let frames = client
            .test_dispatch_core(
                AGENT_MEMORY_SYNC_WIRE,
                json!({ "request_id": "req-bad", "force_immediate": "not-a-bool" }),
            )
            .await
            .unwrap();
        let err = decode_extension_command_response::<AgentMemorySyncResponse>(
            AGENT_MEMORY_SYNC_WIRE,
            frames[0]["payload"].clone(),
        )
        .unwrap_err();
        assert!(matches!(err, CommandResponseError::ExtensionError { .. }));
    }
}
