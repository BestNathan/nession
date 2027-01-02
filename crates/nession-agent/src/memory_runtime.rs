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

use std::collections::BTreeMap;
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
    discover_agy, discover_claude, discover_codex, verify_provenance_anchors, AttributionPolicy,
    BatchOutcome, CanonicalConversationIdentity, CheckpointStore, ColdFetchRequest,
    ColdFetchTrigger, ConversationCoverageState, CuratedMemoryStore, DefaultRetrievalRequest,
    DiscoveredSource, DiscoveryOptions, FtsRebuildReport, FtsSearchQuery, LocalMemoryFtsIndex,
    MemoryBranchLayout, MemoryCredentialProvider, MemoryError, MemoryKind, MemoryProvenance,
    MemoryRecord, MemoryScope, MemoryStatus, MemorySyncConfig, MemorySyncCoordinator,
    NoopLocalCredentialProvider, PromoteOutcome, RecordRange, RedactionGate,
    ResolveConflictRequest, RetractRecordRequest, ShardAdapterRegistry, ShardCatalog,
    SyncCycleRequest, SyncCycleStats, TieredRetrievalPolicy, TieredRetriever,
    DEFAULT_HOT_WINDOW_DAYS, DEFAULT_MAX_HOT_BYTES, MEMORY_RECORD_SCHEMA_VERSION,
};
use nession_protocol::contracts::memory::v1::{
    AgentMemoryError, AgentMemoryRecordMutationResponse, AgentMemoryRecordPromotePayload,
    AgentMemoryRecordResolvePayload, AgentMemoryRecordRetractPayload,
    AgentMemoryRecordRetractResponse, AgentMemoryRecordStagePayload, AgentMemoryRetrievePayload,
    AgentMemoryRetrieveResponse, AgentMemorySearchPayload, AgentMemorySearchResponse,
    AgentMemoryStatusResponse, AgentMemorySyncPayload, AgentMemorySyncResponse,
    MemoryBatchOutcomeKind, MemoryColdArchivePointerDto, MemoryColdFetchRequestDto,
    MemoryColdFetchResultDto, MemoryColdFetchTriggerKind, MemoryCuratedRecordDto,
    MemoryFtsRebuildSummary, MemoryHotConversationDto, MemoryProvenanceDto, MemoryRecordInputDto,
    MemoryRecordKind, MemoryRecordMutationOutcome, MemoryRecordScope, MemoryRecordStatus,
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
    pub shard_adapters_override: BTreeMap<String, Arc<dyn MemoryStorageAdapter>>,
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
            shard_adapters_override: BTreeMap::new(),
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
    shard_adapters_override: BTreeMap<String, Arc<dyn MemoryStorageAdapter>>,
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
            shard_adapters_override: options.shard_adapters_override,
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
            shard_adapters_override: BTreeMap::new(),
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
    /// cold `>7d` archive segments are never fetched automatically unless an
    /// explicit `cold_fetch` trigger is provided.
    pub async fn retrieve(&self, req: AgentMemoryRetrievePayload) -> AgentMemoryRetrieveResponse {
        if !self.config.enabled {
            return AgentMemoryRetrieveResponse {
                ok: false,
                enabled: false,
                curated_records: Vec::new(),
                hot_conversations: Vec::new(),
                cold_archive_omitted: Vec::new(),
                coverage: MemoryRetrievalCoverageDto::default(),
                cold_fetch_result: None,
                error: Some(AgentMemoryError::new(
                    "memory_disabled",
                    "memory runtime is disabled",
                )),
            };
        }

        let defaults = TieredRetrievalPolicy::default();
        let hot_window_days = req.hot_window_days.unwrap_or(defaults.hot_window_days);
        if !(0..=DEFAULT_HOT_WINDOW_DAYS).contains(&hot_window_days) {
            return retrieve_error_response(AgentMemoryError::new(
                "invalid_request",
                format!(
                    "hot_window_days must be 0..={DEFAULT_HOT_WINDOW_DAYS}; use explicit cold_fetch trigger for >7d archive"
                ),
            ));
        }
        let max_hot_bytes = match req.max_hot_bytes {
            Some(v) if v > to_u64(DEFAULT_MAX_HOT_BYTES) => {
                return retrieve_error_response(AgentMemoryError::new(
                    "invalid_request",
                    format!("max_hot_bytes exceeds Server relay bound ({DEFAULT_MAX_HOT_BYTES})"),
                ));
            }
            Some(v) => usize::try_from(v).unwrap_or(defaults.max_hot_bytes),
            None => defaults.max_hot_bytes,
        };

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
        let mut registry = ShardAdapterRegistry::new(Arc::clone(&hot_adapter), catalog.clone());
        for shard in &catalog.shards {
            if let Some(override_adapter) = self.shard_adapters_override.get(&shard.name) {
                registry.register_shard_adapter(&shard.name, Arc::clone(override_adapter));
            } else if self.adapter_override.is_some() || self.remote_url.is_some() {
                registry.register_shard_adapter(&shard.name, Arc::clone(&hot_adapter));
            }
        }
        for (name, adapter) in &self.shard_adapters_override {
            registry.register_shard_adapter(name, Arc::clone(adapter));
        }

        let retriever = TieredRetriever::new(&store, Some(&fts), &registry);

        let policy = TieredRetrievalPolicy {
            hot_window_days,
            max_hot_bytes,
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

        let resp = match retriever.retrieve_default(&default_req).await {
            Ok(resp) => resp,
            Err(err) => return retrieve_error_response(map_memory_error(&err)),
        };

        let mut cold_segments_fetched = to_u64(resp.cold_segments_fetched);
        let cold_fetch_result = if let Some(cold_req) = req.cold_fetch {
            match self
                .execute_cold_fetch(&store, &retriever, cold_req, max_hot_bytes)
                .await
            {
                Ok(result) => {
                    cold_segments_fetched = cold_segments_fetched.saturating_add(1);
                    Some(result)
                }
                Err(err) => return retrieve_error_response(err),
            }
        } else {
            None
        };

        AgentMemoryRetrieveResponse {
            ok: true,
            enabled: true,
            curated_records: resp
                .curated_records
                .into_iter()
                .map(curated_record_to_dto)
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
                cold_segments_fetched,
            },
            cold_fetch_result,
            error: None,
        }
    }

    async fn execute_cold_fetch(
        &self,
        store: &CuratedMemoryStore,
        retriever: &TieredRetriever<'_>,
        req: MemoryColdFetchRequestDto,
        max_bytes: usize,
    ) -> Result<MemoryColdFetchResultDto, AgentMemoryError> {
        let fetched = match req.trigger.kind {
            MemoryColdFetchTriggerKind::ExplicitRequest => {
                let reason = req
                    .trigger
                    .reason
                    .clone()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if reason.is_empty() {
                    return Err(AgentMemoryError::new(
                        "invalid_request",
                        "explicit_request cold fetch requires non-empty reason",
                    ));
                }
                let provider_id = req.provider_id.ok_or_else(|| {
                    AgentMemoryError::new(
                        "invalid_request",
                        "explicit_request requires provider_id",
                    )
                })?;
                let storage_scope_id = req.storage_scope_id.ok_or_else(|| {
                    AgentMemoryError::new(
                        "invalid_request",
                        "explicit_request requires storage_scope_id",
                    )
                })?;
                let conversation_id = req.conversation_id.ok_or_else(|| {
                    AgentMemoryError::new(
                        "invalid_request",
                        "explicit_request requires conversation_id",
                    )
                })?;
                let source_generation = req.source_generation.ok_or_else(|| {
                    AgentMemoryError::new(
                        "invalid_request",
                        "explicit_request requires source_generation",
                    )
                })?;
                let segment_seq = req.segment_seq.ok_or_else(|| {
                    AgentMemoryError::new(
                        "invalid_request",
                        "explicit_request requires segment_seq",
                    )
                })?;
                let year = req.year.ok_or_else(|| {
                    AgentMemoryError::new("invalid_request", "explicit_request requires year")
                })?;
                let month = req.month.ok_or_else(|| {
                    AgentMemoryError::new("invalid_request", "explicit_request requires month")
                })?;
                let record_range = match (req.start_line, req.end_line) {
                    (Some(start_line), Some(end_line)) => Some(RecordRange {
                        start_line,
                        end_line,
                    }),
                    (None, None) => None,
                    _ => {
                        return Err(AgentMemoryError::new(
                            "invalid_request",
                            "both start_line and end_line must be provided together",
                        ));
                    }
                };
                let identity = CanonicalConversationIdentity::new(
                    provider_id,
                    storage_scope_id,
                    conversation_id,
                )
                .map_err(|e| map_memory_error(&e))?;
                retriever
                    .fetch_cold_segment(
                        &self.config.agent_id,
                        &ColdFetchRequest {
                            trigger: ColdFetchTrigger::ExplicitRequest { reason },
                            identity,
                            source_generation,
                            segment_seq,
                            year,
                            month,
                            preferred_shard: req.preferred_shard,
                            expected_sha256: req.expected_sha256,
                            record_range,
                        },
                    )
                    .await
                    .map_err(|e| map_memory_error(&e))?
            }
            MemoryColdFetchTriggerKind::ProvenanceDrillDown => {
                let memory_id = req
                    .trigger
                    .memory_id
                    .clone()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if memory_id.is_empty() {
                    return Err(AgentMemoryError::new(
                        "invalid_request",
                        "provenance_drill_down requires memory_id",
                    ));
                }
                let provenance_index = req.trigger.provenance_index.unwrap_or(0) as usize;
                let record = store
                    .get_record(&memory_id)
                    .map_err(|e| map_memory_error(&e))?
                    .ok_or_else(|| {
                        AgentMemoryError::new(
                            "not_found",
                            format!("memory_id '{memory_id}' not found for provenance drill-down"),
                        )
                    })?;
                retriever
                    .drill_down_provenance(&self.config.agent_id, &record, provenance_index)
                    .await
                    .map_err(|e| map_memory_error(&e))?
            }
        };

        // Bound relayed cold-fetch lines so Server never relays bulk P0 transcripts.
        let mut bounded_lines = Vec::new();
        let mut bytes_returned = 0usize;
        let mut truncated = false;
        for line in fetched.lines {
            let add = line.len().saturating_add(1);
            if bytes_returned.saturating_add(add) > max_bytes {
                truncated = true;
                break;
            }
            bytes_returned = bytes_returned.saturating_add(add);
            bounded_lines.push(line);
        }

        let coverage_state = match fetched.coverage_state {
            ConversationCoverageState::Available => "available",
            ConversationCoverageState::Absent { .. } => "absent",
            ConversationCoverageState::PrunedOrUnavailable { .. } => "pruned_or_unavailable",
            ConversationCoverageState::Filtered { .. } => "filtered",
        }
        .to_string();

        Ok(MemoryColdFetchResultDto {
            trigger: req.trigger,
            provider_id: fetched.identity.provider_id,
            storage_scope_id: fetched.identity.storage_scope_id,
            conversation_id: fetched.identity.conversation_id,
            resolved_shard: fetched.resolved_shard,
            source_generation: fetched.source_generation,
            segment_seq: fetched.segment_seq,
            verified_sha256: fetched.verified_sha256,
            coverage_state,
            bytes_returned: to_u64(bytes_returned),
            truncated,
            lines: bounded_lines,
        })
    }

    /// Stage a candidate curated Memory record on `staging` (`agent.memory.record.stage`).
    pub async fn stage_record(
        &self,
        req: AgentMemoryRecordStagePayload,
    ) -> AgentMemoryRecordMutationResponse {
        if !self.config.enabled {
            return record_mutation_disabled();
        }
        let now = Utc::now();
        let record = match build_memory_record(req.record, now) {
            Ok(rec) => rec,
            Err(err) => return record_mutation_error(err),
        };
        let _fts_guard = self.fts_gate.lock().await;
        let store = match CuratedMemoryStore::new(
            MemoryBranchLayout::from_root(&self.paths.curated_root),
            RedactionGate::new(),
        ) {
            Ok(store) => store,
            Err(err) => return record_mutation_error(map_memory_error(&err)),
        };
        match store.stage_candidate(&record) {
            Ok(_) => AgentMemoryRecordMutationResponse {
                ok: true,
                enabled: true,
                outcome: Some(MemoryRecordMutationOutcome::Staged),
                record: Some(curated_record_to_dto(record)),
                conflicted_ids: Vec::new(),
                superseded_ids: Vec::new(),
                conflict_proposal_path: None,
                fts_rebuilt: false,
                error: None,
            },
            Err(err) => record_mutation_error(map_memory_error(&err)),
        }
    }

    /// Promote a curated Memory record onto `main` (`agent.memory.record.promote`).
    /// Enforces fail-closed `RedactionGate`, `<350 KiB` cap, mandatory non-empty
    /// P0 `provenance[]`, and non-destructive `contested` transition on competing claims.
    pub async fn promote_record(
        &self,
        req: AgentMemoryRecordPromotePayload,
    ) -> AgentMemoryRecordMutationResponse {
        if !self.config.enabled {
            return record_mutation_disabled();
        }
        if req.record.provenance.is_empty() {
            return record_mutation_error(AgentMemoryError::new(
                "missing_provenance",
                "curated record promoted to main requires at least one P0 provenance anchor",
            ));
        }
        let now = Utc::now();
        let record = match build_memory_record(req.record, now) {
            Ok(rec) => rec,
            Err(err) => return record_mutation_error(err),
        };
        if req.verify_provenance {
            let adapter = match self.resolve_read_adapter().await {
                Ok(adapter) => adapter,
                Err(err) => return record_mutation_error(err),
            };
            if let Err(err) =
                verify_provenance_anchors(&record, adapter.as_ref(), now.year(), now.month()).await
            {
                return record_mutation_error(map_memory_error(&err));
            }
        }
        let _fts_guard = self.fts_gate.lock().await;
        let store = match CuratedMemoryStore::new(
            MemoryBranchLayout::from_root(&self.paths.curated_root),
            RedactionGate::new(),
        ) {
            Ok(store) => store,
            Err(err) => return record_mutation_error(map_memory_error(&err)),
        };
        match store.promote_to_main(record, now) {
            Ok(PromoteOutcome::Activated { record, .. }) => {
                let fts_rebuilt = self.rebuild_fts_locked().is_ok();
                AgentMemoryRecordMutationResponse {
                    ok: true,
                    enabled: true,
                    outcome: Some(MemoryRecordMutationOutcome::Activated),
                    record: Some(curated_record_to_dto(record)),
                    conflicted_ids: Vec::new(),
                    superseded_ids: Vec::new(),
                    conflict_proposal_path: None,
                    fts_rebuilt,
                    error: None,
                }
            }
            Ok(PromoteOutcome::Unchanged { record, .. }) => AgentMemoryRecordMutationResponse {
                ok: true,
                enabled: true,
                outcome: Some(MemoryRecordMutationOutcome::Unchanged),
                record: Some(curated_record_to_dto(record)),
                conflicted_ids: Vec::new(),
                superseded_ids: Vec::new(),
                conflict_proposal_path: None,
                fts_rebuilt: false,
                error: None,
            },
            Ok(PromoteOutcome::Contested {
                incoming,
                conflicted_ids,
                conflict_proposal_path,
                ..
            }) => {
                let fts_rebuilt = self.rebuild_fts_locked().is_ok();
                let msg = format!(
                    "claim '{}' is contested with {:?}; silent overwrite refused — use resolve action",
                    incoming.claim_key, conflicted_ids
                );
                AgentMemoryRecordMutationResponse {
                    ok: false,
                    enabled: true,
                    outcome: Some(MemoryRecordMutationOutcome::Contested),
                    record: Some(curated_record_to_dto(incoming)),
                    conflicted_ids,
                    superseded_ids: Vec::new(),
                    conflict_proposal_path: Some(conflict_proposal_path.display().to_string()),
                    fts_rebuilt,
                    error: Some(AgentMemoryError::new("contested_claim", msg)),
                }
            }
            Err(err) => record_mutation_error(map_memory_error(&err)),
        }
    }

    /// Explicitly resolve a contested/active claim into `version = max + 1` (`agent.memory.record.resolve`).
    pub async fn resolve_record(
        &self,
        req: AgentMemoryRecordResolvePayload,
    ) -> AgentMemoryRecordMutationResponse {
        if !self.config.enabled {
            return record_mutation_disabled();
        }
        if req.provenance.is_empty() {
            return record_mutation_error(AgentMemoryError::new(
                "missing_provenance",
                "resolved record on main requires at least one P0 provenance anchor",
            ));
        }
        let provenance = match convert_provenance_list(req.provenance) {
            Ok(list) => list,
            Err(err) => return record_mutation_error(err),
        };
        let now = Utc::now();
        let _fts_guard = self.fts_gate.lock().await;
        let store = match CuratedMemoryStore::new(
            MemoryBranchLayout::from_root(&self.paths.curated_root),
            RedactionGate::new(),
        ) {
            Ok(store) => store,
            Err(err) => return record_mutation_error(map_memory_error(&err)),
        };
        match store.resolve_conflict(ResolveConflictRequest {
            claim_key: req.claim_key,
            scope: to_memory_scope(req.scope),
            project_id: req.project_id,
            new_memory_id: req.new_memory_id,
            kind: to_memory_kind(req.kind),
            provenance,
            tags: req.tags,
            title: req.title,
            body_md: req.body_md,
            resolved_at: now,
        }) {
            Ok(outcome) => {
                let fts_rebuilt = self.rebuild_fts_locked().is_ok();
                let superseded_ids = outcome
                    .superseded_records
                    .into_iter()
                    .map(|r| r.memory_id)
                    .collect();
                AgentMemoryRecordMutationResponse {
                    ok: true,
                    enabled: true,
                    outcome: Some(MemoryRecordMutationOutcome::Resolved),
                    record: Some(curated_record_to_dto(outcome.resolved_record)),
                    conflicted_ids: Vec::new(),
                    superseded_ids,
                    conflict_proposal_path: None,
                    fts_rebuilt,
                    error: None,
                }
            }
            Err(err) => record_mutation_error(map_memory_error(&err)),
        }
    }

    /// Logically retract a curated record and immediately remove it from FTS5 (`agent.memory.record.retract`).
    pub async fn retract_record(
        &self,
        req: AgentMemoryRecordRetractPayload,
    ) -> AgentMemoryRecordRetractResponse {
        if !self.config.enabled {
            return AgentMemoryRecordRetractResponse {
                ok: false,
                enabled: false,
                memory_id: None,
                status: None,
                retracted_at: None,
                retracted_by: None,
                reason: None,
                fts_removed: false,
                error: Some(AgentMemoryError::new(
                    "memory_disabled",
                    "memory runtime is disabled",
                )),
            };
        }
        let purge_scheduled_at =
            match parse_optional_rfc3339(req.purge_scheduled_at.as_deref(), "purge_scheduled_at") {
                Ok(dt) => dt,
                Err(err) => return record_retract_error(err),
            };
        let now = Utc::now();
        let _fts_guard = self.fts_gate.lock().await;
        let store = match CuratedMemoryStore::new(
            MemoryBranchLayout::from_root(&self.paths.curated_root),
            RedactionGate::new(),
        ) {
            Ok(store) => store,
            Err(err) => return record_retract_error(map_memory_error(&err)),
        };
        let outcome = match store.retract_record(RetractRecordRequest {
            memory_id: req.memory_id,
            reason: req.reason.clone(),
            retracted_by: req.retracted_by.clone(),
            retracted_at: now,
            purge_scheduled_at,
            scrub_body: req.scrub_body,
        }) {
            Ok(outcome) => outcome,
            Err(err) => return record_retract_error(map_memory_error(&err)),
        };

        let mut fts_removed = false;
        match LocalMemoryFtsIndex::open(&self.paths.fts_db) {
            Ok(mut index) => {
                self.sqlite_opened.store(true, Ordering::Release);
                if index.apply_retraction(&outcome.tombstone_record).is_ok() {
                    fts_removed = true;
                }
            }
            Err(err) => {
                warn!(error = %err, "failed to open FTS index during retraction");
            }
        }

        AgentMemoryRecordRetractResponse {
            ok: true,
            enabled: true,
            memory_id: Some(outcome.tombstone_record.memory_id),
            status: Some(from_memory_status(outcome.tombstone_record.status)),
            retracted_at: Some(now.to_rfc3339()),
            retracted_by: Some(req.retracted_by),
            reason: Some(req.reason),
            fts_removed,
            error: None,
        }
    }

    fn rebuild_fts_locked(&self) -> Result<FtsRebuildReport, MemoryError> {
        let mut index = LocalMemoryFtsIndex::open(&self.paths.fts_db)?;
        self.sqlite_opened.store(true, Ordering::Release);
        let report = index
            .rebuild_from_main_dir(&self.paths.curated_root.join("main"), &RedactionGate::new())?;
        let summary = map_fts_rebuild(&report);
        self.status_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_fts_rebuild = Some(summary);
        Ok(report)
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
        cold_fetch_result: None,
        error: Some(error),
    }
}

