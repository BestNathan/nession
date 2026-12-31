//! Agent-owned temporary EROFS Image mounts and Session Image usage observation (#4887).
//!
//! Ownership boundaries:
//! - The Agent runtime opens ONE shared [`nession_erofs::mount_manager::MountManager`]
//!   per Agent identity/mount namespace and injects the same `Arc` into both
//!   [`crate::sandbox_runtime::SandboxRuntime`] (and its `OverlayMountManager`) and
//!   this [`SessionImageMountManager`].
//! - This module holds bounded in-memory manual & capability leases plus minimal
//!   runtime recovery receipts (never a desired-state database or second refcount).
//! - Blocking FUSE mount/unmount operations run off the Tokio executor via
//!   `tokio::task::spawn_blocking`.
//! - Read-only observation (`observe_session_mounts`) never mounts, pulls, or
//!   acquires; it joins manual receipts, capability receipts, and authoritative
//!   Sandbox execution records for all verified Panes of one Session incarnation
//!   against the read-only `MountManager::snapshot()`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use nession_protocol::contracts::image::v1::{
    AgentImageBindingView, AgentImageMountResponse, AgentImageMountResult,
    AgentImageMountsResponse, AgentImageOperationResponse, AgentImageOperationView,
    AgentImageUnmountResponse, AgentPhysicalMountView,
};
#[cfg(target_os = "linux")]
use nession_protocol::contracts::session::v1::MountEnvApplyState;
use nession_protocol::contracts::session::v1::{
    ManagedImageGrant, MountEnvActivationResult, MountLifecycle, MountObservedState,
    MountOwnerType, SessionImageAccessScope, SessionImageAccessibility, SessionImageMountErrorKind,
    SessionImageMountResponse, SessionImageMountResult, SessionImageMountRole,
    SessionImageMountSource, SessionImageMountsResponse, SessionImageObservationCompleteness,
    SessionImageUnmountResponse, SessionImageUse,
};
use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
use crate::erofs_cache;
use crate::erofs_cache::{ErofsCache, ServerHttpOrigin};
use crate::mount_store::{
    current_namespace_id, discover_verified_bin_paths, now_unix_seconds, owner_scope_key,
    payload_fingerprint, AgentMountPaths, DurableMountStore, MountBindingRecord,
    MountOperationRecord, MOUNT_RECORD_SCHEMA_VERSION,
};
#[cfg(target_os = "linux")]
use crate::mount_store::{publish_alias_atomic, MountIntentJournal};
use crate::sandbox_runtime::SandboxRuntime;

/// Upper bound on concurrent manual + capability leases held by one Agent.
pub const MAX_SESSION_IMAGE_MOUNTS: usize = 256;

/// Maximum alias length (single safe path segment under per-session mounts dir).
pub const MAX_ALIAS_LEN: usize = 64;

/// Open the single shared EROFS [`nession_erofs::mount_manager::MountManager`]
/// with decoupled Agent mount paths, Agent/namespace fencing, legacy adoption
/// roots, and exclusive writer locking (#4930).
#[cfg(target_os = "linux")]
pub fn open_shared_mount_manager_with_paths(
    paths: &AgentMountPaths,
    agent_id: &str,
    erofs_image_root: Option<&Path>,
    erofsfuse_path: &Path,
    fusermount_path: &Path,
    erofs_cache: Option<Arc<ErofsCache>>,
) -> Option<Arc<nession_erofs::mount_manager::MountManager>> {
    let image_root = erofs_image_root?;
    let mut legacy_roots = Vec::new();
    if let Some(legacy_root) = paths.legacy_erofs_mounts_root() {
        if legacy_root != paths.agent_dir.join("mounts") {
            legacy_roots.push(legacy_root);
        }
    }
    let config = nession_erofs::mount_manager::MountManagerConfig {
        root: paths.agent_dir.join("mounts"),
        settings: nession_erofs::mount::MountSettings::new(
            erofsfuse_path.to_path_buf(),
            fusermount_path.to_path_buf(),
        ),
        authorized_roots: vec![image_root.to_path_buf()],
        pinner: erofs_cache.map(|cache| {
            Arc::new(crate::erofs_cache::CachePinner::new(cache))
                as Arc<dyn nession_erofs::mount_manager::BlobPinner>
        }),
    };
    let layout = nession_erofs::mount_manager::MountManagerLayout {
        physical_dir: Some(paths.physical_dir.clone()),
        state_dir: Some(paths.physical_state_dir()),
        agent_id: Some(agent_id.to_string()),
        namespace_id: Some(current_namespace_id()),
        legacy_roots,
        exclusive_writer_lock: true,
    };
    match nession_erofs::mount_manager::MountManager::open_with_layout(config, layout) {
        Ok(manager) => Some(manager),
        Err(error) => {
            tracing::warn!(
                "could not open the shared EROFS mount manager; mounts fail closed: {error:#}"
            );
            None
        }
    }
}

/// Open the single shared EROFS [`nession_erofs::mount_manager::MountManager`]
/// for this Agent identity/mount namespace (legacy `#4887` entry point).
#[cfg(target_os = "linux")]
pub fn open_shared_mount_manager(
    state_dir: &Path,
    erofs_image_root: Option<&Path>,
    erofsfuse_path: &Path,
    fusermount_path: &Path,
    erofs_cache: Option<Arc<ErofsCache>>,
) -> Option<Arc<nession_erofs::mount_manager::MountManager>> {
    let image_root = erofs_image_root?;
    let config = nession_erofs::mount_manager::MountManagerConfig {
        root: state_dir.join("erofs-mounts"),
        settings: nession_erofs::mount::MountSettings::new(
            erofsfuse_path.to_path_buf(),
            fusermount_path.to_path_buf(),
        ),
        authorized_roots: vec![image_root.to_path_buf()],
        pinner: erofs_cache.map(|cache| {
            Arc::new(crate::erofs_cache::CachePinner::new(cache))
                as Arc<dyn nession_erofs::mount_manager::BlobPinner>
        }),
    };
    match nession_erofs::mount_manager::MountManager::open(config) {
        Ok(manager) => Some(manager),
        Err(error) => {
            tracing::warn!(
                "could not open the shared EROFS mount manager; mounts fail closed: {error:#}"
            );
            None
        }
    }
}

/// Minimal runtime recovery receipt persisted under
/// `<state_dir>/session-image-mounts/<mount_id>.json`.
///
/// This is NOT a desired-state binding: it records only active lease identity
/// so an Agent restart can adopt generation+consumer-verified live leases and
/// clean up dead/stale ones without resurrecting them into a new Session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionImageMountReceipt {
    pub mount_id: String,
    pub consumer_id: String,
    pub session_name: String,
    pub session_instance_id: String,
    pub request_id: String,
    pub image_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_manifest_digest: Option<String>,
    pub mount_digest: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub component_digests: Vec<String>,
    pub generation: String,
    pub physical_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_path: Option<String>,
    pub source: SessionImageMountSource,
    pub role: SessionImageMountRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_pid: Option<u32>,
    pub created_at: i64,
}

#[derive(Default)]
struct LeaseTable {
    /// Active receipts keyed by `mount_id` (legacy `#4887` + Session manual/capability).
    by_mount_id: HashMap<String, SessionImageMountReceipt>,
    /// Idempotency index: `(session_instance_id, request_id) -> mount_id`.
    by_request: HashMap<(String, String), String>,
    /// Alias uniqueness index: `(session_instance_id, alias) -> mount_id`.
    by_alias: HashMap<(String, String), String>,
    /// Canonical durable/temporary bindings keyed by `binding_id` (#4930).
    bindings: HashMap<String, MountBindingRecord>,
    /// Owner-scoped alias uniqueness index: `(owner_scope_key, alias) -> binding_id`.
    bindings_by_owner_alias: HashMap<(String, String), String>,
    /// Operation idempotency index: `(owner_scope_key, request_id) -> (payload_fingerprint, operation_id)`.
    operations_by_request: HashMap<(String, String), (String, String)>,
    /// Bounded persisted operation records keyed by `operation_id`.
    operations: HashMap<String, MountOperationRecord>,
}

/// Parameters for acquiring or replacing a Session-owned mount binding (#4930).
#[derive(Debug, Clone)]
pub struct SessionMountOptions {
    pub session_name: String,
    pub session_instance_id: String,
    pub request_id: String,
    pub image_digest: String,
    pub image_ref: Option<String>,
    pub resolved_manifest_digest: Option<String>,
    pub grant: Option<ManagedImageGrant>,
    pub alias: Option<String>,
    pub replace: bool,
    pub expected_revision: Option<u64>,
    pub lifecycle: MountLifecycle,
    pub activate_env: bool,
    pub created_via: Option<String>,
    pub server_origin: Option<ServerHttpOrigin>,
    pub auth_token: String,
}

/// Parameters for acquiring or replacing an Agent-owned mount binding (#4930).
#[derive(Debug, Clone)]
pub struct AgentMountOptions {
    pub request_id: String,
    pub image_digest: String,
    pub image_ref: Option<String>,
    pub resolved_manifest_digest: Option<String>,
    pub grant: Option<ManagedImageGrant>,
    pub alias: String,
    pub replace: bool,
    pub expected_revision: Option<u64>,
    pub lifecycle: MountLifecycle,
    pub created_via: Option<String>,
    pub server_origin: Option<ServerHttpOrigin>,
    pub auth_token: String,
}

type AliasLockMap = HashMap<(String, String), Arc<tokio::sync::Mutex<()>>>;

/// Agent-owned manager for the shared physical EROFS mount pool, durable
/// Agent/Session virtual mount bindings, and read-only usage observation (#4887, #4930).
pub struct SessionImageMountManager {
    state_dir: PathBuf,
    store: DurableMountStore,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    erofs_cache: Option<Arc<ErofsCache>>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    erofs_registry: Mutex<crate::config::ErofsRegistryConfig>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    erofs_server_ca_path: Mutex<Option<PathBuf>>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    source_fetcher: Mutex<Arc<nession_erofs::cache::discovery::SourceFetcher>>,
    #[cfg(target_os = "linux")]
    mount_manager: Option<Arc<nession_erofs::mount_manager::MountManager>>,
    #[cfg(target_os = "linux")]
    dev_fuse_path: PathBuf,
    leases: Mutex<LeaseTable>,
    alias_locks: Mutex<AliasLockMap>,
    corrupted_state_count: AtomicUsize,
}

impl SessionImageMountManager {
    #[cfg(target_os = "linux")]
    pub fn new_with_paths(
        paths: AgentMountPaths,
        agent_id: String,
        erofs_cache: Option<Arc<ErofsCache>>,
        mount_manager: Option<Arc<nession_erofs::mount_manager::MountManager>>,
        require_writer_lock: bool,
    ) -> Arc<Self> {
        let state_dir = paths
            .legacy_sandbox_state_dir
            .clone()
            .unwrap_or_else(|| paths.state_root.clone());
        let store =
            DurableMountStore::open(paths, agent_id, current_namespace_id(), require_writer_lock);
        let ops = store.load_operations();
        let mut table = LeaseTable::default();
        for (op_id, op) in ops {
            table.operations_by_request.insert(
                (op.owner_scope_key.clone(), op.request_id.clone()),
                (op.payload_fingerprint.clone(), op_id.clone()),
            );
            table.operations.insert(op_id, op);
        }
        Arc::new(Self {
            state_dir,
            store,
            erofs_cache,
            erofs_registry: Mutex::new(crate::config::ErofsRegistryConfig::default()),
            erofs_server_ca_path: Mutex::new(None),
            source_fetcher: Mutex::new(Arc::new(
                nession_erofs::cache::discovery::SourceFetcher::new(),
            )),
            mount_manager,
            dev_fuse_path: PathBuf::from("/dev/fuse"),
            leases: Mutex::new(table),
            alias_locks: Mutex::new(HashMap::new()),
            corrupted_state_count: AtomicUsize::new(0),
        })
    }

    #[cfg(all(target_os = "linux", test))]
    fn new_with_dev_fuse(
        state_dir: PathBuf,
        erofs_cache: Option<Arc<ErofsCache>>,
        mount_manager: Option<Arc<nession_erofs::mount_manager::MountManager>>,
        dev_fuse_path: PathBuf,
    ) -> Arc<Self> {
        let mgr = Self::new(state_dir, erofs_cache, mount_manager);
        let inner = Arc::try_unwrap(mgr).unwrap_or_else(|_| panic!("fresh Arc must be unique"));
        Arc::new(Self {
            dev_fuse_path,
            ..inner
        })
    }

    #[cfg(target_os = "linux")]
    fn probe_mount_readiness(&self) -> crate::erofs_readiness::ErofsFuseDiagnostics {
        match &self.mount_manager {
            Some(manager) => crate::erofs_readiness::probe_erofs_fuse_with_dev_fuse(
                manager.settings(),
                &self.dev_fuse_path,
            ),
            None => {
                let settings = nession_erofs::mount::default_settings();
                let mut diag = crate::erofs_readiness::probe_erofs_fuse_with_dev_fuse(
                    &settings,
                    &self.dev_fuse_path,
                );
                if diag.mount_runtime_ready {
                    diag.mount_runtime_ready = false;
                    diag.mount_runtime_reason = Some(
                        "EROFS mount manager is unavailable (check EROFS cache storage configuration)"
                            .to_string(),
                    );
                }
                diag
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn preflight_mount_runtime(
        &self,
    ) -> std::result::Result<(), (SessionImageMountErrorKind, String)> {
        classify_mount_readiness_preflight(&self.probe_mount_readiness())
    }

    #[cfg(not(target_os = "linux"))]
    pub fn new_with_paths(
        paths: AgentMountPaths,
        agent_id: String,
        erofs_cache: Option<Arc<ErofsCache>>,
        require_writer_lock: bool,
    ) -> Arc<Self> {
        let state_dir = paths
            .legacy_sandbox_state_dir
            .clone()
            .unwrap_or_else(|| paths.state_root.clone());
        let store =
            DurableMountStore::open(paths, agent_id, current_namespace_id(), require_writer_lock);
        let ops = store.load_operations();
        let mut table = LeaseTable::default();
        for (op_id, op) in ops {
            table.operations_by_request.insert(
                (op.owner_scope_key.clone(), op.request_id.clone()),
                (op.payload_fingerprint.clone(), op_id.clone()),
            );
            table.operations.insert(op_id, op);
        }
        Arc::new(Self {
            state_dir,
            store,
            erofs_cache,
            erofs_registry: Mutex::new(crate::config::ErofsRegistryConfig::default()),
            erofs_server_ca_path: Mutex::new(None),
            source_fetcher: Mutex::new(Arc::new(
                nession_erofs::cache::discovery::SourceFetcher::new(),
            )),
            leases: Mutex::new(table),
            alias_locks: Mutex::new(HashMap::new()),
            corrupted_state_count: AtomicUsize::new(0),
        })
    }

    /// Configure `[erofs.registry]`, optional private Server CA path, and the
    /// shared single-flight [`SourceFetcher`] on this mount manager (#5845).
    pub fn configure_erofs_registry(
        &self,
        registry: crate::config::ErofsRegistryConfig,
        server_ca_path: Option<PathBuf>,
        source_fetcher: Arc<nession_erofs::cache::discovery::SourceFetcher>,
    ) {
        if let Ok(mut slot) = self.erofs_registry.lock() {
            *slot = registry;
        }
        if let Ok(mut slot) = self.erofs_server_ca_path.lock() {
            *slot = server_ca_path;
        }
        if let Ok(mut slot) = self.source_fetcher.lock() {
            *slot = source_fetcher;
        }
    }

    #[cfg(target_os = "linux")]
    fn fetch_erofs_grant_or_ref<'a>(
        &'a self,
        cache: &'a ErofsCache,
        grant: Option<&'a ManagedImageGrant>,
        image_digest: &'a str,
        image_ref: Option<&'a str>,
        server_origin: Option<&'a ServerHttpOrigin>,
        auth_token: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = std::result::Result<erofs_cache::ResolvedGrantImage, String>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            let registry = self
                .erofs_registry
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let server_ca_path = self
                .erofs_server_ca_path
                .lock()
                .ok()
                .and_then(|g| g.clone());
            let fetcher = self
                .source_fetcher
                .lock()
                .map(|g| Arc::clone(&g))
                .unwrap_or_else(
                    |_| Arc::new(nession_erofs::cache::discovery::SourceFetcher::new()),
                );
            let policy = erofs_cache::ErofsFetchPolicy {
                registry: &registry,
                server_origin,
                server_auth_token: auth_token,
                server_ca_path: server_ca_path.as_deref(),
                fetcher: &fetcher,
            };
            match grant {
                Some(grant) => erofs_cache::resolve_grant_image_with_policy(cache, grant, &policy)
                    .await
                    .map_err(|e| format!("{e:#}")),
                None => {
                    if let Some(raw_ref) = image_ref.map(str::trim).filter(|s| !s.is_empty()) {
                        erofs_cache::resolve_oci_reference_image(cache, raw_ref, &policy)
                            .await
                            .map_err(|e| format!("{e:#}"))
                    } else {
                        resolve_local_cached_digest(cache, image_digest)
                    }
                }
            }
        })
    }

    #[cfg(target_os = "linux")]
    pub fn new(
        state_dir: PathBuf,
        erofs_cache: Option<Arc<ErofsCache>>,
        mount_manager: Option<Arc<nession_erofs::mount_manager::MountManager>>,
    ) -> Arc<Self> {
        Self::new_with_paths(
            AgentMountPaths::from_root(state_dir),
            "local-agent".to_string(),
            erofs_cache,
            mount_manager,
            false,
        )
    }

    #[cfg(not(target_os = "linux"))]
    pub fn new(state_dir: PathBuf, erofs_cache: Option<Arc<ErofsCache>>) -> Arc<Self> {
        Self::new_with_paths(
            AgentMountPaths::from_root(state_dir),
            "local-agent".to_string(),
            erofs_cache,
            false,
        )
    }

    pub fn store(&self) -> &DurableMountStore {
        &self.store
    }

    pub fn agent_id(&self) -> &str {
        self.store.agent_id()
    }

