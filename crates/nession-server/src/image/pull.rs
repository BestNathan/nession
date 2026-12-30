//! Server-owned OCI Distribution Registry Pull (#4887).
//!
//! Imports already-built, Nession-compatible OCI/EROFS artifacts from approved
//! OCI registries (such as GHCR or another approved OCI registry) into the
//! Server's CAS and Catalog, making them visible in the canonical Image Library
//! and resolvable via ordinary Session grants.
//!
//! Design invariants:
//! - Reuses `nession_erofs::registry::{resolve_image_metadata, ingest_resolved, publish_verified_image}`.
//! - No `mkfs.erofs`, no Docker tar-layer extraction/conversion, no second catalog.
//! - Tag resolution happens once in `resolve`; `submit` transfers and publishes
//!   the exact pinned digest (explicit re-resolve required to adopt a moving tag).
//! - Fail-closed origin/credential policy: no arbitrary URL/SSRF, no userinfo in
//!   references, no secrets forwarded to browsers or Agents.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use nession_common::config::ImagePullConfig;
use nession_erofs::catalog::tag::TagExpectation;
use nession_erofs::oci::{Platform, MEDIA_TYPE_INDEX};
use nession_erofs::registry::{
    ingest_resolved, publish_verified_image, resolve_image_metadata, ImageReference, ImportScope,
    NoCredentials, RegistryAuthority, RegistryClient, RegistryConfig, RegistryCredential,
    RegistryCredentialProvider, RegistryError, RegistryImportAuthorizer, RegistryResult,
    ResolvedRegistryImage,
};
use nession_protocol::contracts::image::v1::{
    ImagePullErrorKind, ImagePullGetResponsePayload, ImagePullOperation, ImagePullPhase,
    ImagePullPolicySummary, ImagePullResolution, ImagePullResolvePayload,
    ImagePullResolveResponsePayload, ImagePullSubmitPayload, ImagePullSubmitResponsePayload,
};

use super::ImageManager;

const MAX_RESOLUTIONS: usize = 128;
const MAX_OPERATIONS: usize = 128;
const RESOLUTION_TTL_SECS: i64 = 900;

/// One Server-approved external OCI registry origin.
#[derive(Debug, Clone)]
pub struct ApprovedRegistryOrigin {
    /// Registry authority host (with optional `:port`), e.g. `"ghcr.io"`.
    pub authority: String,
    /// Optional repository prefix allowlist (e.g. `"bestnathan/"`). Empty allows
    /// any repository on this approved authority.
    pub repository_prefix: Option<String>,
    /// Whether plaintext HTTP is allowed (only for explicit local/staging test fixtures).
    pub allow_http: bool,
    /// Optional server-managed credential ref name -> credential.
    pub credential_ref: Option<String>,
    /// Optional bearer token or basic auth credential (never exposed to clients).
    pub credential: Option<RegistryCredential>,
}

impl ApprovedRegistryOrigin {
    /// Return a secret-free display string for logs, `--print-config`, and
    /// read-only policy inspection (#5790). Never exposes `credential`,
    /// `credential_ref`, or any embedded `userinfo@` in `authority`.
    pub fn redacted_display(&self) -> String {
        let clean_authority = self
            .authority
            .trim()
            .rsplit_once('@')
            .map_or(self.authority.trim(), |(_, host)| host);
        let scheme_prefix = if self.allow_http { "http://" } else { "" };
        match self
            .repository_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(prefix) => format!("{scheme_prefix}{clean_authority}/{prefix}"),
            None => format!("{scheme_prefix}{clean_authority}"),
        }
    }
}

/// Server-owned origin & credential policy for external OCI pulls.
#[derive(Debug, Clone, Default)]
pub struct RegistryOriginPolicy {
    origins: Vec<ApprovedRegistryOrigin>,
    /// Extra `host` or `host:port` redirect targets for cross-authority
    /// `GET`/`HEAD` blob CDN redirects (e.g. `pkg-containers.githubusercontent.com`
    /// for GHCR). Empty by default (fail-closed).
    redirect_hosts: Vec<String>,
}

impl RegistryOriginPolicy {
    /// Empty policy: fails closed with an actionable denial until approved
    /// origins are configured on the Server.
    pub fn empty() -> Self {
        Self {
            origins: Vec::new(),
            redirect_hosts: Vec::new(),
        }
    }

    pub fn with_origins(origins: Vec<ApprovedRegistryOrigin>) -> Self {
        Self {
            origins,
            redirect_hosts: Vec::new(),
        }
    }

    /// Attach explicit cross-authority `GET`/`HEAD` blob redirect hosts
    /// (`host` or `host:port`). Empty remains fail-closed.
    pub fn with_redirect_hosts(mut self, redirect_hosts: Vec<String>) -> Self {
        self.redirect_hosts = redirect_hosts;
        self
    }

    /// Build the effective policy from a validated [`ImagePullConfig`] (#5790).
    pub fn from_config(config: &ImagePullConfig) -> Self {
        let mut origins = Vec::new();
        for item in &config.origins {
            if let Some(origin) = parse_origin_entry(item) {
                origins.push(origin);
            }
        }
        let redirect_hosts = config
            .redirect_hosts
            .iter()
            .filter_map(|s| ImagePullConfig::redact_redirect_host_entry(s))
            .collect();
        Self {
            origins,
            redirect_hosts,
        }
    }

    /// Parse approved origins from `NESSION_IMAGE_PULL_ORIGINS` (comma-separated
    /// entries like `ghcr.io/bestnathan/` or `http://127.0.0.1:5000/`) and
    /// optional cross-authority blob CDN redirect hosts from
    /// `NESSION_IMAGE_PULL_REDIRECT_HOSTS` (comma-separated `host` or
    /// `host:port` entries; empty by default = fail-closed).
    pub fn from_env() -> Self {
        let mut config = ImagePullConfig::default();
        config.apply_env_overrides_with(|name| std::env::var(name).ok());
        Self::from_config(&config)
    }

    pub fn parse_env_value(raw: &str) -> Self {
        Self::parse_env_values(raw, None)
    }

