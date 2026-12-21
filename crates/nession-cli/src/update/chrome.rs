//! Resolve an immutable Nession Release and bound all bytes before unpacking.
use std::fs;
use std::io::{Cursor, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::update::github::GitHubReleaseClient;
use anyhow::{ensure, Context, Result};
use reqwest::Response;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const LIMIT: usize = 4 * 1024 * 1024;
const RECEIPT: &str = "chrome-extension-release.json";
pub(crate) const FILES: [&str; 5] = [
    "manifest.json",
    "background.js",
    "popup.js",
    "popup.css",
    "popup.html",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    schema: u32,
    pub tag: String,
    pub commit: String,
    pub extension_version: String,
    extension_id: String,
    pub compatible_nession: String,
    archive: String,
    size: usize,
    pub sha256: String,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: usize,
    state: String,
    digest: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Tag {
    object: Object,
}

#[derive(Deserialize)]
struct Object {
    sha: String,
    #[serde(rename = "type")]
    kind: String,
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

async fn bounded_body(response: Response, limit: usize) -> Result<Vec<u8>> {
    let mut response = response
        .error_for_status()
        .map_err(reqwest::Error::without_url)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            chunk.len() <= limit - bytes.len(),
            "release download exceeds size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn asset(
    client: &GitHubReleaseClient,
    release: &Release,
    name: &str,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut matches = release.assets.iter().filter(|a| a.name == name);
    let a = matches.next().context("required release asset missing")?;
    ensure!(
        matches.next().is_none() && a.state == "uploaded" && a.size > 0 && a.size <= limit,
        "invalid release asset"
    );
    let url = format!(
        "https://github.com/BestNathan/nession/releases/download/{}/{name}",
        release.tag_name
    );
    let response = client
        .asset_client()
        .get(url)
        .timeout(std::time::Duration::from_secs(90))
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    let data = bounded_body(response, a.size).await?;
    ensure!(
        data.len() == a.size && a.digest == format!("sha256:{}", hash(&data)),
        "release asset digest mismatch"
    );
    Ok(data)
}

fn local(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "expected a regular release asset"
    );
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "release asset exceeds size limit");
    Ok(bytes)
}

pub struct Bundle {
    pub receipt: Receipt,
    pub metadata: Vec<u8>,
    archive: Vec<u8>,
}

impl Bundle {
    pub async fn resolve(
        version: &str,
        id: &str,
        offline: Option<&Path>,
        pin: Option<&str>,
    ) -> Result<Self> {
        let tag = format!("v{version}");
        let archive_name = format!("nession-chrome-extension-{version}.zip");
        let (metadata, archive, source) = if let Some(dir) = offline {
            let metadata = local(&dir.join(RECEIPT), 8192)?;
            ensure!(
                Some(hash(&metadata).as_str()) == pin,
                "offline receipt differs from trusted Release metadata digest"
            );
            (metadata, local(&dir.join(&archive_name), LIMIT)?, None)
        } else {
            let client = GitHubReleaseClient::new()?;
            let release: Release = serde_json::from_slice(
                &bounded_body(client.release_response(version).await?, 1024 * 1024).await?,
            )?;
            ensure!(
                release.tag_name == tag && !release.draft && !release.prerelease,
                "expected published stable Release"
            );
            let reference: Tag = serde_json::from_slice(
                &bounded_body(client.release_tag_ref(version).await?, 8192).await?,
            )?;
            ensure!(
                reference.object.kind == "commit",
                "release tag must point directly to a commit"
            );
            (
                asset(&client, &release, RECEIPT, 8192).await?,
                asset(&client, &release, &archive_name, LIMIT).await?,
                Some(reference.object.sha),
            )
        };
        let receipt: Receipt = serde_json::from_slice(&metadata)?;
        ensure!(
            receipt.schema == 1
                && receipt.tag == tag
                && receipt.compatible_nession == version
                && receipt.extension_id == id
                && receipt.archive == archive_name
                && receipt.commit.len() == 40
                && receipt.commit.bytes().all(|c| c.is_ascii_hexdigit())
                && source.as_ref().is_none_or(|sha| *sha == receipt.commit)
                && receipt.size == archive.len()
                && receipt.sha256 == hash(&archive),
            "incompatible or corrupt Chrome release"
        );
        Ok(Self {
            receipt,
            metadata,
            archive,
        })
    }

    pub fn extract(&self, destination: &Path) -> Result<()> {
        let mut zip = zip::ZipArchive::new(Cursor::new(&self.archive))?;
        ensure!(zip.len() == FILES.len(), "unexpected Chrome ZIP inventory");
        for name in FILES {
            let mut entry = zip.by_name(name)?;
            ensure!(
                entry.unix_mode() == Some(0o100644)
                    && entry.compression() == zip::CompressionMethod::Stored
                    && entry.size() <= LIMIT as u64
                    && entry.compressed_size() == entry.size(),
                "invalid Chrome ZIP entry"
            );
            let mut output = fs::File::create_new(destination.join(name))?;
            std::io::copy(&mut entry, &mut output)?;
            output.sync_all()?;
        }
        Ok(())
    }
}
