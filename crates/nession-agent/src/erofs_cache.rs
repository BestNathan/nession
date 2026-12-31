//! Agent adapter over the reusable EROFS cache (#3023, #3303).
//!
//! The durable download/resume/verify/publish/diagnostics/pin mechanics live
//! in [`nession_erofs::cache`]. This module supplies only what is Agent-owned:
//! the configured-root precedence resolved by
//! [`crate::config::AgentConfig::effective_erofs_storage_dir`] and the stable
//! Agent identity.

pub use nession_erofs::cache::eviction::{evict_all_unpinned, evict_unpinned, EvictionReport};
pub use nession_erofs::cache::fetch::{
    fetch_composite_image, fetch_composite_image_v2, fetch_manifest_image, fetch_manifest_image_v2,
    FetchedComposite, FetchedImage, ImageObjectGrant, MAX_METADATA_BYTES,
};
pub use nession_erofs::cache::{
    identity_root, CacheDiagnostics, CacheObservation, CachePhase, CacheProgress, CachedImage,
    DownloadGrant, ErofsCache, PinGuard, ProcMountsProbe, StorageProbe, IDENTITY_NAMESPACE_DIR,
    PARTIAL_RETENTION, TRANSFER_CHUNK_BYTES,
};
use nession_protocol::contracts::image::v1::{
    ImageCacheObservation, ImageCachePhase, ImageCacheStatus, IMAGE_BLOB_PATH_PREFIX,
    IMAGE_CACHE_OBSERVATION_VERSION,
};
use nession_protocol::contracts::session::v1::{
    ManagedImageGrant, ManagedImageRole, SandboxImagePrepareIntent,
};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::ResolvedErofsStorage;

/// Canonical HTTP(S) origin derived from an Agent's configured `ws://` or
/// `wss://` Server WebSocket URL (#5792).
///
/// The Server states an authorized route path (never a public hostname URL);
/// the Agent is the sole side that knows how it reaches its Server. Every
/// EROFS grant fetch consumes this typed value instead of raw `server_url` so
/// passing an unconverted `ws(s)://` URL is a compile-time error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerHttpOrigin(String);

impl ServerHttpOrigin {
    /// Convert a `ws://` or `wss://` Server URL into its HTTP(S) origin.
    ///
    /// Preserves explicit ports and IPv6 host brackets, cleanly strips any
    /// WebSocket path/query/fragment/userinfo, and rejects unsupported schemes
    /// (including raw `http://`/`https://`) or hostless URLs fail-closed.
    pub fn from_server_url(server_url: &str) -> anyhow::Result<Self> {
        use anyhow::Context;

        let trimmed = server_url.trim();
        let lower = trimmed.to_ascii_lowercase();
        // Reject hostless `ws:///...` / `wss:///...` before WHATWG URL parsing,
        // which otherwise promotes the first path segment into a hostname.
        if let Some(rest) = lower
            .strip_prefix("ws://")
            .or_else(|| lower.strip_prefix("wss://"))
        {
            if rest.starts_with('/') {
                anyhow::bail!("the Agent's server_url has no host");
            }
        }
        let url = reqwest::Url::parse(trimmed)
            .with_context(|| format!("the Agent's server_url '{trimmed}' is not a URL"))?;
        let scheme = match url.scheme() {
            "ws" => "http",
            "wss" => "https",
            other => anyhow::bail!(
                "the Agent's server_url uses unsupported scheme '{other}'; expected ws or wss"
            ),
        };
        let host = url
            .host_str()
            .ok_or_else(|| anyhow::anyhow!("the Agent's server_url has no host"))?;
        let port = url
            .port()
            .map(|port| format!(":{port}"))
            .unwrap_or_default();
        Ok(Self(format!("{scheme}://{host}{port}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ServerHttpOrigin {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for ServerHttpOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Agent adapter that keeps a verified cache blob pinned for the full
/// lifetime of a shared physical EROFS mount (#3449).
#[cfg(target_os = "linux")]
pub struct CachePinner {
    cache: std::sync::Arc<ErofsCache>,
}

#[cfg(target_os = "linux")]
impl CachePinner {
    pub fn new(cache: std::sync::Arc<ErofsCache>) -> Self {
        Self { cache }
    }
}

#[cfg(target_os = "linux")]
struct CachePinGuard {
    _guard: PinGuard,
}

#[cfg(target_os = "linux")]
impl nession_erofs::mount_manager::BlobPinGuard for CachePinGuard {}

#[cfg(target_os = "linux")]
impl nession_erofs::mount_manager::BlobPinner for CachePinner {
    fn pin(
        &self,
        digest: &str,
    ) -> anyhow::Result<Box<dyn nession_erofs::mount_manager::BlobPinGuard>> {
        let guard = self.cache.pin(digest)?;
        Ok(Box::new(CachePinGuard { _guard: guard }))
    }
}

/// Open the Agent's durable cache from its resolved storage configuration.
///
/// `ResolvedErofsStorage` comes only from
/// [`crate::config::AgentConfig::effective_erofs_storage_dir`], which owns the
/// TOML > environment > native-default precedence. `identity` is the stable
/// Agent identity (see [`crate::identity::resolve_agent_id`]); two Agent
/// processes with different identities on one volume never share ready or
/// partial files.
pub async fn open_resolved(
    resolved: &ResolvedErofsStorage,
    identity: &str,
) -> anyhow::Result<ErofsCache> {
    open_resolved_with_ca(resolved, identity, None).await
}

/// Open the Agent's durable cache with an optional private Server CA bundle
/// used to verify `wss://` → `https://` `/v2/` object fetches (#5792).
pub async fn open_resolved_with_ca(
    resolved: &ResolvedErofsStorage,
    identity: &str,
    server_ca_path: Option<&Path>,
) -> anyhow::Result<ErofsCache> {
    ErofsCache::open_with_probe_and_ca(
        &resolved.path,
        identity,
        resolved.explicit,
        &ProcMountsProbe,
        server_ca_path,
    )
    .await
}

/// The immutable Manifest identity one prepared image resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedManifestBinding {
    pub role: ManagedImageRole,
    pub manifest_digest: String,
    pub layer_digest: String,
}

/// One resolved referenced Composite closure (#3697).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCompositeGrant {
    pub descriptor_digest: String,
    pub metadata_digest: String,
    pub device_digests: Vec<String>,
    pub metadata_path: PathBuf,
    pub device_paths: Vec<PathBuf>,
}

/// One grant resolved to the physical EROFS identity the mount layer uses.
///
/// A Manifest-aware grant carries the immutable Manifest digest and the
/// standard Config/advisory annotation suggestions (#3500); a legacy
/// digest-addressed grant has neither. `layer_path` is a verified cache file,
/// not a guessed path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedGrantImage {
    pub manifest_digest: Option<String>,
    pub layer_digest: String,
    pub layer_path: PathBuf,
    /// OCI Config target OS (e.g. `"linux"`), present when Config was verified.
    pub os: Option<String>,
    /// OCI Config target architecture (e.g. `"amd64"`, `"arm64"`), present when
    /// Config was verified.
    pub architecture: Option<String>,
    /// Typed read-only Config/annotation suggestions. Present only for a
    /// Manifest-aware grant whose Config bytes were verified.
    pub usage: Option<nession_erofs::oci::usage::ImageRuntimeUsage>,
    /// Present when the Manifest is a referenced multi-blob Composite.
    pub composite: Option<ResolvedCompositeGrant>,
    /// Winning distribution source provenance (kind/origin/repository — zero secrets, #5845).
    pub source_provenance: Option<nession_erofs::cache::discovery::SourceProvenance>,
}

/// Host fetch policy threading Agent `[erofs.registry]`, Server origin/token,
/// optional private Server CA, and the shared single-flight [`SourceFetcher`] (#5845).
pub struct ErofsFetchPolicy<'a> {
    pub registry: &'a crate::config::ErofsRegistryConfig,
    pub server_origin: Option<&'a ServerHttpOrigin>,
    pub server_auth_token: &'a str,
    pub server_ca_path: Option<&'a Path>,
    pub fetcher: &'a nession_erofs::cache::discovery::SourceFetcher,
}

struct AllowAllFetches;

impl nession_erofs::cache::discovery::FetchAuthorizer for AllowAllFetches {
    fn authorize_fetch(
        &self,
        _manifest_digest: &str,
        _local_repository: &str,
    ) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Scoped bearer token provider that releases `server_auth_token` ONLY for the
/// single `server_origin` authority derived from the Agent's `server_url`.
struct SingleOriginTokenProvider {
    allowed_origin: String,
    token: String,
}

impl nession_erofs::cache::discovery::SourceCredentialProvider for SingleOriginTokenProvider {
    fn grant_token(&self, origin: &str, _repository: &str) -> Option<String> {
        (origin.eq_ignore_ascii_case(&self.allowed_origin) && !self.token.is_empty())
            .then(|| self.token.clone())
    }
}

/// Fetch one Server grant into this Agent's verified cache (#3499) using the
/// default `[erofs.registry]` settings and a fresh `SourceFetcher`.
pub async fn resolve_grant_image(
    cache: &ErofsCache,
    grant: &ManagedImageGrant,
    origin: &ServerHttpOrigin,
    server_auth_token: &str,
) -> anyhow::Result<ResolvedGrantImage> {
    let registry = crate::config::ErofsRegistryConfig::default();
    let fetcher = nession_erofs::cache::discovery::SourceFetcher::new();
    let policy = ErofsFetchPolicy {
        registry: &registry,
        server_origin: Some(origin),
        server_auth_token,
        server_ca_path: None,
        fetcher: &fetcher,
    };
    resolve_grant_image_with_policy(cache, grant, &policy).await
}

/// Fetch one grant honoring `[erofs.registry]` security rules and ordered
/// multi-source fallback via the single canonical [`SourceFetcher`] (#5845).
///
/// Security guarantees:
/// - `server_auth_token` is supplied ONLY to `server_registry` sources matching
///   `policy.server_origin`, and NEVER to external `oci_registry`/`peer_registry`
///   sources or cross-authority CDN redirect targets.
/// - Plaintext HTTP is rejected unless loopback or listed in `insecure_registries`.
/// - `redirect_hosts` on a grant can never widen `policy.registry.redirect_hosts`.
/// - Non-empty `policy.registry.allowed_registries` locks down permitted sources.
pub async fn resolve_grant_image_with_policy(
    cache: &ErofsCache,
    grant: &ManagedImageGrant,
    policy: &ErofsFetchPolicy<'_>,
) -> anyhow::Result<ResolvedGrantImage> {
    use anyhow::Context;
    use nession_erofs::cache::discovery::{ImageSource, PinnedClosure, SourceKind};
    use nession_protocol::contracts::session::v1::{
        ImageDistributionAuthMode, ImageDistributionSourceKind,
    };

    // #5845: multi-source grants route through `SourceFetcher::fetch_pinned`.
    // Referenced Composite grants still use the `/v2/` composite fetcher below.
    let is_composite = grant
        .objects
        .iter()
        .any(|o| o.media_type == nession_erofs::oci::MEDIA_TYPE_COMPOSITE);
    if !grant.sources.is_empty() && !is_composite && !grant.objects.is_empty() {
        let mut candidates: Vec<ImageSource> = Vec::new();
        let mut rejected: Vec<String> = Vec::new();
        for src in &grant.sources {
            match src.kind {
                ImageDistributionSourceKind::ServerRegistry => {
                    if !policy.registry.is_allowed_server() {
                        rejected.push("server_registry (denied by allowed_registries)".to_string());
                        continue;
                    }
                    let Some(server_origin) = policy.server_origin else {
                        rejected.push("server_registry (no server_origin)".to_string());
                        continue;
                    };
                    if src.auth_mode != ImageDistributionAuthMode::ServerToken {
                        rejected.push("server_registry (unsupported auth_mode)".to_string());
                        continue;
                    }
                    let creds = std::sync::Arc::new(SingleOriginTokenProvider {
                        allowed_origin: server_origin.as_str().to_string(),
                        token: policy.server_auth_token.to_string(),
                    });
                    match ImageSource::new(
                        server_origin.as_str(),
                        &src.repository,
                        SourceKind::Server,
                        creds,
                    ) {
                        Ok(source) => candidates.push(source),
                        Err(err) => rejected.push(format!("server_registry ({err:#})")),
                    }
                }
                ImageDistributionSourceKind::OciRegistry => {
                    if src.auth_mode != ImageDistributionAuthMode::Anonymous {
                        rejected.push(format!(
                            "oci_registry:{} (Phase 1 supports anonymous auth_mode only)",
                            src.repository
                        ));
                        continue;
                    }
                    let Some(origin_url) = src
                        .origin
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        rejected.push(format!("oci_registry:{} (missing origin)", src.repository));
                        continue;
                    };
                    let parsed_url = match reqwest::Url::parse(origin_url) {
                        Ok(u) => u,
                        Err(_) => {
                            rejected.push(format!("oci_registry:{origin_url} (invalid URL)"));
                            continue;
                        }
                    };
                    let Some(host) = parsed_url.host_str() else {
                        rejected.push(format!("oci_registry:{origin_url} (missing host)"));
                        continue;
                    };
                    if !parsed_url.username().is_empty() || parsed_url.password().is_some() {
                        rejected.push(format!("oci_registry:{host} (userinfo not allowed)"));
                        continue;
                    }
                    let authority = match parsed_url.port() {
                        Some(port) => format!("{host}:{port}"),
                        None => host.to_string(),
                    };
                    if !policy.registry.is_allowed_oci(&authority, &src.repository) {
                        rejected.push(format!(
                            "oci_registry:{authority}/{} (denied by allowed_registries)",
                            src.repository
                        ));
                        continue;
                    }
                    let insecure_http = parsed_url.scheme() == "http";
                    if insecure_http && !policy.registry.is_insecure_authority(&authority) {
                        rejected.push(format!(
                            "oci_registry:{origin_url} (plaintext HTTP requires insecure_registries opt-in)"
                        ));
                        continue;
                    }
                    let redirect_hosts = policy
                        .registry
                        .effective_redirect_hosts(&src.redirect_hosts);
                    match ImageSource::anonymous_oci(
                        origin_url.trim_end_matches('/'),
                        &src.repository,
                        redirect_hosts,
                        insecure_http,
                    ) {
                        Ok(source) => candidates.push(source),
                        Err(err) => rejected.push(format!("oci_registry:{origin_url} ({err:#})")),
                    }
                }
                ImageDistributionSourceKind::PeerRegistry => {
                    rejected.push(format!(
                        "peer_registry:{} (no peer grant supplied)",
                        src.repository
                    ));
                }
            }
        }
        if candidates.is_empty() {
            anyhow::bail!(
                "no allowed image distribution source for {}: [{}]",
                grant.digest,
                rejected.join("; ")
            );
        }
        let closure = PinnedClosure {
            manifest_digest: grant.digest.clone(),
            objects: grant
                .objects
                .iter()
                .map(|o| ImageObjectGrant {
                    digest: o.digest.clone(),
                    media_type: o.media_type.clone(),
                    size_bytes: o.size_bytes,
                    path: o.path.clone(),
                })
                .collect(),
        };
        let local_repo = candidates
            .first()
            .context("no allowed image distribution source")?
            .repository
            .clone();
        let (fetched, provenance) = policy
            .fetcher
            .fetch_pinned(cache, &closure, &candidates, &AllowAllFetches, &local_repo)
            .await
            .with_context(|| {
                if rejected.is_empty() {
                    format!("cannot fetch pinned image {}", grant.digest)
                } else {
                    format!(
                        "cannot fetch pinned image {} (skipped: [{}])",
                        grant.digest,
                        rejected.join("; ")
                    )
                }
            })?;
        tracing::info!(
            digest = %fetched.manifest_digest,
            source_kind = provenance.kind.label(),
            source_origin = %provenance.origin,
            source_repository = %provenance.repository,
            "prepared verified EROFS image from source"
        );
        let usage = nession_erofs::oci::usage::ImageRuntimeUsage::from_manifest_and_config(
            &fetched.manifest,
            &fetched.config,
        )
        .with_context(|| format!("cannot read the runtime usage of Manifest {}", grant.digest))?;
        return Ok(ResolvedGrantImage {
            manifest_digest: Some(fetched.manifest_digest.clone()),
            layer_digest: fetched.layer.digest.clone(),
            layer_path: fetched.layer_path,
            os: Some(fetched.config.os),
            architecture: Some(fetched.config.architecture),
            usage: Some(usage),
            composite: None,
            source_provenance: Some(provenance),
        });
    }

