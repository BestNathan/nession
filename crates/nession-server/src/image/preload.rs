//! Independent OCI/EROFS pre-download CLI for persistent Agent PVC caches (#5617).
//!
//! Pre-downloads digest-addressed OCI/EROFS artifacts (both `tool` Toolchains
//! and `base_runtime` Base Runtimes) into the unified Agent `ErofsCache`
//! (`<erofs_dir>/agents/<agent_id>/sha256/<hex>`) using the exact same
//! `nession_erofs::cache::{ErofsCache, store::CacheBlobStore}` format and
//! `RegistryOriginPolicy` (`NESSION_IMAGE_PULL_ORIGINS` /
//! `NESSION_IMAGE_PULL_REDIRECT_HOSTS`) as the Server runtime.
//!
//! Hard boundaries:
//! - Never pre-mounts FUSE or touches `MountManager`.
//! - Never introduces `toolchains.preload` business configuration.
//! - Fail-closed when origin allowlist is empty or redirect host is unlisted.
//! - Preserves `RegistryClient` invariants: HTTPS-only (except explicit loopback
//!   test fixtures), `GET`/`HEAD` redirects only, zero `Authorization` header
//!   forwarding across authorities, and standard `HTTPS_PROXY` / `NO_PROXY`.
//! - Safe to run concurrently with a live `nession-agent` sharing the same PVC:
//!   `CacheBlobStore` publishes via unique `tmp/local-<uuid>.part` + digest
//!   verification + atomic `rename`, skips already-verified digests, and never
//!   evicts or unpins blobs.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use nession_erofs::cache::store::CacheBlobStore;
use nession_erofs::cache::{ErofsCache, ProcMountsProbe};
use nession_erofs::contracts::BlobStore;
use nession_erofs::oci::Platform;
use nession_erofs::registry::{
    ingest_resolved, resolve_image_metadata, ImageReference, NoCredentials, RegistryClient,
    RegistryConfig, RegistryCredential, RegistryCredentialProvider,
};
use serde::Serialize;

use super::pull::{PolicyAuthorizer, RegistryOriginPolicy};

/// Parsed arguments for `nession-server --preload-erofs`.
#[derive(Debug, Clone)]
pub struct PreloadOptions {
    pub erofs_dir: PathBuf,
    pub agent_id: String,
    pub platform: Platform,
    pub policy: RegistryOriginPolicy,
    pub references: Vec<String>,
}

/// Structured machine-readable outcome for one preloaded OCI/EROFS reference.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PreloadEntryResult {
    pub reference: String,
    pub platform: String,
    pub source_digest: String,
    pub manifest_digest: String,
    pub config_digest: String,
    pub layer_digest: String,
    pub layer_size: u64,
    pub already_cached: bool,
}

struct StaticCredentialProvider {
    credential: Option<RegistryCredential>,
}

impl RegistryCredentialProvider for StaticCredentialProvider {
    fn credential_for(
        &self,
        _authority: &nession_erofs::registry::RegistryAuthority,
        _repository: &str,
    ) -> Option<RegistryCredential> {
        self.credential.clone()
    }
}

/// CLI entrypoint for `nession-server --preload-erofs`.
pub async fn run_from_args(args: &[String]) -> Result<()> {
    let options = parse_args(args)?;
    let results = preload_erofs_images(&options).await?;
    println!("{}", serde_json::to_string_pretty(&results)?);
    Ok(())
}

