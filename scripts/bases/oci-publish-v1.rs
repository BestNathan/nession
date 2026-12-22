//! #4254: trusted main-only multi-platform Base Runtime EROFS OCI release adapter.
//! Reuses nession-erofs::build::oci_rootfs (#4252), FsBlobStore, RegistryClient,
//! and push_image. Orphan base scripts never run with Registry write credentials.
use anyhow::{ensure, Context, Result};
use nession_erofs::oci::annotation::{
    ImageKind, ANNOTATION_KIND, MEDIA_TYPE_CONFIG, MEDIA_TYPE_EROFS, MEDIA_TYPE_INDEX,
    MEDIA_TYPE_MANIFEST,
};
use nession_erofs::oci::{
    parse_config, parse_index, parse_manifest, to_bytes, validate_index, Descriptor, Index,
    Platform,
};
use nession_erofs::registry::{
    push_image, RegistryAuthority, RegistryClient, RegistryConfig, RegistryCredential,
    RegistryCredentialProvider, RegistryError, RemoteReference,
};
use nession_erofs::{
    convert_oci_layout_to_erofs, is_valid_digest, validate_erofs_file, FsBlobStore,
    OciRootfsBuildOptions, ProcessControl, ProcessMkfsRunner,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const FINGERPRINT_KEY: &str = "io.nession.base.build-fingerprint";
const SOURCE_SHA_KEY: &str = "io.nession.base.catalog-sha";
const DISTRO_KEY: &str = "io.nession.base.distro";
const VERSION_KEY: &str = "io.nession.base.version";
const PROFILE_KEY: &str = "io.nession.base.profile";
const REMOTE_REPOSITORY: &str = "bestnathan/nession-base";

struct Credentials {
    actor: String,
    token: String,
}

impl RegistryCredentialProvider for Credentials {
    fn credential_for(
        &self,
        authority: &RegistryAuthority,
        repository: &str,
    ) -> Option<RegistryCredential> {
        (authority.scheme == "https"
            && authority.host == "ghcr.io"
            && repository == REMOTE_REPOSITORY)
            .then(|| RegistryCredential::new(self.actor.clone(), self.token.clone()).ok())
            .flatten()
    }
}

fn client() -> Result<RegistryClient> {
    ensure!(
        env::var("GITHUB_REPOSITORY").as_deref() == Ok("BestNathan/nession"),
        "wrong GHCR owner"
    );
    let token = env::var("GHCR_TOKEN").context("missing GHCR_TOKEN")?;
    let actor = env::var("GHCR_ACTOR").context("missing GHCR_ACTOR")?;
    ensure!(!token.is_empty() && !actor.is_empty(), "empty credentials");
    let mut config = RegistryConfig::new("https://ghcr.io")?;
    config.allowed_redirect_hosts = vec!["pkg-containers.githubusercontent.com".to_string()];
    config.request_timeout = Duration::from_secs(600);
    Ok(RegistryClient::new(
        config,
        Arc::new(Credentials { actor, token }),
    )?)
}

#[derive(Debug, Deserialize)]
struct BaseReceipt {
    distro: String,
    version: String,
    profile: String,
    platform: String,
    source_index_digest: String,
    source_manifest_digest: String,
    derived_manifest_digest: String,
    snapshot_id: String,
}

#[derive(Clone)]
struct BaseRelease {
    distro: String,
    version: String,
    profile: String,
    fingerprint: String,
    source_sha: String,
    targets: Vec<Platform>,
}

impl BaseRelease {
    fn from_env() -> Result<Self> {
        let distro = env::var("BASE_DISTRO")?;
        let version = env::var("BASE_VERSION")?;
        let profile = env::var("BASE_PROFILE")?;
        let fingerprint = env::var("BASE_FINGERPRINT")?;
        let source_sha = env::var("BASE_CATALOG_SHA")?;
        for v in [&distro, &version, &profile] {
            ensure!(
                !v.is_empty()
                    && v.len() <= 101
                    && !v.contains("..")
                    && v != "latest"
                    && v.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'_' || c == b'-'),
                "invalid distro/version/profile selector"
            );
        }
        ensure!(is_valid_digest(&fingerprint), "invalid fingerprint");
        ensure!(
            source_sha.len() == 40
                && source_sha
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "invalid source SHA"
        );
        let raw = env::var("BASE_TARGETS")?;
        let mut seen = BTreeSet::new();
        let mut targets = Vec::new();
        for name in raw.split(',') {
            ensure!(
                matches!(name, "linux/amd64" | "linux/arm64"),
                "unsupported target {name}"
            );
            ensure!(seen.insert(name), "duplicate target");
            let (os, arch) = name.split_once('/').context("bad target")?;
            targets.push(Platform::for_consumer(os, arch, None));
        }
        ensure!(!targets.is_empty() && targets.len() <= 4, "invalid target count");
        Ok(Self {
            distro,
            version,
            profile,
            fingerprint,
            source_sha,
            targets,
        })
    }

    fn tag(&self) -> String {
        format!("{}-{}-{}", self.distro, self.version, self.profile)
    }

    fn reference(&self) -> Result<RemoteReference> {
        Ok(RemoteReference::parse(&self.tag()).map_err(RegistryError::InvalidReference)?)
    }

    fn image_ref(&self) -> String {
        format!("ghcr.io/{REMOTE_REPOSITORY}:{}", self.tag())
    }
}