    fn alias_lock(&self, owner_scope: &str, alias: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut guard = lock(&self.alias_locks);
        guard
            .entry((owner_scope.to_string(), alias.to_string()))
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    #[cfg(target_os = "linux")]
    pub fn mount_manager(&self) -> Option<Arc<nession_erofs::mount_manager::MountManager>> {
        self.mount_manager.clone()
    }

    fn receipts_dir(&self) -> PathBuf {
        self.state_dir.join("session-image-mounts")
    }

    fn receipt_path(&self, mount_id: &str) -> PathBuf {
        self.receipts_dir().join(format!("{mount_id}.json"))
    }

    #[cfg(target_os = "linux")]
    fn session_aliases_root(&self) -> PathBuf {
        self.state_dir.join("session-mounts")
    }

    #[cfg(target_os = "linux")]
    fn session_aliases_dir(
        &self,
        session_instance_id: &str,
    ) -> Result<PathBuf, (SessionImageMountErrorKind, String)> {
        let safe_instance = sanitize_instance_segment(session_instance_id)?;
        Ok(self.session_aliases_root().join(safe_instance))
    }

    /// Validate an optional user-supplied alias. Only a safe single segment
    /// under the Agent-owned per-session-instance mounts directory is allowed.
    pub fn validate_alias(raw: &str) -> Result<String, (SessionImageMountErrorKind, String)> {
        let alias = raw.trim();
        if alias.is_empty() || alias.len() > MAX_ALIAS_LEN {
            return Err((
                SessionImageMountErrorKind::Conflict,
                format!("alias must be 1..={MAX_ALIAS_LEN} characters"),
            ));
        }
        if alias.starts_with('.')
            || alias.contains('/')
            || alias.contains('\\')
            || alias.contains("..")
            || !alias
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        {
            return Err((
                SessionImageMountErrorKind::Conflict,
                format!("unsafe mount alias '{alias}': only [A-Za-z0-9._-] without leading dot or path separators is allowed"),
            ));
        }
        Ok(alias.to_string())
    }

    /// Acquire (or idempotently replay) a temporary read-only manual mount for
    /// one exact Session incarnation.
    #[allow(clippy::too_many_arguments)]
    pub async fn mount_manual(
        &self,
        session_name: &str,
        session_instance_id: &str,
        request_id: &str,
        image_digest: &str,
        resolved_manifest_digest: Option<String>,
        grant: &ManagedImageGrant,
        alias: Option<&str>,
        server_origin: Option<&ServerHttpOrigin>,
        auth_token: &str,
    ) -> SessionImageMountResponse {
        if request_id.trim().is_empty() {
            return mount_err(
                SessionImageMountErrorKind::Failed,
                "request_id is required for idempotent mount acquisition",
            );
        }

        let validated_alias = match alias.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => match Self::validate_alias(raw) {
                Ok(a) => Some(a),
                Err((kind, msg)) => return mount_err(kind, msg),
            },
            None => None,
        };

        // 1. Idempotency check by (session_instance_id, request_id) and alias conflict check.
        {
            let guard = lock(&self.leases);
            if let Some(existing_id) = guard
                .by_request
                .get(&(session_instance_id.to_string(), request_id.to_string()))
            {
                if let Some(receipt) = guard.by_mount_id.get(existing_id) {
                    return SessionImageMountResponse {
                        success: true,
                        mount: Some(receipt_to_result(receipt, "mounted")),
                        pending: None,
                        operation_id: None,
                        error: None,
                        error_kind: None,
                    };
                }
            }
            if guard.by_mount_id.len() >= MAX_SESSION_IMAGE_MOUNTS {
                return mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    format!("Agent reached maximum concurrent session image mounts ({MAX_SESSION_IMAGE_MOUNTS})"),
                );
            }
            if let Some(ref alias_name) = validated_alias {
                if guard
                    .by_alias
                    .contains_key(&(session_instance_id.to_string(), alias_name.clone()))
                {
                    return mount_err(
                        SessionImageMountErrorKind::Conflict,
                        format!("mount alias '{alias_name}' is already in use for this Session"),
                    );
                }
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = (
                session_name,
                image_digest,
                resolved_manifest_digest,
                grant,
                server_origin,
                auth_token,
            );
            mount_err(
                SessionImageMountErrorKind::Unsupported,
                "EROFS FUSE session mounts are only supported on Linux Agents",
            )
        }

        #[cfg(target_os = "linux")]
        {
            if let Err((kind, msg)) = self.preflight_mount_runtime() {
                return mount_err(kind, msg);
            }
            let Some(manager) = self.mount_manager.clone() else {
                return mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    "shared EROFS mount manager is unavailable (check EROFS cache storage configuration)",
                );
            };
            let Some(cache) = self.erofs_cache.clone() else {
                return mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    "Agent EROFS cache is unavailable",
                );
            };

            // 2. Resolve verified layer or composite via unified cache/grant/OCI-ref policy (#5845).
            let resolved = match self
                .fetch_erofs_grant_or_ref(
                    &cache,
                    Some(grant),
                    image_digest,
                    None,
                    server_origin,
                    auth_token,
                )
                .await
            {
                Ok(resolved) => resolved,
                Err(error) => {
                    return mount_err(
                        SessionImageMountErrorKind::Failed,
                        format!("failed to prepare verified EROFS image: {error}"),
                    );
                }
            };

            let mount_id = format!("mnt-{}", uuid::Uuid::new_v4());
            let consumer_id = format!("manual:{session_instance_id}:{mount_id}");

            // 3. Acquire physical mount off Tokio executor through the single shared helper
            //    so failed unused attempts are reaped consistently across all mount paths.
            let (mount_digest, component_digests, generation, physical_path) =
                match acquire_resolved_on_blocking(
                    Arc::clone(&manager),
                    resolved.clone(),
                    consumer_id.clone(),
                )
                .await
                {
                    Ok(info) => info,
                    Err(error) => {
                        let msg = format!("{error:#}");
                        let kind = classify_mount_error(&msg);
                        return mount_err(kind, msg);
                    }
                };