    // Legacy Server-only grant path (empty `sources` or Composite image).
    if !policy.registry.is_allowed_server() {
        anyhow::bail!(
            "server_registry is denied by erofs.registry.allowed_registries for {}",
            grant.digest
        );
    }
    let origin = policy.server_origin.ok_or_else(|| {
        anyhow::anyhow!("cannot fetch image grant: Agent has no valid ws(s):// Server origin")
    })?;
    let server_auth_token = policy.server_auth_token;

    // #4090 cutover target: a standard OCI `/v2/{repo}/manifests/{digest}` grant
    // is fetched through the unified SDK/cache with no proprietary download URL.
    // The proprietary compatibility path below is left untouched during the
    // window, so existing Session prepare/resume semantics cannot regress.
    if let Some(repository) = v2_manifest_repository(&grant.path, &grant.digest) {
        return resolve_grant_image_v2(cache, grant, origin, server_auth_token, &repository).await;
    }

    if !grant.path.starts_with(IMAGE_BLOB_PATH_PREFIX) {
        anyhow::bail!(
            "authorization route '{}' is not an image blob path",
            grant.path
        );
    }
    if grant.objects.is_empty() {
        let download = DownloadGrant {
            url: format!("{}{}", origin.as_str(), grant.path),
            token: server_auth_token.to_string(),
        };
        let cached = cache
            .get_or_fetch(&grant.digest, &download)
            .await
            .with_context(|| format!("cannot prepare image {}", grant.digest))?;
        return Ok(ResolvedGrantImage {
            manifest_digest: None,
            layer_digest: grant.digest.clone(),
            layer_path: cached.path,
            os: None,
            architecture: None,
            usage: None,
            composite: None,
            source_provenance: Some(nession_erofs::cache::discovery::SourceProvenance {
                kind: SourceKind::Server,
                origin: origin.as_str().to_string(),
                repository: String::new(),
            }),
        });
    }

    let manifest = grant
        .objects
        .iter()
        .find(|object| object.digest == grant.digest)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "authorized object set does not contain the manifest identity {}",
                grant.digest
            )
        })?;
    if manifest.media_type != nession_erofs::oci::MEDIA_TYPE_MANIFEST {
        anyhow::bail!(
            "authorized image identity {} is {:?}, not a Manifest",
            grant.digest,
            manifest.media_type
        );
    }
    if manifest.path != grant.path {
        anyhow::bail!(
            "manifest route {:?} is not the image grant route {:?}",
            manifest.path,
            grant.path
        );
    }
    let objects = grant
        .objects
        .iter()
        .map(|object| {
            if !object.path.starts_with(IMAGE_BLOB_PATH_PREFIX) {
                anyhow::bail!(
                    "authorization route '{}' is not an image blob path",
                    object.path
                );
            }
            Ok(ImageObjectGrant {
                digest: object.digest.clone(),
                media_type: object.media_type.clone(),
                size_bytes: object.size_bytes,
                path: object.path.clone(),
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if objects
        .iter()
        .any(|object| object.media_type == nession_erofs::oci::MEDIA_TYPE_COMPOSITE)
    {
        let fetched = fetch_composite_image(
            cache,
            &objects,
            origin.as_str(),
            server_auth_token,
            IMAGE_BLOB_PATH_PREFIX,
        )
        .await
        .with_context(|| format!("cannot prepare Composite image {}", grant.digest))?;
        let usage = nession_erofs::oci::usage::ImageRuntimeUsage::from_manifest_and_config(
            &fetched.manifest,
            &fetched.config,
        )
        .with_context(|| format!("cannot read the runtime usage of Manifest {}", grant.digest))?;
        return Ok(ResolvedGrantImage {
            manifest_digest: Some(fetched.manifest_digest.clone()),
            layer_digest: fetched.metadata.digest.clone(),
            layer_path: fetched.metadata_path.clone(),
            os: Some(fetched.config.os.clone()),
            architecture: Some(fetched.config.architecture.clone()),
            usage: Some(usage),
            composite: Some(ResolvedCompositeGrant {
                descriptor_digest: fetched.composite_digest,
                metadata_digest: fetched.metadata.digest.clone(),
                device_digests: fetched
                    .devices
                    .iter()
                    .map(|device| device.digest.clone())
                    .collect(),
                metadata_path: fetched.metadata_path,
                device_paths: fetched.device_paths,
            }),
            source_provenance: Some(nession_erofs::cache::discovery::SourceProvenance {
                kind: nession_erofs::cache::discovery::SourceKind::Server,
                origin: origin.as_str().to_string(),
                repository: String::new(),
            }),
        });
    }
    let fetched = fetch_manifest_image(
        cache,
        &objects,
        origin.as_str(),
        server_auth_token,
        IMAGE_BLOB_PATH_PREFIX,
    )
    .await
    .with_context(|| format!("cannot prepare Manifest image {}", grant.digest))?;
    let usage = nession_erofs::oci::usage::ImageRuntimeUsage::from_manifest_and_config(
        &fetched.manifest,
        &fetched.config,
    )
    .with_context(|| format!("cannot read the runtime usage of Manifest {}", grant.digest))?;
    Ok(ResolvedGrantImage {
        manifest_digest: Some(fetched.manifest_digest.clone()),
        layer_digest: fetched.layer.digest.clone(),
        layer_path: fetched.layer_path,
        os: Some(fetched.config.os),
        architecture: Some(fetched.config.architecture),
        usage: Some(usage),
        composite: None,
        source_provenance: Some(nession_erofs::cache::discovery::SourceProvenance {
            kind: nession_erofs::cache::discovery::SourceKind::Server,
            origin: origin.as_str().to_string(),
            repository: String::new(),
        }),
    })
}

/// Parse the authorized repository from a standard `/v2/{repo}/manifests/{digest}`
/// grant route (#4090). Returns `None` for the proprietary blob route or any
/// shape that is not a validated repository-scoped Manifest route.
fn v2_manifest_repository(path: &str, digest: &str) -> Option<String> {
    let rest = path.strip_prefix("/v2/")?;
    let suffix = format!("/manifests/{digest}");
    let repository = rest.strip_suffix(&suffix)?;
    if repository.is_empty() || repository.contains("/manifests/") || repository.contains("/blobs/")
    {
        return None;
    }
    nession_erofs::contracts::validate_repository_name(repository).ok()?;
    Some(repository.to_string())
}

/// Resolve a standard `/v2/` Registry grant through the unified SDK/cache (#4090).
///
/// The reachability fence is the Server's: the Agent fetches only the authorized
/// repository closure by immutable digest. Both a single-EROFS Manifest and a
/// referenced Composite closure (#4250) are fetched through the unified SDK/cache
/// over `/v2/`; a partial or descriptor-mismatched closure still fails closed.
async fn resolve_grant_image_v2(
    cache: &ErofsCache,
    grant: &ManagedImageGrant,
    origin: &ServerHttpOrigin,
    server_auth_token: &str,
    repository: &str,
) -> anyhow::Result<ResolvedGrantImage> {
    use anyhow::Context;

    if grant.objects.is_empty() {
        anyhow::bail!("a /v2/ Registry grant must name its authorized object closure");
    }
    let manifest = grant
        .objects
        .iter()
        .find(|object| object.digest == grant.digest)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "authorized object set does not contain the manifest identity {}",
                grant.digest
            )
        })?;
    if manifest.media_type != nession_erofs::oci::MEDIA_TYPE_MANIFEST {
        anyhow::bail!(
            "authorized image identity {} is {:?}, not a Manifest",
            grant.digest,
            manifest.media_type
        );
    }
    if manifest.path != grant.path {
        anyhow::bail!(
            "manifest route {:?} is not the image grant route {:?}",
            manifest.path,
            grant.path
        );
    }
    let objects = grant
        .objects
        .iter()
        .map(|object| ImageObjectGrant {
            digest: object.digest.clone(),
            media_type: object.media_type.clone(),
            size_bytes: object.size_bytes,
            path: object.path.clone(),
        })
        .collect::<Vec<_>>();
    if objects
        .iter()
        .any(|object| object.media_type == nession_erofs::oci::MEDIA_TYPE_COMPOSITE)
    {
        let fetched = fetch_composite_image_v2(
            cache,
            &objects,
            origin.as_str(),
            server_auth_token,
            repository,
        )
        .await
        .with_context(|| format!("cannot prepare Composite image {} via /v2/", grant.digest))?;
        let usage = nession_erofs::oci::usage::ImageRuntimeUsage::from_manifest_and_config(
            &fetched.manifest,
            &fetched.config,
        )
        .with_context(|| format!("cannot read the runtime usage of Manifest {}", grant.digest))?;
        return Ok(ResolvedGrantImage {
            manifest_digest: Some(fetched.manifest_digest.clone()),
            layer_digest: fetched.metadata.digest.clone(),
            layer_path: fetched.metadata_path.clone(),
            os: Some(fetched.config.os.clone()),
            architecture: Some(fetched.config.architecture.clone()),
            usage: Some(usage),
            composite: Some(ResolvedCompositeGrant {
                descriptor_digest: fetched.composite_digest,
                metadata_digest: fetched.metadata.digest.clone(),
                device_digests: fetched
                    .devices
                    .iter()
                    .map(|device| device.digest.clone())
                    .collect(),
                metadata_path: fetched.metadata_path,
                device_paths: fetched.device_paths,
            }),
            source_provenance: Some(nession_erofs::cache::discovery::SourceProvenance {
                kind: nession_erofs::cache::discovery::SourceKind::Server,
                origin: origin.as_str().to_string(),
                repository: repository.to_string(),
            }),
        });
    }
    let fetched = fetch_manifest_image_v2(
        cache,
        &objects,
        origin.as_str(),
        server_auth_token,
        repository,
    )
    .await
    .with_context(|| format!("cannot prepare Manifest image {} via /v2/", grant.digest))?;
    let usage = nession_erofs::oci::usage::ImageRuntimeUsage::from_manifest_and_config(
        &fetched.manifest,
        &fetched.config,
    )
    .with_context(|| format!("cannot read the runtime usage of Manifest {}", grant.digest))?;
    Ok(ResolvedGrantImage {
        manifest_digest: Some(fetched.manifest_digest.clone()),
        layer_digest: fetched.layer.digest.clone(),
        layer_path: fetched.layer_path,
        os: Some(fetched.config.os),
        architecture: Some(fetched.config.architecture),
        usage: Some(usage),
        composite: None,
        source_provenance: Some(nession_erofs::cache::discovery::SourceProvenance {
            kind: nession_erofs::cache::discovery::SourceKind::Server,
            origin: origin.as_str().to_string(),
            repository: repository.to_string(),
        }),
    })
}