    pub fn parse_env_values(origins_raw: &str, redirect_hosts_raw: Option<&str>) -> Self {
        let origins = ImagePullConfig::parse_csv_entries(origins_raw);
        let redirect_hosts = redirect_hosts_raw
            .map(Self::parse_redirect_hosts_env_value)
            .unwrap_or_default();
        Self::from_config(&ImagePullConfig {
            origins,
            redirect_hosts,
        })
    }

    pub fn parse_redirect_hosts_env_value(raw: &str) -> Vec<String> {
        ImagePullConfig::parse_csv_entries(raw)
    }

    /// Build a redacted, secret-free summary of this policy suitable for
    /// startup logs, `--print-config`, and read-only inspection (#5790).
    pub fn redacted_summary(&self) -> ImagePullPolicySummary {
        self.redacted_summary_with(|name| std::env::var(name).ok())
    }

    /// Testable half of [`Self::redacted_summary`].
    pub fn redacted_summary_with(
        &self,
        get: impl Fn(&str) -> Option<String>,
    ) -> ImagePullPolicySummary {
        let origins: Vec<String> = self
            .origins
            .iter()
            .map(ApprovedRegistryOrigin::redacted_display)
            .collect();
        let redirect_hosts: Vec<String> = self
            .redirect_hosts
            .iter()
            .filter_map(|entry| ImagePullConfig::redact_redirect_host_entry(entry))
            .collect();
        let (proxy_configured, https_proxy_configured, no_proxy_configured) =
            ImagePullConfig::detect_proxy_presence_from(get);
        ImagePullPolicySummary {
            enabled: !origins.is_empty(),
            origins,
            redirect_hosts,
            proxy_configured,
            https_proxy_configured,
            no_proxy_configured,
        }
    }

    pub fn redirect_hosts(&self) -> &[String] {
        &self.redirect_hosts
    }

    pub fn is_empty(&self) -> bool {
        self.origins.is_empty()
    }

    pub(super) fn match_origin(
        &self,
        authority: &RegistryAuthority,
        repository: &str,
        credential_ref: Option<&str>,
    ) -> Result<&ApprovedRegistryOrigin, (ImagePullErrorKind, String)> {
        if self.origins.is_empty() {
            return Err((
                ImagePullErrorKind::OriginDenied,
                "no authorized OCI pull origins are configured on this Server; configure approved registry origins before pulling".to_string(),
            ));
        }
        let host_key = authority.to_string();
        for origin in &self.origins {
            if !origin_matches_authority(origin, authority) {
                continue;
            }
            if let Some(prefix) = &origin.repository_prefix {
                if !repository_matches_prefix(repository, prefix) {
                    continue;
                }
            }
            if let Some(req_cred) = credential_ref.map(str::trim).filter(|s| !s.is_empty()) {
                if origin.credential_ref.as_deref() != Some(req_cred) {
                    continue;
                }
            }
            return Ok(origin);
        }
        Err((
            ImagePullErrorKind::OriginDenied,
            format!("registry origin '{host_key}/{repository}' is not authorized by Server policy"),
        ))
    }
}

fn parse_origin_entry(raw: &str) -> Option<ApprovedRegistryOrigin> {
    let item = raw.trim();
    if item.is_empty() {
        return None;
    }
    let without_frag = item.split_once('#').map_or(item, |(left, _)| left);
    let without_query = without_frag
        .split_once('?')
        .map_or(without_frag, |(left, _)| left);
    let (allow_http, rest) = if let Some(stripped) = without_query.strip_prefix("http://") {
        (true, stripped)
    } else if let Some(stripped) = without_query.strip_prefix("https://") {
        (false, stripped)
    } else {
        (false, without_query)
    };
    let (raw_authority, prefix) = match rest.split_once('/') {
        Some((host, p)) if !p.is_empty() => (host, Some(p.to_string())),
        Some((host, _)) => (host, None),
        None => (rest, None),
    };
    let authority = raw_authority
        .rsplit_once('@')
        .map_or(raw_authority, |(_, host)| host)
        .trim();
    if authority.is_empty() {
        return None;
    }
    Some(ApprovedRegistryOrigin {
        authority: authority.to_string(),
        repository_prefix: prefix,
        allow_http,
        credential_ref: None,
        credential: None,
    })
}

fn origin_matches_authority(
    origin: &ApprovedRegistryOrigin,
    authority: &RegistryAuthority,
) -> bool {
    if authority.scheme == "http" && !origin.allow_http {
        return false;
    }
    if authority.scheme != "https" && authority.scheme != "http" {
        return false;
    }
    let configured = origin.authority.trim();
    if configured.contains("://") {
        return configured.eq_ignore_ascii_case(&authority.to_string());
    }
    let default_port: u16 = if authority.scheme == "http" { 80 } else { 443 };
    let (host, port) = if let Some(rest) = configured.strip_prefix('[') {
        match rest.split_once(']') {
            Some((bracket_host, "")) => (bracket_host, default_port),
            Some((bracket_host, after)) => {
                match after.strip_prefix(':').and_then(|p| p.parse().ok()) {
                    Some(port) => (bracket_host, port),
                    None => return false,
                }
            }
            None => return false,
        }
    } else if let Some((h, p)) = configured.rsplit_once(':') {
        match p.parse::<u16>() {
            Ok(port) => (h, port),
            Err(_) => return false,
        }
    } else {
        (configured, default_port)
    };
    host.eq_ignore_ascii_case(&authority.host) && port == authority.port
}

fn repository_matches_prefix(repository: &str, prefix: &str) -> bool {
    if prefix.ends_with('/') {
        repository.starts_with(prefix)
    } else {
        repository == prefix
            || repository
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    }
}

pub(super) struct PolicyAuthorizer {
    pub(super) policy: RegistryOriginPolicy,
    pub(super) credential_ref: Option<String>,
}

impl RegistryImportAuthorizer for PolicyAuthorizer {
    fn authorize_import(&self, scope: &ImportScope<'_>) -> RegistryResult<()> {
        self.policy
            .match_origin(
                scope.authority,
                scope.repository,
                self.credential_ref.as_deref(),
            )
            .map(|_| ())
            .map_err(|(_, msg)| RegistryError::ImportDenied(msg))
    }
}

struct StaticCredentialProvider {
    credential: Option<RegistryCredential>,
}