fn base_annotations(r: &BaseRelease) -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            ANNOTATION_KIND.to_string(),
            ImageKind::BaseRuntime.as_str().to_string(),
        ),
        (FINGERPRINT_KEY.to_string(), r.fingerprint.clone()),
        (SOURCE_SHA_KEY.to_string(), r.source_sha.clone()),
        (DISTRO_KEY.to_string(), r.distro.clone()),
        (VERSION_KEY.to_string(), r.version.clone()),
        (PROFILE_KEY.to_string(), r.profile.clone()),
    ])
}

fn expected_platform_names(r: &BaseRelease) -> BTreeSet<String> {
    r.targets
        .iter()
        .map(|p| format!("{}/{}", p.os, p.architecture))
        .collect()
}

fn index_matches_release(index: &Index, r: &BaseRelease) -> bool {
    let Some(ann) = index.annotations.as_ref() else {
        return false;
    };
    if ann.get(FINGERPRINT_KEY) != Some(&r.fingerprint) {
        return false;
    }
    if ann.get(ANNOTATION_KIND).map(String::as_str) != Some(ImageKind::BaseRuntime.as_str()) {
        return false;
    }
    if index.manifests.len() != r.targets.len() {
        return false;
    }
    if index
        .manifests
        .iter()
        .any(|d| d.media_type != MEDIA_TYPE_MANIFEST || d.platform.is_none())
    {
        return false;
    }
    let observed: BTreeSet<String> = index
        .manifests
        .iter()
        .filter_map(|m| {
            m.platform
                .as_ref()
                .map(|p| format!("{}/{}", p.os, p.architecture))
        })
        .collect();
    observed == expected_platform_names(r)
}

fn target_dir(p: &Platform) -> String {
    format!("{}-{}", p.os, p.architecture)
}

fn write_output(name: &str, value: &str) -> Result<()> {
    if let Ok(path) = env::var("GITHUB_OUTPUT") {
        let mut file = fs::OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(file, "{name}={value}")?;
    }
    Ok(())
}