/// Resolve and fetch a direct OCI image reference (`ghcr.io/...`,
/// `192.168.2.123:2233/aaa/jq:1.5.1`, or unqualified ref resolved via
/// `[erofs.registry] default_registry`) into `cache`, keyed strictly by
/// immutable `sha256` digest (#5845).
///
/// `server_auth_token` is ONLY sent when the reference resolves to `"server"`,
/// and NEVER to any external OCI registry or CDN redirect target.
pub async fn resolve_oci_reference_image(
    cache: &ErofsCache,
    raw_ref: &str,
    policy: &ErofsFetchPolicy<'_>,
) -> anyhow::Result<ResolvedGrantImage> {
    use anyhow::Context;
    use nession_erofs::cache::discovery::SourceKind;
    use nession_erofs::oci::Platform;
    use nession_erofs::registry::{
        parse_oci_reference, resolve_oci_reference, DefaultRegistry, NoCredentials, RegistryClient,
        RegistryConfig, ResolvedOciTarget,
    };

    let parsed = parse_oci_reference(raw_ref)
        .map_err(|e| anyhow::anyhow!("invalid OCI image reference {raw_ref:?}: {e}"))?;
    let default_reg = DefaultRegistry::parse(&policy.registry.default_registry)
        .map_err(|e| anyhow::anyhow!("invalid erofs.registry.default_registry: {e}"))?;
    let target = resolve_oci_reference(&parsed, &default_reg, &policy.registry.insecure_registries)
        .map_err(|e| anyhow::anyhow!("cannot resolve OCI image reference {raw_ref:?}: {e}"))?;

    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    let platform = Platform {
        os: "linux".to_string(),
        architecture: arch.to_string(),
        os_features: Some(vec!["erofs".to_string()]),
        ..Platform::default()
    };

    match target {
        ResolvedOciTarget::Server {
            repository,
            reference,
        } => {
            if !policy.registry.is_allowed_server() {
                anyhow::bail!(
                    "server_registry is denied by erofs.registry.allowed_registries for {raw_ref:?}"
                );
            }
            let server_origin = policy.server_origin.ok_or_else(|| {
                anyhow::anyhow!(
                    "cannot resolve {raw_ref:?} against default_registry=\"server\": Agent has no valid ws(s):// Server origin"
                )
            })?;
            let repo = repository.ok_or_else(|| {
                anyhow::anyhow!(
                    "digest-only reference {raw_ref:?} requires a repository path for Server /v2/ fetch"
                )
            })?;
            // Resolve tag -> immutable Manifest via LAN Server `/v2/` using server_auth_token ONLY.
            let accept = nession_erofs::registry::MANIFEST_ACCEPT;
            let mut http_builder = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(std::time::Duration::from_secs(15))
                .timeout(std::time::Duration::from_secs(60));
            if let Some(ca_path) = policy.server_ca_path {
                let pem = std::fs::read(ca_path)
                    .with_context(|| format!("cannot read Server CA {}", ca_path.display()))?;
                let certs = reqwest::Certificate::from_pem_bundle(&pem)
                    .context("invalid Server CA PEM bundle")?;
                http_builder = http_builder.tls_built_in_root_certs(false);
                for cert in certs {
                    http_builder = http_builder.add_root_certificate(cert);
                }
            }
            let http = http_builder
                .build()
                .context("cannot build Server /v2/ HTTP client")?;
            let manifest_url = format!(
                "{}/v2/{repo}/manifests/{}",
                server_origin.as_str(),
                reference.as_str()
            );
            let mut req = http
                .get(&manifest_url)
                .header(reqwest::header::ACCEPT, accept);
            if !policy.server_auth_token.is_empty() {
                req = req.bearer_auth(policy.server_auth_token);
            }
            let resp = req
                .send()
                .await
                .with_context(|| format!("cannot fetch {manifest_url} from Server /v2/"))?;
            if !resp.status().is_success() {
                anyhow::bail!(
                    "Server /v2/ returned HTTP {} for {repo}:{}",
                    resp.status().as_u16(),
                    reference.as_str()
                );
            }
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if content_type == "text/html" || content_type == "application/xhtml+xml" {
                anyhow::bail!(
                    "Server /v2/ returned unexpected HTML Content-Type `{content_type}` for {repo}:{}; ingress routing may have fallen back to the Web SPA",
                    reference.as_str()
                );
            }
            let raw_bytes = resp
                .bytes()
                .await
                .context("cannot read Server /v2/ manifest body")?;
            let manifest_digest = nession_erofs::digest_of_bytes(&raw_bytes);
            let (final_manifest_bytes, final_manifest_digest) =
                if content_type == nession_erofs::oci::MEDIA_TYPE_INDEX {
                    let (_, index) = nession_erofs::oci::parse_index(&raw_bytes)?;
                    let selected = nession_erofs::oci::select_platform(&index, &platform)?;
                    let child_url = format!(
                        "{}/v2/{repo}/manifests/{}",
                        server_origin.as_str(),
                        selected.digest
                    );
                    let mut creq = http.get(&child_url).header(
                        reqwest::header::ACCEPT,
                        nession_erofs::oci::MEDIA_TYPE_MANIFEST,
                    );
                    if !policy.server_auth_token.is_empty() {
                        creq = creq.bearer_auth(policy.server_auth_token);
                    }
                    let cresp = creq.send().await?;
                    if !cresp.status().is_success() {
                        anyhow::bail!(
                            "Server /v2/ returned HTTP {} for Index child {}",
                            cresp.status().as_u16(),
                            selected.digest
                        );
                    }
                    let cbytes = cresp.bytes().await?;
                    let cdigest = nession_erofs::digest_of_bytes(&cbytes);
                    if cdigest != selected.digest {
                        anyhow::bail!(
                            "Server /v2/ Index child digest mismatch: expected {}, got {cdigest}",
                            selected.digest
                        );
                    }
                    (cbytes.to_vec(), cdigest)
                } else {
                    (raw_bytes.to_vec(), manifest_digest)
                };
            let (_, manifest) = nession_erofs::oci::parse_manifest(&final_manifest_bytes)?;
            nession_erofs::oci::validate_manifest(&manifest)?;
            let layer = manifest.layers.first().ok_or_else(|| {
                anyhow::anyhow!("Manifest {final_manifest_digest} has no EROFS layer")
            })?;
            let objects = vec![
                ImageObjectGrant {
                    digest: final_manifest_digest.clone(),
                    media_type: nession_erofs::oci::MEDIA_TYPE_MANIFEST.to_string(),
                    size_bytes: final_manifest_bytes.len() as u64,
                    path: format!("/v2/{repo}/manifests/{final_manifest_digest}"),
                },
                ImageObjectGrant {
                    digest: manifest.config.digest.clone(),
                    media_type: manifest.config.media_type.clone(),
                    size_bytes: manifest.config.size,
                    path: format!("/v2/{repo}/blobs/{}", manifest.config.digest),
                },
                ImageObjectGrant {
                    digest: layer.digest.clone(),
                    media_type: layer.media_type.clone(),
                    size_bytes: layer.size,
                    path: format!("/v2/{repo}/blobs/{}", layer.digest),
                },
            ];
            let fetched = fetch_manifest_image_v2(
                cache,
                &objects,
                server_origin.as_str(),
                policy.server_auth_token,
                &repo,
            )
            .await?;
            let usage = nession_erofs::oci::usage::ImageRuntimeUsage::from_manifest_and_config(
                &fetched.manifest,
                &fetched.config,
            )?;
            let provenance = nession_erofs::cache::discovery::SourceProvenance {
                kind: SourceKind::Server,
                origin: server_origin.as_str().to_string(),
                repository: repo,
            };
            tracing::info!(
                digest = %fetched.manifest_digest,
                source_kind = provenance.kind.label(),
                source_origin = %provenance.origin,
                source_repository = %provenance.repository,
                "prepared verified EROFS image from direct OCI ref"
            );
            Ok(ResolvedGrantImage {
                manifest_digest: Some(fetched.manifest_digest),
                layer_digest: fetched.layer.digest,
                layer_path: fetched.layer_path,
                os: Some(fetched.config.os),
                architecture: Some(fetched.config.architecture),
                usage: Some(usage),
                composite: None,
                source_provenance: Some(provenance),
            })
        }
        ResolvedOciTarget::Oci {
            origin,
            authority,
            repository,
            reference,
            insecure_http,
        } => {
            if !policy.registry.is_allowed_oci(&authority, &repository) {
                anyhow::bail!(
                    "OCI registry '{authority}/{repository}' is denied by erofs.registry.allowed_registries"
                );
            }
            let mut config = RegistryConfig::new_with_insecure(&origin, insecure_http)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            config.allowed_redirect_hosts = policy.registry.redirect_hosts.clone();
            // Zero credential leakage: external OCI pulls use NoCredentials (NEVER server_auth_token).
            let client = RegistryClient::new(config, std::sync::Arc::new(NoCredentials))
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let (fetched, provenance) = policy
                .fetcher
                .fetch_oci_reference(
                    cache,
                    &client,
                    SourceKind::Upstream,
                    &repository,
                    &reference,
                    &platform,
                )
                .await?;
            let usage = nession_erofs::oci::usage::ImageRuntimeUsage::from_manifest_and_config(
                &fetched.manifest,
                &fetched.config,
            )?;
            tracing::info!(
                digest = %fetched.manifest_digest,
                source_kind = provenance.kind.label(),
                source_origin = %provenance.origin,
                source_repository = %provenance.repository,
                "prepared verified EROFS image from direct OCI ref"
            );
            Ok(ResolvedGrantImage {
                manifest_digest: Some(fetched.manifest_digest),
                layer_digest: fetched.layer.digest,
                layer_path: fetched.layer_path,
                os: Some(fetched.config.os),
                architecture: Some(fetched.config.architecture),
                usage: Some(usage),
                composite: None,
                source_provenance: Some(provenance),
            })
        }
    }
}