/// Parse CLI flags and environment defaults for `--preload-erofs`.
pub fn parse_args(args: &[String]) -> Result<PreloadOptions> {
    let mut erofs_dir: Option<PathBuf> = std::env::var("AGENT_EROFS_STORAGE_DIR")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let mut agent_id: Option<String> = std::env::var("AGENT_ID")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let mut platform_raw: Option<String> = None;
    let mut allow_origins: Vec<String> = Vec::new();
    let mut allow_redirect_hosts: Vec<String> = Vec::new();
    let mut references: Vec<String> = Vec::new();

    let mut i = 0;
    while let Some(arg) = args.get(i) {
        match arg.as_str() {
            "--erofs-dir" => {
                i += 1;
                let val = args.get(i).context("--erofs-dir requires a path")?;
                erofs_dir = Some(PathBuf::from(val));
            }
            "--agent-id" => {
                i += 1;
                let val = args.get(i).context("--agent-id requires a value")?;
                agent_id = Some(val.clone());
            }
            "--platform" => {
                i += 1;
                let val = args.get(i).context("--platform requires linux/<arch>")?;
                platform_raw = Some(val.clone());
            }
            "--allow-origin" => {
                i += 1;
                let val = args.get(i).context("--allow-origin requires an origin")?;
                allow_origins.push(val.clone());
            }
            "--allow-redirect-host" => {
                i += 1;
                let val = args
                    .get(i)
                    .context("--allow-redirect-host requires a host or host:port")?;
                allow_redirect_hosts.push(val.clone());
            }
            flag if flag.starts_with('-') => {
                bail!("unknown flag for --preload-erofs: {flag}");
            }
            reference => references.push(reference.to_string()),
        }
        i += 1;
    }

    let erofs_dir = erofs_dir
        .context("--erofs-dir (or AGENT_EROFS_STORAGE_DIR) is required for --preload-erofs")?;
    let agent_id = agent_id.context("--agent-id (or AGENT_ID) is required for --preload-erofs")?;
    if references.is_empty() {
        bail!("at least one OCI image reference is required for --preload-erofs");
    }

    let platform = match platform_raw {
        Some(raw) => parse_platform(&raw)?,
        None => default_host_platform()?,
    };

    let policy = if allow_origins.is_empty() && allow_redirect_hosts.is_empty() {
        RegistryOriginPolicy::from_env()
    } else {
        let origins_joined = if allow_origins.is_empty() {
            std::env::var("NESSION_IMAGE_PULL_ORIGINS").unwrap_or_default()
        } else {
            allow_origins.join(",")
        };
        let redirects_joined = if allow_redirect_hosts.is_empty() {
            std::env::var("NESSION_IMAGE_PULL_REDIRECT_HOSTS").ok()
        } else {
            Some(allow_redirect_hosts.join(","))
        };
        RegistryOriginPolicy::parse_env_values(&origins_joined, redirects_joined.as_deref())
    };

    Ok(PreloadOptions {
        erofs_dir,
        agent_id,
        platform,
        policy,
        references,
    })
}