impl RegistryCredentialProvider for StaticCredentialProvider {
    fn credential_for(
        &self,
        _authority: &RegistryAuthority,
        _repository: &str,
    ) -> Option<RegistryCredential> {
        self.credential.clone()
    }
}

/// Immutable origin provenance recorded when an image is imported via Pull.
#[derive(Debug, Clone)]
pub struct PullProvenance {
    pub origin_ref: String,
    pub source_digest: String,
}

#[derive(Clone)]
struct StoredResolution {
    resolution: ImagePullResolution,
    resolved: ResolvedRegistryImage,
    remote_repository: String,
    client_config: RegistryConfig,
    credential: Option<RegistryCredential>,
    created_at: i64,
}

#[derive(Default)]
struct PullState {
    resolutions: HashMap<String, StoredResolution>,
    resolution_order: VecDeque<String>,
    operations: HashMap<String, ImagePullOperation>,
    operation_order: VecDeque<String>,
    request_index: HashMap<String, String>,
    provenance: HashMap<String, PullProvenance>,
}

/// Bounded in-memory manager for OCI Registry Pull resolve/submit/get.
pub struct ImagePullManager {
    policy: Mutex<RegistryOriginPolicy>,
    state: Mutex<PullState>,
}

impl ImagePullManager {
    pub fn new(policy: RegistryOriginPolicy) -> Arc<Self> {
        Arc::new(Self {
            policy: Mutex::new(policy),
            state: Mutex::new(PullState::default()),
        })
    }

    pub fn from_env() -> Arc<Self> {
        Self::new(RegistryOriginPolicy::from_env())
    }

    /// Replace the origin policy (test-harness helper used by unit and
    /// integration tests; never exposed as a remote/runtime hot-reload or
    /// write API per #5790 decision `2=A`).
    pub fn set_policy(&self, policy: RegistryOriginPolicy) {
        *lock(&self.policy) = policy;
    }

    /// Read-only redacted summary of the effective OCI pull policy (#5790).
    pub fn policy_summary(&self) -> ImagePullPolicySummary {
        lock(&self.policy).redacted_summary()
    }

    /// Testable half of [`Self::policy_summary`].
    pub fn policy_summary_with(
        &self,
        get: impl Fn(&str) -> Option<String>,
    ) -> ImagePullPolicySummary {
        lock(&self.policy).redacted_summary_with(get)
    }

    /// Look up recorded origin provenance for a catalog manifest digest.
    pub fn provenance_for(&self, manifest_digest: &str) -> Option<PullProvenance> {
        lock(&self.state).provenance.get(manifest_digest).cloned()
    }