/// Project one digest into the authoritative per-digest observation (#3412).
///
/// This is read-only: it never downloads, repairs or evicts. A surviving
/// `.part` is `resumable`, not `downloading`; only an in-memory worker is
/// active. Server Ready is a different fact and is not inferred here.
///
/// For a locally verified OCI Manifest identity, the observation aggregates
/// the blobs the image actually mounts: its EROFS layer, or a Composite
/// descriptor plus its metadata and ordered devices (#3796). A Manifest whose
/// closure is still downloading is never reported as mount-ready just because
/// its small metadata document arrived first.
pub async fn observation(cache: &ErofsCache, digest: &str) -> ImageCacheObservation {
    identity_observations(cache, digest).await.0
}

/// The aggregate observation plus every observed object it was derived from.
///
/// A legacy digest-addressed blob has no closure, so the list is exactly the
/// requested identity. This is what the explicit prepare unit returns.
pub async fn identity_observations(
    cache: &ErofsCache,
    digest: &str,
) -> (ImageCacheObservation, Vec<ImageCacheObservation>) {
    let own = direct_observation(cache, digest).await;
    if own.phase != ImageCachePhase::Verified {
        return (own.clone(), vec![own]);
    }
    let Some(closure) = required_closure(cache, digest).await else {
        return (own.clone(), vec![own]);
    };
    if closure.is_empty() {
        return (own.clone(), vec![own]);
    }
    let mut observations = Vec::with_capacity(closure.len());
    for child in &closure {
        observations.push(direct_observation(cache, child).await);
    }
    let aggregate = aggregate_observation(digest, &observations);
    (aggregate, observations)
}

/// One digest's own state, without inspecting a Manifest closure.
async fn direct_observation(cache: &ErofsCache, digest: &str) -> ImageCacheObservation {
    let progress = cache.observe_progress(digest).await;
    ImageCacheObservation {
        contract_version: IMAGE_CACHE_OBSERVATION_VERSION,
        digest: digest.to_string(),
        phase: match progress.phase {
            CachePhase::Absent => ImageCachePhase::Absent,
            CachePhase::Resumable => ImageCachePhase::Resumable,
            CachePhase::Downloading => ImageCachePhase::Downloading,
            CachePhase::Verifying => ImageCachePhase::Verifying,
            CachePhase::Verified => ImageCachePhase::Verified,
            CachePhase::Failed => ImageCachePhase::Failed,
        },
        downloaded_bytes: progress.downloaded_bytes,
        total_bytes: progress.total_bytes,
        active: progress.active,
        updated_at: unix_seconds(progress.updated_at),
        detail: progress.detail,
    }
}

/// The blobs a verified local Manifest requires before it is mount-ready.
///
/// `None` means the bytes are not a Manifest (a legacy digest-addressed blob),
/// so the identity's own verified state is the whole answer.
async fn required_closure(cache: &ErofsCache, digest: &str) -> Option<Vec<String>> {
    let manifest_path = cache.blob_path(digest).ok()?;
    let manifest_bytes = tokio::fs::read(&manifest_path).await.ok()?;
    let (_, manifest) = nession_erofs::oci::parse_manifest(&manifest_bytes).ok()?;
    let layer = manifest.layers.first()?;
    if layer.media_type == nession_erofs::oci::annotation::MEDIA_TYPE_EROFS {
        return Some(vec![layer.digest.clone()]);
    }
    if layer.media_type != nession_erofs::oci::annotation::MEDIA_TYPE_COMPOSITE {
        return None;
    }
    // The Composite descriptor itself is required; while it is still missing
    // or being fetched, its own state is the truthful aggregate.
    let descriptor_state = direct_observation(cache, &layer.digest).await;
    if descriptor_state.phase != ImageCachePhase::Verified {
        return Some(vec![layer.digest.clone()]);
    }
    let mut closure = vec![layer.digest.clone()];
    let Ok(descriptor_path) = cache.blob_path(&layer.digest) else {
        return Some(closure);
    };
    let Ok(descriptor_bytes) = tokio::fs::read(&descriptor_path).await else {
        return Some(closure);
    };
    let Ok(composite) = nession_erofs::oci::composite::parse_composite(&descriptor_bytes) else {
        return Some(closure);
    };
    let Ok(devices) = composite.closure() else {
        return Some(closure);
    };
    closure.extend(devices.into_iter().map(|descriptor| descriptor.digest));
    Some(closure)
}

fn aggregate_observation(
    digest: &str,
    observations: &[ImageCacheObservation],
) -> ImageCacheObservation {
    let any = |phase: ImageCachePhase| observations.iter().any(|item| item.phase == phase);
    let phase = if any(ImageCachePhase::Failed) || any(ImageCachePhase::Unavailable) {
        ImageCachePhase::Failed
    } else if any(ImageCachePhase::Verifying) {
        ImageCachePhase::Verifying
    } else if any(ImageCachePhase::Downloading) {
        ImageCachePhase::Downloading
    } else if any(ImageCachePhase::Resumable) {
        ImageCachePhase::Resumable
    } else if any(ImageCachePhase::Absent) {
        ImageCachePhase::Absent
    } else {
        ImageCachePhase::Verified
    };
    let verified = observations
        .iter()
        .filter(|item| item.phase == ImageCachePhase::Verified)
        .count();
    let total_known = observations
        .iter()
        .all(|item| item.total_bytes.is_some() && item.downloaded_bytes.is_some());
    let (downloaded_bytes, total_bytes) = if total_known {
        (
            Some(
                observations
                    .iter()
                    .filter_map(|item| item.downloaded_bytes)
                    .sum(),
            ),
            Some(
                observations
                    .iter()
                    .filter_map(|item| item.total_bytes)
                    .sum(),
            ),
        )
    } else {
        (None, None)
    };
    let active = matches!(
        phase,
        ImageCachePhase::Downloading | ImageCachePhase::Verifying
    );
    let updated_at = match phase {
        ImageCachePhase::Downloading | ImageCachePhase::Verifying => {
            match SystemTime::now().duration_since(UNIX_EPOCH) {
                Ok(duration) => duration.as_secs(),
                Err(_) => 0,
            }
        }
        _ => observations
            .iter()
            .map(|item| item.updated_at)
            .max()
            .unwrap_or(0),
    };
    let detail = match phase {
        ImageCachePhase::Verified => None,
        ImageCachePhase::Failed => {
            Some("a required image blob failed verification or preparation".to_string())
        }
        ImageCachePhase::Resumable => Some(format!(
            "{verified} of {} required image blobs verified; a partial download can resume",
            observations.len()
        )),
        ImageCachePhase::Downloading | ImageCachePhase::Verifying => Some(format!(
            "{verified} of {} required image blobs verified",
            observations.len()
        )),
        ImageCachePhase::Absent | ImageCachePhase::Unavailable => Some(format!(
            "{verified} of {} required image blobs verified",
            observations.len()
        )),
    };
    ImageCacheObservation {
        contract_version: IMAGE_CACHE_OBSERVATION_VERSION,
        digest: digest.to_string(),
        phase,
        downloaded_bytes,
        total_bytes,
        active,
        updated_at,
        detail,
    }
}

/// One explicit prepare/resume/retry result (#3796).
#[derive(Debug, Clone)]
pub struct PreparedImage {
    /// The aggregate state of the identity's required closure.
    pub observation: ImageCacheObservation,
    /// Every observed object the aggregate was derived from.
    pub observations: Vec<ImageCacheObservation>,
}

/// Fetch, resume or retry one authorized Image identity in this cache.
///
/// The intent is checked against the cache's own observation, so an
/// ineligible action is refused instead of silently downloading. Concurrent
/// callers share the transfer engine's per-digest single-flight work; a
/// repeated prepare observes the same verified bytes rather than fetching
/// them twice. A read never reaches this function.
pub async fn prepare_grant_image(
    cache: &ErofsCache,
    grant: &ManagedImageGrant,
    intent: SandboxImagePrepareIntent,
    origin: &ServerHttpOrigin,
    server_auth_token: &str,
) -> anyhow::Result<PreparedImage> {
    let registry = crate::config::ErofsRegistryConfig::default();
    let fetcher = nession_erofs::cache::discovery::SourceFetcher::new();
    let policy = ErofsFetchPolicy {
        registry: &registry,
        server_origin: Some(origin),
        server_auth_token,
        server_ca_path: None,
        fetcher: &fetcher,
    };
    prepare_grant_image_with_policy(cache, grant, intent, &policy).await
}