/// Pre-download all requested OCI/EROFS images into the Agent's persistent
/// `ErofsCache`, skipping any image whose manifest, config, and EROFS layer
/// blobs are already verified on disk.
pub async fn preload_erofs_images(options: &PreloadOptions) -> Result<Vec<PreloadEntryResult>> {
    if !options.platform.supports_erofs() {
        bail!(
            "platform '{}/{}' is not supported for EROFS images (linux required)",
            options.platform.os,
            options.platform.architecture
        );
    }

    let cache = ErofsCache::open_with_probe(
        &options.erofs_dir,
        &options.agent_id,
        true,
        &ProcMountsProbe,
    )
    .await
    .with_context(|| {
        format!(
            "failed to open Agent EROFS cache under {} for agent '{}'",
            options.erofs_dir.display(),
            options.agent_id
        )
    })?;
    let store = CacheBlobStore::new(Arc::new(cache));
    let platform_label = format_platform(&options.platform);

    let mut results = Vec::with_capacity(options.references.len());
    for raw_ref in &options.references {
        let trimmed = raw_ref.trim();
        if trimmed.is_empty()
            || trimmed.contains("://")
            || trimmed.contains('@') && trimmed.contains("://")
        {
            bail!("invalid OCI reference '{raw_ref}': must not include URL scheme");
        }
        let parsed = ImageReference::parse(trimmed)
            .map_err(|err| anyhow::anyhow!("invalid OCI reference '{trimmed}': {err}"))?;

        let mut client_config = RegistryConfig::new(&parsed.registry)
            .map_err(|err| anyhow::anyhow!("invalid registry for '{trimmed}': {err}"))?;
        let probe_client = RegistryClient::new(client_config.clone(), Arc::new(NoCredentials))
            .map_err(|err| {
                anyhow::anyhow!("failed to initialize probe client for '{trimmed}': {err}")
            })?;
        let authority = probe_client.authority().clone();

        let origin = options
            .policy
            .match_origin(&authority, &parsed.repository, None)
            .map_err(|(_, msg)| anyhow::anyhow!("{msg}"))?
            .clone();
        if client_config.base_url.scheme() == "http" && !origin.allow_http {
            bail!("plaintext HTTP is not permitted for registry origin '{authority}'");
        }
        client_config.allowed_redirect_hosts = options.policy.redirect_hosts().to_vec();

        let cred_provider: Arc<dyn RegistryCredentialProvider> = match origin.credential.clone() {
            Some(cred) => Arc::new(StaticCredentialProvider {
                credential: Some(cred),
            }),
            None => Arc::new(NoCredentials),
        };
        let client = RegistryClient::new(client_config, cred_provider).map_err(|err| {
            anyhow::anyhow!("invalid registry client config for '{trimmed}': {err}")
        })?;

        let authorizer = PolicyAuthorizer {
            policy: options.policy.clone(),
            credential_ref: None,
        };

        let resolved = resolve_image_metadata(
            &client,
            Some(&store),
            &parsed.repository,
            &parsed.reference,
            &options.platform,
            &authorizer,
            &parsed.repository,
            "preload",
        )
        .await
        .map_err(|err| anyhow::anyhow!("failed to resolve '{trimmed}': {err}"))?;

        let manifest_digest = resolved.manifest_digest().to_string();
        let config_digest = resolved.config_digest().to_string();
        let layer_digest = resolved.layer_digest().to_string();
        let layer_size = resolved.layer_size();

        let already_cached = store.contains(&manifest_digest).unwrap_or(false)
            && store.contains(&config_digest).unwrap_or(false)
            && store.contains(&layer_digest).unwrap_or(false);

        if !already_cached {
            ingest_resolved(&client, &store, &parsed.repository, &resolved)
                .await
                .map_err(|err| anyhow::anyhow!("failed to ingest '{trimmed}': {err}"))?;
        }

        results.push(PreloadEntryResult {
            reference: trimmed.to_string(),
            platform: platform_label.clone(),
            source_digest: resolved.source_digest,
            manifest_digest,
            config_digest,
            layer_digest,
            layer_size,
            already_cached,
        });
    }

    Ok(results)
}

fn default_host_platform() -> Result<Platform> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => bail!(
            "unsupported host architecture '{other}'; pass --platform linux/amd64 or linux/arm64"
        ),
    };
    Ok(Platform::for_consumer("linux", arch, None))
}

fn parse_platform(raw: &str) -> Result<Platform> {
    let parts: Vec<&str> = raw.trim().split('/').collect();
    match parts.as_slice() {
        [os, arch] if !os.is_empty() && !arch.is_empty() => Ok(Platform {
            os: (*os).to_string(),
            architecture: (*arch).to_string(),
            variant: None,
            os_version: None,
            os_features: Some(vec!["erofs".to_string()]),
            features: None,
            extra: Default::default(),
        }),
        [os, arch, variant] if !os.is_empty() && !arch.is_empty() && !variant.is_empty() => {
            Ok(Platform {
                os: (*os).to_string(),
                architecture: (*arch).to_string(),
                variant: Some((*variant).to_string()),
                os_version: None,
                os_features: Some(vec!["erofs".to_string()]),
                features: None,
                extra: Default::default(),
            })
        }
        _ => bail!("invalid platform '{raw}': expected 'linux/amd64' or 'linux/arm64'"),
    }
}