fn record_mutation_disabled() -> AgentMemoryRecordMutationResponse {
    AgentMemoryRecordMutationResponse {
        ok: false,
        enabled: false,
        outcome: None,
        record: None,
        conflicted_ids: Vec::new(),
        superseded_ids: Vec::new(),
        conflict_proposal_path: None,
        fts_rebuilt: false,
        error: Some(AgentMemoryError::new(
            "memory_disabled",
            "memory runtime is disabled",
        )),
    }
}

fn record_mutation_error(error: AgentMemoryError) -> AgentMemoryRecordMutationResponse {
    AgentMemoryRecordMutationResponse {
        ok: false,
        enabled: true,
        outcome: None,
        record: None,
        conflicted_ids: Vec::new(),
        superseded_ids: Vec::new(),
        conflict_proposal_path: None,
        fts_rebuilt: false,
        error: Some(error),
    }
}

fn record_retract_error(error: AgentMemoryError) -> AgentMemoryRecordRetractResponse {
    AgentMemoryRecordRetractResponse {
        ok: false,
        enabled: true,
        memory_id: None,
        status: None,
        retracted_at: None,
        retracted_by: None,
        reason: None,
        fts_removed: false,
        error: Some(error),
    }
}

fn curated_record_to_dto(rec: MemoryRecord) -> MemoryCuratedRecordDto {
    MemoryCuratedRecordDto {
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
    }
}