pub async fn prepare_grant_image_with_policy(
    cache: &ErofsCache,
    grant: &ManagedImageGrant,
    intent: SandboxImagePrepareIntent,
    policy: &ErofsFetchPolicy<'_>,
) -> anyhow::Result<PreparedImage> {
    if grant.digest.is_empty()
        || !nession_protocol::contracts::image::v1::is_valid_image_digest(&grant.digest)
    {
        anyhow::bail!("the authorized image identity is not a valid digest");
    }
    let (before, _) = identity_observations(cache, &grant.digest).await;
    match intent {
        SandboxImagePrepareIntent::Prepare => match before.phase {
            ImageCachePhase::Verified => return Ok(prepared_image(cache, &grant.digest).await),
            ImageCachePhase::Unavailable => {
                anyhow::bail!("this Agent has no EROFS cache for the image")
            }
            // An active transfer is already doing exactly this work. Return
            // the truthful in-flight observation instead of starting a second
            // download; the caller polls the same identity.
            ImageCachePhase::Downloading | ImageCachePhase::Verifying => {
                return Ok(PreparedImage {
                    observation: before.clone(),
                    observations: vec![before],
                })
            }
            _ => {}
        },
        SandboxImagePrepareIntent::Resume => {
            if before.phase != ImageCachePhase::Resumable {
                anyhow::bail!(
                    "resume requires a durable partial; the image is currently {}",
                    phase_word(before.phase)
                );
            }
        }
        SandboxImagePrepareIntent::Retry => {
            if before.phase != ImageCachePhase::Failed {
                anyhow::bail!(
                    "retry requires a failed cache state; the image is currently {}",
                    phase_word(before.phase)
                );
            }
        }
    }
    resolve_grant_image_with_policy(cache, grant, policy).await?;
    Ok(prepared_image(cache, &grant.digest).await)
}

async fn prepared_image(cache: &ErofsCache, digest: &str) -> PreparedImage {
    let (observation, observations) = identity_observations(cache, digest).await;
    PreparedImage {
        observation,
        observations,
    }
}

fn phase_word(phase: ImageCachePhase) -> &'static str {
    match phase {
        ImageCachePhase::Absent => "absent",
        ImageCachePhase::Resumable => "resumable",
        ImageCachePhase::Downloading => "downloading",
        ImageCachePhase::Verifying => "verifying",
        ImageCachePhase::Verified => "verified",
        ImageCachePhase::Failed => "failed",
        ImageCachePhase::Unavailable => "unavailable",
    }
}

/// The observation for an Agent with no configured EROFS cache.
pub fn unavailable_observation(digest: &str) -> ImageCacheObservation {
    ImageCacheObservation {
        contract_version: IMAGE_CACHE_OBSERVATION_VERSION,
        digest: digest.to_string(),
        phase: ImageCachePhase::Unavailable,
        downloaded_bytes: None,
        total_bytes: None,
        active: false,
        updated_at: unix_seconds(SystemTime::now()),
        detail: Some("this Agent has no EROFS cache configured".to_string()),
    }
}

/// Project one cached digest into the older Web-safe readiness vocabulary.
///
/// `preparing` covers resumable, downloading and verifying; only a verified
/// observation maps to `verified`.
pub async fn status(cache: &ErofsCache, digest: &str) -> ImageCacheStatus {
    ImageCacheStatus::from_observation(&observation(cache, digest).await)
}

fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use httptest::http::Response;
    use httptest::{matchers::*, Expectation, Server};
    use nession_erofs::digest_of_bytes;
    use nession_protocol::contracts::image::v1::ImageCacheState;

    #[tokio::test]
    async fn status_distinguishes_absent_verified_and_preparing_without_mutating() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = b"status image body".to_vec();
        let digest = digest_of_bytes(&bytes);
        let server = Server::run();
        server.expect(
            Expectation::matching(request::method_path("GET", format!("/blobs/{digest}")))
                .times(1)
                .respond_with(Response::builder().status(200).body(bytes.clone()).unwrap()),
        );
        let cache = ErofsCache::open_with_probe(dir.path(), "agent-test", false, &ProcMountsProbe)
            .await
            .unwrap();
        assert_eq!(status(&cache, &digest).await.state, ImageCacheState::Absent);
        let absent = observation(&cache, &digest).await;
        assert_eq!(absent.contract_version, IMAGE_CACHE_OBSERVATION_VERSION);
        assert_eq!(absent.phase, ImageCachePhase::Absent);
        assert!(!absent.active);
        let grant = DownloadGrant {
            url: server.url(&format!("/blobs/{digest}")).to_string(),
            token: "scoped-token".to_string(),
        };
        cache.get_or_fetch(&digest, &grant).await.unwrap();
        let verified = status(&cache, &digest).await;
        assert_eq!(verified.state, ImageCacheState::Verified);
        assert!(verified.detail.is_none());
        let verified_observation = observation(&cache, &digest).await;
        assert_eq!(verified_observation.phase, ImageCachePhase::Verified);
        assert_eq!(
            verified_observation.downloaded_bytes,
            Some(bytes.len() as u64)
        );
        assert!(!verified_observation.active);

        let other = format!("sha256:{}", "a".repeat(64));
        let partial = cache.partial_path(&other).unwrap();
        std::fs::write(&partial, b"partial").unwrap();
        let preparing = status(&cache, &other).await;
        assert_eq!(preparing.state, ImageCacheState::Preparing);
        assert!(preparing.detail.as_deref().unwrap().contains("partial"));
        let resumable = observation(&cache, &other).await;
        assert_eq!(resumable.phase, ImageCachePhase::Resumable);
        assert_eq!(resumable.downloaded_bytes, Some(b"partial".len() as u64));
        assert!(!resumable.active);
        assert_eq!(
            status(&cache, "sha256:not-a-digest").await.state,
            ImageCacheState::Failed
        );
    }

    #[test]
    fn server_http_origin_converts_ws_and_wss_and_rejects_invalid_inputs() {
        assert_eq!(
            ServerHttpOrigin::from_server_url("ws://nession.nhome.local/ws")
                .unwrap()
                .as_str(),
            "http://nession.nhome.local"
        );
        assert_eq!(
            ServerHttpOrigin::from_server_url("wss://nession.example.com:8443/ws?token=abc#frag")
                .unwrap()
                .as_str(),
            "https://nession.example.com:8443"
        );
        assert_eq!(
            ServerHttpOrigin::from_server_url("  ws://127.0.0.1:18080/custom/ws  ")
                .unwrap()
                .to_string(),
            "http://127.0.0.1:18080"
        );
        assert_eq!(
            ServerHttpOrigin::from_server_url("wss://[::1]:9443/ws")
                .unwrap()
                .as_str(),
            "https://[::1]:9443"
        );
        assert_eq!(
            ServerHttpOrigin::from_server_url("wss://user:pass@example.com:443/ws")
                .unwrap()
                .as_str(),
            "https://example.com"
        );
        assert_eq!(
            ServerHttpOrigin::from_server_url("ws://example.com:80/ws")
                .unwrap()
                .as_str(),
            "http://example.com"
        );

        for invalid in [
            "",
            "   ",
            "http://127.0.0.1:8080",
            "https://example.com/ws",
            "file:///etc/passwd",
            "ftp://example.com/ws",
            "not a url",
            "ws://",
            "wss:///ws",
        ] {
            assert!(
                ServerHttpOrigin::from_server_url(invalid).is_err(),
                "expected '{invalid}' to be rejected"
            );
        }
    }

    #[test]
    fn v2_manifest_repository_detects_only_validated_registry_routes() {
        let digest = format!("sha256:{}", "b".repeat(64));
        // A standard repository-scoped Manifest route yields the repository.
        assert_eq!(
            v2_manifest_repository(&format!("/v2/team/app/manifests/{digest}"), &digest),
            Some("team/app".to_string())
        );
        assert_eq!(
            v2_manifest_repository(&format!("/v2/app/manifests/{digest}"), &digest),
            Some("app".to_string())
        );
        // The proprietary compatibility route is not a /v2/ grant.
        assert_eq!(
            v2_manifest_repository(&format!("/images/blobs/{digest}"), &digest),
            None
        );
        // A blobs route is not the Manifest grant route.
        assert_eq!(
            v2_manifest_repository(&format!("/v2/team/app/blobs/{digest}"), &digest),
            None
        );
        // A digest mismatch, an empty repository and an invalid name fail closed.
        assert_eq!(
            v2_manifest_repository(&format!("/v2/team/app/manifests/{digest}"), "sha256:other"),
            None
        );
        assert_eq!(
            v2_manifest_repository(&format!("/v2//manifests/{digest}"), &digest),
            None
        );
        assert_eq!(
            v2_manifest_repository(&format!("/v2/Team/App/manifests/{digest}"), &digest),
            None
        );
    }
}

#[cfg(test)]
mod prepare_tests {
    use super::*;
    use httptest::http::Response;
    use httptest::{matchers::*, Expectation, Server};
    use nession_erofs::oci::config::{ImageConfig, RootFs, RuntimeConfig};
    use nession_erofs::oci::descriptor::Descriptor;
    use nession_erofs::oci::{to_bytes, Manifest, RawDocument};
    use nession_protocol::contracts::session::v1::{
        ManagedImageGrant, ManagedImageObjectGrant, ManagedImageRole,
    };
    use serde_json::Map;

    const ROUTE_PREFIX: &str = "/images/blobs/";

    struct Fixture {
        manifest: RawDocument,
        config: RawDocument,
        layer: RawDocument,
    }

    fn fixture(payload: &[u8]) -> Fixture {
        let layer = RawDocument::from_bytes(payload.to_vec());
        let config = ImageConfig {
            created: None,
            author: None,
            architecture: "amd64".to_string(),
            os: "linux".to_string(),
            os_version: None,
            os_features: Some(vec!["erofs".to_string()]),
            variant: None,
            config: RuntimeConfig::default(),
            rootfs: RootFs {
                fs_type: "layers".to_string(),
                diff_ids: vec![layer.digest().to_string()],
                extra: Map::new(),
            },
            history: Vec::new(),
            extra: Map::new(),
        };
        let config = RawDocument::from_bytes(to_bytes(&config).unwrap());
        let manifest = Manifest {
            schema_version: 2,
            media_type: Some(nession_erofs::oci::MEDIA_TYPE_MANIFEST.to_string()),
            config: Descriptor {
                media_type: nession_erofs::oci::MEDIA_TYPE_CONFIG.to_string(),
                digest: config.digest().to_string(),
                size: config.size().unwrap(),
                urls: None,
                annotations: None,
                platform: None,
                artifact_type: None,
                data: None,
                extra: Map::new(),
            },
            layers: vec![Descriptor {
                media_type: nession_erofs::oci::MEDIA_TYPE_EROFS.to_string(),
                digest: layer.digest().to_string(),
                size: layer.size().unwrap(),
                urls: None,
                annotations: None,
                platform: None,
                artifact_type: None,
                data: None,
                extra: Map::new(),
            }],
            subject: None,
            artifact_type: None,
            annotations: None,
            extra: Map::new(),
        };
        Fixture {
            manifest: RawDocument::from_bytes(to_bytes(&manifest).unwrap()),
            config,
            layer,
        }
    }

    fn grant(fixture: &Fixture) -> ManagedImageGrant {
        let object = |digest: &str, media_type: &str, size: u64| ManagedImageObjectGrant {
            digest: digest.to_string(),
            media_type: media_type.to_string(),
            size_bytes: size,
            path: format!("{ROUTE_PREFIX}{digest}"),
        };
        ManagedImageGrant {
            role: ManagedImageRole::Base,
            digest: fixture.manifest.digest().to_string(),
            path: format!("{ROUTE_PREFIX}{}", fixture.manifest.digest()),
            target: None,
            objects: vec![
                object(
                    fixture.manifest.digest(),
                    nession_erofs::oci::MEDIA_TYPE_MANIFEST,
                    fixture.manifest.size().unwrap(),
                ),
                object(
                    fixture.config.digest(),
                    nession_erofs::oci::MEDIA_TYPE_CONFIG,
                    fixture.config.size().unwrap(),
                ),
                object(
                    fixture.layer.digest(),
                    nession_erofs::oci::MEDIA_TYPE_EROFS,
                    fixture.layer.size().unwrap(),
                ),
            ],
            sources: Vec::new(),
        }
    }