            // 4. Verify same-user readability of the canonical mounted directory.
            if let Err(error) = std::fs::read_dir(&physical_path) {
                let _ = release_on_blocking(
                    Arc::clone(&manager),
                    mount_digest.clone(),
                    consumer_id.clone(),
                    Some(generation.clone()),
                )
                .await;
                return mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    format!("mounted EROFS directory is not readable by Agent user: {error}"),
                );
            }

            // 5. Optional safe alias symlink under Agent-owned per-session-instance directory.
            let alias_path = if let Some(ref alias_name) = validated_alias {
                match self.create_owned_alias(session_instance_id, alias_name, &physical_path) {
                    Ok(path) => Some(path),
                    Err((kind, msg)) => {
                        let _ = release_on_blocking(
                            Arc::clone(&manager),
                            mount_digest.clone(),
                            consumer_id.clone(),
                            Some(generation.clone()),
                        )
                        .await;
                        return mount_err(kind, msg);
                    }
                }
            } else {
                None
            };

            let receipt = SessionImageMountReceipt {
                mount_id: mount_id.clone(),
                consumer_id: consumer_id.clone(),
                session_name: session_name.to_string(),
                session_instance_id: session_instance_id.to_string(),
                request_id: request_id.to_string(),
                image_digest: image_digest.to_string(),
                resolved_manifest_digest: resolved_manifest_digest.or(resolved.manifest_digest),
                mount_digest: mount_digest.clone(),
                component_digests,
                generation: generation.clone(),
                physical_path: physical_path.display().to_string(),
                alias: validated_alias.clone(),
                alias_path: alias_path.as_ref().map(|p| p.display().to_string()),
                source: SessionImageMountSource::Manual,
                role: SessionImageMountRole::Directory,
                capability_id: None,
                capability_pid: None,
                created_at: now_unix_secs(),
            };

            // 6. Persist recovery receipt and register in memory BEFORE acknowledging.
            if let Err(error) = self.write_receipt(&receipt) {
                if let Some(ref ap) = alias_path {
                    let _ = remove_owned_alias(ap, &physical_path);
                }
                let _ = release_on_blocking(
                    Arc::clone(&manager),
                    mount_digest,
                    consumer_id,
                    Some(generation),
                )
                .await;
                return mount_err(
                    SessionImageMountErrorKind::Failed,
                    format!("failed to record mount receipt: {error:#}"),
                );
            }

            let race_winner: Option<SessionImageMountReceipt> = {
                let mut guard = lock(&self.leases);
                // Re-check alias / request races before committing.
                let existing = guard
                    .by_request
                    .get(&(session_instance_id.to_string(), request_id.to_string()))
                    .and_then(|existing_id| guard.by_mount_id.get(existing_id))
                    .cloned();
                if existing.is_none() {
                    if let Some(ref alias_name) = receipt.alias {
                        guard.by_alias.insert(
                            (session_instance_id.to_string(), alias_name.clone()),
                            receipt.mount_id.clone(),
                        );
                    }
                    guard.by_request.insert(
                        (session_instance_id.to_string(), request_id.to_string()),
                        receipt.mount_id.clone(),
                    );
                    guard
                        .by_mount_id
                        .insert(receipt.mount_id.clone(), receipt.clone());
                }
                existing
            };

            if let Some(existing) = race_winner {
                self.remove_receipt(&receipt.mount_id);
                if let Some(ref ap) = alias_path {
                    let _ = remove_owned_alias(ap, &physical_path);
                }
                let _ = release_on_blocking(
                    Arc::clone(&manager),
                    receipt.mount_digest,
                    receipt.consumer_id,
                    Some(receipt.generation),
                )
                .await;
                return SessionImageMountResponse {
                    success: true,
                    mount: Some(receipt_to_result(&existing, "mounted")),
                    pending: None,
                    operation_id: None,
                    error: None,
                    error_kind: None,
                };
            }

            SessionImageMountResponse {
                success: true,
                mount: Some(receipt_to_result(&receipt, "mounted")),
                pending: None,
                operation_id: None,
                error: None,
                error_kind: None,
            }
        }
    }

    /// Release one manual mount owned by the exact Session incarnation.
    ///
    /// Refuses non-manual (capability/sandbox) mounts and mounts belonging to
    /// another Session incarnation.
    pub async fn unmount_manual(
        &self,
        session_instance_id: &str,
        mount_id: &str,
    ) -> SessionImageUnmountResponse {
        let receipt = {
            let guard = lock(&self.leases);
            match guard.by_mount_id.get(mount_id) {
                Some(r) => r.clone(),
                None => {
                    return unmount_err(
                        mount_id,
                        SessionImageMountErrorKind::NotFound,
                        format!("mount '{mount_id}' not found"),
                    );
                }
            }
        };

        if receipt.source != SessionImageMountSource::Manual {
            return unmount_err(
                mount_id,
                SessionImageMountErrorKind::Unauthorized,
                "only manual mounts can be released through this endpoint; release sandbox or capability mounts through their owner",
            );
        }
        if receipt.session_instance_id != session_instance_id {
            return unmount_err(
                mount_id,
                SessionImageMountErrorKind::StaleInstance,
                "mount belongs to a different Session incarnation",
            );
        }

        // Remove only owned alias symlink first; keep errors observable.
        if let Some(ref alias_path) = receipt.alias_path {
            if let Err(error) =
                remove_owned_alias(Path::new(alias_path), Path::new(&receipt.physical_path))
            {
                return unmount_err(
                    mount_id,
                    SessionImageMountErrorKind::Failed,
                    format!("failed to remove owned mount alias: {error:#}"),
                );
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            self.remove_from_table(&receipt);
            self.remove_receipt(&receipt.mount_id);
            SessionImageUnmountResponse {
                success: true,
                mount_id: mount_id.to_string(),
                released: true,
                physical_unmounted: Some(false),
                remaining_consumers: Some(0),
                error: None,
                error_kind: None,
            }
        }

        #[cfg(target_os = "linux")]
        {
            let Some(manager) = self.mount_manager.clone() else {
                return unmount_err(
                    mount_id,
                    SessionImageMountErrorKind::Unavailable,
                    "shared EROFS mount manager is unavailable",
                );
            };
            let release_result = release_on_blocking(
                Arc::clone(&manager),
                receipt.mount_digest.clone(),
                receipt.consumer_id.clone(),
                Some(receipt.generation.clone()),
            )
            .await;

            match release_result {
                Ok(()) => {
                    self.remove_from_table(&receipt);
                    self.remove_receipt(&receipt.mount_id);
                    let snap = manager.lookup_snapshot(&receipt.mount_digest);
                    let (physical_unmounted, remaining_consumers) = match snap {
                        Some(s) => (
                            !s.mounted,
                            u32::try_from(s.consumer_count).unwrap_or(u32::MAX),
                        ),
                        None => (true, 0),
                    };
                    SessionImageUnmountResponse {
                        success: true,
                        mount_id: mount_id.to_string(),
                        released: true,
                        physical_unmounted: Some(physical_unmounted),
                        remaining_consumers: Some(remaining_consumers),
                        error: None,
                        error_kind: None,
                    }
                }
                Err(error) => {
                    let msg = format!("{error:#}");
                    let kind = if msg.to_ascii_lowercase().contains("busy") || msg.contains("EBUSY")
                    {
                        SessionImageMountErrorKind::Busy
                    } else {
                        SessionImageMountErrorKind::Failed
                    };
                    // Retain receipt/table entry when unmount failed so retry remains possible.
                    unmount_err(mount_id, kind, msg)
                }
            }
        }
    }

    /// Register a generic capability-owned EROFS lease (not tied to Claude or
    /// any specific tool). Releasing manual leases never stops this lease, and
    /// `unmount_manual` refuses to release it.
    pub fn register_capability_receipt(&self, receipt: SessionImageMountReceipt) -> Result<()> {
        if receipt.source != SessionImageMountSource::Capability {
            anyhow::bail!("register_capability_receipt requires source=Capability");
        }
        self.write_receipt(&receipt)?;
        let mut guard = lock(&self.leases);
        if guard.by_mount_id.len() >= MAX_SESSION_IMAGE_MOUNTS {
            anyhow::bail!("maximum concurrent session image mounts reached");
        }
        guard.by_mount_id.insert(receipt.mount_id.clone(), receipt);
        Ok(())
    }

    /// Release a capability-owned lease by its `mount_id` (called by the
    /// capability owner on process exit).
    pub async fn release_capability_mount(&self, mount_id: &str) -> Result<()> {
        let receipt = {
            let guard = lock(&self.leases);
            guard.by_mount_id.get(mount_id).cloned()
        };
        let Some(receipt) = receipt else {
            return Ok(());
        };
        if receipt.source != SessionImageMountSource::Capability {
            anyhow::bail!("mount '{mount_id}' is not a capability lease");
        }
        #[cfg(target_os = "linux")]
        if let Some(manager) = self.mount_manager.clone() {
            release_on_blocking(
                manager,
                receipt.mount_digest.clone(),
                receipt.consumer_id.clone(),
                Some(receipt.generation.clone()),
            )
            .await?;
        }
        self.remove_from_table(&receipt);
        self.remove_receipt(&receipt.mount_id);
        Ok(())
    }

    /// Read-only Session-scoped observation of all actual Image usages across:
    /// 1. Manual mounts owned by this Session incarnation
    /// 2. Capability mounts owned by this Session incarnation
    /// 3. Authoritative Sandbox executions across all verified Panes of this
    ///    Session incarnation (RootFS, Overlay Lower, Toolchains)
    ///
    /// Never mounts, pulls, or acquires. Never counts other sessions' mounts as
    /// references of this Session.
    pub fn observe_session_mounts(
        &self,
        session_name: &str,
        session_instance_id: &str,
        sandbox: Option<&SandboxRuntime>,
    ) -> SessionImageMountsResponse {
        let observed_at = now_unix_secs();

        #[cfg(target_os = "linux")]
        let (snapshots_by_digest, manager_available) = match &self.mount_manager {
            Some(manager) => {
                let map: HashMap<String, nession_erofs::mount_manager::MountSnapshot> = manager
                    .snapshot()
                    .into_iter()
                    .map(|snap| (snap.digest.clone(), snap))
                    .collect();
                (map, true)
            }
            None => (HashMap::new(), false),
        };
        #[cfg(not(target_os = "linux"))]
        let manager_available = false;

        let mut uses = Vec::new();

        // 1 & 2. Manual and Capability receipts for this exact Session incarnation.
        let receipts: Vec<SessionImageMountReceipt> = {
            let guard = lock(&self.leases);
            guard
                .by_mount_id
                .values()
                .filter(|r| r.session_instance_id == session_instance_id)
                .cloned()
                .collect()
        };

        for receipt in receipts {
            #[cfg(target_os = "linux")]
            let snap = snapshots_by_digest.get(&receipt.mount_digest);
            #[cfg(target_os = "linux")]
            let (state, mounted, consumer_count, reason) = match snap {
                Some(s) => (
                    mount_state_label(s.state).to_string(),
                    s.mounted,
                    u32::try_from(s.consumer_count).unwrap_or(u32::MAX),
                    s.failure.clone(),
                ),
                None => (
                    "unmounted".to_string(),
                    false,
                    0,
                    Some("physical mount not observed in mount manager".to_string()),
                ),
            };
            #[cfg(not(target_os = "linux"))]
            let (state, mounted, consumer_count, reason) = (
                "unavailable".to_string(),
                false,
                0u32,
                Some("EROFS FUSE mounts unavailable on this host".to_string()),
            );

            let access_path = receipt
                .alias_path
                .clone()
                .unwrap_or_else(|| receipt.physical_path.clone());
            let (accessibility, access_reason) = if mounted {
                if std::fs::read_dir(&access_path).is_ok() {
                    (SessionImageAccessibility::Verified, reason)
                } else {
                    (
                        SessionImageAccessibility::Unavailable,
                        reason.or_else(|| {
                            Some("mount path is not readable by Agent user".to_string())
                        }),
                    )
                }
            } else {
                (SessionImageAccessibility::Unavailable, reason)
            };

            let binding_meta = {
                let guard = lock(&self.leases);
                guard.bindings.get(&receipt.mount_id).cloned()
            };
            uses.push(SessionImageUse {
                mount_id: receipt.mount_id.clone(),
                consumer_id: receipt.consumer_id.clone(),
                image_digest: Some(receipt.image_digest.clone()),
                resolved_manifest_digest: receipt.resolved_manifest_digest.clone(),
                mount_digest: receipt.mount_digest.clone(),
                generation: Some(receipt.generation.clone()),
                source: receipt.source,
                role: receipt.role,
                execution_id: None,
                capability_id: receipt.capability_id.clone(),
                physical_path: receipt.physical_path.clone(),
                access_path: Some(access_path),
                target: receipt.alias.clone(),
                access_scope: SessionImageAccessScope::NativeHost,
                accessibility,
                state,
                mounted,
                read_only: true,
                consumer_count,
                can_release: receipt.source == SessionImageMountSource::Manual,
                reason: access_reason,
                binding_id: Some(receipt.mount_id.clone()),
                owner_type: Some(MountOwnerType::Session),
                alias: receipt.alias.clone(),
                image_ref: binding_meta.as_ref().and_then(|b| b.image_ref.clone()),
                lifecycle: Some(
                    binding_meta
                        .as_ref()
                        .map(|b| b.lifecycle)
                        .unwrap_or(MountLifecycle::Temporary),
                ),
                revision: Some(binding_meta.as_ref().map(|b| b.revision).unwrap_or(1)),
                observed_state: Some(binding_meta.as_ref().map(|b| b.observed_state).unwrap_or(
                    if mounted {
                        MountObservedState::Ready
                    } else {
                        MountObservedState::Degraded
                    },
                )),
                env_activated: Some(
                    binding_meta
                        .as_ref()
                        .map(|b| b.env_activated)
                        .unwrap_or(false),
                ),
            });
        }

        // 3. Authoritative Sandbox executions across all verified Panes of this
        //    exact Session incarnation.
        if let Some(sandbox) = sandbox {
            let executions =
                sandbox.executions_for_session_incarnation(session_name, session_instance_id);
            for exec in executions {
                for (idx, sm) in exec.shared_mounts.iter().enumerate() {
                    let role = match sm.role.as_deref() {
                        Some("rootfs") => SessionImageMountRole::Rootfs,
                        Some("toolchain") => SessionImageMountRole::Toolchain,
                        Some("overlay_lower") => SessionImageMountRole::OverlayLower,
                        _ => infer_sandbox_role_from_policy(&exec, &sm.digest),
                    };
                    let target = sm
                        .target
                        .clone()
                        .or_else(|| infer_sandbox_target_from_policy(&exec, &sm.digest));
                    #[cfg(target_os = "linux")]
                    let snap = snapshots_by_digest.get(&sm.digest);
                    #[cfg(target_os = "linux")]
                    let (state, mounted, consumer_count, reason) = match snap {
                        Some(s) => (
                            mount_state_label(s.state).to_string(),
                            s.mounted,
                            u32::try_from(s.consumer_count).unwrap_or(u32::MAX),
                            s.failure.clone(),
                        ),
                        None => (
                            "unknown".to_string(),
                            false,
                            0,
                            Some("physical mount not observed in mount manager".to_string()),
                        ),
                    };
                    #[cfg(not(target_os = "linux"))]
                    let (state, mounted, consumer_count, reason) = (
                        "unknown".to_string(),
                        false,
                        0u32,
                        Some("physical mount observation unavailable on this host".to_string()),
                    );
                    let accessibility = if mounted && target.is_some() {
                        SessionImageAccessibility::Verified
                    } else if mounted {
                        SessionImageAccessibility::Unknown
                    } else {
                        SessionImageAccessibility::Unavailable
                    };
                    uses.push(SessionImageUse {
                        mount_id: format!("sbx:{}:{idx}", exec.execution_id),
                        consumer_id: exec.execution_id.clone(),
                        // Never guess manifest digest from catalog for legacy records.
                        image_digest: sm.manifest_digest.clone(),
                        resolved_manifest_digest: sm.resolved_manifest_digest.clone(),
                        mount_digest: sm.digest.clone(),
                        generation: Some(sm.generation.clone()),
                        source: SessionImageMountSource::Sandbox,
                        role,
                        execution_id: Some(exec.execution_id.clone()),
                        capability_id: None,
                        physical_path: sm.mountpoint.clone(),
                        access_path: if mounted { target.clone() } else { None },
                        target,
                        access_scope: SessionImageAccessScope::SandboxExecution,
                        accessibility,
                        state,
                        mounted,
                        read_only: true,
                        consumer_count,
                        can_release: false,
                        reason,
                        binding_id: None,
                        owner_type: Some(MountOwnerType::Session),
                        alias: None,
                        image_ref: None,
                        lifecycle: Some(MountLifecycle::Temporary),
                        revision: None,
                        observed_state: Some(if mounted {
                            MountObservedState::Ready
                        } else {
                            MountObservedState::Degraded
                        }),
                        env_activated: Some(false),
                    });
                }

                if let Some(overlay) = &exec.overlay {
                    type LowerTuple<'a> =
                        (&'a str, &'a str, &'a str, Option<&'a str>, Option<&'a str>);
                    let lowers: Vec<LowerTuple<'_>> = if overlay.lowers.is_empty() {
                        vec![(
                            overlay.lower_digest.as_str(),
                            overlay.lower_mountpoint.as_str(),
                            overlay.lower_generation.as_str(),
                            None,
                            None,
                        )]
                    } else {
                        overlay
                            .lowers
                            .iter()
                            .map(|l| {
                                (
                                    l.digest.as_str(),
                                    l.mountpoint.as_str(),
                                    l.generation.as_str(),
                                    l.manifest_digest.as_deref(),
                                    l.resolved_manifest_digest.as_deref(),
                                )
                            })
                            .collect()
                    };

                    for (idx, (digest, mountpoint, generation, manifest, resolved_manifest)) in
                        lowers.into_iter().enumerate()
                    {
                        #[cfg(target_os = "linux")]
                        let snap = snapshots_by_digest.get(digest);
                        #[cfg(target_os = "linux")]
                        let (state, mounted, consumer_count, failure) = match snap {
                            Some(s) => (
                                mount_state_label(s.state).to_string(),
                                s.mounted,
                                u32::try_from(s.consumer_count).unwrap_or(u32::MAX),
                                s.failure.clone(),
                            ),
                            None => (
                                "unknown".to_string(),
                                false,
                                0,
                                Some(
                                    "physical lower mount not observed in mount manager"
                                        .to_string(),
                                ),
                            ),
                        };
                        #[cfg(not(target_os = "linux"))]
                        let (state, mounted, consumer_count, failure) = (
                            "unknown".to_string(),
                            false,
                            0u32,
                            Some("physical mount observation unavailable on this host".to_string()),
                        );
                        uses.push(SessionImageUse {
                            mount_id: format!("sbx:{}:overlay:{idx}", exec.execution_id),
                            consumer_id: exec.execution_id.clone(),
                            image_digest: manifest.map(str::to_string),
                            resolved_manifest_digest: resolved_manifest.map(str::to_string),
                            mount_digest: digest.to_string(),
                            generation: Some(generation.to_string()),
                            source: SessionImageMountSource::Sandbox,
                            role: SessionImageMountRole::OverlayLower,
                            execution_id: Some(exec.execution_id.clone()),
                            capability_id: None,
                            physical_path: mountpoint.to_string(),
                            access_path: if mounted {
                                Some("/workspace".to_string())
                            } else {
                                None
                            },
                            target: Some("/workspace".to_string()),
                            access_scope: SessionImageAccessScope::SandboxExecution,
                            accessibility: if mounted {
                                SessionImageAccessibility::Verified
                            } else {
                                SessionImageAccessibility::Unavailable
                            },
                            state,
                            mounted,
                            read_only: true,
                            consumer_count,
                            can_release: false,
                            reason: failure.or_else(|| {
                                Some("read-only lower dependency of /workspace overlay".to_string())
                            }),
                            binding_id: None,
                            owner_type: Some(MountOwnerType::Session),
                            alias: None,
                            image_ref: None,
                            lifecycle: Some(MountLifecycle::Temporary),
                            revision: None,
                            observed_state: Some(if mounted {
                                MountObservedState::Ready
                            } else {
                                MountObservedState::Degraded
                            }),
                            env_activated: Some(false),
                        });
                    }
                }
            }
        }

        uses.sort_by(|a, b| {
            a.mount_digest
                .cmp(&b.mount_digest)
                .then_with(|| a.mount_id.cmp(&b.mount_id))
        });

        let completeness = if manager_available {
            SessionImageObservationCompleteness::Complete
        } else {
            SessionImageObservationCompleteness::Partial
        };

        SessionImageMountsResponse {
            success: true,
            session_instance_id: Some(session_instance_id.to_string()),
            observed_at,
            completeness,
            uses,
            error: None,
            error_kind: None,
        }
    }

    /// Release all manual leases belonging to a terminated Session incarnation.
    /// Sandbox and Capability leases are owned independently and are NOT stopped.
    pub async fn cleanup_session_incarnation(&self, session_instance_id: &str) {
        let manual_ids: Vec<String> = {
            let guard = lock(&self.leases);
            guard
                .by_mount_id
                .values()
                .filter(|r| {
                    r.session_instance_id == session_instance_id
                        && r.source == SessionImageMountSource::Manual
                })
                .map(|r| r.mount_id.clone())
                .collect()
        };
        for mount_id in manual_ids {
            let reply = self.unmount_manual(session_instance_id, &mount_id).await;
            if !reply.success {
                tracing::warn!(
                    session_instance_id,
                    mount_id,
                    error = ?reply.error,
                    "failed to release manual session image mount on session cleanup"
                );
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(manager) = self.mount_manager.clone() {
            let _ = tokio::task::spawn_blocking(move || manager.reap_failed_unused()).await;
        }
    }

    /// Startup reconciliation: adopt ONLY generation+consumer-verified receipts
    /// whose Session incarnation is still live. Never resurrects into a new
    /// Session with the same name. Returns the set of protected digests that
    /// still have live manual/capability consumers.
    pub fn reconcile_live_sessions(
        &self,
        live_sessions: &HashMap<String, String>,
    ) -> HashSet<String> {
        #[allow(unused_mut)]
        let mut protected = HashSet::new();
        let dir = self.receipts_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return protected;
        };

        let mut to_adopt: Vec<SessionImageMountReceipt> = Vec::new();
        let mut stale: Vec<SessionImageMountReceipt> = Vec::new();

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(receipt) = serde_json::from_slice::<SessionImageMountReceipt>(&bytes) else {
                continue;
            };

            let session_alive =
                live_sessions.get(&receipt.session_name) == Some(&receipt.session_instance_id);
            let process_alive = match (receipt.source, receipt.capability_pid) {
                (SessionImageMountSource::Capability, Some(pid)) => is_pid_alive(pid),
                _ => true,
            };

            if session_alive && process_alive {
                to_adopt.push(receipt);
            } else {
                stale.push(receipt);
            }
        }

        #[cfg(target_os = "linux")]
        if let Some(manager) = &self.mount_manager {
            if !to_adopt.is_empty() {
                let refs: Vec<nession_erofs::mount_manager::ConsumerRef> = to_adopt
                    .iter()
                    .map(|r| nession_erofs::mount_manager::ConsumerRef {
                        digest: r.mount_digest.clone(),
                        execution_id: r.consumer_id.clone(),
                        generation: r.generation.clone(),
                    })
                    .collect();
                let report = manager.adopt_consumers(&refs);
                let adopted_set: HashSet<(String, String)> = report.adopted.into_iter().collect();
                let mut guard = lock(&self.leases);
                for receipt in to_adopt {
                    if adopted_set
                        .contains(&(receipt.mount_digest.clone(), receipt.consumer_id.clone()))
                    {
                        protected.insert(receipt.mount_digest.clone());
                        for c in &receipt.component_digests {
                            protected.insert(c.clone());
                        }
                        if let Some(ref alias) = receipt.alias {
                            guard.by_alias.insert(
                                (receipt.session_instance_id.clone(), alias.clone()),
                                receipt.mount_id.clone(),
                            );
                        }
                        guard.by_request.insert(
                            (
                                receipt.session_instance_id.clone(),
                                receipt.request_id.clone(),
                            ),
                            receipt.mount_id.clone(),
                        );
                        guard.by_mount_id.insert(receipt.mount_id.clone(), receipt);
                    } else {
                        stale.push(receipt);
                    }
                }
            }

            for receipt in stale {
                if let Some(ref alias_path) = receipt.alias_path {
                    let _ = remove_owned_alias(
                        Path::new(alias_path),
                        Path::new(&receipt.physical_path),
                    );
                }
                let _ = manager.release_consumers(
                    &receipt.mount_digest,
                    &receipt.consumer_id,
                    Some(&receipt.generation),
                );
                self.remove_receipt(&receipt.mount_id);
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            for receipt in stale {
                self.remove_receipt(&receipt.mount_id);
            }
        }

        // Also reconcile durable #4930 Agent & Session bindings and incomplete
        // crash-recovery journals into the same protected digest barrier.
        let durable_protected = self.reconcile_durable_bindings(live_sessions);
        protected.extend(durable_protected);

        #[cfg(target_os = "linux")]
        if let Some(manager) = &self.mount_manager {
            let _ = manager.reap_failed_unused();
        }

        protected
    }

    /// Reconcile durable `#4930` Agent and Session bindings plus incomplete
    /// crash-window intent journals.
    ///
    /// - Foreign `agent_id` / `namespace_id` and corrupted JSON files are
    ///   retained untouched and counted in `corrupted_state_count` so reads
    ///   truthfully report `Partial`.
    /// - `Agent`-owned bindings survive without any Session.
    /// - `Session`-owned bindings are adopted ONLY if `live_sessions.get(name) == Some(instance_id)`.
    /// - Same-name recreated Sessions never inherit old bindings.
    fn reconcile_durable_bindings(
        &self,
        live_sessions: &HashMap<String, String>,
    ) -> HashSet<String> {
        #[allow(unused_mut)]
        let mut protected = HashSet::new();

        // 1. Clean up any incomplete intent journals from a prior crash.
        for journal in self.store.load_journals() {
            let committed = self
                .store
                .paths()
                .binding_path(&journal.binding_id)
                .exists();
            if !committed {
                if let (Some(alias_path), Some(physical_path)) =
                    (&journal.alias_path, &journal.physical_path)
                {
                    let _ = remove_owned_alias(Path::new(alias_path), Path::new(physical_path));
                }
                #[cfg(target_os = "linux")]
                if let (Some(manager), Some(digest)) = (&self.mount_manager, &journal.mount_digest)
                {
                    let _ = manager.release_consumers(
                        digest,
                        &journal.consumer_id,
                        journal.generation.as_deref(),
                    );
                }
            }
            self.store.remove_journal(&journal.operation_id);
        }

        // 2. Load valid durable bindings + track foreign/corrupted diagnostics.
        let (records, diagnostics) = self.store.load_bindings();
        if !diagnostics.is_empty() {
            self.corrupted_state_count
                .fetch_add(diagnostics.len(), Ordering::Relaxed);
            for (path, reason) in &diagnostics {
                tracing::warn!(
                    path = %path.display(),
                    reason = %reason,
                    "skipping foreign or corrupted mount binding record"
                );
            }
        }

        let mut to_adopt: Vec<MountBindingRecord> = Vec::new();
        let mut stale: Vec<MountBindingRecord> = Vec::new();

        for rec in records {
            if rec.desired_state == "released" {
                stale.push(rec);
                continue;
            }
            let owner_alive = match rec.owner_type {
                MountOwnerType::Agent => true,
                MountOwnerType::Session => {
                    let s_name = rec.session_name.as_deref().unwrap_or_default();
                    let s_inst = rec.session_instance_id.as_deref().unwrap_or_default();
                    !s_name.is_empty()
                        && !s_inst.is_empty()
                        && live_sessions.get(s_name).map(String::as_str) == Some(s_inst)
                }
            };
            let cap_alive = match (rec.source, rec.capability_pid) {
                (SessionImageMountSource::Capability, Some(pid)) => is_pid_alive(pid),
                _ => true,
            };
            if owner_alive && cap_alive {
                to_adopt.push(rec);
            } else {
                stale.push(rec);
            }
        }

        #[cfg(target_os = "linux")]
        if let Some(manager) = &self.mount_manager {
            let refs: Vec<nession_erofs::mount_manager::ConsumerRef> = to_adopt
                .iter()
                .filter_map(|r| {
                    r.generation
                        .as_ref()
                        .map(|gen| nession_erofs::mount_manager::ConsumerRef {
                            digest: r.mount_digest.clone(),
                            execution_id: r.consumer_id.clone(),
                            generation: gen.clone(),
                        })
                })
                .collect();
            let adopted_set: HashSet<(String, String)> = if refs.is_empty() {
                HashSet::new()
            } else {
                manager.adopt_consumers(&refs).adopted.into_iter().collect()
            };

            let mut guard = lock(&self.leases);
            for mut rec in to_adopt {
                let adopted =
                    adopted_set.contains(&(rec.mount_digest.clone(), rec.consumer_id.clone()));
                if adopted {
                    rec.observed_state = MountObservedState::Ready;
                    rec.observed_error = None;
                    protected.insert(rec.mount_digest.clone());
                    for c in &rec.component_digests {
                        protected.insert(c.clone());
                    }
                    Self::index_binding_locked(&mut guard, rec);
                } else if rec.lifecycle == MountLifecycle::Durable {
                    // Durable binding whose physical mount vanished (e.g. reboot):
                    // keep the durable record as Pending/Degraded rather than
                    // silently deleting it.
                    rec.observed_state = MountObservedState::Degraded;
                    rec.observed_error = Some(
                        "physical EROFS mount absent after restart; awaiting reconciliation"
                            .to_string(),
                    );
                    rec.updated_at = now_unix_seconds();
                    let _ = self.store.write_binding(&rec);
                    Self::index_binding_locked(&mut guard, rec);
                } else {
                    stale.push(rec);
                }
            }
            drop(guard);

            for rec in stale {
                if let Some(ref alias_path) = rec.alias_path {
                    let _ =
                        remove_owned_alias(Path::new(alias_path), Path::new(&rec.physical_path));
                }
                let _ = manager.release_consumers(
                    &rec.mount_digest,
                    &rec.consumer_id,
                    rec.generation.as_deref(),
                );
                self.store.remove_binding(&rec.binding_id);
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let mut guard = lock(&self.leases);
            for mut rec in to_adopt {
                if rec.lifecycle == MountLifecycle::Durable {
                    rec.observed_state = MountObservedState::Degraded;
                    Self::index_binding_locked(&mut guard, rec);
                } else {
                    stale.push(rec);
                }
            }
            drop(guard);
            for rec in stale {
                self.store.remove_binding(&rec.binding_id);
            }
        }

        protected
    }

    fn index_binding_locked(guard: &mut LeaseTable, rec: MountBindingRecord) {
        let scope = rec.owner_scope_key();
        if let Some(ref alias) = rec.alias {
            guard
                .bindings_by_owner_alias
                .insert((scope, alias.clone()), rec.binding_id.clone());
        }
        if rec.owner_type == MountOwnerType::Session {
            if let (Some(s_name), Some(s_inst)) =
                (rec.session_name.clone(), rec.session_instance_id.clone())
            {
                let receipt = SessionImageMountReceipt {
                    mount_id: rec.binding_id.clone(),
                    consumer_id: rec.consumer_id.clone(),
                    session_name: s_name,
                    session_instance_id: s_inst.clone(),
                    request_id: rec.request_id.clone(),
                    image_digest: rec.image_digest.clone(),
                    resolved_manifest_digest: rec.resolved_manifest_digest.clone(),
                    mount_digest: rec.mount_digest.clone(),
                    component_digests: rec.component_digests.clone(),
                    generation: rec.generation.clone().unwrap_or_default(),
                    physical_path: rec.physical_path.clone(),
                    alias: rec.alias.clone(),
                    alias_path: rec.alias_path.clone(),
                    source: rec.source,
                    role: rec.role,
                    capability_id: rec.capability_id.clone(),
                    capability_pid: rec.capability_pid,
                    created_at: rec.created_at,
                };
                if let Some(ref alias) = receipt.alias {
                    guard
                        .by_alias
                        .insert((s_inst.clone(), alias.clone()), receipt.mount_id.clone());
                }
                guard.by_request.insert(
                    (s_inst, receipt.request_id.clone()),
                    receipt.mount_id.clone(),
                );
                guard.by_mount_id.insert(receipt.mount_id.clone(), receipt);
            }
        }
        guard.bindings.insert(rec.binding_id.clone(), rec);
    }

    fn unindex_binding_locked(guard: &mut LeaseTable, rec: &MountBindingRecord) {
        let scope = rec.owner_scope_key();
        guard.bindings.remove(&rec.binding_id);
        if let Some(ref alias) = rec.alias {
            if guard
                .bindings_by_owner_alias
                .get(&(scope.clone(), alias.clone()))
                .is_some_and(|id| id == &rec.binding_id)
            {
                guard
                    .bindings_by_owner_alias
                    .remove(&(scope, alias.clone()));
            }
        }
        if rec.owner_type == MountOwnerType::Session {
            guard.by_mount_id.remove(&rec.binding_id);
            if let Some(ref s_inst) = rec.session_instance_id {
                guard
                    .by_request
                    .remove(&(s_inst.clone(), rec.request_id.clone()));
                if let Some(ref alias) = rec.alias {
                    guard.by_alias.remove(&(s_inst.clone(), alias.clone()));
                }
            }
        }
    }

    fn record_operation(&self, op: MountOperationRecord) {
        let _ = self.store.write_operation(&op);
        let mut guard = lock(&self.leases);
        guard.operations_by_request.insert(
            (op.owner_scope_key.clone(), op.request_id.clone()),
            (op.payload_fingerprint.clone(), op.operation_id.clone()),
        );
        guard.operations.insert(op.operation_id.clone(), op);
    }

    /// Acquire, idempotently replay, or explicitly replace an Agent-owned mount
    /// binding in the shared physical mount pool (#4930).
    pub async fn mount_agent_binding(&self, opts: AgentMountOptions) -> AgentImageMountResponse {
        if let Err((kind, msg)) = self.store.require_writable() {
            return agent_mount_err(kind, msg);
        }
        if opts.request_id.trim().is_empty() {
            return agent_mount_err(
                SessionImageMountErrorKind::Failed,
                "request_id is required for idempotent mount acquisition",
            );
        }
        let validated_alias = match Self::validate_alias(&opts.alias) {
            Ok(a) => a,
            Err((kind, msg)) => return agent_mount_err(kind, msg),
        };
        let scope = owner_scope_key(MountOwnerType::Agent, self.agent_id(), None);
        let fp = payload_fingerprint(&[
            "agent_mount",
            &scope,
            &validated_alias,
            &opts.image_digest,
            if opts.replace { "replace" } else { "create" },
            &opts
                .expected_revision
                .map(|r| r.to_string())
                .unwrap_or_default(),
            match opts.lifecycle {
                MountLifecycle::Durable => "durable",
                MountLifecycle::Temporary => "temporary",
            },
        ]);

        // Serialize mutations per (owner_scope, alias).
        let alias_mutex = self.alias_lock(&scope, &validated_alias);
        let _alias_guard = alias_mutex.lock().await;

        // 1. Check idempotency / conflicting replay for (owner_scope, request_id).
        {
            let guard = lock(&self.leases);
            if let Some((prev_fp, prev_op_id)) = guard
                .operations_by_request
                .get(&(scope.clone(), opts.request_id.clone()))
            {
                if prev_fp != &fp {
                    return agent_mount_err(
                        SessionImageMountErrorKind::Conflict,
                        format!(
                            "request_id '{}' was already used with a different payload",
                            opts.request_id
                        ),
                    );
                }
                if let Some(prev_op) = guard.operations.get(prev_op_id) {
                    if let Some(ref bid) = prev_op.binding_id {
                        if let Some(binding) = guard.bindings.get(bid) {
                            return AgentImageMountResponse {
                                success: true,
                                mount: Some(binding_to_agent_result(binding, "mounted")),
                                pending: None,
                                operation_id: Some(prev_op.operation_id.clone()),
                                error: None,
                                error_kind: None,
                            };
                        }
                    }
                }
            }
        }

        // 2. Check existing alias binding & revision fence.
        let existing_binding = {
            let guard = lock(&self.leases);
            guard
                .bindings_by_owner_alias
                .get(&(scope.clone(), validated_alias.clone()))
                .and_then(|id| guard.bindings.get(id))
                .cloned()
        };
        if let Some(ref existing) = existing_binding {
            if let Some(expected_rev) = opts.expected_revision {
                if existing.revision != expected_rev {
                    return agent_mount_err(
                        SessionImageMountErrorKind::Conflict,
                        format!(
                            "stale revision for alias '{}': expected {}, current {}",
                            validated_alias, expected_rev, existing.revision
                        ),
                    );
                }
            }
            if existing.image_digest == opts.image_digest && !opts.replace {
                return AgentImageMountResponse {
                    success: true,
                    mount: Some(binding_to_agent_result(existing, "mounted")),
                    pending: None,
                    operation_id: None,
                    error: None,
                    error_kind: None,
                };
            }
            if !opts.replace {
                return agent_mount_err(
                    SessionImageMountErrorKind::Conflict,
                    format!(
                        "agent mount alias '{}' is already bound to {} (pass replace=true to switch versions)",
                        validated_alias, existing.image_digest
                    ),
                );
            }
        } else {
            let guard = lock(&self.leases);
            if guard.bindings.len() + guard.by_mount_id.len() >= MAX_SESSION_IMAGE_MOUNTS {
                return agent_mount_err(
                    SessionImageMountErrorKind::Conflict,
                    format!("agent mount capacity reached (max {MAX_SESSION_IMAGE_MOUNTS})"),
                );
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = existing_binding;
            agent_mount_err(
                SessionImageMountErrorKind::Unsupported,
                "EROFS physical image mounts are supported on Linux Agents with FUSE only",
            )
        }

        #[cfg(target_os = "linux")]
        {
            if let Err((kind, msg)) = self.preflight_mount_runtime() {
                return agent_mount_err(kind, msg);
            }
            let Some(cache) = self.erofs_cache.clone() else {
                return agent_mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    "Agent EROFS cache is not initialized",
                );
            };
            let Some(manager) = self.mount_manager.clone() else {
                return agent_mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    "shared EROFS mount manager is unavailable (check EROFS cache storage configuration)",
                );
            };

            let operation_id = format!("op-{}", uuid::Uuid::new_v4());
            let binding_id = existing_binding
                .as_ref()
                .map(|b| b.binding_id.clone())
                .unwrap_or_else(|| format!("agm-{}", uuid::Uuid::new_v4()));
            let next_revision = existing_binding
                .as_ref()
                .map(|b| b.revision + 1)
                .unwrap_or(1);
            let consumer_id = format!(
                "agent:{}:{}:r{}",
                self.agent_id(),
                binding_id,
                next_revision
            );

            // Persist intent journal before physical acquire.
            let mut journal = MountIntentJournal {
                schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                operation_id: operation_id.clone(),
                binding_id: binding_id.clone(),
                consumer_id: consumer_id.clone(),
                owner_type: MountOwnerType::Agent,
                agent_id: self.agent_id().to_string(),
                namespace_id: self.store.namespace_id().to_string(),
                session_instance_id: None,
                alias: Some(validated_alias.clone()),
                alias_path: None,
                mount_digest: None,
                generation: None,
                physical_path: None,
                stage: "preparing".to_string(),
                created_at: now_unix_seconds(),
            };
            if let Err(err) = self.store.write_journal(&journal) {
                return agent_mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    format!("failed to persist mount intent journal: {err:#}"),
                );
            }

            // Prepare/resolve image from grant, direct OCI image_ref, or verified local cache (#5845).
            let resolved = self
                .fetch_erofs_grant_or_ref(
                    &cache,
                    opts.grant.as_ref(),
                    &opts.image_digest,
                    opts.image_ref.as_deref(),
                    opts.server_origin.as_ref(),
                    &opts.auth_token,
                )
                .await;
            let resolved = match resolved {
                Ok(r) => r,
                Err(msg) => {
                    self.store.remove_journal(&operation_id);
                    let kind = classify_cache_error(&msg);
                    self.record_operation(MountOperationRecord {
                        schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                        operation_id: operation_id.clone(),
                        request_id: opts.request_id.clone(),
                        owner_scope_key: scope,
                        owner_type: MountOwnerType::Agent,
                        agent_id: self.agent_id().to_string(),
                        session_instance_id: None,
                        payload_fingerprint: fp,
                        action: if existing_binding.is_some() {
                            "replace".to_string()
                        } else {
                            "mount".to_string()
                        },
                        binding_id: Some(binding_id),
                        observed_state: MountObservedState::Failed,
                        revision: Some(next_revision),
                        observed_at: now_unix_seconds(),
                        error: Some(msg.clone()),
                        error_kind: Some(kind),
                    });
                    return agent_mount_err(kind, msg);
                }
            };

            let lease_info =
                acquire_resolved_on_blocking(Arc::clone(&manager), resolved, consumer_id.clone())
                    .await;
            let (mount_digest, component_digests, generation, physical_path) = match lease_info {
                Ok(info) => info,
                Err(err) => {
                    self.store.remove_journal(&operation_id);
                    let msg = format!("{err:#}");
                    let kind = classify_mount_error(&msg);
                    return agent_mount_err(kind, msg);
                }
            };

            journal.mount_digest = Some(mount_digest.clone());
            journal.generation = Some(generation.clone());
            journal.physical_path = Some(physical_path.to_string_lossy().into_owned());
            journal.stage = "acquired".to_string();
            let _ = self.store.write_journal(&journal);

            // Verify Agent-user readability before publishing virtual alias.
            let check_path = physical_path.clone();
            let readable = tokio::task::spawn_blocking(move || std::fs::read_dir(&check_path))
                .await
                .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())));
            if let Err(err) = readable {
                let _ = release_on_blocking(
                    Arc::clone(&manager),
                    mount_digest,
                    consumer_id,
                    Some(generation),
                )
                .await;
                self.store.remove_journal(&operation_id);
                return agent_mount_err(
                    SessionImageMountErrorKind::Failed,
                    format!("mounted EROFS path is not readable: {err}"),
                );
            }

            // Atomically publish or swap `<agent_virtual_dir>/<alias>`.
            let alias_path = match publish_alias_atomic(
                &self.store.paths().agent_virtual_dir,
                &validated_alias,
                &physical_path,
                existing_binding.is_some(),
            ) {
                Ok(p) => p,
                Err((kind, msg)) => {
                    let _ = release_on_blocking(
                        Arc::clone(&manager),
                        mount_digest,
                        consumer_id,
                        Some(generation),
                    )
                    .await;
                    self.store.remove_journal(&operation_id);
                    return agent_mount_err(kind, msg);
                }
            };

            let now = now_unix_seconds();
            let record = MountBindingRecord {
                schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                binding_id: binding_id.clone(),
                consumer_id: consumer_id.clone(),
                owner_type: MountOwnerType::Agent,
                agent_id: self.agent_id().to_string(),
                namespace_id: self.store.namespace_id().to_string(),
                session_name: None,
                session_instance_id: None,
                alias: Some(validated_alias),
                image_ref: opts.image_ref.clone(),
                image_digest: opts.image_digest.clone(),
                resolved_manifest_digest: opts.resolved_manifest_digest.clone(),
                mount_digest: mount_digest.clone(),
                component_digests,
                generation: Some(generation.clone()),
                physical_path: physical_path.to_string_lossy().into_owned(),
                access_path: alias_path.to_string_lossy().into_owned(),
                alias_path: Some(alias_path.to_string_lossy().into_owned()),
                source: SessionImageMountSource::Manual,
                role: SessionImageMountRole::Directory,
                capability_id: None,
                capability_pid: None,
                lifecycle: opts.lifecycle,
                desired_state: "mounted".to_string(),
                observed_state: MountObservedState::Ready,
                observed_error: None,
                revision: next_revision,
                request_id: opts.request_id.clone(),
                created_via: opts.created_via.clone(),
                env_activated: false,
                env_bin_paths: Vec::new(),
                created_at: existing_binding
                    .as_ref()
                    .map(|b| b.created_at)
                    .unwrap_or(now),
                updated_at: now,
                legacy_receipt: false,
            };

            if let Err(err) = self.store.write_binding(&record) {
                // Roll back only this attempt; preserve prior binding if replacing.
                if let Some(ref old) = existing_binding {
                    let _ = publish_alias_atomic(
                        &self.store.paths().agent_virtual_dir,
                        old.alias.as_deref().unwrap_or_default(),
                        Path::new(&old.physical_path),
                        true,
                    );
                } else {
                    let _ = remove_owned_alias(&alias_path, &physical_path);
                }
                let _ = release_on_blocking(
                    Arc::clone(&manager),
                    mount_digest,
                    consumer_id,
                    Some(generation),
                )
                .await;
                self.store.remove_journal(&operation_id);
                return agent_mount_err(
                    SessionImageMountErrorKind::Failed,
                    format!("failed to persist durable agent binding: {err:#}"),
                );
            }

            {
                let mut guard = lock(&self.leases);
                Self::index_binding_locked(&mut guard, record.clone());
            }

            // If replacing an older version, release the old physical consumer now.
            if let Some(old) = existing_binding {
                let _ = release_on_blocking(
                    Arc::clone(&manager),
                    old.mount_digest,
                    old.consumer_id,
                    old.generation,
                )
                .await;
            }

            self.store.remove_journal(&operation_id);
            self.record_operation(MountOperationRecord {
                schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                operation_id: operation_id.clone(),
                request_id: opts.request_id,
                owner_scope_key: scope,
                owner_type: MountOwnerType::Agent,
                agent_id: self.agent_id().to_string(),
                session_instance_id: None,
                payload_fingerprint: fp,
                action: if next_revision > 1 {
                    "replace".to_string()
                } else {
                    "mount".to_string()
                },
                binding_id: Some(record.binding_id.clone()),
                observed_state: MountObservedState::Ready,
                revision: Some(record.revision),
                observed_at: now_unix_seconds(),
                error: None,
                error_kind: None,
            });

            AgentImageMountResponse {
                success: true,
                mount: Some(binding_to_agent_result(&record, "mounted")),
                pending: None,
                operation_id: Some(operation_id),
                error: None,
                error_kind: None,
            }
        }
    }

    /// Release an Agent-owned mount binding (#4930).
    ///
    /// Refuses Session, Sandbox, or Capability bindings. Revokes the virtual
    /// alias first, then releases the internal physical consumer. Retains the
    /// durable binding and pins if strict physical unmount fails (`Busy`).
    pub async fn unmount_agent_binding(
        &self,
        binding_id: &str,
        request_id: Option<&str>,
        expected_revision: Option<u64>,
    ) -> AgentImageUnmountResponse {
        if let Err((kind, msg)) = self.store.require_writable() {
            return agent_unmount_err(binding_id, kind, msg);
        }
        let binding = {
            let guard = lock(&self.leases);
            match guard.bindings.get(binding_id) {
                Some(b) => b.clone(),
                None => {
                    return agent_unmount_err(
                        binding_id,
                        SessionImageMountErrorKind::NotFound,
                        format!("agent mount binding '{binding_id}' not found"),
                    );
                }
            }
        };
        if binding.owner_type != MountOwnerType::Agent {
            return agent_unmount_err(
                binding_id,
                SessionImageMountErrorKind::Unauthorized,
                "binding is owned by a Session, not the Agent; release it via Session unmount",
            );
        }
        if let Some(expected_rev) = expected_revision {
            if binding.revision != expected_rev {
                return agent_unmount_err(
                    binding_id,
                    SessionImageMountErrorKind::Conflict,
                    format!(
                        "stale revision for binding '{binding_id}': expected {expected_rev}, current {}",
                        binding.revision
                    ),
                );
            }
        }

        if let Some(ref alias_path) = binding.alias_path {
            if let Err(err) =
                remove_owned_alias(Path::new(alias_path), Path::new(&binding.physical_path))
            {
                return agent_unmount_err(
                    binding_id,
                    SessionImageMountErrorKind::Failed,
                    format!("failed to remove owned agent alias: {err:#}"),
                );
            }
        }

        let operation_id = format!("op-{}", uuid::Uuid::new_v4());

        #[cfg(not(target_os = "linux"))]
        {
            {
                let mut guard = lock(&self.leases);
                Self::unindex_binding_locked(&mut guard, &binding);
            }
            self.store.remove_binding(binding_id);
            let _ = request_id;
            AgentImageUnmountResponse {
                success: true,
                binding_id: binding_id.to_string(),
                released: true,
                physical_unmounted: Some(false),
                remaining_consumers: Some(0),
                operation_id: Some(operation_id),
                error: None,
                error_kind: None,
            }
        }

        #[cfg(target_os = "linux")]
        {
            let Some(manager) = self.mount_manager.clone() else {
                return agent_unmount_err(
                    binding_id,
                    SessionImageMountErrorKind::Unavailable,
                    "shared EROFS mount manager is unavailable",
                );
            };
            let release_result = release_on_blocking(
                Arc::clone(&manager),
                binding.mount_digest.clone(),
                binding.consumer_id.clone(),
                binding.generation.clone(),
            )
            .await;

            match release_result {
                Ok(()) => {
                    {
                        let mut guard = lock(&self.leases);
                        Self::unindex_binding_locked(&mut guard, &binding);
                    }
                    self.store.remove_binding(binding_id);
                    let snap = manager.lookup_snapshot(&binding.mount_digest);
                    let (physical_unmounted, remaining_consumers) = match snap {
                        Some(s) => (
                            !s.mounted,
                            u32::try_from(s.consumer_count).unwrap_or(u32::MAX),
                        ),
                        None => (true, 0),
                    };
                    if let Some(req_id) = request_id {
                        let scope = binding.owner_scope_key();
                        self.record_operation(MountOperationRecord {
                            schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                            operation_id: operation_id.clone(),
                            request_id: req_id.to_string(),
                            owner_scope_key: scope,
                            owner_type: MountOwnerType::Agent,
                            agent_id: self.agent_id().to_string(),
                            session_instance_id: None,
                            payload_fingerprint: payload_fingerprint(&[
                                "agent_unmount",
                                binding_id,
                            ]),
                            action: "unmount".to_string(),
                            binding_id: Some(binding_id.to_string()),
                            observed_state: MountObservedState::Released,
                            revision: Some(binding.revision),
                            observed_at: now_unix_seconds(),
                            error: None,
                            error_kind: None,
                        });
                    }
                    AgentImageUnmountResponse {
                        success: true,
                        binding_id: binding_id.to_string(),
                        released: true,
                        physical_unmounted: Some(physical_unmounted),
                        remaining_consumers: Some(remaining_consumers),
                        operation_id: Some(operation_id),
                        error: None,
                        error_kind: None,
                    }
                }
                Err(error) => {
                    let msg = format!("{error:#}");
                    let kind = if msg.to_ascii_lowercase().contains("busy") || msg.contains("EBUSY")
                    {
                        SessionImageMountErrorKind::Busy
                    } else {
                        SessionImageMountErrorKind::Failed
                    };
                    // Retain binding with truthful state for retry.
                    let mut failed = binding;
                    failed.observed_state = MountObservedState::Failed;
                    failed.observed_error = Some(msg.clone());
                    failed.updated_at = now_unix_seconds();
                    let _ = self.store.write_binding(&failed);
                    {
                        let mut guard = lock(&self.leases);
                        guard.bindings.insert(failed.binding_id.clone(), failed);
                    }
                    agent_unmount_err(binding_id, kind, msg)
                }
            }
        }
    }

    /// Read-only observation of the Agent's physical mount pool and all
    /// durable/active bindings (#4930). Never mounts, pulls, or acquires.
    pub fn observe_agent_mounts(&self) -> AgentImageMountsResponse {
        let observed_at = now_unix_seconds();
        #[cfg(target_os = "linux")]
        let (manager_available, snapshots_by_digest) = match &self.mount_manager {
            Some(manager) => {
                let _ = manager.reap_failed_unused();
                let map: HashMap<String, nession_erofs::mount_manager::MountSnapshot> = manager
                    .snapshot()
                    .into_iter()
                    .map(|s| (s.digest.clone(), s))
                    .collect();
                (true, map)
            }
            None => (false, HashMap::new()),
        };
        #[cfg(not(target_os = "linux"))]
        let manager_available = false;

        let mut physical_mounts: Vec<AgentPhysicalMountView> = Vec::new();
        #[cfg(target_os = "linux")]
        for snap in snapshots_by_digest.values() {
            physical_mounts.push(AgentPhysicalMountView {
                mount_digest: snap.digest.clone(),
                physical_path: snap.mountpoint.to_string_lossy().into_owned(),
                generation: snap.generation.clone(),
                mounted: snap.mounted,
                state: mount_state_label(snap.state).to_string(),
                consumer_count: u32::try_from(snap.consumer_count).unwrap_or(u32::MAX),
                failure: snap.failure.clone(),
            });
        }
        physical_mounts.sort_by(|a, b| a.mount_digest.cmp(&b.mount_digest));

        let bindings_snapshot: Vec<MountBindingRecord> = {
            let guard = lock(&self.leases);
            guard.bindings.values().cloned().collect()
        };

        let mut bindings = Vec::with_capacity(bindings_snapshot.len());
        for b in bindings_snapshot {
            #[cfg(target_os = "linux")]
            let (mounted, consumer_count, reason) = match snapshots_by_digest.get(&b.mount_digest) {
                Some(s) => (
                    s.mounted,
                    u32::try_from(s.consumer_count).unwrap_or(u32::MAX),
                    s.failure.clone().or_else(|| b.observed_error.clone()),
                ),
                None => (
                    false,
                    0,
                    b.observed_error.clone().or_else(|| {
                        Some("physical mount not observed in mount manager".to_string())
                    }),
                ),
            };
            #[cfg(not(target_os = "linux"))]
            let (mounted, consumer_count, reason) = (
                false,
                0u32,
                b.observed_error.clone().or_else(|| {
                    Some("physical mount observation unavailable on this host".to_string())
                }),
            );
            bindings.push(AgentImageBindingView {
                binding_id: b.binding_id,
                owner_type: b.owner_type,
                agent_id: b.agent_id,
                session_name: b.session_name,
                session_instance_id: b.session_instance_id,
                alias: b.alias,
                image_ref: b.image_ref,
                image_digest: b.image_digest,
                resolved_manifest_digest: b.resolved_manifest_digest,
                mount_digest: b.mount_digest,
                generation: b.generation,
                physical_path: b.physical_path,
                access_path: b.access_path,
                lifecycle: b.lifecycle,
                desired_state: b.desired_state,
                observed_state: b.observed_state,
                revision: b.revision,
                read_only: true,
                mounted,
                consumer_count,
                can_release: b.source == SessionImageMountSource::Manual,
                env_activated: b.env_activated,
                reason,
            });
        }
        bindings.sort_by(|a, b| a.binding_id.cmp(&b.binding_id));

        let has_corrupt = self.corrupted_state_count.load(Ordering::Relaxed) > 0;
        let completeness = if manager_available && !has_corrupt {
            SessionImageObservationCompleteness::Complete
        } else {
            SessionImageObservationCompleteness::Partial
        };

        #[cfg(target_os = "linux")]
        let readiness = self.probe_mount_readiness();
        #[cfg(not(target_os = "linux"))]
        let readiness = crate::erofs_readiness::probe_default_erofs_fuse();

        AgentImageMountsResponse {
            success: true,
            agent_id: self.agent_id().to_string(),
            observed_at,
            completeness,
            bindings,
            physical_mounts,
            mount_runtime_ready: Some(readiness.mount_runtime_ready),
            mount_runtime_reason: readiness.mount_runtime_reason,
            mount_runtime_missing: (!readiness.missing_prerequisites.is_empty())
                .then_some(readiness.missing_prerequisites),
            error: None,
            error_kind: None,
        }
    }

    /// Strictly read-only lookup of a persisted mount operation receipt (#4930).
    pub fn get_operation(&self, operation_id: &str) -> AgentImageOperationResponse {
        let guard = lock(&self.leases);
        match guard.operations.get(operation_id) {
            Some(op) => AgentImageOperationResponse {
                success: true,
                operation: Some(AgentImageOperationView {
                    operation_id: op.operation_id.clone(),
                    request_id: op.request_id.clone(),
                    owner_type: op.owner_type,
                    agent_id: op.agent_id.clone(),
                    session_instance_id: op.session_instance_id.clone(),
                    binding_id: op.binding_id.clone(),
                    action: op.action.clone(),
                    observed_state: op.observed_state,
                    revision: op.revision,
                    observed_at: op.observed_at,
                    error: op.error.clone(),
                    error_kind: op.error_kind,
                }),
                error: None,
                error_kind: None,
            },
            None => AgentImageOperationResponse {
                success: false,
                operation: None,
                error: Some(format!("mount operation '{operation_id}' not found")),
                error_kind: Some(SessionImageMountErrorKind::NotFound),
            },
        }
    }

    /// Deterministic, deduplicated list of verified Session-visible `bin` paths
    /// across all active `env_activated` bindings for one exact Session incarnation (#4930 §6).
    pub fn active_session_env_bin_paths(&self, session_instance_id: &str) -> Vec<String> {
        let guard = lock(&self.leases);
        let mut active: Vec<(&str, &Vec<String>)> = guard
            .bindings
            .values()
            .filter(|b| {
                b.owner_type == MountOwnerType::Session
                    && b.session_instance_id.as_deref() == Some(session_instance_id)
                    && b.env_activated
                    && b.desired_state == "mounted"
            })
            .map(|b| {
                (
                    b.alias.as_deref().unwrap_or(&b.binding_id),
                    &b.env_bin_paths,
                )
            })
            .collect();
        active.sort_by(|a, b| a.0.cmp(b.0));
        let mut deduped = Vec::new();
        for (_, paths) in active {
            for p in paths {
                if !deduped.contains(p) {
                    deduped.push(p.clone());
                }
            }
        }
        deduped
    }

    /// Record verified `env_activated` state and `bin_paths` for a Session binding
    /// after Session ENV activation has been computed (#4930 §6).
    pub fn set_session_binding_env_state(
        &self,
        binding_id: &str,
        env_activated: bool,
        bin_paths: Vec<String>,
    ) {
        let mut guard = lock(&self.leases);
        if let Some(binding) = guard.bindings.get_mut(binding_id) {
            binding.env_activated = env_activated;
            binding.env_bin_paths = bin_paths;
            binding.updated_at = now_unix_seconds();
            let _ = self.store.write_binding(binding);
        }
    }

    /// Discover verified executable `bin` paths for a mounted binding (#4930 §6).
    pub fn discover_binding_bin_paths(&self, binding_id: &str) -> Vec<String> {
        let guard = lock(&self.leases);
        let Some((physical, access)) = guard
            .bindings
            .get(binding_id)
            .map(|b| (b.physical_path.clone(), b.access_path.clone()))
            .or_else(|| {
                guard.by_mount_id.get(binding_id).map(|r| {
                    (
                        r.physical_path.clone(),
                        r.alias_path
                            .clone()
                            .unwrap_or_else(|| r.physical_path.clone()),
                    )
                })
            })
        else {
            return Vec::new();
        };
        drop(guard);
        discover_verified_bin_paths(Path::new(&physical), Path::new(&access))
    }

    /// Acquire, idempotently replay, or explicitly replace a Session-owned
    /// mount binding (#4930), supporting durable/temporary lifecycles,
    /// `expected_revision` fencing, payload-fingerprint conflict rejection,
    /// and optional Session tool ENV bin-path discovery.
    pub async fn mount_session_binding(
        &self,
        opts: SessionMountOptions,
    ) -> SessionImageMountResponse {
        if let Err((kind, msg)) = self.store.require_writable() {
            return mount_err(kind, msg);
        }
        if opts.request_id.trim().is_empty() {
            return mount_err(
                SessionImageMountErrorKind::Failed,
                "request_id is required for idempotent mount acquisition",
            );
        }
        let validated_alias = match opts
            .alias
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => match Self::validate_alias(raw) {
                Ok(a) => Some(a),
                Err((kind, msg)) => return mount_err(kind, msg),
            },
            None => None,
        };
        let scope = owner_scope_key(
            MountOwnerType::Session,
            self.agent_id(),
            Some(&opts.session_instance_id),
        );
        let fp = payload_fingerprint(&[
            "session_mount",
            &scope,
            validated_alias.as_deref().unwrap_or(""),
            &opts.image_digest,
            if opts.replace { "replace" } else { "create" },
            &opts
                .expected_revision
                .map(|r| r.to_string())
                .unwrap_or_default(),
            match opts.lifecycle {
                MountLifecycle::Durable => "durable",
                MountLifecycle::Temporary => "temporary",
            },
            if opts.activate_env { "env" } else { "noenv" },
        ]);

        let lock_alias_key = validated_alias
            .clone()
            .unwrap_or_else(|| format!("__req:{}", opts.request_id));
        let alias_mutex = self.alias_lock(&scope, &lock_alias_key);
        let _alias_guard = alias_mutex.lock().await;

        // 1. Check idempotency / conflicting replay for (owner_scope, request_id).
        {
            let guard = lock(&self.leases);
            if let Some((prev_fp, prev_op_id)) = guard
                .operations_by_request
                .get(&(scope.clone(), opts.request_id.clone()))
            {
                if prev_fp != &fp {
                    return mount_err(
                        SessionImageMountErrorKind::Conflict,
                        format!(
                            "request_id '{}' was already used with a different payload",
                            opts.request_id
                        ),
                    );
                }
                if let Some(prev_op) = guard.operations.get(prev_op_id) {
                    if let Some(ref bid) = prev_op.binding_id {
                        if let Some(binding) = guard.bindings.get(bid) {
                            return SessionImageMountResponse {
                                success: true,
                                mount: Some(binding_to_session_result(binding, "mounted", None)),
                                pending: None,
                                operation_id: Some(prev_op.operation_id.clone()),
                                error: None,
                                error_kind: None,
                            };
                        }
                    }
                }
            }
        }

        // 2. Check existing alias binding & revision fence.
        let existing_binding = validated_alias.as_ref().and_then(|alias| {
            let guard = lock(&self.leases);
            guard
                .bindings_by_owner_alias
                .get(&(scope.clone(), alias.clone()))
                .and_then(|id| guard.bindings.get(id))
                .cloned()
        });
        if let Some(ref existing) = existing_binding {
            if let Some(expected_rev) = opts.expected_revision {
                if existing.revision != expected_rev {
                    return mount_err(
                        SessionImageMountErrorKind::Conflict,
                        format!(
                            "stale revision for alias '{}': expected {}, current {}",
                            validated_alias.as_deref().unwrap_or_default(),
                            expected_rev,
                            existing.revision
                        ),
                    );
                }
            }
            if existing.image_digest == opts.image_digest && !opts.replace {
                return SessionImageMountResponse {
                    success: true,
                    mount: Some(binding_to_session_result(existing, "mounted", None)),
                    pending: None,
                    operation_id: None,
                    error: None,
                    error_kind: None,
                };
            }
            if !opts.replace {
                return mount_err(
                    SessionImageMountErrorKind::Conflict,
                    format!(
                        "session mount alias '{}' is already bound to {} (pass replace=true to switch versions)",
                        validated_alias.as_deref().unwrap_or_default(),
                        existing.image_digest
                    ),
                );
            }
        }

        // Delegate non-replace legacy temporary mounts with a grant through the
        // canonical Linux mount path, persisting durable MountBindingRecord +
        // MountOperationRecord when lifecycle == Durable or replace == true.
        if !opts.replace && opts.lifecycle == MountLifecycle::Temporary && !opts.activate_env {
            if let Some(ref grant) = opts.grant {
                return self
                    .mount_manual(
                        &opts.session_name,
                        &opts.session_instance_id,
                        &opts.request_id,
                        &opts.image_digest,
                        opts.resolved_manifest_digest,
                        grant,
                        validated_alias.as_deref(),
                        opts.server_origin.as_ref(),
                        &opts.auth_token,
                    )
                    .await;
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = existing_binding;
            mount_err(
                SessionImageMountErrorKind::Unsupported,
                "EROFS physical image mounts are supported on Linux Agents with FUSE only",
            )
        }

        #[cfg(target_os = "linux")]
        {
            if let Err((kind, msg)) = self.preflight_mount_runtime() {
                return mount_err(kind, msg);
            }
            let Some(cache) = self.erofs_cache.clone() else {
                return mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    "Agent EROFS cache is not initialized",
                );
            };
            let Some(manager) = self.mount_manager.clone() else {
                return mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    "shared EROFS mount manager is unavailable (check EROFS cache storage configuration)",
                );
            };

            let operation_id = format!("op-{}", uuid::Uuid::new_v4());
            let binding_id = existing_binding
                .as_ref()
                .map(|b| b.binding_id.clone())
                .unwrap_or_else(|| format!("sim-{}", uuid::Uuid::new_v4()));
            let next_revision = existing_binding
                .as_ref()
                .map(|b| b.revision + 1)
                .unwrap_or(1);
            let consumer_id = format!(
                "session:{}:{}:r{}",
                opts.session_instance_id, binding_id, next_revision
            );

            let mut journal = MountIntentJournal {
                schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                operation_id: operation_id.clone(),
                binding_id: binding_id.clone(),
                consumer_id: consumer_id.clone(),
                owner_type: MountOwnerType::Session,
                agent_id: self.agent_id().to_string(),
                namespace_id: self.store.namespace_id().to_string(),
                session_instance_id: Some(opts.session_instance_id.clone()),
                alias: validated_alias.clone(),
                alias_path: None,
                mount_digest: None,
                generation: None,
                physical_path: None,
                stage: "preparing".to_string(),
                created_at: now_unix_seconds(),
            };
            if let Err(err) = self.store.write_journal(&journal) {
                return mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    format!("failed to persist mount intent journal: {err:#}"),
                );
            }

            let resolved = self
                .fetch_erofs_grant_or_ref(
                    &cache,
                    opts.grant.as_ref(),
                    &opts.image_digest,
                    opts.image_ref.as_deref(),
                    opts.server_origin.as_ref(),
                    &opts.auth_token,
                )
                .await;
            let resolved = match resolved {
                Ok(r) => r,
                Err(msg) => {
                    self.store.remove_journal(&operation_id);
                    return mount_err(classify_cache_error(&msg), msg);
                }
            };

            let lease_info =
                acquire_resolved_on_blocking(Arc::clone(&manager), resolved, consumer_id.clone())
                    .await;
            let (mount_digest, component_digests, generation, physical_path) = match lease_info {
                Ok(info) => info,
                Err(err) => {
                    self.store.remove_journal(&operation_id);
                    let msg = format!("{err:#}");
                    return mount_err(classify_mount_error(&msg), msg);
                }
            };

            journal.mount_digest = Some(mount_digest.clone());
            journal.generation = Some(generation.clone());
            journal.physical_path = Some(physical_path.to_string_lossy().into_owned());
            journal.stage = "acquired".to_string();
            let _ = self.store.write_journal(&journal);

            let check_path = physical_path.clone();
            let readable = tokio::task::spawn_blocking(move || std::fs::read_dir(&check_path))
                .await
                .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())));
            if let Err(err) = readable {
                let _ = release_on_blocking(
                    Arc::clone(&manager),
                    mount_digest,
                    consumer_id,
                    Some(generation),
                )
                .await;
                self.store.remove_journal(&operation_id);
                return mount_err(
                    SessionImageMountErrorKind::Failed,
                    format!("mounted EROFS path is not readable: {err}"),
                );
            }

            let alias_path = if let Some(ref alias) = validated_alias {
                let session_virtual_dir = match self
                    .store
                    .paths()
                    .session_virtual_dir(&opts.session_instance_id)
                {
                    Ok(d) => d,
                    Err((kind, msg)) => {
                        let _ = release_on_blocking(
                            Arc::clone(&manager),
                            mount_digest,
                            consumer_id,
                            Some(generation),
                        )
                        .await;
                        self.store.remove_journal(&operation_id);
                        return mount_err(kind, msg);
                    }
                };
                match publish_alias_atomic(
                    &session_virtual_dir,
                    alias,
                    &physical_path,
                    existing_binding.is_some(),
                ) {
                    Ok(p) => Some(p),
                    Err((kind, msg)) => {
                        let _ = release_on_blocking(
                            Arc::clone(&manager),
                            mount_digest,
                            consumer_id,
                            Some(generation),
                        )
                        .await;
                        self.store.remove_journal(&operation_id);
                        return mount_err(kind, msg);
                    }
                }
            } else {
                None
            };

            let access_path_str = alias_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| physical_path.to_string_lossy().into_owned());
            let discovered_bins = if opts.activate_env {
                discover_verified_bin_paths(&physical_path, Path::new(&access_path_str))
            } else {
                Vec::new()
            };

            let now = now_unix_seconds();
            let record = MountBindingRecord {
                schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                binding_id: binding_id.clone(),
                consumer_id: consumer_id.clone(),
                owner_type: MountOwnerType::Session,
                agent_id: self.agent_id().to_string(),
                namespace_id: self.store.namespace_id().to_string(),
                session_name: Some(opts.session_name.clone()),
                session_instance_id: Some(opts.session_instance_id.clone()),
                alias: validated_alias.clone(),
                image_ref: opts.image_ref.clone(),
                image_digest: opts.image_digest.clone(),
                resolved_manifest_digest: opts.resolved_manifest_digest.clone(),
                mount_digest: mount_digest.clone(),
                component_digests,
                generation: Some(generation.clone()),
                physical_path: physical_path.to_string_lossy().into_owned(),
                access_path: access_path_str,
                alias_path: alias_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                source: SessionImageMountSource::Manual,
                role: SessionImageMountRole::Directory,
                capability_id: None,
                capability_pid: None,
                lifecycle: opts.lifecycle,
                desired_state: "mounted".to_string(),
                observed_state: MountObservedState::Ready,
                observed_error: None,
                revision: next_revision,
                request_id: opts.request_id.clone(),
                created_via: opts.created_via.clone(),
                env_activated: opts.activate_env && !discovered_bins.is_empty(),
                env_bin_paths: discovered_bins.clone(),
                created_at: existing_binding
                    .as_ref()
                    .map(|b| b.created_at)
                    .unwrap_or(now),
                updated_at: now,
                legacy_receipt: false,
            };

            if let Err(err) = self.store.write_binding(&record) {
                if let Some(ref ap) = alias_path {
                    if let Some(ref old) = existing_binding {
                        if let Some(parent) = ap.parent() {
                            let _ = publish_alias_atomic(
                                parent,
                                old.alias.as_deref().unwrap_or_default(),
                                Path::new(&old.physical_path),
                                true,
                            );
                        }
                    } else {
                        let _ = remove_owned_alias(ap, &physical_path);
                    }
                }
                let _ = release_on_blocking(
                    Arc::clone(&manager),
                    mount_digest,
                    consumer_id,
                    Some(generation),
                )
                .await;
                self.store.remove_journal(&operation_id);
                return mount_err(
                    SessionImageMountErrorKind::Failed,
                    format!("failed to persist durable session binding: {err:#}"),
                );
            }

            {
                let mut guard = lock(&self.leases);
                Self::index_binding_locked(&mut guard, record.clone());
            }

            if let Some(old) = existing_binding {
                let _ = release_on_blocking(
                    Arc::clone(&manager),
                    old.mount_digest,
                    old.consumer_id,
                    old.generation,
                )
                .await;
            }

            self.store.remove_journal(&operation_id);
            self.record_operation(MountOperationRecord {
                schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                operation_id: operation_id.clone(),
                request_id: opts.request_id,
                owner_scope_key: scope,
                owner_type: MountOwnerType::Session,
                agent_id: self.agent_id().to_string(),
                session_instance_id: Some(opts.session_instance_id),
                payload_fingerprint: fp,
                action: if next_revision > 1 {
                    "replace".to_string()
                } else {
                    "mount".to_string()
                },
                binding_id: Some(record.binding_id.clone()),
                observed_state: MountObservedState::Ready,
                revision: Some(record.revision),
                observed_at: now_unix_seconds(),
                error: None,
                error_kind: None,
            });

            let env_result = if opts.activate_env {
                Some(MountEnvActivationResult {
                    requested: true,
                    future_pane_applied: false,
                    current_shell_state: if discovered_bins.is_empty() {
                        MountEnvApplyState::Failed
                    } else {
                        MountEnvApplyState::PendingShell
                    },
                    bin_paths: discovered_bins,
                    conflicts: Vec::new(),
                    guidance: None,
                })
            } else {
                None
            };

            SessionImageMountResponse {
                success: true,
                mount: Some(binding_to_session_result(&record, "mounted", env_result)),
                pending: None,
                operation_id: Some(operation_id),
                error: None,
                error_kind: None,
            }
        }
    }

    /// Release a Session-owned mount binding with optional `expected_revision`
    /// fencing (#4930), delegating cleanly across both durable `#4930` bindings
    /// and legacy `#4887` receipts.
    pub async fn unmount_session_binding(
        &self,
        session_instance_id: &str,
        mount_id: &str,
        request_id: Option<&str>,
        expected_revision: Option<u64>,
    ) -> SessionImageUnmountResponse {
        if let Err((kind, msg)) = self.store.require_writable() {
            return unmount_err(mount_id, kind, msg);
        }
        let durable_binding = {
            let guard = lock(&self.leases);
            guard.bindings.get(mount_id).cloned()
        };
        if let Some(binding) = durable_binding {
            if binding.owner_type != MountOwnerType::Session {
                return unmount_err(
                    mount_id,
                    SessionImageMountErrorKind::Unauthorized,
                    "binding is owned by the Agent, not a Session; release it via Agent unmount",
                );
            }
            if binding.session_instance_id.as_deref() != Some(session_instance_id) {
                return unmount_err(
                    mount_id,
                    SessionImageMountErrorKind::StaleInstance,
                    "mount belongs to a different Session incarnation",
                );
            }
            if let Some(expected_rev) = expected_revision {
                if binding.revision != expected_rev {
                    return unmount_err(
                        mount_id,
                        SessionImageMountErrorKind::Conflict,
                        format!(
                            "stale revision for binding '{mount_id}': expected {expected_rev}, current {}",
                            binding.revision
                        ),
                    );
                }
            }
            let reply = self.unmount_manual(session_instance_id, mount_id).await;
            if reply.success {
                {
                    let mut guard = lock(&self.leases);
                    Self::unindex_binding_locked(&mut guard, &binding);
                }
                self.store.remove_binding(mount_id);
                if let Some(req_id) = request_id {
                    self.record_operation(MountOperationRecord {
                        schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                        operation_id: format!("op-{}", uuid::Uuid::new_v4()),
                        request_id: req_id.to_string(),
                        owner_scope_key: binding.owner_scope_key(),
                        owner_type: MountOwnerType::Session,
                        agent_id: self.agent_id().to_string(),
                        session_instance_id: Some(session_instance_id.to_string()),
                        payload_fingerprint: payload_fingerprint(&[
                            "session_unmount",
                            session_instance_id,
                            mount_id,
                        ]),
                        action: "unmount".to_string(),
                        binding_id: Some(mount_id.to_string()),
                        observed_state: MountObservedState::Released,
                        revision: Some(binding.revision),
                        observed_at: now_unix_seconds(),
                        error: None,
                        error_kind: None,
                    });
                }
            }
            return reply;
        }
        self.unmount_manual(session_instance_id, mount_id).await
    }

    #[cfg(target_os = "linux")]
    fn create_owned_alias(
        &self,
        session_instance_id: &str,
        alias_name: &str,
        physical_path: &Path,
    ) -> Result<PathBuf, (SessionImageMountErrorKind, String)> {
        let aliases_root = self.session_aliases_root();
        std::fs::create_dir_all(&aliases_root).map_err(|e| {
            (
                SessionImageMountErrorKind::Failed,
                format!("create session mounts root: {e}"),
            )
        })?;
        // Refuse if aliases_root itself is a symlink escape.
        if std::fs::symlink_metadata(&aliases_root)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true)
        {
            return Err((
                SessionImageMountErrorKind::Unauthorized,
                "session mounts root must not be a symlink".to_string(),
            ));
        }
        let session_dir = self.session_aliases_dir(session_instance_id)?;
        std::fs::create_dir_all(&session_dir).map_err(|e| {
            (
                SessionImageMountErrorKind::Failed,
                format!("create session alias dir: {e}"),
            )
        })?;
        if std::fs::symlink_metadata(&session_dir)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true)
        {
            return Err((
                SessionImageMountErrorKind::Unauthorized,
                "session alias directory must not be a symlink".to_string(),
            ));
        }
        let alias_path = session_dir.join(alias_name);
        if std::fs::symlink_metadata(&alias_path).is_ok() {
            return Err((
                SessionImageMountErrorKind::Conflict,
                format!("mount alias '{alias_name}' already exists on disk"),
            ));
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(physical_path, &alias_path).map_err(|e| {
            (
                SessionImageMountErrorKind::Failed,
                format!("create mount alias symlink: {e}"),
            )
        })?;
        Ok(alias_path)
    }

    fn write_receipt(&self, receipt: &SessionImageMountReceipt) -> Result<()> {
        let dir = self.receipts_dir();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("create receipt dir {}", dir.display()))?;
        let path = self.receipt_path(&receipt.mount_id);
        let tmp = path.with_extension(format!("json.tmp.{}", uuid::Uuid::new_v4()));
        let bytes = serde_json::to_vec_pretty(receipt)?;
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    fn remove_receipt(&self, mount_id: &str) {
        let _ = std::fs::remove_file(self.receipt_path(mount_id));
    }

    fn remove_from_table(&self, receipt: &SessionImageMountReceipt) {
        let mut guard = lock(&self.leases);
        guard.by_mount_id.remove(&receipt.mount_id);
        guard.by_request.remove(&(
            receipt.session_instance_id.clone(),
            receipt.request_id.clone(),
        ));
        if let Some(ref alias) = receipt.alias {
            guard
                .by_alias
                .remove(&(receipt.session_instance_id.clone(), alias.clone()));
        }
    }
}