fn convert_provenance_list(
    raw: Vec<MemoryProvenanceDto>,
) -> Result<Vec<MemoryProvenance>, AgentMemoryError> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let identity = CanonicalConversationIdentity::new(
            item.provider_id,
            item.storage_scope_id,
            item.conversation_id,
        )
        .map_err(|e| map_memory_error(&e))?;
        let extracted_at = DateTime::parse_from_rfc3339(item.extracted_at.trim())
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|e| {
                AgentMemoryError::new("invalid_request", format!("invalid extracted_at: {e}"))
            })?;
        out.push(MemoryProvenance {
            conversation_identity: identity,
            source_generation: item.source_generation,
            segment_seq: item.segment_seq,
            record_range: RecordRange {
                start_line: item.start_line,
                end_line: item.end_line,
            },
            source_sha256: item.source_sha256,
            extracted_at,
            extractor_version: item.extractor_version,
            confidence: item.confidence,
            year: item.year,
            month: item.month,
            shard_name: item.shard_name,
        });
    }
    Ok(out)
}

fn build_memory_record(
    input: MemoryRecordInputDto,
    now: DateTime<Utc>,
) -> Result<MemoryRecord, AgentMemoryError> {
    let provenance = convert_provenance_list(input.provenance)?;
    Ok(MemoryRecord {
        schema_version: MEMORY_RECORD_SCHEMA_VERSION,
        memory_id: input.memory_id,
        kind: to_memory_kind(input.kind),
        scope: to_memory_scope(input.scope),
        project_id: input.project_id,
        claim_key: input.claim_key,
        version: input.version.max(1),
        supersedes: None,
        superseded_ids: Vec::new(),
        status: MemoryStatus::Active,
        provenance,
        conflicts_with: Vec::new(),
        tags: input.tags,
        title: input.title,
        created_at: now,
        updated_at: now,
        retraction: None,
        body_md: input.body_md,
    })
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
            shard_adapters_override: BTreeMap::new(),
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
            shard_adapters_override: BTreeMap::new(),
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
            shard_adapters_override: BTreeMap::new(),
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
            shard_adapters_override: BTreeMap::new(),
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
            shard_adapters_override: BTreeMap::new(),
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
            shard_adapters_override: BTreeMap::new(),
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
            shard_adapters_override: BTreeMap::new(),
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
            shard_adapters_override: BTreeMap::new(),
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
            shard_adapters_override: BTreeMap::new(),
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

    #[tokio::test]
    async fn p2b_curate_conflict_retract_and_cold_fetch_invariants() {
        use nession_memory::{ShardCatalog, ShardRolloverPolicy};
        use nession_protocol::contracts::memory::v1::{
            AgentMemoryRecordPromotePayload, AgentMemoryRecordResolvePayload,
            AgentMemoryRecordRetractPayload, AgentMemoryRecordStagePayload,
            MemoryColdFetchRequestDto, MemoryColdFetchTriggerDto, MemoryColdFetchTriggerKind,
            MemoryProvenanceDto, MemoryRecordInputDto, MemoryRecordMutationOutcome,
            AGENT_MEMORY_RECORD_PROMOTE_WIRE, AGENT_MEMORY_RECORD_RETRACT_WIRE,
            AGENT_MEMORY_RECORD_STAGE_WIRE,
        };

        let dir = tempfile::tempdir().unwrap();
        let paths = MemoryRuntimePaths::under_dir(dir.path().join("memory"));
        let cold_adapter =
            Arc::new(nession_memory::LocalCasAdapter::new(dir.path().join("cas"), 3).unwrap());
        let id = CanonicalConversationIdentity::new("codex", "local", "conv-cold-1").unwrap();
        let seg_bytes = b"{\"role\":\"user\",\"text\":\"cold provenance anchor line 1\"}\n{\"role\":\"assistant\",\"text\":\"line 2 answer\"}\n";
        let seg_sha = sha256_hex(seg_bytes);
        cold_adapter
            .put_segment(PutSegmentRequest {
                key: nession_memory::SegmentIdempotencyKey {
                    identity: id.clone(),
                    source_generation: 1,
                    segment_seq: 0,
                    segment_sha256: seg_sha.clone(),
                },
                year: 2026,
                month: 10,
                logical_bytes: seg_bytes.to_vec(),
                line_count: 2,
                created_at: test_ts(),
            })
            .await
            .unwrap();

        let catalog =
            ShardCatalog::new(ShardRolloverPolicy::default(), 2026, 10, test_ts()).unwrap();
        catalog.save_json(&paths.shard_catalog_path).unwrap();
        let shard_name = catalog.active_shard.clone();
        let mut shard_overrides: BTreeMap<String, Arc<dyn MemoryStorageAdapter>> = BTreeMap::new();
        shard_overrides.insert(shard_name.clone(), cold_adapter.clone());

        let rt = MemoryRuntime::new(MemoryRuntimeOptions {
            config: MemorySyncConfig {
                enabled: true,
                agent_id: "agent-p2b".into(),
                ..Default::default()
            },
            agent_id: "agent-p2b".into(),
            paths,
            discovery_roots: MemoryDiscoveryRoots::empty(),
            remote_url: None,
            credential_provider: Arc::new(NoopLocalCredentialProvider),
            adapter_override: Some(cold_adapter),
            shard_adapters_override: shard_overrides,
        });

        let prov = MemoryProvenanceDto {
            provider_id: "codex".into(),
            storage_scope_id: "local".into(),
            conversation_id: "conv-cold-1".into(),
            source_generation: 1,
            segment_seq: 0,
            start_line: 1,
            end_line: 2,
            source_sha256: seg_sha,
            extracted_at: "2026-10-15T00:00:00Z".into(),
            extractor_version: "p2b-test-v1".into(),
            confidence: 0.95,
            year: Some(2026),
            month: Some(10),
            shard_name: Some(shard_name.clone()),
        };

        // 1. Stage succeeds and stays out of default search.
        let staged = rt
            .stage_record(AgentMemoryRecordStagePayload {
                record: MemoryRecordInputDto {
                    memory_id: "mem-stage-1".into(),
                    kind: MemoryRecordKind::Fact,
                    scope: MemoryRecordScope::Global,
                    project_id: None,
                    claim_key: "memory.wal".into(),
                    version: 1,
                    title: Some("Staged fact".into()),
                    tags: vec![],
                    provenance: vec![],
                    body_md: "Should stay staged only.".into(),
                },
            })
            .await;
        assert!(staged.ok);
        assert_eq!(staged.outcome, Some(MemoryRecordMutationOutcome::Staged));
        let _ = (
            AGENT_MEMORY_RECORD_STAGE_WIRE,
            AGENT_MEMORY_RECORD_PROMOTE_WIRE,
            AGENT_MEMORY_RECORD_RETRACT_WIRE,
        );

        // 2. Promote rejects missing provenance, secret leakage, and >= 350 KiB bodies.
        let no_prov = rt
            .promote_record(AgentMemoryRecordPromotePayload {
                record: MemoryRecordInputDto {
                    memory_id: "mem-noprov".into(),
                    kind: MemoryRecordKind::Fact,
                    scope: MemoryRecordScope::Global,
                    project_id: None,
                    claim_key: "memory.wal".into(),
                    version: 1,
                    title: None,
                    tags: vec![],
                    provenance: vec![],
                    body_md: "Missing provenance.".into(),
                },
                verify_provenance: false,
            })
            .await;
        assert!(!no_prov.ok);
        assert_eq!(
            no_prov.error.as_ref().map(|e| e.code.as_str()),
            Some("missing_provenance")
        );

        let oversized = rt
            .promote_record(AgentMemoryRecordPromotePayload {
                record: MemoryRecordInputDto {
                    memory_id: "mem-huge".into(),
                    kind: MemoryRecordKind::Fact,
                    scope: MemoryRecordScope::Global,
                    project_id: None,
                    claim_key: "memory.wal".into(),
                    version: 1,
                    title: None,
                    tags: vec![],
                    provenance: vec![prov.clone()],
                    body_md: "x".repeat(CURATED_FILE_MAX_BYTES),
                },
                verify_provenance: false,
            })
            .await;
        assert!(!oversized.ok);
        assert_eq!(
            oversized.error.as_ref().map(|e| e.code.as_str()),
            Some("curated_file_too_large")
        );

        // Secret material fails closed with redaction_blocked (zero bytes written).
        let raw_secret = format!("{}{}", "sk-ant-", "testsecret0123456789abcdef");
        let rejected = rt
            .promote_record(AgentMemoryRecordPromotePayload {
                record: MemoryRecordInputDto {
                    memory_id: "mem-wal-secret".into(),
                    kind: MemoryRecordKind::TechnicalDecision,
                    scope: MemoryRecordScope::Global,
                    project_id: None,
                    claim_key: "memory.wal".into(),
                    version: 1,
                    title: Some("Secret decision".into()),
                    tags: vec!["sqlite".into()],
                    provenance: vec![prov.clone()],
                    body_md: format!("Use SQLite WAL mode. Note: {raw_secret}"),
                },
                verify_provenance: false,
            })
            .await;
        assert!(!rejected.ok, "RedactionGate must reject raw secret");
        assert_eq!(
            rejected.error.as_ref().map(|e| e.code.as_str()),
            Some("redaction_blocked")
        );

        let promoted = rt
            .promote_record(AgentMemoryRecordPromotePayload {
                record: MemoryRecordInputDto {
                    memory_id: "mem-wal-v1".into(),
                    kind: MemoryRecordKind::TechnicalDecision,
                    scope: MemoryRecordScope::Global,
                    project_id: None,
                    claim_key: "memory.wal".into(),
                    version: 1,
                    title: Some("WAL decision".into()),
                    tags: vec!["sqlite".into()],
                    provenance: vec![prov.clone()],
                    body_md: "Use SQLite WAL mode.".into(),
                },
                verify_provenance: true,
            })
            .await;
        assert!(promoted.ok, "{:?}", promoted.error);
        assert_eq!(
            promoted.outcome,
            Some(MemoryRecordMutationOutcome::Activated)
        );

        // 3. Competing claim transitions to `contested` and refuses silent overwrite.
        let contested = rt
            .promote_record(AgentMemoryRecordPromotePayload {
                record: MemoryRecordInputDto {
                    memory_id: "mem-wal-conflict".into(),
                    kind: MemoryRecordKind::TechnicalDecision,
                    scope: MemoryRecordScope::Global,
                    project_id: None,
                    claim_key: "memory.wal".into(),
                    version: 1,
                    title: Some("Conflicting decision".into()),
                    tags: vec!["sqlite".into()],
                    provenance: vec![prov.clone()],
                    body_md: "Disable WAL mode.".into(),
                },
                verify_provenance: false,
            })
            .await;
        assert!(!contested.ok);
        assert_eq!(
            contested.outcome,
            Some(MemoryRecordMutationOutcome::Contested)
        );
        assert_eq!(
            contested.error.as_ref().map(|e| e.code.as_str()),
            Some("contested_claim")
        );
        assert_eq!(contested.conflicted_ids, vec!["mem-wal-v1".to_string()]);
        assert!(contested.conflict_proposal_path.is_some());

        // 4. Explicit resolve creates version = 2 active and supersedes priors.
        let resolved = rt
            .resolve_record(AgentMemoryRecordResolvePayload {
                claim_key: "memory.wal".into(),
                scope: MemoryRecordScope::Global,
                project_id: None,
                new_memory_id: "mem-wal-v2".into(),
                kind: MemoryRecordKind::TechnicalDecision,
                title: Some("Resolved WAL decision".into()),
                tags: vec!["sqlite".into()],
                provenance: vec![prov.clone()],
                body_md: "Resolved decision: keep SQLite WAL mode.".into(),
            })
            .await;
        assert!(resolved.ok, "{:?}", resolved.error);
        assert_eq!(
            resolved.outcome,
            Some(MemoryRecordMutationOutcome::Resolved)
        );
        assert_eq!(resolved.record.as_ref().unwrap().version, 2);
        assert!(resolved.superseded_ids.contains(&"mem-wal-v1".to_string()));
        assert!(resolved
            .superseded_ids
            .contains(&"mem-wal-conflict".to_string()));

        // 5. Default retrieve rejects >7d and >256 KiB; provenance drill-down fetches cold slice.
        let too_wide = rt
            .retrieve(AgentMemoryRetrievePayload {
                hot_window_days: Some(30),
                ..Default::default()
            })
            .await;
        assert!(!too_wide.ok);
        assert_eq!(
            too_wide.error.as_ref().map(|e| e.code.as_str()),
            Some("invalid_request")
        );

        let too_bulk = rt
            .retrieve(AgentMemoryRetrievePayload {
                max_hot_bytes: Some(512 * 1024),
                ..Default::default()
            })
            .await;
        assert!(!too_bulk.ok);

        let default_ret = rt
            .retrieve(AgentMemoryRetrievePayload {
                query_text: Some("WAL".into()),
                ..Default::default()
            })
            .await;
        assert!(default_ret.ok);
        assert_eq!(default_ret.coverage.cold_segments_fetched, 0);
        assert!(default_ret.cold_fetch_result.is_none());

        let drill = rt
            .retrieve(AgentMemoryRetrievePayload {
                query_text: Some("WAL".into()),
                cold_fetch: Some(MemoryColdFetchRequestDto {
                    trigger: MemoryColdFetchTriggerDto {
                        kind: MemoryColdFetchTriggerKind::ProvenanceDrillDown,
                        reason: None,
                        memory_id: Some("mem-wal-v2".into()),
                        provenance_index: Some(0),
                    },
                    provider_id: None,
                    storage_scope_id: None,
                    conversation_id: None,
                    source_generation: None,
                    segment_seq: None,
                    year: None,
                    month: None,
                    preferred_shard: None,
                    expected_sha256: None,
                    start_line: None,
                    end_line: None,
                }),
                ..Default::default()
            })
            .await;
        assert!(drill.ok, "{:?}", drill.error);
        assert_eq!(drill.coverage.cold_segments_fetched, 1);
        let cf = drill.cold_fetch_result.expect("cold fetch result");
        assert_eq!(cf.resolved_shard.as_deref(), Some(shard_name.as_str()));
        assert_eq!(cf.lines.len(), 2);

        // 6. Retract immediately hides record from default search while preserving tombstone.
        let before = rt
            .search(AgentMemorySearchPayload {
                text: "WAL".into(),
                ..Default::default()
            })
            .await;
        assert_eq!(before.hits.len(), 1);
        assert_eq!(before.hits[0].memory_id, "mem-wal-v2");

        let retracted = rt
            .retract_record(AgentMemoryRecordRetractPayload {
                memory_id: "mem-wal-v2".into(),
                reason: "policy change".into(),
                retracted_by: "operator".into(),
                purge_scheduled_at: None,
                scrub_body: true,
            })
            .await;
        assert!(retracted.ok);
        assert!(retracted.fts_removed);
        assert_eq!(retracted.status, Some(MemoryRecordStatus::Retracted));

        let after = rt
            .search(AgentMemorySearchPayload {
                text: "WAL".into(),
                ..Default::default()
            })
            .await;
        assert!(after.ok);
        assert!(
            after.hits.is_empty(),
            "retracted record must be immediately excluded from default search"
        );
    }
}