fn format_platform(p: &Platform) -> String {
    match &p.variant {
        Some(v) => format!("{}/{}/{}", p.os, p.architecture, v),
        None => format!("{}/{}", p.os, p.architecture),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::pull::ApprovedRegistryOrigin;
    use axum::http::{header, HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use nession_erofs::cache::CacheObservation;
    use nession_erofs::digest::digest_of_bytes;
    use nession_erofs::oci::{
        MEDIA_TYPE_CONFIG, MEDIA_TYPE_EROFS, MEDIA_TYPE_INDEX, MEDIA_TYPE_MANIFEST,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn linux_amd64() -> Platform {
        Platform::for_consumer("linux", "amd64", None)
    }

    #[tokio::test]
    async fn preload_fails_closed_when_allowlist_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let err = preload_erofs_images(&PreloadOptions {
            erofs_dir: dir.path().to_path_buf(),
            agent_id: "k8s-agent".to_string(),
            platform: linux_amd64(),
            policy: RegistryOriginPolicy::empty(),
            references: vec!["ghcr.io/bestnathan/nession-toolchain:jq-1.8.1".to_string()],
        })
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("no authorized OCI pull origins"),
            "unexpected error: {err:#}"
        );
    }

    #[tokio::test]
    async fn preload_rejects_unauthorized_origin_and_sibling_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let policy = RegistryOriginPolicy::parse_env_value("ghcr.io/bestnathan/nession-toolchain");
        for bad_ref in [
            "docker.io/library/alpine:latest",
            "ghcr.io/bestnathan/nession:latest",
            "ghcr.io/bestnathan/nession-toolchain-evil:latest",
        ] {
            let err = preload_erofs_images(&PreloadOptions {
                erofs_dir: dir.path().to_path_buf(),
                agent_id: "k8s-agent".to_string(),
                platform: linux_amd64(),
                policy: policy.clone(),
                references: vec![bad_ref.to_string()],
            })
            .await
            .unwrap_err();
            assert!(
                err.to_string().contains("not authorized"),
                "expected origin denial for {bad_ref}, got: {err:#}"
            );
        }
    }

    #[tokio::test]
    async fn preload_downloads_verifies_redirect_is_idempotent_and_isolates_platform() {
        // Build two distinct platform child manifests (amd64 & arm64) inside one OCI Index.
        let amd64_layer = vec![0xE0u8; 4096];
        let amd64_layer_digest = digest_of_bytes(&amd64_layer);
        let amd64_config = serde_json::json!({
            "architecture": "amd64",
            "os": "linux",
            "os.features": ["erofs"],
            "rootfs": { "type": "layers", "diff_ids": [amd64_layer_digest] },
            "config": {}
        })
        .to_string()
        .into_bytes();
        let amd64_config_digest = digest_of_bytes(&amd64_config);
        let amd64_manifest = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": MEDIA_TYPE_MANIFEST,
            "config": { "mediaType": MEDIA_TYPE_CONFIG, "digest": amd64_config_digest, "size": amd64_config.len() },
            "layers": [{ "mediaType": MEDIA_TYPE_EROFS, "digest": amd64_layer_digest, "size": amd64_layer.len() }],
            "annotations": { "io.nession.kind": "tool", "io.nession.path.prepend": "bin" }
        })
        .to_string()
        .into_bytes();
        let amd64_manifest_digest = digest_of_bytes(&amd64_manifest);

        let arm64_layer = vec![0xA6u8; 4096];
        let arm64_layer_digest = digest_of_bytes(&arm64_layer);
        let arm64_config = serde_json::json!({
            "architecture": "arm64",
            "os": "linux",
            "os.features": ["erofs"],
            "rootfs": { "type": "layers", "diff_ids": [arm64_layer_digest] },
            "config": {}
        })
        .to_string()
        .into_bytes();
        let arm64_config_digest = digest_of_bytes(&arm64_config);
        let arm64_manifest = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": MEDIA_TYPE_MANIFEST,
            "config": { "mediaType": MEDIA_TYPE_CONFIG, "digest": arm64_config_digest, "size": arm64_config.len() },
            "layers": [{ "mediaType": MEDIA_TYPE_EROFS, "digest": arm64_layer_digest, "size": arm64_layer.len() }],
            "annotations": { "io.nession.kind": "base_runtime" }
        })
        .to_string()
        .into_bytes();
        let arm64_manifest_digest = digest_of_bytes(&arm64_manifest);

        let index_json = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": MEDIA_TYPE_INDEX,
            "manifests": [
                {
                    "mediaType": MEDIA_TYPE_MANIFEST,
                    "digest": amd64_manifest_digest,
                    "size": amd64_manifest.len(),
                    "platform": { "os": "linux", "architecture": "amd64", "os.features": ["erofs"] }
                },
                {
                    "mediaType": MEDIA_TYPE_MANIFEST,
                    "digest": arm64_manifest_digest,
                    "size": arm64_manifest.len(),
                    "platform": { "os": "linux", "architecture": "arm64", "os.features": ["erofs"] }
                }
            ]
        })
        .to_string()
        .into_bytes();
        let index_digest = digest_of_bytes(&index_json);

        // 1. Start mock cross-host blob CDN.
        let cdn_saw_auth = Arc::new(AtomicBool::new(false));
        let cdn_layer_fetches = Arc::new(AtomicUsize::new(0));
        let cdn_app = Router::new()
            .route(
                "/cdn/config",
                get({
                    let saw = cdn_saw_auth.clone();
                    let body = amd64_config.clone();
                    move |headers: HeaderMap| {
                        let saw = saw.clone();
                        let body = body.clone();
                        async move {
                            if headers.contains_key(header::AUTHORIZATION) {
                                saw.store(true, Ordering::SeqCst);
                            }
                            (
                                StatusCode::OK,
                                [(header::CONTENT_TYPE, MEDIA_TYPE_CONFIG)],
                                body,
                            )
                        }
                    }
                }),
            )
            .route(
                "/cdn/layer",
                get({
                    let saw = cdn_saw_auth.clone();
                    let fetches = cdn_layer_fetches.clone();
                    let body = amd64_layer.clone();
                    move |headers: HeaderMap| {
                        let saw = saw.clone();
                        let fetches = fetches.clone();
                        let body = body.clone();
                        async move {
                            if headers.contains_key(header::AUTHORIZATION) {
                                saw.store(true, Ordering::SeqCst);
                            }
                            fetches.fetch_add(1, Ordering::SeqCst);
                            (
                                StatusCode::OK,
                                [(header::CONTENT_TYPE, MEDIA_TYPE_EROFS)],
                                body,
                            )
                        }
                    }
                }),
            );
        let cdn_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cdn_addr = cdn_listener.local_addr().unwrap();
        let cdn_handle = tokio::spawn(async move {
            let _ = axum::serve(cdn_listener, cdn_app).await;
        });

        // 2. Start mock origin registry requiring Basic auth & redirecting blobs to CDN.
        let origin_saw_auth = Arc::new(AtomicBool::new(false));
        let config_redirect = format!("http://{cdn_addr}/cdn/config");
        let layer_redirect = format!("http://{cdn_addr}/cdn/layer");
        let reg_app = Router::new()
            .route(
                "/v2/team/tool/manifests/v1",
                get({
                    let saw = origin_saw_auth.clone();
                    let body = index_json.clone();
                    let digest = index_digest.clone();
                    move |headers: HeaderMap| {
                        let saw = saw.clone();
                        let body = body.clone();
                        let digest = digest.clone();
                        async move {
                            if !headers.contains_key(header::AUTHORIZATION) {
                                return (
                                    StatusCode::UNAUTHORIZED,
                                    [(
                                        header::WWW_AUTHENTICATE,
                                        "Basic realm=\"test\"".to_string(),
                                    )],
                                    Vec::new(),
                                )
                                    .into_response();
                            }
                            saw.store(true, Ordering::SeqCst);
                            (
                                StatusCode::OK,
                                [
                                    (header::CONTENT_TYPE, MEDIA_TYPE_INDEX.to_string()),
                                    (
                                        header::HeaderName::from_static("docker-content-digest"),
                                        digest,
                                    ),
                                ],
                                body,
                            )
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                &format!("/v2/team/tool/manifests/{amd64_manifest_digest}"),
                get({
                    let body = amd64_manifest.clone();
                    let digest = amd64_manifest_digest.clone();
                    move || {
                        let body = body.clone();
                        let digest = digest.clone();
                        async move {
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
                        }
                    }
                }),
            )
            .route(
                &format!("/v2/team/tool/blobs/{amd64_config_digest}"),
                get(move || {
                    let loc = config_redirect.clone();
                    async move { (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, loc)]) }
                }),
            )
            .route(
                &format!("/v2/team/tool/blobs/{amd64_layer_digest}"),
                get(move || {
                    let loc = layer_redirect.clone();
                    async move { (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, loc)]) }
                }),
            );
        let reg_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let reg_addr = reg_listener.local_addr().unwrap();
        let reg_handle = tokio::spawn(async move {
            let _ = axum::serve(reg_listener, reg_app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let base_origin = || ApprovedRegistryOrigin {
            authority: reg_addr.to_string(),
            repository_prefix: Some("team/".to_string()),
            allow_http: true,
            credential_ref: None,
            credential: Some(RegistryCredential::new("preload-user", "preload-secret").unwrap()),
        };
        let reference = format!("{reg_addr}/team/tool:v1");

        // A. Fail-closed when redirect_hosts is empty.
        let err = preload_erofs_images(&PreloadOptions {
            erofs_dir: dir.path().to_path_buf(),
            agent_id: "k8s-agent".to_string(),
            platform: linux_amd64(),
            policy: RegistryOriginPolicy::with_origins(vec![base_origin()]),
            references: vec![reference.clone()],
        })
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("was refused"),
            "unexpected: {err:#}"
        );

        // B. Succeeds with exact CDN host allowlisted; only amd64 layer downloaded; no auth leak.
        let allowed_opts = PreloadOptions {
            erofs_dir: dir.path().to_path_buf(),
            agent_id: "k8s-agent".to_string(),
            platform: linux_amd64(),
            policy: RegistryOriginPolicy::with_origins(vec![base_origin()])
                .with_redirect_hosts(vec![cdn_addr.to_string()]),
            references: vec![reference.clone()],
        };
        let first = preload_erofs_images(&allowed_opts).await.unwrap();
        assert_eq!(first.len(), 1);
        assert!(!first[0].already_cached);
        assert_eq!(first[0].manifest_digest, amd64_manifest_digest);
        assert_eq!(first[0].layer_digest, amd64_layer_digest);
        assert!(origin_saw_auth.load(Ordering::SeqCst));
        assert!(
            !cdn_saw_auth.load(Ordering::SeqCst),
            "Authorization header must NEVER leak to cross-host blob CDN"
        );
        assert_eq!(cdn_layer_fetches.load(Ordering::SeqCst), 1);

        // Verify Agent's ErofsCache sees amd64 blobs as Verified and arm64 as Absent (arch isolation).
        let cache = ErofsCache::open_with_probe(dir.path(), "k8s-agent", true, &ProcMountsProbe)
            .await
            .unwrap();
        assert_eq!(
            cache.observe(&amd64_layer_digest).await,
            CacheObservation::Verified
        );
        assert_eq!(
            cache.observe(&arm64_layer_digest).await,
            CacheObservation::Absent
        );

        // C. Second preload run is idempotent: zero duplicate layer downloads!
        let second = preload_erofs_images(&allowed_opts).await.unwrap();
        assert_eq!(second.len(), 1);
        assert!(second[0].already_cached);
        assert_eq!(cdn_layer_fetches.load(Ordering::SeqCst), 1);

        cdn_handle.abort();
        reg_handle.abort();
    }
}