#[cfg(target_os = "linux")]
fn sanitize_instance_segment(
    session_instance_id: &str,
) -> Result<String, (SessionImageMountErrorKind, String)> {
    let trimmed = session_instance_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err((
            SessionImageMountErrorKind::StaleInstance,
            "invalid session_instance_id format".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn remove_owned_alias(alias_path: &Path, expected_target: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(alias_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if !meta.file_type().is_symlink() {
        anyhow::bail!(
            "refusing to remove non-symlink path {}",
            alias_path.display()
        );
    }
    let target = std::fs::read_link(alias_path)?;
    if target != expected_target {
        anyhow::bail!(
            "refusing to remove alias {} pointing to unexpected target {}",
            alias_path.display(),
            target.display()
        );
    }
    std::fs::remove_file(alias_path)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn extract_lease_info(
    lease: &nession_erofs::mount_manager::MountLease,
) -> (String, Vec<String>, String, PathBuf) {
    (
        lease.digest().to_string(),
        lease.component_digests().to_vec(),
        lease.generation().to_string(),
        lease.mountpoint().to_path_buf(),
    )
}

#[cfg(target_os = "linux")]
async fn release_on_blocking(
    manager: Arc<nession_erofs::mount_manager::MountManager>,
    digest: String,
    consumer_id: String,
    generation: Option<String>,
) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        manager.release_consumers(&digest, &consumer_id, generation.as_deref())
    })
    .await
    .context("release mount worker panicked")?
}

#[cfg(target_os = "linux")]
fn mount_state_label(state: nession_erofs::mount_manager::MountState) -> &'static str {
    use nession_erofs::mount_manager::MountState;
    match state {
        MountState::Unmounted => "unmounted",
        MountState::Mounting => "mounting",
        MountState::Mounted => "mounted",
        MountState::Idle => "idle",
        MountState::Unmounting => "unmounting",
        MountState::Failed => "failed",
        MountState::Orphaned => "orphaned",
    }
}

#[cfg(target_os = "linux")]
fn classify_mount_error(msg: &str) -> SessionImageMountErrorKind {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("fuse") || lower.contains("erofsfuse") || lower.contains("unsupported") {
        SessionImageMountErrorKind::Unsupported
    } else if lower.contains("busy") || msg.contains("EBUSY") {
        SessionImageMountErrorKind::Busy
    } else if lower.contains("unauthorized") || lower.contains("outside authorized") {
        SessionImageMountErrorKind::Unauthorized
    } else {
        SessionImageMountErrorKind::Failed
    }
}

fn infer_sandbox_role_from_policy(
    exec: &nession_sandbox::ExecutionRecord,
    digest: &str,
) -> SessionImageMountRole {
    if let Some(comp) = exec
        .effective_policy
        .as_ref()
        .and_then(|p| p.filesystem.as_ref())
        .and_then(|fs| fs.composition.as_ref())
    {
        if comp.base.as_ref().map(|b| b.digest.as_str()) == Some(digest) {
            return SessionImageMountRole::Rootfs;
        }
        if comp.toolchains.iter().any(|t| t.digest == digest) {
            return SessionImageMountRole::Toolchain;
        }
    }
    SessionImageMountRole::Directory
}

fn infer_sandbox_target_from_policy(
    exec: &nession_sandbox::ExecutionRecord,
    digest: &str,
) -> Option<String> {
    let comp = exec
        .effective_policy
        .as_ref()?
        .filesystem
        .as_ref()?
        .composition
        .as_ref()?;
    if comp.base.as_ref().map(|b| b.digest.as_str()) == Some(digest) {
        return Some("/".to_string());
    }
    comp.toolchains
        .iter()
        .find(|t| t.digest == digest)
        .map(|t| t.target.clone())
}

fn receipt_to_result(receipt: &SessionImageMountReceipt, state: &str) -> SessionImageMountResult {
    SessionImageMountResult {
        mount_id: receipt.mount_id.clone(),
        session_instance_id: receipt.session_instance_id.clone(),
        image_digest: receipt.image_digest.clone(),
        resolved_manifest_digest: receipt.resolved_manifest_digest.clone(),
        mount_digest: receipt.mount_digest.clone(),
        generation: receipt.generation.clone(),
        physical_path: receipt.physical_path.clone(),
        access_path: receipt
            .alias_path
            .clone()
            .unwrap_or_else(|| receipt.physical_path.clone()),
        alias: receipt.alias.clone(),
        read_only: true,
        state: state.to_string(),
        binding_id: Some(receipt.mount_id.clone()),
        owner_type: Some(MountOwnerType::Session),
        lifecycle: Some(MountLifecycle::Temporary),
        revision: Some(1),
        observed_state: Some(MountObservedState::Ready),
        prepared: Some(true),
        applied: Some(true),
        env_activation: None,
    }
}

fn mount_err(
    kind: SessionImageMountErrorKind,
    msg: impl Into<String>,
) -> SessionImageMountResponse {
    SessionImageMountResponse {
        success: false,
        mount: None,
        pending: None,
        operation_id: None,
        error: Some(msg.into()),
        error_kind: Some(kind),
    }
}

fn unmount_err(
    mount_id: &str,
    kind: SessionImageMountErrorKind,
    msg: impl Into<String>,
) -> SessionImageUnmountResponse {
    SessionImageUnmountResponse {
        success: false,
        mount_id: mount_id.to_string(),
        released: false,
        physical_unmounted: None,
        remaining_consumers: None,
        error: Some(msg.into()),
        error_kind: Some(kind),
    }
}

fn is_pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // kill(pid, 0) checks existence without sending a signal.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn binding_to_agent_result(binding: &MountBindingRecord, state: &str) -> AgentImageMountResult {
    AgentImageMountResult {
        binding_id: binding.binding_id.clone(),
        agent_id: binding.agent_id.clone(),
        owner_type: binding.owner_type,
        alias: binding.alias.clone().unwrap_or_default(),
        image_ref: binding.image_ref.clone(),
        image_digest: binding.image_digest.clone(),
        resolved_manifest_digest: binding.resolved_manifest_digest.clone(),
        mount_digest: binding.mount_digest.clone(),
        generation: binding.generation.clone().unwrap_or_default(),
        physical_path: binding.physical_path.clone(),
        access_path: binding.access_path.clone(),
        read_only: true,
        lifecycle: binding.lifecycle,
        revision: binding.revision,
        observed_state: binding.observed_state,
        state: state.to_string(),
        prepared: true,
        applied: true,
    }
}