    /// `server.image.pull.resolve`: validate reference, platform, and origin
    /// policy, fetch & validate OCI/EROFS metadata without downloading the
    /// layer, and return a pinned `resolution_id`.
    pub async fn resolve(
        &self,
        manager: &ImageManager,
        payload: &ImagePullResolvePayload,
    ) -> ImagePullResolveResponsePayload {
        let raw_ref = payload.reference.trim();
        if raw_ref.is_empty() {
            return resolve_err(
                ImagePullErrorKind::InvalidReference,
                "OCI image reference is required",
            );
        }
        // Reject userinfo or scheme injection (no arbitrary URLs / SSRF).
        if raw_ref.contains("://") || raw_ref.contains('@') && !raw_ref.contains("@sha256:") {
            return resolve_err(
                ImagePullErrorKind::InvalidReference,
                "reference must be `<registry>/<repository>:<tag>` or `<registry>/<repository>@sha256:<hex>` without URL scheme or userinfo",
            );
        }
        if let Some((before_at, _)) = raw_ref.split_once('@') {
            if before_at.contains('@') || before_at.contains(':') && !before_at.contains('/') {
                return resolve_err(
                    ImagePullErrorKind::InvalidReference,
                    "userinfo is not permitted in OCI image references",
                );
            }
        }

        let parsed = match ImageReference::parse(raw_ref) {
            Ok(r) => r,
            Err(error) => {
                return resolve_err(
                    ImagePullErrorKind::InvalidReference,
                    format!("invalid OCI reference: {error}"),
                );
            }
        };

        let platform = match parse_platform(&payload.platform) {
            Ok(p) => p,
            Err(msg) => return resolve_err(ImagePullErrorKind::UnsupportedPlatform, msg),
        };
        if !platform.supports_erofs() {
            return resolve_err(
                ImagePullErrorKind::UnsupportedPlatform,
                format!(
                    "platform '{}/{}' is not supported for EROFS images (linux required)",
                    platform.os, platform.architecture
                ),
            );
        }

        let mut client_config = match RegistryConfig::new(&parsed.registry) {
            Ok(c) => c,
            Err(error) => {
                let (kind, msg) = classify_registry_error(&error);
                return resolve_err(kind, msg);
            }
        };
        let probe_client = match RegistryClient::new(client_config.clone(), Arc::new(NoCredentials))
        {
            Ok(c) => c,
            Err(error) => {
                let (kind, msg) = classify_registry_error(&error);
                return resolve_err(kind, msg);
            }
        };
        let authority = probe_client.authority().clone();

        let policy = lock(&self.policy).clone();
        let origin = match policy.match_origin(
            &authority,
            &parsed.repository,
            payload.credential_ref.as_deref(),
        ) {
            Ok(o) => o.clone(),
            Err((kind, msg)) => return resolve_err(kind, msg),
        };
        if client_config.base_url.scheme() == "http" && !origin.allow_http {
            return resolve_err(
                ImagePullErrorKind::OriginDenied,
                format!("plaintext HTTP is not permitted for registry origin '{authority}'"),
            );
        }
        client_config.allowed_redirect_hosts = policy.redirect_hosts().to_vec();

        let suggested_repository = payload
            .local_repository
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| parsed.repository.clone());
        let suggested_tag = payload
            .local_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| match &parsed.reference {
                nession_erofs::registry::RemoteReference::Tag(t) => t.clone(),
                nession_erofs::registry::RemoteReference::Digest(d) => {
                    let short = d.strip_prefix("sha256:").unwrap_or(d);
                    format!("sha256-{}", &short[..short.len().min(12)])
                }
            });

        let cred_provider: Arc<dyn RegistryCredentialProvider> = match origin.credential.clone() {
            Some(cred) => Arc::new(StaticCredentialProvider {
                credential: Some(cred),
            }),
            None => Arc::new(NoCredentials),
        };
        let client = match RegistryClient::new(client_config.clone(), cred_provider) {
            Ok(c) => c,
            Err(error) => {
                let (kind, msg) = classify_registry_error(&error);
                return resolve_err(kind, msg);
            }
        };

        let authorizer = PolicyAuthorizer {
            policy,
            credential_ref: payload.credential_ref.clone(),
        };

        let resolved = match resolve_image_metadata(
            &client,
            Some(manager.blob_store()),
            &parsed.repository,
            &parsed.reference,
            &platform,
            &authorizer,
            &suggested_repository,
            &suggested_tag,
        )
        .await
        {
            Ok(r) => r,
            Err(error) => {
                let (kind, msg) = classify_registry_error(&error);
                return resolve_err(kind, msg);
            }
        };

        let already_present = manager
            .blob_store()
            .contains(resolved.manifest_digest())
            .unwrap_or(false)
            && manager
                .blob_store()
                .contains(resolved.layer_digest())
                .unwrap_or(false);

        let existing_tag_digest = manager
            .tag_current(&suggested_repository, &suggested_tag)
            .await;

        let image_kind = if resolved.source_media_type == MEDIA_TYPE_INDEX {
            "oci-index-child-erofs".to_string()
        } else {
            "oci-manifest-erofs".to_string()
        };

        let resolution_id = format!("res-{}", uuid::Uuid::new_v4());
        let resolution = ImagePullResolution {
            resolution_id: resolution_id.clone(),
            reference: raw_ref.to_string(),
            source_registry: authority.to_string(),
            source_repository: parsed.repository.clone(),
            source_digest: resolved.source_digest.clone(),
            source_media_type: resolved.source_media_type.clone(),
            selected_manifest_digest: resolved.manifest_digest().to_string(),
            config_digest: resolved.config_digest().to_string(),
            layer_digest: resolved.layer_digest().to_string(),
            image_kind,
            platform: format_platform(&resolved.platform),
            layer_size: resolved.layer_size(),
            already_present,
            suggested_repository,
            suggested_tag,
            existing_tag_digest,
        };

        {
            let mut guard = lock(&self.state);
            prune_resolutions(&mut guard, now_unix_secs());
            guard.resolutions.insert(
                resolution_id.clone(),
                StoredResolution {
                    resolution: resolution.clone(),
                    resolved,
                    remote_repository: parsed.repository,
                    client_config,
                    credential: origin.credential,
                    created_at: now_unix_secs(),
                },
            );
            guard.resolution_order.push_back(resolution_id);
        }

        ImagePullResolveResponsePayload {
            success: true,
            resolution: Some(resolution),
            error: None,
            error_kind: None,
        }
    }

    /// `server.image.pull.submit`: submit an idempotent pull for a pinned
    /// `resolution_id`, verifying CAS `TagExpectation` and downloading/publishing
    /// into the Server CAS & Catalog.
    pub async fn submit(
        self: &Arc<Self>,
        manager: Arc<ImageManager>,
        payload: &ImagePullSubmitPayload,
    ) -> ImagePullSubmitResponsePayload {
        let request_id = payload.request_id.trim();
        if request_id.is_empty() {
            return submit_err(
                ImagePullErrorKind::InvalidReference,
                "request_id is required",
                None,
            );
        }

        // 1. Idempotent replay by request_id.
        {
            let guard = lock(&self.state);
            if let Some(op_id) = guard.request_index.get(request_id) {
                if let Some(op) = guard.operations.get(op_id) {
                    return ImagePullSubmitResponsePayload {
                        success: true,
                        operation_id: Some(op.operation_id.clone()),
                        operation: Some(op.clone()),
                        current_tag_digest: None,
                        error: None,
                        error_kind: None,
                    };
                }
            }
        }

        // 2. Validate local repository and tag.
        let local_repo = payload.local_repository.trim();
        let local_tag = payload.local_tag.trim();
        if let Err(e) = nession_erofs::catalog::validate_repository_name(local_repo) {
            return submit_err(
                ImagePullErrorKind::InvalidReference,
                format!("invalid local_repository: {e:#}"),
                None,
            );
        }
        if let Err(e) = nession_erofs::catalog::tag::validate_tag(local_tag) {
            return submit_err(
                ImagePullErrorKind::InvalidReference,
                format!("invalid local_tag: {e:#}"),
                None,
            );
        }

        // 3. Look up pinned resolution.
        let stored = {
            let mut guard = lock(&self.state);
            prune_resolutions(&mut guard, now_unix_secs());
            guard.resolutions.get(payload.resolution_id.trim()).cloned()
        };
        let Some(stored) = stored else {
            return submit_err(
                ImagePullErrorKind::NotFound,
                "pull resolution not found or expired; resolve the reference again",
                None,
            );
        };

        // 4. Pre-check TagExpectation CAS before starting transfer.
        let current_tag = manager.tag_current(local_repo, local_tag).await;
        let expectation = match payload
            .expected_tag_digest
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(expected) => {
                if current_tag.as_deref() != Some(expected) {
                    return submit_err(
                        ImagePullErrorKind::Conflict,
                        format!(
                            "local tag '{local_repo}:{local_tag}' does not match expected digest"
                        ),
                        current_tag,
                    );
                }
                TagExpectation::Exact(expected.to_string())
            }
            None => {
                if let Some(existing) = current_tag {
                    if existing != stored.resolution.selected_manifest_digest {
                        return submit_err(
                            ImagePullErrorKind::Conflict,
                            format!(
                                "local tag '{local_repo}:{local_tag}' already points to {existing}; confirm replacement with expected_tag_digest"
                            ),
                            Some(existing),
                        );
                    }
                    TagExpectation::Exact(existing)
                } else {
                    TagExpectation::Absent
                }
            }
        };

        // 5. Create bounded operation record.
        let operation_id = format!("pull-{}", uuid::Uuid::new_v4());
        let initial_op = ImagePullOperation {
            operation_id: operation_id.clone(),
            request_id: request_id.to_string(),
            resolution_id: stored.resolution.resolution_id.clone(),
            reference: stored.resolution.reference.clone(),
            local_repository: local_repo.to_string(),
            local_tag: local_tag.to_string(),
            phase: ImagePullPhase::Downloading,
            bytes_downloaded: 0,
            total_bytes: Some(stored.resolution.layer_size),
            source_digest: stored.resolution.source_digest.clone(),
            manifest_digest: Some(stored.resolution.selected_manifest_digest.clone()),
            config_digest: Some(stored.resolution.config_digest.clone()),
            layer_digest: Some(stored.resolution.layer_digest.clone()),
            platform: stored.resolution.platform.clone(),
            already_present: stored.resolution.already_present,
            updated_at: now_unix_secs(),
            error: None,
            error_kind: None,
        };

        {
            let mut guard = lock(&self.state);
            while guard.operation_order.len() >= MAX_OPERATIONS {
                if let Some(oldest) = guard.operation_order.pop_front() {
                    if let Some(removed) = guard.operations.remove(&oldest) {
                        guard.request_index.remove(&removed.request_id);
                    }
                }
            }
            guard
                .request_index
                .insert(request_id.to_string(), operation_id.clone());
            guard
                .operations
                .insert(operation_id.clone(), initial_op.clone());
            guard.operation_order.push_back(operation_id.clone());
        }

        // 6. Execute pinned ingest + CAS catalog publication asynchronously.
        let this = Arc::clone(self);
        let op_id_task = operation_id.clone();
        let local_repo_owned = local_repo.to_string();
        let local_tag_owned = local_tag.to_string();
        let workers = manager.workers.clone();
        workers.spawn(async move {
            this.execute_pull(
                manager,
                &op_id_task,
                stored,
                local_repo_owned,
                local_tag_owned,
                expectation,
            )
            .await;
        });

        ImagePullSubmitResponsePayload {
            success: true,
            operation_id: Some(operation_id),
            operation: Some(initial_op),
            current_tag_digest: None,
            error: None,
            error_kind: None,
        }
    }

    /// `server.image.pull.get`: return bounded progress/outcome of an operation.
    pub fn get(&self, operation_id: &str) -> ImagePullGetResponsePayload {
        let guard = lock(&self.state);
        match guard.operations.get(operation_id.trim()) {
            Some(op) => ImagePullGetResponsePayload {
                success: true,
                operation: Some(op.clone()),
                error: None,
                error_kind: None,
            },
            None => ImagePullGetResponsePayload {
                success: false,
                operation: None,
                error: Some(format!("pull operation '{operation_id}' not found")),
                error_kind: Some(ImagePullErrorKind::NotFound),
            },
        }
    }

    async fn execute_pull(
        &self,
        manager: Arc<ImageManager>,
        operation_id: &str,
        stored: StoredResolution,
        local_repository: String,
        local_tag: String,
        expectation: TagExpectation,
    ) {
        let cred_provider: Arc<dyn RegistryCredentialProvider> = match stored.credential {
            Some(cred) => Arc::new(StaticCredentialProvider {
                credential: Some(cred),
            }),
            None => Arc::new(NoCredentials),
        };
        let client = match RegistryClient::new(stored.client_config, cred_provider) {
            Ok(c) => c,
            Err(error) => {
                let (kind, msg) = classify_registry_error(&error);
                self.mark_failed(operation_id, kind, msg);
                return;
            }
        };

        let verified = match ingest_resolved(
            &client,
            manager.blob_store(),
            &stored.remote_repository,
            &stored.resolved,
        )
        .await
        {
            Ok(v) => v,
            Err(error) => {
                let (kind, msg) = classify_registry_error(&error);
                self.mark_failed(operation_id, kind, msg);
                return;
            }
        };

        self.update_op(operation_id, |op| {
            op.phase = ImagePullPhase::Publishing;
            op.bytes_downloaded = stored.resolution.layer_size;
        });

        let outcome = match publish_verified_image(
            manager.catalog_connection(),
            manager.blob_store(),
            verified,
            &local_repository,
            &local_tag,
            expectation,
            now_unix_secs(),
        )
        .await
        {
            Ok(o) => o,
            Err(error) => {
                let (kind, msg) = classify_registry_error(&error);
                self.mark_failed(operation_id, kind, msg);
                return;
            }
        };

        {
            let mut guard = lock(&self.state);
            guard.provenance.insert(
                outcome.manifest_digest.clone(),
                PullProvenance {
                    origin_ref: stored.resolution.reference.clone(),
                    source_digest: outcome.source_digest.clone(),
                },
            );
        }

        self.update_op(operation_id, |op| {
            op.phase = ImagePullPhase::Ready;
            op.bytes_downloaded = stored.resolution.layer_size;
            op.manifest_digest = Some(outcome.manifest_digest);
            op.config_digest = Some(outcome.config_digest);
            op.layer_digest = Some(outcome.layer_digest);
            op.error = None;
            op.error_kind = None;
        });
    }

    fn update_op(&self, operation_id: &str, f: impl FnOnce(&mut ImagePullOperation)) {
        let mut guard = lock(&self.state);
        if let Some(op) = guard.operations.get_mut(operation_id) {
            f(op);
            op.updated_at = now_unix_secs();
        }
    }

    fn mark_failed(&self, operation_id: &str, kind: ImagePullErrorKind, msg: String) {
        self.update_op(operation_id, |op| {
            // If publication already committed Ready, never roll back or overwrite Ready.
            if op.phase == ImagePullPhase::Ready {
                return;
            }
            op.phase = ImagePullPhase::Failed;
            op.error = Some(msg);
            op.error_kind = Some(kind);
        });
    }
}