    async fn cache(root: &std::path::Path) -> ErofsCache {
        ErofsCache::open_with_probe(root, "agent-prepare", false, &ProcMountsProbe)
            .await
            .unwrap()
    }

    async fn write_blob(cache: &ErofsCache, digest: &str, bytes: &[u8]) {
        let path = cache.blob_path(digest).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn serve(server: &Server, bytes: &[u8], digest: &str, times: usize) {
        server.expect(
            Expectation::matching(request::method_path(
                "GET",
                format!("{ROUTE_PREFIX}{digest}"),
            ))
            .times(times)
            .respond_with(
                Response::builder()
                    .status(200)
                    .body(bytes.to_vec())
                    .unwrap(),
            ),
        );
    }

    fn origin(server: &Server) -> ServerHttpOrigin {
        let ws_url = server
            .url("/ws")
            .to_string()
            .replacen("http://", "ws://", 1);
        ServerHttpOrigin::from_server_url(&ws_url).unwrap()
    }

    fn unused_origin() -> ServerHttpOrigin {
        ServerHttpOrigin::from_server_url("ws://127.0.0.1:1/ws").unwrap()
    }

    #[tokio::test]
    async fn a_manifest_observation_aggregates_its_required_layer() {
        let dir = tempfile::tempdir().unwrap();
        let cache = cache(dir.path()).await;
        let fixture = fixture(b"the only required layer");
        write_blob(&cache, fixture.manifest.digest(), fixture.manifest.bytes()).await;

        // The Manifest metadata is verified, but the image is not mount-ready
        // until its EROFS layer is.
        let (absent, observations) = identity_observations(&cache, fixture.manifest.digest()).await;
        assert_eq!(absent.phase, ImageCachePhase::Absent);
        assert_eq!(observations.len(), 1);
        assert_eq!(observations[0].digest, fixture.layer.digest());

        write_blob(&cache, fixture.layer.digest(), fixture.layer.bytes()).await;
        let (verified, observations) =
            identity_observations(&cache, fixture.manifest.digest()).await;
        assert_eq!(verified.phase, ImageCachePhase::Verified);
        assert_eq!(verified.total_bytes, Some(fixture.layer.size().unwrap()));
        assert_eq!(observations.len(), 1);

        // Corrupted bytes are a failure, never a verified cache hit.
        write_blob(&cache, fixture.layer.digest(), b"not the layer").await;
        let (failed, _) = identity_observations(&cache, fixture.manifest.digest()).await;
        assert_eq!(failed.phase, ImageCachePhase::Failed);
        assert!(failed.detail.unwrap().contains("failed verification"));

        // A surviving partial is resumable, not active.
        std::fs::remove_file(cache.blob_path(fixture.layer.digest()).unwrap()).unwrap();
        let partial = cache.partial_path(fixture.layer.digest()).unwrap();
        std::fs::create_dir_all(partial.parent().unwrap()).unwrap();
        std::fs::write(&partial, b"half").unwrap();
        let (resumable, _) = identity_observations(&cache, fixture.manifest.digest()).await;
        assert_eq!(resumable.phase, ImageCachePhase::Resumable);
        assert!(!resumable.active);
    }

    #[tokio::test]
    async fn prepare_requires_the_matching_explicit_intent() {
        let dir = tempfile::tempdir().unwrap();
        let cache = cache(dir.path()).await;
        let fixture = fixture(b"verified layer bytes");
        write_blob(&cache, fixture.manifest.digest(), fixture.manifest.bytes()).await;
        write_blob(&cache, fixture.layer.digest(), fixture.layer.bytes()).await;
        let grant = grant(&fixture);

        for (intent, word) in [
            (SandboxImagePrepareIntent::Resume, "resume"),
            (SandboxImagePrepareIntent::Retry, "retry"),
        ] {
            let error = prepare_grant_image(&cache, &grant, intent, &unused_origin(), "token")
                .await
                .expect_err("an ineligible intent is refused");
            assert!(format!("{error:#}").contains(word), "{error:#}");
        }

        let prepared = prepare_grant_image(
            &cache,
            &grant,
            SandboxImagePrepareIntent::Prepare,
            &unused_origin(),
            "token",
        )
        .await
        .expect("a verified identity is a no-op prepare");
        assert_eq!(prepared.observation.phase, ImageCachePhase::Verified);
        assert_eq!(prepared.observations.len(), 1);
    }

    #[tokio::test]
    async fn prepare_fetches_an_absent_manifest_closure_exactly_once() {
        let dir = tempfile::tempdir().unwrap();
        let cache = cache(dir.path()).await;
        let fixture = fixture(b"payload fetched exactly once");
        let server = Server::run();
        serve(
            &server,
            fixture.manifest.bytes(),
            fixture.manifest.digest(),
            1,
        );
        serve(&server, fixture.config.bytes(), fixture.config.digest(), 1);
        serve(&server, fixture.layer.bytes(), fixture.layer.digest(), 1);
        let grant = grant(&fixture);

        let first = prepare_grant_image(
            &cache,
            &grant,
            SandboxImagePrepareIntent::Prepare,
            &origin(&server),
            "token",
        )
        .await
        .unwrap();
        assert_eq!(first.observation.phase, ImageCachePhase::Verified);

        let second = prepare_grant_image(
            &cache,
            &grant,
            SandboxImagePrepareIntent::Prepare,
            &origin(&server),
            "token",
        )
        .await
        .unwrap();
        assert_eq!(second.observation.phase, ImageCachePhase::Verified);
    }

    #[tokio::test]
    async fn concurrent_prepares_share_one_closure_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let cache = cache(dir.path()).await;
        let fixture = fixture(b"one shared transfer");
        let server = Server::run();
        serve(
            &server,
            fixture.manifest.bytes(),
            fixture.manifest.digest(),
            1,
        );
        serve(&server, fixture.config.bytes(), fixture.config.digest(), 1);
        serve(&server, fixture.layer.bytes(), fixture.layer.digest(), 1);
        let grant = grant(&fixture);

        let origin = origin(&server);
        let (left, right) = tokio::join!(
            prepare_grant_image(
                &cache,
                &grant,
                SandboxImagePrepareIntent::Prepare,
                &origin,
                "token",
            ),
            prepare_grant_image(
                &cache,
                &grant,
                SandboxImagePrepareIntent::Prepare,
                &origin,
                "token",
            )
        );
        assert_eq!(left.unwrap().observation.phase, ImageCachePhase::Verified);
        assert_eq!(right.unwrap().observation.phase, ImageCachePhase::Verified);
    }

    #[tokio::test]
    async fn retry_refetches_a_corrupt_versioned_layer() {
        let dir = tempfile::tempdir().unwrap();
        let cache = cache(dir.path()).await;
        let fixture = fixture(b"retryable layer bytes");
        let server = Server::run();
        serve(
            &server,
            fixture.manifest.bytes(),
            fixture.manifest.digest(),
            1,
        );
        serve(&server, fixture.config.bytes(), fixture.config.digest(), 1);
        serve(&server, fixture.layer.bytes(), fixture.layer.digest(), 2);
        let grant = grant(&fixture);

        prepare_grant_image(
            &cache,
            &grant,
            SandboxImagePrepareIntent::Prepare,
            &origin(&server),
            "token",
        )
        .await
        .unwrap();
        write_blob(&cache, fixture.layer.digest(), b"corrupted").await;
        let (failed, _) = identity_observations(&cache, fixture.manifest.digest()).await;
        assert_eq!(failed.phase, ImageCachePhase::Failed);

        let retried = prepare_grant_image(
            &cache,
            &grant,
            SandboxImagePrepareIntent::Retry,
            &origin(&server),
            "token",
        )
        .await
        .unwrap();
        assert_eq!(retried.observation.phase, ImageCachePhase::Verified);
        assert_eq!(
            std::fs::read(cache.blob_path(fixture.layer.digest()).unwrap()).unwrap(),
            fixture.layer.bytes()
        );
    }

    #[tokio::test]
    async fn sc04_oci_direct_pull_multi_source_fallback_and_security_isolation() {
        use axum::extract::Path as AxumPath;
        use axum::http::{header, HeaderMap, StatusCode};
        use axum::response::IntoResponse;
        use axum::routing::get;
        use axum::Router;
        use nession_erofs::cache::discovery::SourceFetcher;
        use nession_erofs::oci::{
            parse_config, to_bytes, Descriptor, Index, Manifest, Platform, RawDocument,
            MEDIA_TYPE_CONFIG, MEDIA_TYPE_EROFS, MEDIA_TYPE_INDEX, MEDIA_TYPE_MANIFEST,
        };
        use nession_protocol::contracts::session::v1::{
            ImageDistributionAuthMode, ImageDistributionSource, ImageDistributionSourceKind,
        };
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        const SERVER_TOKEN: &str = "secret-server-token-5845";
        const ANON_TOKEN: &str = "anon-oci-bearer-token";

        let host_arch = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            other => other,
        };
        let layer_bytes = b"sc04-verified-erofs-layer-bytes-0123456789abcdef".to_vec();
        let layer = RawDocument::from_bytes(layer_bytes.clone());
        let config_json = serde_json::json!({
            "architecture": host_arch,
            "os": "linux",
            "os.features": ["erofs"],
            "rootfs": { "type": "layers", "diff_ids": [layer.digest()] },
            "config": {}
        })
        .to_string()
        .into_bytes();
        let config = RawDocument::from_bytes(config_json);
        let (_, _) = parse_config(config.bytes()).unwrap();
        let manifest_struct = Manifest {
            schema_version: 2,
            media_type: Some(MEDIA_TYPE_MANIFEST.to_string()),
            config: Descriptor {
                media_type: MEDIA_TYPE_CONFIG.to_string(),
                digest: config.digest().to_string(),
                size: config.size().unwrap(),
                urls: None,
                annotations: None,
                platform: None,
                artifact_type: None,
                data: None,
                extra: serde_json::Map::new(),
            },
            layers: vec![Descriptor {
                media_type: MEDIA_TYPE_EROFS.to_string(),
                digest: layer.digest().to_string(),
                size: layer.size().unwrap(),
                urls: None,
                annotations: None,
                platform: None,
                artifact_type: None,
                data: None,
                extra: serde_json::Map::new(),
            }],
            subject: None,
            artifact_type: None,
            annotations: None,
            extra: serde_json::Map::new(),
        };
        let manifest = RawDocument::from_bytes(to_bytes(&manifest_struct).unwrap());
        let index_struct = Index {
            schema_version: 2,
            media_type: Some(MEDIA_TYPE_INDEX.to_string()),
            manifests: vec![Descriptor {
                media_type: MEDIA_TYPE_MANIFEST.to_string(),
                digest: manifest.digest().to_string(),
                size: manifest.size().unwrap(),
                urls: None,
                annotations: None,
                platform: Some(Platform {
                    os: "linux".to_string(),
                    architecture: host_arch.to_string(),
                    os_features: Some(vec!["erofs".to_string()]),
                    ..Platform::default()
                }),
                artifact_type: None,
                data: None,
                extra: serde_json::Map::new(),
            }],
            annotations: None,
            extra: serde_json::Map::new(),
        };
        let index_doc = RawDocument::from_bytes(to_bytes(&index_struct).unwrap());

