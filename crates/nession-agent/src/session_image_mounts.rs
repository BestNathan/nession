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
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use nession_protocol::contracts::session::v1::{
    ManagedImageGrant, SessionImageAccessScope, SessionImageAccessibility,
    SessionImageMountErrorKind, SessionImageMountResponse, SessionImageMountResult,
    SessionImageMountRole, SessionImageMountSource, SessionImageMountsResponse,
    SessionImageObservationCompleteness, SessionImageUnmountResponse, SessionImageUse,
};
use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
use crate::erofs_cache;
use crate::erofs_cache::ErofsCache;
use crate::sandbox_runtime::SandboxRuntime;

/// Upper bound on concurrent manual + capability leases held by one Agent.
pub const MAX_SESSION_IMAGE_MOUNTS: usize = 256;

/// Maximum alias length (single safe path segment under per-session mounts dir).
pub const MAX_ALIAS_LEN: usize = 64;

/// Open the single shared EROFS [`nession_erofs::mount_manager::MountManager`]
/// for this Agent identity/mount namespace.
///
/// The returned `Arc` is injected into both `SandboxRuntime` (and its
/// `OverlayMountManager`) and `SessionImageMountManager` so all managed EROFS
/// consumers share one physical mount per verified digest.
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
    /// Active receipts keyed by `mount_id`.
    by_mount_id: HashMap<String, SessionImageMountReceipt>,
    /// Idempotency index: `(session_instance_id, request_id) -> mount_id`.
    by_request: HashMap<(String, String), String>,
    /// Alias uniqueness index: `(session_instance_id, alias) -> mount_id`.
    by_alias: HashMap<(String, String), String>,
}

/// Agent-owned manager for temporary manual and capability EROFS Image leases
/// and Session-scoped usage observation.
pub struct SessionImageMountManager {
    state_dir: PathBuf,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    erofs_cache: Option<Arc<ErofsCache>>,
    #[cfg(target_os = "linux")]
    mount_manager: Option<Arc<nession_erofs::mount_manager::MountManager>>,
    leases: Mutex<LeaseTable>,
}

impl SessionImageMountManager {
    #[cfg(target_os = "linux")]
    pub fn new(
        state_dir: PathBuf,
        erofs_cache: Option<Arc<ErofsCache>>,
        mount_manager: Option<Arc<nession_erofs::mount_manager::MountManager>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            state_dir,
            erofs_cache,
            mount_manager,
            leases: Mutex::new(LeaseTable::default()),
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn new(state_dir: PathBuf, erofs_cache: Option<Arc<ErofsCache>>) -> Arc<Self> {
        Arc::new(Self {
            state_dir,
            erofs_cache,
            leases: Mutex::new(LeaseTable::default()),
        })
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
        server_url: &str,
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
                server_url,
                auth_token,
            );
            mount_err(
                SessionImageMountErrorKind::Unsupported,
                "EROFS FUSE session mounts are only supported on Linux Agents",
            )
        }

        #[cfg(target_os = "linux")]
        {
            let Some(manager) = self.mount_manager.clone() else {
                return mount_err(
                    SessionImageMountErrorKind::Unsupported,
                    "shared EROFS mount manager is unavailable on this Agent (missing FUSE or image root)",
                );
            };
            let Some(cache) = self.erofs_cache.clone() else {
                return mount_err(
                    SessionImageMountErrorKind::Unavailable,
                    "Agent EROFS cache is unavailable",
                );
            };

            // 2. Resolve verified layer or composite via existing cache/grant path.
            let resolved =
                match erofs_cache::resolve_grant_image(&cache, grant, server_url, auth_token).await
                {
                    Ok(resolved) => resolved,
                    Err(error) => {
                        return mount_err(
                            SessionImageMountErrorKind::Failed,
                            format!("failed to prepare verified EROFS image: {error:#}"),
                        );
                    }
                };

            let mount_id = format!("mnt-{}", uuid::Uuid::new_v4());
            let consumer_id = format!("manual:{session_instance_id}:{mount_id}");

            // 3. Acquire physical mount off Tokio executor.
            let manager_for_acquire = Arc::clone(&manager);
            let consumer_for_acquire = consumer_id.clone();
            let resolved_for_acquire = resolved.clone();
            let acquired = tokio::task::spawn_blocking(move || {
                if let Some(comp) = resolved_for_acquire.composite {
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
                    let lease =
                        manager_for_acquire.acquire_composite(&composite, &consumer_for_acquire)?;
                    let info = extract_lease_info(&lease);
                    // Detach Drop so manager retains the consumer until explicit release_consumers.
                    std::mem::forget(lease);
                    Ok::<_, anyhow::Error>(info)
                } else {
                    let verified = nession_erofs::mount_manager::VerifiedImage::new(
                        resolved_for_acquire.layer_digest,
                        resolved_for_acquire.layer_path,
                    )?;
                    let lease = manager_for_acquire.acquire(&verified, &consumer_for_acquire)?;
                    let info = extract_lease_info(&lease);
                    std::mem::forget(lease);
                    Ok::<_, anyhow::Error>(info)
                }
            })
            .await;

            let (mount_digest, component_digests, generation, physical_path) = match acquired {
                Ok(Ok(info)) => info,
                Ok(Err(error)) => {
                    let msg = format!("{error:#}");
                    let kind = classify_mount_error(&msg);
                    return mount_err(kind, msg);
                }
                Err(join_err) => {
                    return mount_err(
                        SessionImageMountErrorKind::Failed,
                        format!("mount worker failed: {join_err}"),
                    );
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

        protected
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
        };
        let replay = mgr
            .mount_manual(
                "sess-a",
                "inst-a",
                "req-idem-1",
                "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                None,
                &dummy_grant,
                Some("tools"),
                "http://127.0.0.1:0",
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