fn parse_platform(raw: &str) -> Result<Platform, String> {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.split('/').collect();
    let (os, arch, variant) = match parts.as_slice() {
        [os, arch] if !os.is_empty() && !arch.is_empty() => (*os, *arch, None),
        [os, arch, variant] if !os.is_empty() && !arch.is_empty() && !variant.is_empty() => {
            (*os, *arch, Some((*variant).to_string()))
        }
        _ => {
            return Err(format!(
                "invalid platform '{trimmed}': expected `linux/<arch>` (e.g. `linux/amd64`, `linux/arm64`)"
            ));
        }
    };
    let os_features = if os == "linux" {
        Some(vec!["erofs".to_string()])
    } else {
        None
    };
    Ok(Platform {
        os: os.to_string(),
        architecture: arch.to_string(),
        variant,
        os_version: None,
        os_features,
        features: None,
        extra: Default::default(),
    })
}

fn format_platform(p: &Platform) -> String {
    match &p.variant {
        Some(v) => format!("{}/{}/{}", p.os, p.architecture, v),
        None => format!("{}/{}", p.os, p.architecture),
    }
}

fn classify_registry_error(error: &RegistryError) -> (ImagePullErrorKind, String) {
    let kind = match error {
        RegistryError::InvalidReference(_) | RegistryError::InvalidEndpoint(_) => {
            ImagePullErrorKind::InvalidReference
        }
        RegistryError::UnsupportedPlatform(_) => ImagePullErrorKind::UnsupportedPlatform,
        RegistryError::MalformedManifest(_)
        | RegistryError::MalformedConfig(_)
        | RegistryError::MalformedIndex(_)
        | RegistryError::MediaTypeMismatch { .. } => ImagePullErrorKind::UnsupportedFormat,
        RegistryError::ImportDenied(_) | RegistryError::AuthHostRefused(_) => {
            ImagePullErrorKind::OriginDenied
        }
        RegistryError::Unauthorized(_)
        | RegistryError::Forbidden(_)
        | RegistryError::AuthChallenge(_)
        | RegistryError::AuthDenied(_) => ImagePullErrorKind::Unauthorized,
        RegistryError::NotFound(_) => ImagePullErrorKind::NotFound,
        RegistryError::DigestMismatch { .. } | RegistryError::SizeMismatch { .. } => {
            ImagePullErrorKind::DigestMismatch
        }
        RegistryError::Local(msg) if msg.to_ascii_lowercase().contains("conflict") => {
            ImagePullErrorKind::Conflict
        }
        RegistryError::Transport { .. }
        | RegistryError::TransferInterrupted(_)
        | RegistryError::RedirectRefused { .. }
        | RegistryError::TooManyRedirects(_)
        | RegistryError::ResponseTooLarge { .. }
        | RegistryError::MalformedResponse(_) => ImagePullErrorKind::Unavailable,
        _ => ImagePullErrorKind::Failed,
    };
    // RegistryError never carries secrets/tokens; surface its safe display.
    (kind, error.to_string())
}