fn extract_erofs(image: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    let output = Command::new("fsck.erofs")
        .arg(format!("--extract={}", dest.display()))
        .arg(image)
        .output()
        .context("fsck.erofs")?;
    ensure!(
        output.status.success(),
        "EROFS extraction failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

async fn fetch_root(c: &RegistryClient, r: &BaseRelease) -> Result<Option<(String, Index)>> {
    let remote = match c.fetch_manifest(REMOTE_REPOSITORY, &r.reference()?).await {
        Ok(v) => v,
        Err(RegistryError::NotFound(_)) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    ensure!(
        remote.media_type == MEDIA_TYPE_INDEX,
        "root tag must address OCI Index"
    );
    let (_, index) = parse_index(remote.document.bytes())?;
    validate_index(&index)?;
    Ok(Some((remote.digest, index)))
}

async fn check_remote(
    c: &RegistryClient,
    r: &BaseRelease,
    download: Option<&Path>,
) -> Result<Option<String>> {
    let Some((root_digest, index)) = fetch_root(c, r).await? else {
        return Ok(None);
    };
    if !index_matches_release(&index, r) {
        return Ok(None);
    }
    for descriptor in &index.manifests {
        let platform = descriptor.platform.as_ref().context("child has no platform")?;
        let remote = match c
            .fetch_manifest(
                REMOTE_REPOSITORY,
                &RemoteReference::Digest(descriptor.digest.clone()),
            )
            .await
        {
            Ok(remote) => remote,
            Err(RegistryError::NotFound(_)) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            remote.digest == descriptor.digest && remote.media_type == MEDIA_TYPE_MANIFEST,
            "child Manifest identity mismatch"
        );
        ensure!(
            remote.document.bytes().len() as u64 == descriptor.size,
            "child Manifest size mismatch"
        );
        let (_, manifest) = parse_manifest(remote.document.bytes())?;
        ensure!(
            manifest
                .annotations
                .as_ref()
                .and_then(|a| a.get(FINGERPRINT_KEY))
                == Some(&r.fingerprint),
            "child fingerprint mismatch"
        );
        ensure!(
            manifest
                .annotations
                .as_ref()
                .and_then(|a| a.get(ANNOTATION_KIND))
                .map(String::as_str)
                == Some(ImageKind::BaseRuntime.as_str()),
            "child io.nession.kind must be base_runtime"
        );
        ensure!(
            manifest.layers.len() == 1 && manifest.layers[0].media_type == MEDIA_TYPE_EROFS,
            "unexpected EROFS layer"
        );
        ensure!(
            manifest.config.media_type == MEDIA_TYPE_CONFIG,
            "invalid config media type"
        );
        let config_doc = match c.fetch_config(REMOTE_REPOSITORY, &manifest.config).await {
            Ok(config) => config,
            Err(RegistryError::NotFound(_)) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            config_doc.digest() == manifest.config.digest,
            "config digest mismatch"
        );
        let (_, cfg) = parse_config(config_doc.bytes())?;
        ensure!(
            cfg.os == platform.os && cfg.architecture == platform.architecture,
            "config platform mismatch"
        );
        ensure!(cfg.supports_erofs(), "config missing erofs os.feature");
        ensure!(
            cfg.rootfs.diff_ids == vec![manifest.layers[0].digest.clone()],
            "config rootfs.diff_ids must match EROFS layer digest"
        );

        if let Some(out) = download {
            let store = FsBlobStore::new(out.join(format!("cas-{}", target_dir(platform))))?;
            c.download_blob(&store, REMOTE_REPOSITORY, &manifest.layers[0])
                .await?;
            store.verify_named_size(&manifest.layers[0].digest, manifest.layers[0].size)?;
            let erofs_path = store.path_for(&manifest.layers[0].digest)?;
            validate_erofs_file(&erofs_path)?;
            extract_erofs(&erofs_path, &out.join(target_dir(platform)))?;
            println!(
                "Readback verified {}/{}: manifest={} config={} erofs={} ({} bytes)",
                platform.os,
                platform.architecture,
                descriptor.digest,
                manifest.config.digest,
                manifest.layers[0].digest,
                manifest.layers[0].size
            );
        } else {
            let probe = tempfile::tempdir()?;
            let store = FsBlobStore::new(probe.path().join("probe-cas"))?;
            match c
                .download_blob(&store, REMOTE_REPOSITORY, &manifest.layers[0])
                .await
            {
                Err(RegistryError::NotFound(_)) => return Ok(None),
                Err(error) => return Err(error.into()),
                Ok(()) => {}
            }
            store.verify_named_size(&manifest.layers[0].digest, manifest.layers[0].size)?;
        }
    }
    Ok(Some(root_digest))
}

#[tokio::main]
async fn main() -> Result<()> {
    let mode = env::args()
        .nth(1)
        .context("expected probe, local, publish or readback")?;
    ensure!(
        matches!(mode.as_str(), "probe" | "local" | "publish" | "readback"),
        "invalid mode"
    );
    let r = BaseRelease::from_env()?;

    if mode == "probe" {
        let remote = check_remote(&client()?, &r, None).await?;
        write_output("skip", if remote.is_some() { "true" } else { "false" })?;
        if let Some(digest) = remote {
            println!("already published and verified: {}@{}", r.image_ref(), digest);
        } else {
            println!(
                "base release fingerprint missing or remote incomplete: {}",
                r.image_ref()
            );
        }
        return Ok(());
    }

    if mode == "readback" {
        let expected = env::var("BASE_EXPECTED_DIGEST")?;
        let dest = PathBuf::from(env::var("BASE_READBACK_DIR")?);
        ensure!(!dest.exists(), "readback output must not preexist");
        let digest = check_remote(&client()?, &r, Some(&dest))
            .await?
            .context("remote base image missing or fingerprint/platform set differs")?;
        ensure!(
            digest == expected,
            "remote tag does not match pushed immutable Index digest"
        );
        println!(
            "Independent Base OCI Index/Manifest/Config/EROFS readback PASS: {}@{}",
            r.image_ref(),
            digest
        );
        return Ok(());
    }

    let source_root = PathBuf::from(env::var("BASE_INPUT_ROOT")?);
    ensure!(source_root.is_dir(), "prepared base input parent absent");

    let tmp = tempfile::tempdir()?;
    let store = FsBlobStore::new(tmp.path().join("cas"))?;
    let mkfs = ProcessMkfsRunner::default();
    let control = ProcessControl::with_timeout(Duration::from_secs(600));
    let mut manifests = Vec::new();
    let mut provenance_lines = Vec::new();

    for platform in &r.targets {
        let td = target_dir(platform);
        let dir = source_root.join(&td);
        let layout = dir.join("oci-layout");
        let receipt_path = dir.join("base-receipt.json");
        ensure!(layout.is_dir(), "prepared {td} oci-layout missing");
        ensure!(receipt_path.is_file(), "prepared {td} base-receipt.json missing");

        let receipt: BaseReceipt =
            serde_json::from_slice(&fs::read(&receipt_path).context("read base-receipt.json")?)
                .context("invalid base-receipt.json")?;
        ensure!(
            receipt.distro == r.distro
                && receipt.version == r.version
                && receipt.profile == r.profile
                && receipt.platform == format!("{}/{}", platform.os, platform.architecture),
            "base-receipt.json identity mismatch for {td}"
        );
        ensure!(
            is_valid_digest(&receipt.source_index_digest)
                && is_valid_digest(&receipt.source_manifest_digest)
                && is_valid_digest(&receipt.derived_manifest_digest),
            "invalid digest in base-receipt.json for {td}"
        );

        let mut opts =
            OciRootfsBuildOptions::new(receipt.derived_manifest_digest.clone(), platform.clone());
        opts.extra_annotations = base_annotations(&r);
        opts.extra_annotations.insert(
            "io.nession.base.upstream-index".to_string(),
            receipt.source_index_digest.clone(),
        );
        opts.extra_annotations.insert(
            "io.nession.base.upstream-manifest".to_string(),
            receipt.source_manifest_digest.clone(),
        );
        opts.extra_annotations.insert(
            "io.nession.base.snapshot-id".to_string(),
            receipt.snapshot_id.clone(),
        );

        let outcome = convert_oci_layout_to_erofs(
            &layout,
            &store,
            &mkfs,
            &tmp.path().join(format!("work-{td}")),
            &opts,
            &control,
        )?;

        manifests.push(Descriptor {
            media_type: MEDIA_TYPE_MANIFEST.to_string(),
            digest: outcome.provenance.manifest_digest.clone(),
            size: outcome.manifest_bytes.len() as u64,
            urls: None,
            annotations: None,
            platform: Some(platform.clone()),
            artifact_type: None,
            data: None,
            extra: serde_json::Map::new(),
        });
        let line = format!(
            "{}/{}: manifest={} config={} erofs={} size={} entries={} symlinks={} hardlinks={} upstream={}",
            platform.os,
            platform.architecture,
            outcome.provenance.manifest_digest,
            outcome.provenance.config_digest,
            outcome.provenance.erofs_layer_digest,
            outcome.provenance.erofs_size_bytes,
            outcome.provenance.entry_count,
            outcome.provenance.symlink_count,
            outcome.provenance.hardlink_count,
            receipt.source_manifest_digest
        );
        println!("Native Base EROFS/OCI built {line}");
        provenance_lines.push(line);
    }

    let index = Index {
        schema_version: 2,
        media_type: Some(MEDIA_TYPE_INDEX.to_string()),
        manifests,
        annotations: Some(base_annotations(&r)),
        extra: serde_json::Map::new(),
    };
    validate_index(&index)?;
    let index_bytes = to_bytes(&index)?;
    let index_blob = store.put_bytes(&index_bytes)?;
    println!(
        "Complete Base OCI Index {}@{} platforms={:?}",
        r.image_ref(),
        index_blob.digest,
        expected_platform_names(&r)
    );

    if mode == "local" {
        return Ok(());
    }

    let c = client()?;
    let previous_digest = fetch_root(&c, &r).await?.map(|(d, _)| d);
    if previous_digest.as_deref() == Some(index_blob.digest.as_str()) {
        println!("Already published identical Base OCI Index: {}", index_blob.digest);
        write_output("digest", &index_blob.digest)?;
        return Ok(());
    }

    let result = push_image(&c, &store, REMOTE_REPOSITORY, &r.reference()?, &index_blob.digest).await?;
    ensure!(
        result.digest == index_blob.digest,
        "Registry Push digest mismatch"
    );
    println!(
        "GHCR Base publish: previous={:?} new={} uploaded={} reused={} manifests={}",
        previous_digest,
        result.digest,
        result.blobs_uploaded,
        result.blobs_reused,
        result.manifests_uploaded
    );
    write_output("digest", &result.digest)?;

    if let Ok(path) = env::var("GITHUB_STEP_SUMMARY") {
        let mut f = fs::OpenOptions::new().append(true).create(true).open(path)?;
        writeln!(
            f,
            "### Base Runtime Release\n- OCI: `{}`\n- Previous Index: `{}`\n- New Index: `{}`\n- Recipe Fingerprint: `{}`\n- Catalog SHA: `{}`\n- Run: {} attempt: {}\n",
            r.image_ref(),
            previous_digest.as_deref().unwrap_or("none"),
            result.digest,
            r.fingerprint,
            r.source_sha,
            env::var("GITHUB_RUN_ID").unwrap_or_default(),
            env::var("GITHUB_RUN_ATTEMPT").unwrap_or_default()
        )?;
        for line in &provenance_lines {
            writeln!(f, "- `{line}`")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (BaseRelease, Index) {
        let r = BaseRelease {
            distro: "ubuntu".to_string(),
            version: "24.04".to_string(),
            profile: "dev".to_string(),
            fingerprint: format!("sha256:{}", "a".repeat(64)),
            source_sha: "b".repeat(40),
            targets: vec![
                Platform::for_consumer("linux", "amd64", None),
                Platform::for_consumer("linux", "arm64", None),
            ],
        };
        let children = r
            .targets
            .iter()
            .map(|p| Descriptor {
                media_type: MEDIA_TYPE_MANIFEST.to_string(),
                digest: format!("sha256:{}", "c".repeat(64)),
                size: 512,
                urls: None,
                annotations: None,
                platform: Some(p.clone()),
                artifact_type: None,
                data: None,
                extra: serde_json::Map::new(),
            })
            .collect();
        let index = Index {
            schema_version: 2,
            media_type: Some(MEDIA_TYPE_INDEX.to_string()),
            manifests: children,
            annotations: Some(base_annotations(&r)),
            extra: serde_json::Map::new(),
        };
        (r, index)
    }

    #[test]
    fn exact_fingerprint_base_kind_and_complete_platform_index_only() {
        let (r, mut index) = fixture();
        assert!(index_matches_release(&index, &r));

        index
            .annotations
            .as_mut()
            .unwrap()
            .insert(FINGERPRINT_KEY.to_string(), format!("sha256:{}", "d".repeat(64)));
        assert!(!index_matches_release(&index, &r));

        index.annotations = Some(base_annotations(&r));
        index
            .annotations
            .as_mut()
            .unwrap()
            .insert(ANNOTATION_KIND.to_string(), "tool".to_string());
        assert!(!index_matches_release(&index, &r));

        index.annotations = Some(base_annotations(&r));
        index.manifests.pop();
        assert!(!index_matches_release(&index, &r));

        let (_, full) = fixture();
        index.manifests = full.manifests;
        index.manifests[1].platform = Some(Platform::for_consumer("linux", "amd64", None));
        assert!(!index_matches_release(&index, &r));
    }
}