fn binding_to_session_result(
    binding: &MountBindingRecord,
    state: &str,
    env_activation: Option<MountEnvActivationResult>,
) -> SessionImageMountResult {
    SessionImageMountResult {
        mount_id: binding.binding_id.clone(),
        session_instance_id: binding.session_instance_id.clone().unwrap_or_default(),
        image_digest: binding.image_digest.clone(),
        resolved_manifest_digest: binding.resolved_manifest_digest.clone(),
        mount_digest: binding.mount_digest.clone(),
        generation: binding.generation.clone().unwrap_or_default(),
        physical_path: binding.physical_path.clone(),
        access_path: binding.access_path.clone(),
        alias: binding.alias.clone(),
        read_only: true,
        state: state.to_string(),
        binding_id: Some(binding.binding_id.clone()),
        owner_type: Some(binding.owner_type),
        lifecycle: Some(binding.lifecycle),
        revision: Some(binding.revision),
        observed_state: Some(binding.observed_state),
        prepared: Some(true),
        applied: Some(true),
        env_activation,
    }
}

fn agent_mount_err(
    kind: SessionImageMountErrorKind,
    msg: impl Into<String>,
) -> AgentImageMountResponse {
    AgentImageMountResponse {
        success: false,
        mount: None,
        pending: None,
        operation_id: None,
        error: Some(msg.into()),
        error_kind: Some(kind),
    }
}