        let external_auth_headers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let saw_range_resume = Arc::new(AtomicBool::new(false));
        let server_spa_fallback = Arc::new(AtomicBool::new(false));
        let server_saw_token = Arc::new(AtomicBool::new(false));

        // 1. Rogue redirect target (never allowlisted).
        let rogue_app = Router::new().route(
            "/rogue",
            get({
                let rec = Arc::clone(&external_auth_headers);
                move |headers: HeaderMap| {
                    let rec = Arc::clone(&rec);
                    async move {
                        if let Some(v) = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                        {
                            rec.lock().unwrap().push(v.to_string());
                        }
                        (StatusCode::OK, b"rogue".to_vec())
                    }
                }
            }),
        );
        let rogue_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rogue_addr = rogue_listener.local_addr().unwrap();
        let rogue_handle = tokio::spawn(async move {
            let _ = axum::serve(rogue_listener, rogue_app).await;
        });

        // 2. Allowlisted CDN listener supporting HTTP Range resume (206 Content-Range).
        let cdn_app = Router::new().route(
            "/cdn/layer",
            get({
                let rec = Arc::clone(&external_auth_headers);
                let body = layer_bytes.clone();
                let saw_range = Arc::clone(&saw_range_resume);
                move |headers: HeaderMap| {
                    let rec = Arc::clone(&rec);
                    let body = body.clone();
                    let saw_range = Arc::clone(&saw_range);
                    async move {
                        if let Some(v) = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                        {
                            rec.lock().unwrap().push(v.to_string());
                        }
                        if let Some(range) =
                            headers.get(header::RANGE).and_then(|v| v.to_str().ok())
                        {
                            if let Some(start_str) = range
                                .strip_prefix("bytes=")
                                .and_then(|s| s.strip_suffix('-'))
                            {
                                if let Ok(start) = start_str.parse::<usize>() {
                                    if start < body.len() {
                                        saw_range.store(true, Ordering::SeqCst);
                                        let total = body.len();
                                        let end = total - 1;
                                        return (
                                            StatusCode::PARTIAL_CONTENT,
                                            [
                                                (
                                                    header::CONTENT_TYPE,
                                                    MEDIA_TYPE_EROFS.to_string(),
                                                ),
                                                (
                                                    header::CONTENT_RANGE,
                                                    format!("bytes {start}-{end}/{total}"),
                                                ),
                                            ],
                                            body[start..].to_vec(),
                                        )
                                            .into_response();
                                    }
                                }
                            }
                        }
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, MEDIA_TYPE_EROFS.to_string())],
                            body,
                        )
                            .into_response()
                    }
                }
            }),
        );
        let cdn_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cdn_addr = cdn_listener.local_addr().unwrap();
        let cdn_handle = tokio::spawn(async move {
            let _ = axum::serve(cdn_listener, cdn_app).await;
        });

        // 3. External OCI Registry supporting same-origin 401 anonymous Bearer challenge
        //    (matching ghcr.io/token), Index, 307 CDN, unapproved 307 redirect, and tampered bytes.
        let cdn_url = format!("http://{cdn_addr}/cdn/layer");
        let rogue_url = format!("http://{rogue_addr}/rogue");
        let oci_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let oci_addr = oci_listener.local_addr().unwrap();
        let realm = format!("http://{oci_addr}/token");
        let check_oci_auth = {
            let rec = Arc::clone(&external_auth_headers);
            let realm = realm.clone();
            move |headers: &HeaderMap, repo: &str| -> Option<axum::response::Response> {
                if let Some(v) = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                {
                    rec.lock().unwrap().push(v.to_string());
                    if v == format!("Bearer {ANON_TOKEN}") {
                        return None;
                    }
                }
                let challenge = format!(
                    "Bearer realm=\"{realm}\",service=\"mock-oci\",scope=\"repository:{repo}:pull\""
                );
                Some(
                    (
                        StatusCode::UNAUTHORIZED,
                        [(header::WWW_AUTHENTICATE, challenge)],
                        Vec::<u8>::new(),
                    )
                        .into_response(),
                )
            }
        };

        let oci_app = Router::new()
            .route(
                "/token",
                get({
                    let rec = Arc::clone(&external_auth_headers);
                    move |headers: HeaderMap| {
                        let rec = Arc::clone(&rec);
                        async move {
                            if let Some(v) = headers
                                .get(header::AUTHORIZATION)
                                .and_then(|v| v.to_str().ok())
                            {
                                rec.lock().unwrap().push(v.to_string());
                            }
                            (
                                StatusCode::OK,
                                [(header::CONTENT_TYPE, "application/json".to_string())],
                                serde_json::json!({ "token": ANON_TOKEN })
                                    .to_string()
                                    .into_bytes(),
                            )
                        }
                    }
                }),
            )
            .route(
                "/v2/{ns}/{name}/manifests/{reference}",
                get({
                    let check = check_oci_auth.clone();
                    let index_doc = index_doc.clone();
                    let manifest = manifest.clone();
                    move |AxumPath((ns, name, reference)): AxumPath<(String, String, String)>,
                          headers: HeaderMap| {
                        let check = check.clone();
                        let index_doc = index_doc.clone();
                        let manifest = manifest.clone();
                        async move {
                            let repo = format!("{ns}/{name}");
                            if let Some(resp) = check(&headers, &repo) {
                                return resp;
                            }
                            if reference == manifest.digest() {
                                return (
                                    StatusCode::OK,
                                    [
                                        (header::CONTENT_TYPE, MEDIA_TYPE_MANIFEST.to_string()),
                                        (
                                            header::HeaderName::from_static(
                                                "docker-content-digest",
                                            ),
                                            manifest.digest().to_string(),
                                        ),
                                    ],
                                    manifest.bytes().to_vec(),
                                )
                                    .into_response();
                            }
                            (
                                StatusCode::OK,
                                [
                                    (header::CONTENT_TYPE, MEDIA_TYPE_INDEX.to_string()),
                                    (
                                        header::HeaderName::from_static("docker-content-digest"),
                                        index_doc.digest().to_string(),
                                    ),
                                ],
                                index_doc.bytes().to_vec(),
                            )
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/v2/{ns}/{name}/blobs/{digest}",
                get({
                    let check = check_oci_auth.clone();
                    let config = config.clone();
                    let layer = layer.clone();
                    let cdn_url = cdn_url.clone();
                    let rogue_url = rogue_url.clone();
                    move |AxumPath((ns, name, digest)): AxumPath<(String, String, String)>,
                          headers: HeaderMap| {
                        let check = check.clone();
                        let config = config.clone();
                        let layer = layer.clone();
                        let cdn_url = cdn_url.clone();
                        let rogue_url = rogue_url.clone();
                        async move {
                            let repo = format!("{ns}/{name}");
                            if let Some(resp) = check(&headers, &repo) {
                                return resp;
                            }
                            if digest == config.digest() {
                                return (
                                    StatusCode::OK,
                                    [
                                        (header::CONTENT_TYPE, MEDIA_TYPE_CONFIG.to_string()),
                                        (
                                            header::HeaderName::from_static(
                                                "docker-content-digest",
                                            ),
                                            config.digest().to_string(),
                                        ),
                                    ],
                                    config.bytes().to_vec(),
                                )
                                    .into_response();
                            }
                            if digest == layer.digest() {
                                if name == "rogue-redir" {
                                    return (
                                        StatusCode::TEMPORARY_REDIRECT,
                                        [(header::LOCATION, rogue_url)],
                                    )
                                        .into_response();
                                }
                                if name == "tampered" {
                                    let mut bad = layer.bytes().to_vec();
                                    bad[0] ^= 0xFF;
                                    return (
                                        StatusCode::OK,
                                        [
                                            (header::CONTENT_TYPE, MEDIA_TYPE_EROFS.to_string()),
                                            (
                                                header::HeaderName::from_static(
                                                    "docker-content-digest",
                                                ),
                                                digest,
                                            ),
                                        ],
                                        bad,
                                    )
                                        .into_response();
                                }
                                return (
                                    StatusCode::TEMPORARY_REDIRECT,
                                    [(header::LOCATION, cdn_url)],
                                )
                                    .into_response();
                            }
                            StatusCode::NOT_FOUND.into_response()
                        }
                    }
                }),
            );
        let oci_handle = tokio::spawn(async move {
            let _ = axum::serve(oci_listener, oci_app).await;
        });

        // 5. Mock Server /v2/ accepting SERVER_TOKEN (or returning 200 text/html SPA fallback).
        let server_app = Router::new()
            .route(
                "/v2/{ns}/{name}/manifests/{reference}",
                get({
                    let spa = Arc::clone(&server_spa_fallback);
                    let saw = Arc::clone(&server_saw_token);
                    let manifest = manifest.clone();
                    move |headers: HeaderMap| {
                        let spa = Arc::clone(&spa);
                        let saw = Arc::clone(&saw);
                        let manifest = manifest.clone();
                        async move {
                            if spa.load(Ordering::SeqCst) {
                                return (
                                    StatusCode::OK,
                                    [(
                                        header::CONTENT_TYPE,
                                        "text/html; charset=utf-8".to_string(),
                                    )],
                                    b"<!doctype html><html>SPA</html>".to_vec(),
                                )
                                    .into_response();
                            }
                            let ok = headers
                                .get(header::AUTHORIZATION)
                                .and_then(|v| v.to_str().ok())
                                == Some(&format!("Bearer {SERVER_TOKEN}"));
                            if !ok {
                                return StatusCode::UNAUTHORIZED.into_response();
                            }
                            saw.store(true, Ordering::SeqCst);
                            (
                                StatusCode::OK,
                                [
                                    (header::CONTENT_TYPE, MEDIA_TYPE_MANIFEST.to_string()),
                                    (
                                        header::HeaderName::from_static("docker-content-digest"),
                                        manifest.digest().to_string(),
                                    ),
                                ],
                                manifest.bytes().to_vec(),
                            )
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/v2/{ns}/{name}/blobs/{digest}",
                get({
                    let spa = Arc::clone(&server_spa_fallback);
                    let config = config.clone();
                    let layer = layer.clone();
                    move |AxumPath((_ns, _name, digest)): AxumPath<(String, String, String)>| {
                        let spa = Arc::clone(&spa);
                        let config = config.clone();
                        let layer = layer.clone();
                        async move {
                            if spa.load(Ordering::SeqCst) {
                                return (
                                    StatusCode::OK,
                                    [(header::CONTENT_TYPE, "text/html".to_string())],
                                    b"<html>SPA</html>".to_vec(),
                                )
                                    .into_response();
                            }
                            if digest == config.digest() {
                                return (
                                    StatusCode::OK,
                                    [(header::CONTENT_TYPE, MEDIA_TYPE_CONFIG.to_string())],
                                    config.bytes().to_vec(),
                                )
                                    .into_response();
                            }
                            if digest == layer.digest() {
                                return (
                                    StatusCode::OK,
                                    [(header::CONTENT_TYPE, MEDIA_TYPE_EROFS.to_string())],
                                    layer.bytes().to_vec(),
                                )
                                    .into_response();
                            }
                            StatusCode::NOT_FOUND.into_response()
                        }
                    }
                }),
            );
        let server_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_listener.local_addr().unwrap();
        let server_handle = tokio::spawn(async move {
            let _ = axum::serve(server_listener, server_app).await;
        });
        let server_origin =
            ServerHttpOrigin::from_server_url(&format!("ws://{server_addr}/ws")).unwrap();
        let fetcher = Arc::new(SourceFetcher::new());

        // Subtest A: default_registry = "server" fetches from Server /v2/ using SERVER_TOKEN.
        {
            let dir = tempfile::tempdir().unwrap();
            let cache_a = cache(dir.path()).await;
            let reg_cfg = crate::config::ErofsRegistryConfig {
                default_registry: "server".to_string(),
                insecure_registries: Vec::new(),
                redirect_hosts: vec![cdn_addr.to_string()],
                allowed_registries: Vec::new(),
            };
            let policy = ErofsFetchPolicy {
                registry: &reg_cfg,
                server_origin: Some(&server_origin),
                server_auth_token: SERVER_TOKEN,
                server_ca_path: None,
                fetcher: &fetcher,
            };
            let resolved = resolve_oci_reference_image(&cache_a, "team/tool:v1", &policy)
                .await
                .unwrap();
            assert!(server_saw_token.load(Ordering::SeqCst));
            assert_eq!(resolved.manifest_digest.as_deref(), Some(manifest.digest()));
            assert_eq!(resolved.layer_digest, layer.digest());
            assert_eq!(
                resolved.source_provenance.as_ref().map(|p| p.kind.label()),
                Some("server")
            );
        }

        // Subtest B: Direct OCI ref via default_registry prefix expansion + explicit ref,
        // Index -> 401 anonymous Bearer -> allowlisted 307 CDN -> Range resume.
        {
            let dir = tempfile::tempdir().unwrap();
            let cache_b = cache(dir.path()).await;
            let partial = cache_b.partial_path(layer.digest()).unwrap();
            std::fs::create_dir_all(partial.parent().unwrap()).unwrap();
            std::fs::write(&partial, &layer_bytes[..16]).unwrap();

            let reg_cfg = crate::config::ErofsRegistryConfig {
                default_registry: format!("{oci_addr}/bestnathan"),
                insecure_registries: vec![oci_addr.to_string()],
                redirect_hosts: vec![cdn_addr.to_string()],
                allowed_registries: Vec::new(),
            };
            let policy = ErofsFetchPolicy {
                registry: &reg_cfg,
                server_origin: Some(&server_origin),
                server_auth_token: SERVER_TOKEN,
                server_ca_path: None,
                fetcher: &fetcher,
            };
            let resolved = resolve_oci_reference_image(&cache_b, "jq:1.5.1", &policy)
                .await
                .unwrap();
            assert!(
                saw_range_resume.load(Ordering::SeqCst),
                "expected CDN Range resume from pre-seeded partial file"
            );
            assert_eq!(resolved.manifest_digest.as_deref(), Some(manifest.digest()));
            assert_eq!(
                std::fs::read(cache_b.blob_path(layer.digest()).unwrap()).unwrap(),
                layer_bytes
            );
            assert_eq!(
                resolved
                    .source_provenance
                    .as_ref()
                    .map(|p| p.repository.as_str()),
                Some("bestnathan/jq")
            );
            // Explicit registry overrides default_registry.
            let dir2 = tempfile::tempdir().unwrap();
            let cache2 = cache(dir2.path()).await;
            let explicit =
                resolve_oci_reference_image(&cache2, &format!("{oci_addr}/aaa/jq:1.5.1"), &policy)
                    .await
                    .unwrap();
            assert_eq!(
                explicit
                    .source_provenance
                    .as_ref()
                    .map(|p| p.repository.as_str()),
                Some("aaa/jq")
            );
        }

        // Subtest C: Dual-source fallback when Server /v2/ returns HTML SPA fallback.
        {
            server_spa_fallback.store(true, Ordering::SeqCst);
            let dir = tempfile::tempdir().unwrap();
            let cache_c = cache(dir.path()).await;
            let reg_cfg = crate::config::ErofsRegistryConfig {
                default_registry: "server".to_string(),
                insecure_registries: vec![oci_addr.to_string()],
                redirect_hosts: vec![cdn_addr.to_string()],
                allowed_registries: Vec::new(),
            };
            let policy = ErofsFetchPolicy {
                registry: &reg_cfg,
                server_origin: Some(&server_origin),
                server_auth_token: SERVER_TOKEN,
                server_ca_path: None,
                fetcher: &fetcher,
            };
            let mut dual_grant = grant(&fixture(b"unused"));
            dual_grant.digest = manifest.digest().to_string();
            dual_grant.path = format!("/v2/team/tool/manifests/{}", manifest.digest());
            dual_grant.objects = vec![
                ManagedImageObjectGrant {
                    digest: manifest.digest().to_string(),
                    media_type: MEDIA_TYPE_MANIFEST.to_string(),
                    size_bytes: manifest.size().unwrap(),
                    path: format!("/v2/team/tool/manifests/{}", manifest.digest()),
                },
                ManagedImageObjectGrant {
                    digest: config.digest().to_string(),
                    media_type: MEDIA_TYPE_CONFIG.to_string(),
                    size_bytes: config.size().unwrap(),
                    path: format!("/v2/team/tool/blobs/{}", config.digest()),
                },
                ManagedImageObjectGrant {
                    digest: layer.digest().to_string(),
                    media_type: MEDIA_TYPE_EROFS.to_string(),
                    size_bytes: layer.size().unwrap(),
                    path: format!("/v2/team/tool/blobs/{}", layer.digest()),
                },
            ];
            dual_grant.sources = vec![
                ImageDistributionSource {
                    kind: ImageDistributionSourceKind::ServerRegistry,
                    origin: None,
                    repository: "team/tool".to_string(),
                    auth_mode: ImageDistributionAuthMode::ServerToken,
                    redirect_hosts: Vec::new(),
                },
                ImageDistributionSource {
                    kind: ImageDistributionSourceKind::OciRegistry,
                    origin: Some(format!("http://{oci_addr}")),
                    repository: "bestnathan/tool".to_string(),
                    auth_mode: ImageDistributionAuthMode::Anonymous,
                    redirect_hosts: vec![cdn_addr.to_string(), rogue_addr.to_string()],
                },
            ];
            let resolved = resolve_grant_image_with_policy(&cache_c, &dual_grant, &policy)
                .await
                .unwrap();
            assert_eq!(resolved.manifest_digest.as_deref(), Some(manifest.digest()));
            let prov = resolved.source_provenance.expect("provenance");
            assert_eq!(prov.kind.label(), "upstream");
            assert_eq!(prov.origin, format!("http://{oci_addr}"));
            assert!(!format!("{prov:?}").contains(SERVER_TOKEN));
            assert!(!format!("{prov:?}").contains(ANON_TOKEN));

            // Unapproved 307 redirect host fails closed even if listed in grant.sources[].redirect_hosts.
            let dir_rogue = tempfile::tempdir().unwrap();
            let cache_rogue = cache(dir_rogue.path()).await;
            let mut rogue_grant = dual_grant.clone();
            rogue_grant.sources = vec![ImageDistributionSource {
                kind: ImageDistributionSourceKind::OciRegistry,
                origin: Some(format!("http://{oci_addr}")),
                repository: "bestnathan/rogue-redir".to_string(),
                auth_mode: ImageDistributionAuthMode::Anonymous,
                redirect_hosts: vec![rogue_addr.to_string()],
            }];
            assert!(
                resolve_grant_image_with_policy(&cache_rogue, &rogue_grant, &policy)
                    .await
                    .is_err(),
                "grant redirect_hosts must NEVER widen Agent redirect_hosts allowlist"
            );

            // Tampered layer fails closed without publishing Ready/Verified.
            let dir_bad = tempfile::tempdir().unwrap();
            let cache_bad = cache(dir_bad.path()).await;
            let mut tampered_grant = dual_grant.clone();
            tampered_grant.sources = vec![ImageDistributionSource {
                kind: ImageDistributionSourceKind::OciRegistry,
                origin: Some(format!("http://{oci_addr}")),
                repository: "bestnathan/tampered".to_string(),
                auth_mode: ImageDistributionAuthMode::Anonymous,
                redirect_hosts: Vec::new(),
            }];
            assert!(
                resolve_grant_image_with_policy(&cache_bad, &tampered_grant, &policy)
                    .await
                    .is_err(),
                "tampered layer bytes must fail closed"
            );
            assert_ne!(
                observation(&cache_bad, layer.digest()).await.phase,
                ImageCachePhase::Verified
            );

            // allowed_registries lockdown rejects unlisted registry.
            let locked_cfg = crate::config::ErofsRegistryConfig {
                default_registry: "server".to_string(),
                insecure_registries: vec![oci_addr.to_string()],
                redirect_hosts: vec![cdn_addr.to_string()],
                allowed_registries: vec!["ghcr.io/only-this".to_string()],
            };
            let locked_policy = ErofsFetchPolicy {
                registry: &locked_cfg,
                server_origin: Some(&server_origin),
                server_auth_token: SERVER_TOKEN,
                server_ca_path: None,
                fetcher: &fetcher,
            };
            assert!(
                resolve_oci_reference_image(
                    &cache_c,
                    &format!("{oci_addr}/bestnathan/jq:1.5.1"),
                    &locked_policy
                )
                .await
                .is_err(),
                "allowed_registries must reject unlisted registry"
            );

            // Non-loopback plaintext HTTP rejected unless listed in insecure_registries,
            // and unqualified scheme defaults strictly to HTTPS.
            let parsed_lan =
                nession_erofs::registry::parse_oci_reference("192.168.2.123:2233/team/jq:1.0")
                    .unwrap();
            let def_server = nession_erofs::registry::DefaultRegistry::parse("server").unwrap();
            let lan_https =
                nession_erofs::registry::resolve_oci_reference(&parsed_lan, &def_server, &[])
                    .unwrap();
            assert!(matches!(
                lan_https,
                nession_erofs::registry::ResolvedOciTarget::Oci {
                    ref origin,
                    insecure_http: false,
                    ..
                } if origin == "https://192.168.2.123:2233"
            ));
            let lan_http_url = url::Url::parse("http://192.168.2.123:2233").unwrap();
            assert!(
                nession_erofs::registry::RegistryAuthority::from_url_with_policy(
                    &lan_http_url,
                    false
                )
                .is_err(),
                "non-loopback plaintext HTTP must fail closed without insecure_registries"
            );
            let lan_ok = nession_erofs::registry::resolve_oci_reference(
                &parsed_lan,
                &def_server,
                &["192.168.2.123:2233".to_string()],
            )
            .unwrap();
            assert!(matches!(
                lan_ok,
                nession_erofs::registry::ResolvedOciTarget::Oci {
                    insecure_http: true,
                    ..
                }
            ));
            // Grant pointing to plaintext non-loopback HTTP also fails closed.
            let mut lan_http_grant = dual_grant.clone();
            lan_http_grant.sources = vec![ImageDistributionSource {
                kind: ImageDistributionSourceKind::OciRegistry,
                origin: Some("http://192.168.2.123:2233".to_string()),
                repository: "team/jq".to_string(),
                auth_mode: ImageDistributionAuthMode::Anonymous,
                redirect_hosts: Vec::new(),
            }];
            assert!(
                resolve_grant_image_with_policy(&cache_c, &lan_http_grant, &policy)
                    .await
                    .is_err(),
                "grant with non-loopback plaintext HTTP must fail closed without insecure_registries"
            );
        }

        // Strict token isolation proof: SERVER_TOKEN must NEVER appear on any external endpoint.
        let recorded = external_auth_headers.lock().unwrap();
        for header_val in recorded.iter() {
            assert!(
                !header_val.contains(SERVER_TOKEN),
                "server_auth_token leaked to external OCI/auth/CDN endpoint: {header_val}"
            );
        }

        rogue_handle.abort();
        cdn_handle.abort();
        oci_handle.abort();
        server_handle.abort();
    }
}