fn resolve_err(
    kind: ImagePullErrorKind,
    msg: impl Into<String>,
) -> ImagePullResolveResponsePayload {
    ImagePullResolveResponsePayload {
        success: false,
        resolution: None,
        error: Some(msg.into()),
        error_kind: Some(kind),
    }
}

fn submit_err(
    kind: ImagePullErrorKind,
    msg: impl Into<String>,
    current_tag_digest: Option<String>,
) -> ImagePullSubmitResponsePayload {
    ImagePullSubmitResponsePayload {
        success: false,
        operation_id: None,
        operation: None,
        current_tag_digest,
        error: Some(msg.into()),
        error_kind: Some(kind),
    }
}

fn prune_resolutions(state: &mut PullState, now: i64) {
    while let Some(front) = state.resolution_order.front() {
        let expired = state
            .resolutions
            .get(front)
            .map(|r| now.saturating_sub(r.created_at) > RESOLUTION_TTL_SECS)
            .unwrap_or(true);
        if expired || state.resolution_order.len() >= MAX_RESOLUTIONS {
            if let Some(id) = state.resolution_order.pop_front() {
                state.resolutions.remove(&id);
            }
        } else {
            break;
        }
    }
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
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

    #[tokio::test]
    async fn empty_origin_policy_fails_closed_before_network() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            crate::db::Database::new(dir.path().join("server.db").to_str().unwrap())
                .await
                .unwrap(),
        );
        let manager = ImageManager::unavailable(db, dir.path().join("blobs")).unwrap();
        let pull = ImagePullManager::new(RegistryOriginPolicy::empty());
        let res = pull
            .resolve(
                &manager,
                &ImagePullResolvePayload {
                    reference: "ghcr.io/bestnathan/nession-toolchain:gh-2.105.0".to_string(),
                    platform: "linux/amd64".to_string(),
                    credential_ref: None,
                    local_repository: None,
                    local_tag: None,
                },
            )
            .await;
        assert!(!res.success);
        assert_eq!(res.error_kind, Some(ImagePullErrorKind::OriginDenied));
    }

    #[tokio::test]
    async fn resolve_rejects_url_scheme_userinfo_and_non_linux_platform() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            crate::db::Database::new(dir.path().join("server.db").to_str().unwrap())
                .await
                .unwrap(),
        );
        let manager = ImageManager::unavailable(db, dir.path().join("blobs")).unwrap();
        let pull = ImagePullManager::new(RegistryOriginPolicy::empty());

        let scheme_res = pull
            .resolve(
                &manager,
                &ImagePullResolvePayload {
                    reference: "https://ghcr.io/bestnathan/tool:v1".to_string(),
                    platform: "linux/amd64".to_string(),
                    credential_ref: None,
                    local_repository: None,
                    local_tag: None,
                },
            )
            .await;
        assert!(!scheme_res.success);
        assert_eq!(
            scheme_res.error_kind,
            Some(ImagePullErrorKind::InvalidReference)
        );

        let darwin_res = pull
            .resolve(
                &manager,
                &ImagePullResolvePayload {
                    reference: "ghcr.io/bestnathan/tool:v1".to_string(),
                    platform: "darwin/arm64".to_string(),
                    credential_ref: None,
                    local_repository: None,
                    local_tag: None,
                },
            )
            .await;
        assert!(!darwin_res.success);
        assert_eq!(
            darwin_res.error_kind,
            Some(ImagePullErrorKind::UnsupportedPlatform)
        );
    }

    #[test]
    fn get_unknown_operation_returns_not_found() {
        let pull = ImagePullManager::new(RegistryOriginPolicy::empty());
        let res = pull.get("pull-nonexistent");
        assert!(!res.success);
        assert_eq!(res.error_kind, Some(ImagePullErrorKind::NotFound));
    }

    #[test]
    fn env_origin_policy_matches_canonical_https_authority_and_fences_prefix() {
        let policy = RegistryOriginPolicy::parse_env_value(
            "ghcr.io/bestnathan/nession-toolchain, http://127.0.0.1:5000/team/",
        );
        let ghcr_https = RegistryAuthority {
            scheme: "https".to_string(),
            host: "ghcr.io".to_string(),
            port: 443,
        };
        assert!(policy
            .match_origin(&ghcr_https, "bestnathan/nession-toolchain", None)
            .is_ok());
        // Sibling repository sharing string prefix must be rejected.
        assert!(policy
            .match_origin(&ghcr_https, "bestnathan/nession-toolchain-evil", None)
            .is_err());
        assert!(policy
            .match_origin(&ghcr_https, "bestnathan/nession", None)
            .is_err());
        // Plaintext HTTP must be denied when allow_http is false.
        let ghcr_http = RegistryAuthority {
            scheme: "http".to_string(),
            host: "ghcr.io".to_string(),
            port: 80,
        };
        assert!(policy
            .match_origin(&ghcr_http, "bestnathan/nession-toolchain", None)
            .is_err());
        // Non-default port must not match omitted port.
        let ghcr_alt_port = RegistryAuthority {
            scheme: "https".to_string(),
            host: "ghcr.io".to_string(),
            port: 444,
        };
        assert!(policy
            .match_origin(&ghcr_alt_port, "bestnathan/nession-toolchain", None)
            .is_err());
        // Explicit http://host:port/prefix/ allowlist matches exact port and namespace.
        let local_http = RegistryAuthority {
            scheme: "http".to_string(),
            host: "127.0.0.1".to_string(),
            port: 5000,
        };
        assert!(policy.match_origin(&local_http, "team/tool", None).is_ok());
        assert!(policy
            .match_origin(&local_http, "other/tool", None)
            .is_err());
    }

    #[test]
    fn env_redirect_hosts_parse_trims_and_defaults_empty() {
        let empty = RegistryOriginPolicy::parse_env_value("ghcr.io/bestnathan/nession-toolchain");
        assert!(empty.redirect_hosts().is_empty());

        let with_cdn = RegistryOriginPolicy::parse_env_values(
            "ghcr.io/bestnathan/nession-toolchain",
            Some(" pkg-containers.githubusercontent.com , , cdn.example.com:443 "),
        );
        assert_eq!(
            with_cdn.redirect_hosts(),
            &[
                "pkg-containers.githubusercontent.com".to_string(),
                "cdn.example.com:443".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn resolve_cross_host_blob_redirect_honors_allowlist_and_strips_authorization() {
        use axum::http::{header, HeaderMap, StatusCode};
        use axum::response::IntoResponse;
        use axum::routing::get;
        use axum::Router;
        use nession_erofs::digest::digest_of_bytes;
        use nession_erofs::oci::{MEDIA_TYPE_CONFIG, MEDIA_TYPE_EROFS, MEDIA_TYPE_MANIFEST};
        use std::sync::atomic::{AtomicBool, Ordering};

        let layer_digest =
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string();
        let config_json = serde_json::json!({
            "architecture": "amd64",
            "os": "linux",
            "os.features": ["erofs"],
            "rootfs": {
                "type": "layers",
                "diff_ids": [layer_digest]
            },
            "config": {}
        })
        .to_string()
        .into_bytes();
        let config_digest = digest_of_bytes(&config_json);
        let manifest_json = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": MEDIA_TYPE_MANIFEST,
            "config": {
                "mediaType": MEDIA_TYPE_CONFIG,
                "digest": config_digest,
                "size": config_json.len()
            },
            "layers": [{
                "mediaType": MEDIA_TYPE_EROFS,
                "digest": layer_digest,
                "size": 4096
            }]
        })
        .to_string()
        .into_bytes();
        let manifest_digest = digest_of_bytes(&manifest_json);

        // 1. Start mock cross-host blob CDN server on its own loopback port.
        let cdn_saw_auth = Arc::new(AtomicBool::new(false));
        let cdn_saw_auth_clone = cdn_saw_auth.clone();
        let cdn_config_bytes = config_json.clone();
        let cdn_app = Router::new().route(
            "/cdn/config",
            get(move |headers: HeaderMap| {
                let saw_auth = cdn_saw_auth_clone.clone();
                let body = cdn_config_bytes.clone();
                async move {
                    if headers.contains_key(header::AUTHORIZATION) {
                        saw_auth.store(true, Ordering::SeqCst);
                    }
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, MEDIA_TYPE_CONFIG)],
                        body,
                    )
                }
            }),
        );
        let cdn_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cdn_addr = cdn_listener.local_addr().unwrap();
        let cdn_handle = tokio::spawn(async move {
            let _ = axum::serve(cdn_listener, cdn_app).await;
        });

        // 2. Start mock origin registry that redirects config blob GET to the CDN.
        let origin_saw_auth = Arc::new(AtomicBool::new(false));
        let origin_saw_auth_clone = origin_saw_auth.clone();
        let redirect_url = format!("http://{cdn_addr}/cdn/config");
        let manifest_bytes = manifest_json.clone();
        let manifest_digest_hdr = manifest_digest.clone();
        let blob_path = format!("/v2/team/tool/blobs/{config_digest}");
        let reg_app = Router::new()
            .route(
                "/v2/team/tool/manifests/v1",
                get(move |headers: HeaderMap| {
                    let saw_auth = origin_saw_auth_clone.clone();
                    let body = manifest_bytes.clone();
                    let digest = manifest_digest_hdr.clone();
                    async move {
                        if !headers.contains_key(header::AUTHORIZATION) {
                            return (
                                StatusCode::UNAUTHORIZED,
                                [(header::WWW_AUTHENTICATE, "Basic realm=\"test\"".to_string())],
                                Vec::new(),
                            )
                                .into_response();
                        }
                        saw_auth.store(true, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            [
                                (header::CONTENT_TYPE, MEDIA_TYPE_MANIFEST.to_string()),
                                (
                                    header::HeaderName::from_static("docker-content-digest"),
                                    digest,
                                ),
                            ],
                            body,
                        )
                            .into_response()
                    }
                }),
            )
            .route(
                &blob_path,
                get(move || {
                    let loc = redirect_url.clone();
                    async move {
                        (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, loc)]).into_response()
                    }
                }),
            );
        let reg_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let reg_addr = reg_listener.local_addr().unwrap();
        let reg_handle = tokio::spawn(async move {
            let _ = axum::serve(reg_listener, reg_app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            crate::db::Database::new(dir.path().join("server.db").to_str().unwrap())
                .await
                .unwrap(),
        );
        let manager = ImageManager::unavailable(db, dir.path().join("blobs")).unwrap();
        let base_origin = || ApprovedRegistryOrigin {
            authority: reg_addr.to_string(),
            repository_prefix: Some("team/".to_string()),
            allow_http: true,
            credential_ref: None,
            credential: Some(RegistryCredential::new("registry-user", "registry-secret").unwrap()),
        };
        let payload = ImagePullResolvePayload {
            reference: format!("{reg_addr}/team/tool:v1"),
            platform: "linux/amd64".to_string(),
            credential_ref: None,
            local_repository: None,
            local_tag: None,
        };

        // Case A: fail-closed when redirect_hosts is empty.
        let pull_empty =
            ImagePullManager::new(RegistryOriginPolicy::with_origins(vec![base_origin()]));
        let denied_empty = pull_empty.resolve(&manager, &payload).await;
        assert!(!denied_empty.success);
        assert!(
            denied_empty
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("was refused"),
            "expected redirect refusal, got: {:?}",
            denied_empty.error
        );

        // Case B: fail-closed when redirect_hosts lists a different host.
        let pull_other = ImagePullManager::new(
            RegistryOriginPolicy::with_origins(vec![base_origin()])
                .with_redirect_hosts(vec!["127.0.0.1:1".to_string()]),
        );
        let denied_other = pull_other.resolve(&manager, &payload).await;
        assert!(!denied_other.success);
        assert!(
            denied_other
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("was refused"),
            "expected unlisted redirect refusal, got: {:?}",
            denied_other.error
        );

        // Case C: fail-closed when redirect_hosts contains an invalid entry (scheme/wildcard).
        let pull_invalid = ImagePullManager::new(
            RegistryOriginPolicy::with_origins(vec![base_origin()]).with_redirect_hosts(vec![
                "https://pkg-containers.githubusercontent.com".to_string(),
            ]),
        );
        let denied_invalid = pull_invalid.resolve(&manager, &payload).await;
        assert!(!denied_invalid.success);

        // Case D: succeeds when exact CDN host:port is allowlisted, without leaking Authorization.
        let pull_allowed = ImagePullManager::new(
            RegistryOriginPolicy::with_origins(vec![base_origin()])
                .with_redirect_hosts(vec![cdn_addr.to_string()]),
        );
        let ok = pull_allowed.resolve(&manager, &payload).await;
        assert!(ok.success, "expected resolve success, got: {:?}", ok.error);
        let resolution = ok.resolution.expect("resolution");
        assert_eq!(resolution.config_digest, config_digest);
        assert_eq!(resolution.layer_digest, layer_digest);
        assert!(
            origin_saw_auth.load(Ordering::SeqCst),
            "origin registry should have received Authorization"
        );
        assert!(
            !cdn_saw_auth.load(Ordering::SeqCst),
            "Authorization header must NEVER be forwarded to cross-host blob CDN"
        );

        cdn_handle.abort();
        reg_handle.abort();
    }

    #[tokio::test]
    async fn from_config_empty_fails_closed_before_network() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            crate::db::Database::new(dir.path().join("server.db").to_str().unwrap())
                .await
                .unwrap(),
        );
        let manager = ImageManager::unavailable(db, dir.path().join("blobs")).unwrap();
        let policy = RegistryOriginPolicy::from_config(&ImagePullConfig::default());
        assert!(policy.is_empty());
        let pull = ImagePullManager::new(policy);
        let res = pull
            .resolve(
                &manager,
                &ImagePullResolvePayload {
                    reference: "ghcr.io/bestnathan/nession-toolchain:gh-2.105.0".to_string(),
                    platform: "linux/amd64".to_string(),
                    credential_ref: None,
                    local_repository: None,
                    local_tag: None,
                },
            )
            .await;
        assert!(!res.success);
        assert_eq!(res.error_kind, Some(ImagePullErrorKind::OriginDenied));
    }

    #[test]
    fn policy_summary_redacts_credentials_userinfo_and_proxy_values() {
        let policy = RegistryOriginPolicy::with_origins(vec![
            ApprovedRegistryOrigin {
                authority: "alice:secret@ghcr.io".to_string(),
                repository_prefix: Some("bestnathan/".to_string()),
                allow_http: false,
                credential_ref: Some("ghcr-pat".to_string()),
                credential: Some(RegistryCredential::new("cred-user", "cred-secret").unwrap()),
            },
            ApprovedRegistryOrigin {
                authority: "registry.local:5000".to_string(),
                repository_prefix: Some("team/".to_string()),
                allow_http: true,
                credential_ref: None,
                credential: None,
            },
        ])
        .with_redirect_hosts(vec!["pkg-containers.githubusercontent.com".to_string()]);

        let pull = ImagePullManager::new(policy);
        let summary = pull.policy_summary_with(|name| match name {
            "HTTPS_PROXY" => Some("http://proxy-user:proxy-secret@192.168.2.98:7895".to_string()),
            "NO_PROXY" => Some("localhost,127.0.0.1".to_string()),
            _ => None,
        });

        assert!(summary.enabled);
        assert_eq!(
            summary.origins,
            vec![
                "ghcr.io/bestnathan/".to_string(),
                "http://registry.local:5000/team/".to_string(),
            ]
        );
        assert_eq!(
            summary.redirect_hosts,
            vec!["pkg-containers.githubusercontent.com".to_string()]
        );
        assert!(summary.proxy_configured);
        assert!(summary.https_proxy_configured);
        assert!(summary.no_proxy_configured);

        let serialized = serde_json::to_string(&summary).unwrap();
        for forbidden in [
            "alice",
            "secret",
            "ghcr-pat",
            "cred-user",
            "cred-secret",
            "proxy-user",
            "proxy-secret",
            "192.168.2.98",
            "7895",
        ] {
            assert!(
                !serialized.contains(forbidden),
                "summary leaked forbidden value {forbidden:?}: {serialized}"
            );
        }
    }
}