fn agent_unmount_err(
    binding_id: &str,
    kind: SessionImageMountErrorKind,
    msg: impl Into<String>,
) -> AgentImageUnmountResponse {
    AgentImageUnmountResponse {
        success: false,
        binding_id: binding_id.to_string(),
        released: false,
        physical_unmounted: None,
        remaining_consumers: None,
        operation_id: None,
        error: Some(msg.into()),
        error_kind: Some(kind),
    }
}

/// Canonical mount readiness preflight classifier shared across all mount paths (#5817).
///
/// Missing host FUSE prerequisites (such as `/dev/fuse`, `erofsfuse`, or
/// `fusermount3`) or unsupported platforms fail fast as `Unsupported` with the
/// exact missing prerequisite list before any `/v2/` download or mount record is
/// created. When host prerequisites are ready but the mount manager itself was
/// not initialized, return `Unavailable`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn classify_mount_readiness_preflight(
    diag: &crate::erofs_readiness::ErofsFuseDiagnostics,
) -> std::result::Result<(), (SessionImageMountErrorKind, String)> {
    if diag.mount_runtime_ready {
        return Ok(());
    }
    let kind = if !diag.missing_prerequisites.is_empty() || !diag.platform_supported {
        SessionImageMountErrorKind::Unsupported
    } else {
        SessionImageMountErrorKind::Unavailable
    };
    let reason = diag
        .mount_runtime_reason
        .as_deref()
        .unwrap_or("mount runtime prerequisites are unavailable");
    let msg = if !diag.missing_prerequisites.is_empty() {
        let missing_json =
            serde_json::to_string(&diag.missing_prerequisites).unwrap_or_else(|_| "[]".to_string());
        format!("EROFS FUSE mount runtime is not ready (missing: {missing_json}): {reason}")
    } else {
        format!("EROFS FUSE mount runtime is not ready: {reason}")
    };
    Err((kind, msg))
}

#[cfg(target_os = "linux")]
async fn acquire_resolved_on_blocking(
    manager: Arc<nession_erofs::mount_manager::MountManager>,
    resolved: erofs_cache::ResolvedGrantImage,
    consumer_id: String,
) -> Result<(String, Vec<String>, String, PathBuf)> {
    tokio::task::spawn_blocking(move || {
        let outcome: Result<(String, Vec<String>, String, PathBuf)> = (|| {
            if let Some(comp) = resolved.composite {
                let metadata = nession_erofs::mount_manager::VerifiedImage::new(
                    comp.metadata_digest,
                    comp.metadata_path,
                )?;
                let devices: Vec<nession_erofs::mount_manager::VerifiedImage> = comp
                    .device_digests
                    .into_iter()
                    .zip(comp.device_paths)
                    .map(|(d, p)| nession_erofs::mount_manager::VerifiedImage::new(d, p))
                    .collect::<Result<Vec<_>>>()?;
                let composite = nession_erofs::mount_manager::VerifiedComposite::new(
                    comp.descriptor_digest,
                    metadata,
                    devices,
                )?;
                let lease = manager.acquire_composite(&composite, &consumer_id)?;
                let info = extract_lease_info(&lease);
                // Detach Drop so manager retains the consumer until explicit release_consumers.
                std::mem::forget(lease);
                Ok(info)
            } else {
                let verified = nession_erofs::mount_manager::VerifiedImage::new(
                    resolved.layer_digest,
                    resolved.layer_path,
                )?;
                let lease = manager.acquire(&verified, &consumer_id)?;
                let info = extract_lease_info(&lease);
                std::mem::forget(lease);
                Ok(info)
            }
        })();
        if outcome.is_err() {
            let _ = manager.reap_failed_unused();
        }
        outcome
    })
    .await
    .map_err(|e| anyhow::anyhow!("mount worker failed: {e}"))?
}

#[cfg(target_os = "linux")]
fn resolve_local_cached_digest(
    cache: &ErofsCache,
    digest: &str,
) -> std::result::Result<erofs_cache::ResolvedGrantImage, String> {
    let path = cache
        .blob_path(digest)
        .map_err(|e| format!("invalid image digest '{digest}': {e:#}"))?;
    if !path.is_file() {
        return Err(format!(
            "image digest '{digest}' is not present in verified local Agent EROFS cache; supply a Server grant or pull/prepare first"
        ));
    }
    Ok(erofs_cache::ResolvedGrantImage {
        manifest_digest: None,
        layer_digest: digest.to_string(),
        layer_path: path,
        os: None,
        architecture: None,
        usage: None,
        composite: None,
        source_provenance: None,
    })
}

#[cfg(target_os = "linux")]
fn classify_cache_error(msg: &str) -> SessionImageMountErrorKind {
    if msg.contains("401") || msg.contains("403") || msg.contains("unauthorized") {
        SessionImageMountErrorKind::Unauthorized
    } else if msg.contains("not present") || msg.contains("not found") {
        SessionImageMountErrorKind::NotFound
    } else {
        SessionImageMountErrorKind::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_alias_rejects_unsafe_paths_and_accepts_safe_names() {
        assert!(SessionImageMountManager::validate_alias("tools-v1.2_a").is_ok());
        assert!(SessionImageMountManager::validate_alias("").is_err());
        assert!(SessionImageMountManager::validate_alias(".hidden").is_err());
        assert!(SessionImageMountManager::validate_alias("../escape").is_err());
        assert!(SessionImageMountManager::validate_alias("a/b").is_err());
        assert!(SessionImageMountManager::validate_alias("/abs/path").is_err());
        assert!(SessionImageMountManager::validate_alias(&"a".repeat(65)).is_err());
    }

    #[test]
    fn observe_session_mounts_is_read_only_and_isolates_unrelated_sessions() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(target_os = "linux")]
        let mgr = SessionImageMountManager::new(dir.path().to_path_buf(), None, None);
        #[cfg(not(target_os = "linux"))]
        let mgr = SessionImageMountManager::new(dir.path().to_path_buf(), None);

        let cap = SessionImageMountReceipt {
            mount_id: "cap-1".to_string(),
            consumer_id: "capability:inst-a:cap-1".to_string(),
            session_name: "sess-a".to_string(),
            session_instance_id: "inst-a".to_string(),
            request_id: "req-cap-1".to_string(),
            image_digest: "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                .to_string(),
            resolved_manifest_digest: None,
            mount_digest: "sha256:2222222222222222222222222222222222222222222222222222222222222222"
                .to_string(),
            component_digests: vec![],
            generation: "gen-1".to_string(),
            physical_path: "/tmp/nonexistent-mount".to_string(),
            alias: None,
            alias_path: None,
            source: SessionImageMountSource::Capability,
            role: SessionImageMountRole::Toolchain,
            capability_id: Some("generic-tool".to_string()),
            capability_pid: None,
            created_at: 1,
        };
        mgr.register_capability_receipt(cap).unwrap();

        let obs_a = mgr.observe_session_mounts("sess-a", "inst-a", None);
        assert!(obs_a.success);
        assert_eq!(obs_a.uses.len(), 1);
        assert!(!obs_a.uses[0].can_release);
        assert_eq!(obs_a.uses[0].source, SessionImageMountSource::Capability);

        let obs_b = mgr.observe_session_mounts("sess-b", "inst-b", None);
        assert!(obs_b.success);
        assert!(obs_b.uses.is_empty());
    }

    #[tokio::test]
    async fn unmount_manual_refuses_capability_and_stale_instance() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(target_os = "linux")]
        let mgr = SessionImageMountManager::new(dir.path().to_path_buf(), None, None);
        #[cfg(not(target_os = "linux"))]
        let mgr = SessionImageMountManager::new(dir.path().to_path_buf(), None);

        let cap = SessionImageMountReceipt {
            mount_id: "cap-1".to_string(),
            consumer_id: "capability:inst-a:cap-1".to_string(),
            session_name: "sess-a".to_string(),
            session_instance_id: "inst-a".to_string(),
            request_id: "req-cap-1".to_string(),
            image_digest: "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                .to_string(),
            resolved_manifest_digest: None,
            mount_digest: "sha256:2222222222222222222222222222222222222222222222222222222222222222"
                .to_string(),
            component_digests: vec![],
            generation: "gen-1".to_string(),
            physical_path: "/tmp/nonexistent-mount".to_string(),
            alias: None,
            alias_path: None,
            source: SessionImageMountSource::Capability,
            role: SessionImageMountRole::Toolchain,
            capability_id: Some("generic-tool".to_string()),
            capability_pid: None,
            created_at: 1,
        };
        mgr.register_capability_receipt(cap).unwrap();

        let reply = mgr.unmount_manual("inst-a", "cap-1").await;
        assert!(!reply.success);
        assert_eq!(
            reply.error_kind,
            Some(SessionImageMountErrorKind::Unauthorized)
        );

        // Also prove stale-instance rejection on a manual mount owned by inst-a.
        let manual = SessionImageMountReceipt {
            mount_id: "mnt-1".to_string(),
            consumer_id: "manual:inst-a:mnt-1".to_string(),
            session_name: "sess-a".to_string(),
            session_instance_id: "inst-a".to_string(),
            request_id: "req-manual-1".to_string(),
            image_digest: "sha256:3333333333333333333333333333333333333333333333333333333333333333"
                .to_string(),
            resolved_manifest_digest: None,
            mount_digest: "sha256:4444444444444444444444444444444444444444444444444444444444444444"
                .to_string(),
            component_digests: vec![],
            generation: "gen-2".to_string(),
            physical_path: "/tmp/nonexistent-mount-2".to_string(),
            alias: None,
            alias_path: None,
            source: SessionImageMountSource::Manual,
            role: SessionImageMountRole::Directory,
            capability_id: None,
            capability_pid: None,
            created_at: 2,
        };
        {
            let mut guard = lock(&mgr.leases);
            guard.by_request.insert(
                ("inst-a".to_string(), "req-manual-1".to_string()),
                "mnt-1".to_string(),
            );
            guard.by_mount_id.insert("mnt-1".to_string(), manual);
        }
        let stale_reply = mgr.unmount_manual("inst-stale", "mnt-1").await;
        assert!(!stale_reply.success);
        assert_eq!(
            stale_reply.error_kind,
            Some(SessionImageMountErrorKind::StaleInstance)
        );
    }

    #[tokio::test]
    async fn mount_manual_duplicate_request_id_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(target_os = "linux")]
        let mgr = SessionImageMountManager::new(dir.path().to_path_buf(), None, None);
        #[cfg(not(target_os = "linux"))]
        let mgr = SessionImageMountManager::new(dir.path().to_path_buf(), None);

        let existing = SessionImageMountReceipt {
            mount_id: "mnt-idemp-1".to_string(),
            consumer_id: "manual:inst-a:mnt-idemp-1".to_string(),
            session_name: "sess-a".to_string(),
            session_instance_id: "inst-a".to_string(),
            request_id: "req-idem-1".to_string(),
            image_digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .to_string(),
            resolved_manifest_digest: Some(
                "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                    .to_string(),
            ),
            mount_digest: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
                .to_string(),
            component_digests: vec![],
            generation: "gen-idem".to_string(),
            physical_path: "/var/lib/nession/erofs-mounts/cccc".to_string(),
            alias: Some("tools".to_string()),
            alias_path: Some("/var/lib/nession/session-mounts/inst-a/tools".to_string()),
            source: SessionImageMountSource::Manual,
            role: SessionImageMountRole::Directory,
            capability_id: None,
            capability_pid: None,
            created_at: 10,
        };
        {
            let mut guard = lock(&mgr.leases);
            guard.by_request.insert(
                ("inst-a".to_string(), "req-idem-1".to_string()),
                "mnt-idemp-1".to_string(),
            );
            guard
                .by_mount_id
                .insert("mnt-idemp-1".to_string(), existing);
        }

        let dummy_grant = ManagedImageGrant {
            role: nession_protocol::contracts::session::v1::ManagedImageRole::Base,
            digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .to_string(),
            path: "/v2/test/manifests/sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
            target: None,
            objects: vec![],
            sources: vec![],
        };
        let origin = ServerHttpOrigin::from_server_url("ws://127.0.0.1:0/ws").unwrap();
        let replay = mgr
            .mount_manual(
                "sess-a",
                "inst-a",
                "req-idem-1",
                "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                None,
                &dummy_grant,
                Some("tools"),
                Some(&origin),
                "",
            )
            .await;
        assert!(replay.success);
        let mount = replay.mount.expect("idempotent replay must return mount");
        assert_eq!(mount.mount_id, "mnt-idemp-1");
        assert_eq!(
            mount.image_digest,
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(
            mount.resolved_manifest_digest.as_deref(),
            Some("sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert_eq!(
            mount.mount_digest,
            "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
        );
        assert_ne!(mount.image_digest, mount.mount_digest);
    }

    #[test]
    fn observe_session_mounts_never_acquires_or_creates_state() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(target_os = "linux")]
        let mgr = SessionImageMountManager::new(dir.path().to_path_buf(), None, None);
        #[cfg(not(target_os = "linux"))]
        let mgr = SessionImageMountManager::new(dir.path().to_path_buf(), None);

        let obs = mgr.observe_session_mounts("sess-empty", "inst-empty", None);
        assert!(obs.success);
        assert!(obs.uses.is_empty());
        assert!(lock(&mgr.leases).by_mount_id.is_empty());
        assert!(!mgr.receipts_dir().exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn single_shared_mount_manager_arc_is_injected_into_sandbox_and_session_mounts() {
        let dir = tempfile::tempdir().unwrap();
        let image_root = dir.path().join("images");
        std::fs::create_dir_all(&image_root).unwrap();
        let shared = open_shared_mount_manager(
            dir.path(),
            Some(&image_root),
            Path::new("erofsfuse"),
            Path::new("fusermount3"),
            None,
        )
        .expect("shared MountManager opens");

        let mut cfg = crate::config::AgentConfig::default();
        cfg.sandbox.state_dir = Some(dir.path().to_path_buf());
        let sandbox = crate::sandbox_runtime::SandboxRuntime::from_config_with_mount_manager(
            &cfg,
            "agent-test",
            None,
            Some(Arc::clone(&shared)),
        );
        let session_mounts = SessionImageMountManager::new(
            dir.path().to_path_buf(),
            None,
            Some(Arc::clone(&shared)),
        );

        let sandbox_mgr = sandbox
            .settings()
            .mount_manager
            .as_ref()
            .expect("SandboxRuntime holds injected MountManager");
        let session_mgr = session_mounts
            .mount_manager()
            .expect("SessionImageMountManager holds injected MountManager");
        assert!(Arc::ptr_eq(&shared, sandbox_mgr));
        assert!(Arc::ptr_eq(&shared, &session_mgr));
        assert!(shared.snapshot().is_empty());
    }
}

#[cfg(test)]
mod cross_platform_coverage_tests {
    use super::*;
    use crate::mount_store::sanitize_instance_segment;

    fn new_manager(dir: &Path) -> Arc<SessionImageMountManager> {
        #[cfg(target_os = "linux")]
        {
            SessionImageMountManager::new_with_paths(
                AgentMountPaths::from_root(dir.to_path_buf()),
                "agent-test".to_string(),
                None,
                None,
                false,
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            SessionImageMountManager::new_with_paths(
                AgentMountPaths::from_root(dir.to_path_buf()),
                "agent-test".to_string(),
                None,
                false,
            )
        }
    }

    fn session_binding(
        id: &str,
        session_name: &str,
        instance_id: &str,
        alias: &str,
        physical_path: &Path,
        access_path: &Path,
    ) -> MountBindingRecord {
        MountBindingRecord {
            schema_version: MOUNT_RECORD_SCHEMA_VERSION,
            binding_id: id.to_string(),
            consumer_id: format!("session:{instance_id}:{id}"),
            owner_type: MountOwnerType::Session,
            agent_id: "agent-test".to_string(),
            namespace_id: current_namespace_id(),
            session_name: Some(session_name.to_string()),
            session_instance_id: Some(instance_id.to_string()),
            alias: Some(alias.to_string()),
            image_ref: Some("ghcr.io/nession/tool:1.0".to_string()),
            image_digest: "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                .to_string(),
            resolved_manifest_digest: Some(
                "sha256:2222222222222222222222222222222222222222222222222222222222222222"
                    .to_string(),
            ),
            mount_digest: "sha256:3333333333333333333333333333333333333333333333333333333333333333"
                .to_string(),
            component_digests: vec![],
            generation: Some("gen-1".to_string()),
            physical_path: physical_path.to_string_lossy().into_owned(),
            access_path: access_path.to_string_lossy().into_owned(),
            alias_path: Some(access_path.to_string_lossy().into_owned()),
            source: SessionImageMountSource::Manual,
            role: SessionImageMountRole::Toolchain,
            capability_id: None,
            capability_pid: None,
            lifecycle: MountLifecycle::Durable,
            desired_state: "mounted".to_string(),
            observed_state: MountObservedState::Ready,
            observed_error: None,
            revision: 1,
            request_id: format!("req-{id}"),
            created_via: Some("cli".to_string()),
            env_activated: false,
            env_bin_paths: vec![],
            created_at: 100,
            updated_at: 100,
            legacy_receipt: false,
        }
    }

    #[test]
    fn bindings_operations_observations_env_bins_and_receipt_index_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = new_manager(dir.path());
        assert_eq!(mgr.agent_id(), "agent-test");

        let phys = dir.path().join("phys-tool");
        std::fs::create_dir_all(phys.join("bin")).unwrap();
        let access = dir.path().join("virtual/tool");

        // validate_alias & sanitize_instance_segment
        assert_eq!(
            SessionImageMountManager::validate_alias("tool-1").unwrap(),
            "tool-1"
        );
        assert!(SessionImageMountManager::validate_alias("../escape").is_err());
        assert!(sanitize_instance_segment("inst_01").is_ok());
        assert!(sanitize_instance_segment("../bad").is_err());

        // Missing operation returns NotFound.
        let missing_op = mgr.get_operation("op-missing");
        assert!(!missing_op.success);
        assert_eq!(
            missing_op.error_kind,
            Some(SessionImageMountErrorKind::NotFound)
        );

        // Record and read back an operation.
        mgr.record_operation(MountOperationRecord {
            schema_version: MOUNT_RECORD_SCHEMA_VERSION,
            operation_id: "op-1".to_string(),
            request_id: "req-op-1".to_string(),
            owner_scope_key: "agent:agent-test".to_string(),
            owner_type: MountOwnerType::Agent,
            agent_id: "agent-test".to_string(),
            session_instance_id: None,
            payload_fingerprint: "sha256:abc".to_string(),
            action: "mount".to_string(),
            binding_id: Some("b-sess-1".to_string()),
            observed_state: MountObservedState::Ready,
            revision: Some(1),
            observed_at: 100,
            error: None,
            error_kind: None,
        });
        let found_op = mgr.get_operation("op-1");
        assert!(found_op.success);
        assert_eq!(found_op.operation.unwrap().operation_id, "op-1");

        // Index a session binding, discover bin paths, activate env, and observe.
        let b1 = session_binding("b-sess-1", "sess-a", "inst-a", "tool-a", &phys, &access);
        {
            let mut guard = lock(&mgr.leases);
            SessionImageMountManager::index_binding_locked(&mut guard, b1.clone());
        }
        let bins = mgr.discover_binding_bin_paths("b-sess-1");
        assert_eq!(
            bins,
            vec![access.join("bin").to_string_lossy().into_owned()]
        );
        assert!(mgr.discover_binding_bin_paths("b-missing").is_empty());

        mgr.set_session_binding_env_state("b-sess-1", true, bins.clone());
        assert_eq!(mgr.active_session_env_bin_paths("inst-a"), bins);
        assert!(mgr.active_session_env_bin_paths("inst-other").is_empty());

        let obs_sess = mgr.observe_session_mounts("sess-a", "inst-a", None);
        assert!(obs_sess.success);
        assert_eq!(obs_sess.uses.len(), 1);
        assert_eq!(obs_sess.uses[0].binding_id.as_deref(), Some("b-sess-1"));

        // Index an agent binding and observe agent mounts.
        let mut agent_rec = b1.clone();
        agent_rec.binding_id = "b-agent-1".to_string();
        agent_rec.owner_type = MountOwnerType::Agent;
        agent_rec.session_name = None;
        agent_rec.session_instance_id = None;
        agent_rec.alias = Some("agent-tool".to_string());
        agent_rec.request_id = "req-agent-1".to_string();
        {
            let mut guard = lock(&mgr.leases);
            SessionImageMountManager::index_binding_locked(&mut guard, agent_rec.clone());
        }
        let obs_agent = mgr.observe_agent_mounts();
        assert!(obs_agent.success);
        assert_eq!(obs_agent.mount_runtime_ready, Some(false));
        assert!(
            obs_agent
                .mount_runtime_reason
                .as_deref()
                .is_some_and(|r| !r.is_empty()),
            "unavailable mount runtime must explain why: {obs_agent:?}"
        );
        assert!(obs_agent
            .bindings
            .iter()
            .any(|b| b.binding_id == "b-agent-1"));

        // Capability receipt write/register/remove lifecycle.
        let cap_receipt = SessionImageMountReceipt {
            mount_id: "cap-1".to_string(),
            consumer_id: "cap:inst-a:cap-1".to_string(),
            session_name: "sess-a".to_string(),
            session_instance_id: "inst-a".to_string(),
            request_id: "req-cap-1".to_string(),
            image_digest: "sha256:4444444444444444444444444444444444444444444444444444444444444444"
                .to_string(),
            resolved_manifest_digest: None,
            mount_digest: "sha256:5555555555555555555555555555555555555555555555555555555555555555"
                .to_string(),
            component_digests: vec![],
            generation: "gen-cap".to_string(),
            physical_path: phys.to_string_lossy().into_owned(),
            alias: Some("cap-tool".to_string()),
            alias_path: Some(access.to_string_lossy().into_owned()),
            source: SessionImageMountSource::Capability,
            role: SessionImageMountRole::Directory,
            capability_id: Some("cap-id".to_string()),
            capability_pid: Some(42),
            created_at: 200,
        };
        mgr.register_capability_receipt(cap_receipt.clone())
            .unwrap();
        assert!(mgr.receipt_path("cap-1").exists());
        mgr.remove_from_table(&cap_receipt);
        mgr.remove_receipt("cap-1");
        assert!(!mgr.receipt_path("cap-1").exists());

        // Unindex both bindings cleanly.
        {
            let mut guard = lock(&mgr.leases);
            SessionImageMountManager::unindex_binding_locked(&mut guard, &b1);
            SessionImageMountManager::unindex_binding_locked(&mut guard, &agent_rec);
        }
        assert!(mgr
            .observe_session_mounts("sess-a", "inst-a", None)
            .uses
            .is_empty());
        assert!(mgr.observe_agent_mounts().bindings.is_empty());

        // infer_sandbox_role_from_policy fallback.
        let exec = nession_sandbox::ExecutionRecord {
            execution_id: "ex-1".to_string(),
            session_name: "sess-a".to_string(),
            instance_id: "inst-a".to_string(),
            backend: "test".to_string(),
            policy_digest: "sha256:0".to_string(),
            created_at: 1,
            pane_pid: None,
            pane_id: None,
            window_id: None,
            working_dir: dir.path().to_string_lossy().into_owned(),
            effective_policy: None,
            channel_dir: None,
            mounts: vec![],
            shared_mounts: vec![],
            overlay: None,
            transient_rootfs: None,
            recovery_pending: false,
            mechanisms: vec![],
            warnings: vec![],
            proxy_endpoint: None,
            native_window_id: None,
            native_pane_id: None,
            cgroup_path: None,
            execution_dir: dir.path().to_string_lossy().into_owned(),
            restricted_network: false,
            agent_pid: std::process::id(),
        };
        assert_eq!(
            infer_sandbox_role_from_policy(&exec, "sha256:9999"),
            SessionImageMountRole::Directory
        );

        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                classify_mount_error("erofsfuse missing"),
                SessionImageMountErrorKind::Unsupported
            );
            assert_eq!(
                classify_mount_error("device EBUSY"),
                SessionImageMountErrorKind::Busy
            );
            assert_eq!(
                classify_mount_error("outside authorized root"),
                SessionImageMountErrorKind::Unauthorized
            );
            assert_eq!(
                classify_mount_error("other error"),
                SessionImageMountErrorKind::Failed
            );
            assert_eq!(
                mount_state_label(nession_erofs::mount_manager::MountState::Mounted),
                "mounted"
            );
            assert_eq!(
                mount_state_label(nession_erofs::mount_manager::MountState::Unmounted),
                "unmounted"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn observe_agent_mounts_reports_missing_erofsfuse_and_fusermount() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let image_root = dir.path().join("images");
        std::fs::create_dir_all(&image_root).unwrap();
        let missing_erofsfuse = dir.path().join("missing-erofsfuse");
        let fusermount = dir.path().join("fusermount3");
        std::fs::write(&fusermount, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fusermount, std::fs::Permissions::from_mode(0o755)).unwrap();

        let manager = open_shared_mount_manager(
            dir.path(),
            Some(&image_root),
            &missing_erofsfuse,
            &fusermount,
            None,
        )
        .expect("MountManager opens even when erofsfuse is absent");
        let session_mounts =
            SessionImageMountManager::new(dir.path().to_path_buf(), None, Some(manager));
        let obs = session_mounts.observe_agent_mounts();
        assert!(obs.success);
        assert_eq!(
            obs.completeness,
            SessionImageObservationCompleteness::Complete
        );
        assert_eq!(obs.mount_runtime_ready, Some(false));
        assert!(obs
            .mount_runtime_reason
            .as_deref()
            .unwrap()
            .contains("missing-erofsfuse"));
        assert!(obs
            .mount_runtime_missing
            .as_deref()
            .unwrap()
            .iter()
            .any(|p| p.contains("missing-erofsfuse")));

        let erofsfuse = dir.path().join("erofsfuse");
        std::fs::write(&erofsfuse, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&erofsfuse, std::fs::Permissions::from_mode(0o755)).unwrap();
        let missing_fusermount = dir.path().join("missing-fusermount3");
        let manager2 = open_shared_mount_manager(
            &dir.path().join("case2"),
            Some(&image_root),
            &erofsfuse,
            &missing_fusermount,
            None,
        )
        .expect("MountManager opens even when fusermount3 is absent");
        let session_mounts2 =
            SessionImageMountManager::new(dir.path().join("case2"), None, Some(manager2));
        let obs2 = session_mounts2.observe_agent_mounts();
        assert!(obs2.success);
        assert_eq!(obs2.mount_runtime_ready, Some(false));
        assert!(obs2
            .mount_runtime_reason
            .as_deref()
            .unwrap()
            .contains("missing-fusermount3"));
        assert!(obs2
            .mount_runtime_missing
            .as_deref()
            .unwrap()
            .iter()
            .any(|p| p.contains("missing-fusermount3")));
    }

    #[test]
    fn classify_mount_readiness_preflight_reports_missing_dev_fuse_as_unsupported() {
        let missing_fuse = crate::erofs_readiness::ErofsFuseDiagnostics::from_linux_probe(
            false,
            Some("/dev/fuse is not readable and writable: No such file or directory".to_string()),
            vec!["/dev/fuse".to_string()],
            "erofsfuse".to_string(),
            true,
            "fusermount3".to_string(),
            true,
            "/dev/fuse".to_string(),
            false,
            Some("No such file or directory".to_string()),
        );
        let (kind, msg) = classify_mount_readiness_preflight(&missing_fuse).unwrap_err();
        assert_eq!(kind, SessionImageMountErrorKind::Unsupported);
        assert!(msg.contains(r#"missing: ["/dev/fuse"]"#), "{msg}");
        assert!(msg.contains("/dev/fuse"), "{msg}");

        let ready = crate::erofs_readiness::ErofsFuseDiagnostics::from_linux_probe(
            true,
            None,
            Vec::new(),
            "erofsfuse".to_string(),
            true,
            "fusermount3".to_string(),
            true,
            "/dev/fuse".to_string(),
            true,
            None,
        );
        assert!(classify_mount_readiness_preflight(&ready).is_ok());

        let manager_missing = crate::erofs_readiness::ErofsFuseDiagnostics::from_linux_probe(
            false,
            Some("EROFS mount manager is unavailable".to_string()),
            Vec::new(),
            "erofsfuse".to_string(),
            true,
            "fusermount3".to_string(),
            true,
            "/dev/fuse".to_string(),
            true,
            None,
        );
        let (kind, msg) = classify_mount_readiness_preflight(&manager_missing).unwrap_err();
        assert_eq!(kind, SessionImageMountErrorKind::Unavailable);
        assert!(msg.contains("mount manager is unavailable"), "{msg}");

        let unsupported_os =
            crate::erofs_readiness::ErofsFuseDiagnostics::unsupported_platform("macos");
        let (kind, _) = classify_mount_readiness_preflight(&unsupported_os).unwrap_err();
        assert_eq!(kind, SessionImageMountErrorKind::Unsupported);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn mount_preflight_fails_fast_when_dev_fuse_missing_without_v2_download_or_stale_records()
    {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_task = Arc::clone(&hits);
        let server_task = tokio::spawn(async move {
            while let Ok((_stream, _)) = listener.accept().await {
                hits_for_task.fetch_add(1, Ordering::SeqCst);
            }
        });

        let cache_root = dir.path().join("erofs-cache");
        let cache = Arc::new(
            ErofsCache::open_with_probe(
                &cache_root,
                "agent-preflight-test",
                false,
                &nession_erofs::cache::ProcMountsProbe,
            )
            .await
            .unwrap(),
        );
        let image_root = cache_root.clone();
        let erofsfuse = dir.path().join("erofsfuse");
        let fusermount = dir.path().join("fusermount3");
        std::fs::write(&erofsfuse, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&erofsfuse, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&fusermount, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fusermount, std::fs::Permissions::from_mode(0o755)).unwrap();

        let missing_dev_fuse = dir.path().join("missing-dev-fuse");
        let manager = open_shared_mount_manager(
            dir.path(),
            Some(&image_root),
            &erofsfuse,
            &fusermount,
            Some(Arc::clone(&cache)),
        )
        .expect("MountManager opens even when /dev/fuse is missing");
        let session_mounts = SessionImageMountManager::new_with_dev_fuse(
            dir.path().to_path_buf(),
            Some(Arc::clone(&cache)),
            Some(manager),
            missing_dev_fuse.clone(),
        );

        let obs = session_mounts.observe_agent_mounts();
        assert_eq!(obs.mount_runtime_ready, Some(false));
        let missing_str = missing_dev_fuse.display().to_string();
        assert!(
            obs.mount_runtime_missing
                .as_deref()
                .is_some_and(|list| list.contains(&missing_str)),
            "{obs:?}"
        );

        let manifest_digest = format!("sha256:{}", "1".repeat(64));
        let grant = ManagedImageGrant {
            role: nession_protocol::contracts::session::v1::ManagedImageRole::Toolchain,
            digest: manifest_digest.clone(),
            path: format!("/v2/test-repo/manifests/{manifest_digest}"),
            target: None,
            objects: Vec::new(),
            sources: Vec::new(),
        };
        let origin =
            ServerHttpOrigin::from_server_url(&format!("ws://127.0.0.1:{}/ws", addr.port()))
                .unwrap();

        let started = std::time::Instant::now();
        let agent_resp = session_mounts
            .mount_agent_binding(AgentMountOptions {
                request_id: "req-agent-preflight".to_string(),
                image_digest: manifest_digest.clone(),
                image_ref: None,
                resolved_manifest_digest: None,
                grant: Some(grant.clone()),
                alias: "jq".to_string(),
                replace: false,
                expected_revision: None,
                lifecycle: MountLifecycle::Durable,
                created_via: None,
                server_origin: Some(origin.clone()),
                auth_token: "test-token".to_string(),
            })
            .await;
        let session_durable_resp = session_mounts
            .mount_session_binding(SessionMountOptions {
                session_name: "sess-a".to_string(),
                session_instance_id: "inst-a".to_string(),
                request_id: "req-sess-durable-preflight".to_string(),
                image_digest: manifest_digest.clone(),
                image_ref: None,
                resolved_manifest_digest: None,
                grant: Some(grant.clone()),
                alias: Some("jq-durable".to_string()),
                replace: false,
                expected_revision: None,
                lifecycle: MountLifecycle::Durable,
                activate_env: false,
                created_via: None,
                server_origin: Some(origin.clone()),
                auth_token: "test-token".to_string(),
            })
            .await;
        let session_manual_resp = session_mounts
            .mount_session_binding(SessionMountOptions {
                session_name: "sess-a".to_string(),
                session_instance_id: "inst-a".to_string(),
                request_id: "req-sess-manual-preflight".to_string(),
                image_digest: manifest_digest.clone(),
                image_ref: None,
                resolved_manifest_digest: None,
                grant: Some(grant),
                alias: Some("jq-manual".to_string()),
                replace: false,
                expected_revision: None,
                lifecycle: MountLifecycle::Temporary,
                activate_env: false,
                created_via: None,
                server_origin: Some(origin),
                auth_token: "test-token".to_string(),
            })
            .await;
        let elapsed = started.elapsed();

        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "preflight must fail fast without 10s FUSE wait: {elapsed:?}"
        );
        for (name, success, error_kind, error) in [
            (
                "mount_agent_binding",
                agent_resp.success,
                agent_resp.error_kind,
                agent_resp.error,
            ),
            (
                "mount_session_binding(durable)",
                session_durable_resp.success,
                session_durable_resp.error_kind,
                session_durable_resp.error,
            ),
            (
                "mount_session_binding(manual)",
                session_manual_resp.success,
                session_manual_resp.error_kind,
                session_manual_resp.error,
            ),
        ] {
            assert!(!success, "{name} must fail when /dev/fuse is missing");
            assert_eq!(
                error_kind,
                Some(SessionImageMountErrorKind::Unsupported),
                "{name} must return Unsupported"
            );
            let msg = error.unwrap_or_default();
            assert!(msg.contains("missing:"), "{name}: {msg}");
            assert!(msg.contains(&missing_str), "{name}: {msg}");
        }

        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "preflight must reject BEFORE any /v2/ download attempt"
        );
        assert!(session_mounts
            .observe_agent_mounts()
            .physical_mounts
            .is_empty());
        assert!(session_mounts.store().load_journals().is_empty());

        server_task.abort();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn failed_mount_attempt_is_reaped_and_observe_cleans_stale_zero_consumer_entries() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("erofs-cache");
        let cache = Arc::new(
            ErofsCache::open_with_probe(
                &cache_root,
                "agent-reap-test",
                false,
                &nession_erofs::cache::ProcMountsProbe,
            )
            .await
            .unwrap(),
        );
        let payload = b"fake erofs payload";
        let digest = nession_erofs::digest_of_bytes(payload);
        let blob_path = cache.blob_path(&digest).unwrap();
        std::fs::create_dir_all(blob_path.parent().unwrap()).unwrap();
        std::fs::write(&blob_path, payload).unwrap();
        let image_root = blob_path.parent().unwrap().parent().unwrap().to_path_buf();
        let image_root = std::fs::canonicalize(&image_root).unwrap_or(image_root);

        let erofsfuse = dir.path().join("erofsfuse");
        let fusermount = dir.path().join("fusermount3");
        std::fs::write(&erofsfuse, b"#!/bin/sh\necho 'fuse denied' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&erofsfuse, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&fusermount, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fusermount, std::fs::Permissions::from_mode(0o755)).unwrap();

        let dev_fuse = dir.path().join("dev-fuse");
        std::fs::write(&dev_fuse, b"").unwrap();

        let manager = open_shared_mount_manager(
            dir.path(),
            Some(&image_root),
            &erofsfuse,
            &fusermount,
            Some(Arc::clone(&cache)),
        )
        .expect("MountManager opens");
        let session_mounts = SessionImageMountManager::new_with_dev_fuse(
            dir.path().to_path_buf(),
            Some(Arc::clone(&cache)),
            Some(Arc::clone(&manager)),
            dev_fuse,
        );

        let resp = session_mounts
            .mount_agent_binding(AgentMountOptions {
                request_id: "req-fail-reap".to_string(),
                image_digest: digest.clone(),
                image_ref: None,
                resolved_manifest_digest: None,
                grant: None,
                alias: "broken-tool".to_string(),
                replace: false,
                expected_revision: None,
                lifecycle: MountLifecycle::Durable,
                created_via: None,
                server_origin: None,
                auth_token: String::new(),
            })
            .await;
        assert!(!resp.success);
        assert!(manager.lookup(&digest).is_none());
        assert!(session_mounts
            .observe_agent_mounts()
            .physical_mounts
            .is_empty());

        // Simulate an external caller leaving an unmounted zero-consumer Failed entry.
        let bad_digest = nession_erofs::digest_of_bytes(b"different expected bytes");
        let verified =
            nession_erofs::mount_manager::VerifiedImage::new(bad_digest.clone(), blob_path)
                .unwrap();
        assert!(manager.acquire(&verified, "external-caller").is_err());
        let stale = manager
            .lookup(&bad_digest)
            .expect("direct acquire records Failed");
        assert_eq!(
            stale.state,
            nession_erofs::mount_manager::MountState::Failed
        );
        assert_eq!(stale.consumers, 0);
        assert!(!stale.mounted);

        let obs = session_mounts.observe_agent_mounts();
        assert!(obs.physical_mounts.is_empty());
        assert!(manager.lookup(&bad_digest).is_none());
    }
}
