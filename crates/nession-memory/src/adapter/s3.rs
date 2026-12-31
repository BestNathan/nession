//! `S3CompatibleAdapter`: optional S3/R2/MinIO adapter (disabled by default)
//! storing `zstd`-compressed segments with conditional PUT (`If-None-Match: *`),
//! SigV4-signed authorization headers, and optional client-side AES-256-GCM
//! AEAD envelope encryption (`SC-03`).

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use hmac::{Hmac, Mac};
use rand::RngCore;
use reqwest::{header, Client, StatusCode};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use sha2::Sha256;

use crate::adapter::{
    AdapterCapabilities, ManifestFilter, MemoryStorageAdapter, PutManifestReceipt,
    PutManifestRequest, PutOutcome, PutSegmentReceipt, PutSegmentRequest, PutTombstoneReceipt,
    PutTombstoneRequest, RetrievedSegment, SegmentCompression, SegmentHead, SegmentLocator,
};
use crate::credentials::MemoryCredentialProvider;
use crate::error::MemoryError;
use crate::identity::{sha256_hex, ConversationManifest};

type HmacSha256 = Hmac<Sha256>;

const AEAD_MAGIC: &[u8; 4] = b"NMA1";
const HEADER_LOGICAL_SHA256: &str = "x-amz-meta-logical-sha256";
const HEADER_ZSTD_LEVEL: &str = "x-amz-meta-zstd-level";
const HEADER_AEAD_ENCRYPTED: &str = "x-amz-meta-aead-encrypted";
const HEADER_STORED_BYTES: &str = "x-amz-meta-stored-bytes";

/// Configuration for [`S3CompatibleAdapter`].
#[derive(Clone)]
pub struct S3AdapterConfig {
    /// Disabled by default (`false`). Invoking operations while disabled fails closed.
    pub enabled: bool,
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    pub key_prefix: String,
    pub zstd_level: i32,
    /// Optional 32-byte key for client-side AES-256-GCM envelope encryption.
    pub aead_key: Option<[u8; 32]>,
}

impl std::fmt::Debug for S3AdapterConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3AdapterConfig")
            .field("enabled", &self.enabled)
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("key_prefix", &self.key_prefix)
            .field("zstd_level", &self.zstd_level)
            .field("aead_key", &self.aead_key.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl Default for S3AdapterConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: String::new(),
            bucket: String::new(),
            region: "auto".into(),
            key_prefix: String::new(),
            zstd_level: 3,
            aead_key: None,
        }
    }
}

/// Optional S3/R2/MinIO storage adapter using `zstd` compression.
pub struct S3CompatibleAdapter {
    config: S3AdapterConfig,
    credentials: Arc<dyn MemoryCredentialProvider>,
    client: Client,
}

impl S3CompatibleAdapter {
    pub fn new(
        config: S3AdapterConfig,
        credentials: Arc<dyn MemoryCredentialProvider>,
    ) -> Result<Self, MemoryError> {
        let mut builder = Client::builder();
        if url::Url::parse(&config.endpoint).ok().is_some_and(|u| {
            matches!(
                u.host_str(),
                Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
            )
        }) {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| MemoryError::Storage(format!("build S3 HTTP client: {e}")))?;
        Ok(Self {
            config,
            credentials,
            client,
        })
    }

    fn ensure_enabled(&self) -> Result<(), MemoryError> {
        if !self.config.enabled {
            return Err(MemoryError::Storage(
                "S3CompatibleAdapter is disabled by default; enable explicitly before use".into(),
            ));
        }
        if self.config.endpoint.trim().is_empty() || self.config.bucket.trim().is_empty() {
            return Err(MemoryError::InvalidInput(
                "S3 endpoint and bucket must be configured".into(),
            ));
        }
        Ok(())
    }

    fn object_key(&self, rel: &str) -> String {
        let prefix = self.config.key_prefix.trim_matches('/');
        let rel = rel.trim_start_matches('/');
        if prefix.is_empty() {
            rel.to_string()
        } else {
            format!("{prefix}/{rel}")
        }
    }

    fn object_url(&self, key: &str) -> String {
        let endpoint = self.config.endpoint.trim_end_matches('/');
        let bucket = self.config.bucket.trim_matches('/');
        format!("{endpoint}/{bucket}/{key}")
    }

    async fn sign_request(
        &self,
        method: &str,
        url: &str,
        payload_hash: &str,
    ) -> Result<(String, String, Option<String>), MemoryError> {
        let cred = self
            .credentials
            .resolve_s3_credential(&self.config.endpoint, &self.config.bucket)
            .await?;
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let parsed = url::Url::parse(url)
            .map_err(|e| MemoryError::InvalidInput(format!("invalid S3 URL: {e}")))?;
        let host = parsed.host_str().unwrap_or("localhost");
        let authority = match parsed.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        };
        let canonical_uri = parsed.path();
        let canonical_headers = format!(
            "host:{authority}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n"
        );
        let signed_headers = "host;x-amz-content-sha256;x-amz-date";
        let canonical_request = format!(
            "{method}\n{canonical_uri}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
        );
        let credential_scope = format!("{date_stamp}/{}/s3/aws4_request", self.config.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
            sha256_hex(canonical_request.as_bytes())
        );

        let k_date = hmac_sha256(
            format!("AWS4{}", cred.expose_secret_access_key()).as_bytes(),
            date_stamp.as_bytes(),
        )?;
        let k_region = hmac_sha256(&k_date, self.config.region.as_bytes())?;
        let k_service = hmac_sha256(&k_region, b"s3")?;
        let k_signing = hmac_sha256(&k_service, b"aws4_request")?;
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes())?);

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
            cred.access_key_id
        );
        Ok((
            authorization,
            amz_date,
            cred.expose_session_token().map(str::to_owned),
        ))
    }

    fn encrypt_if_configured(
        &self,
        aad_label: &str,
        plaintext: &[u8],
    ) -> Result<(Vec<u8>, bool), MemoryError> {
        let Some(ref key_bytes) = self.config.aead_key else {
            return Ok((plaintext.to_vec(), false));
        };
        let unbound = UnboundKey::new(&AES_256_GCM, key_bytes)
            .map_err(|_| MemoryError::Storage("initialize AES-256-GCM key failed".into()))?;
        let key = LessSafeKey::new(unbound);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let mut buf = plaintext.to_vec();
        key.seal_in_place_append_tag(nonce, Aad::from(aad_label.as_bytes()), &mut buf)
            .map_err(|_| MemoryError::Storage("AEAD envelope encryption failed".into()))?;

        let mut envelope = Vec::with_capacity(AEAD_MAGIC.len() + NONCE_LEN + buf.len());
        envelope.extend_from_slice(AEAD_MAGIC);
        envelope.extend_from_slice(&nonce_bytes);
        envelope.extend_from_slice(&buf);
        Ok((envelope, true))
    }

    fn decrypt_if_needed(
        &self,
        aad_label: &str,
        data: &[u8],
        marked_encrypted: bool,
    ) -> Result<Vec<u8>, MemoryError> {
        if !marked_encrypted {
            return Ok(data.to_vec());
        }
        let Some(ref key_bytes) = self.config.aead_key else {
            return Err(MemoryError::Storage(
                "S3 object is AEAD-encrypted but no aead_key is configured".into(),
            ));
        };
        if data.len() < AEAD_MAGIC.len() + NONCE_LEN
            || data.get(..AEAD_MAGIC.len()) != Some(AEAD_MAGIC.as_slice())
        {
            return Err(MemoryError::Storage(
                "invalid AEAD envelope header on S3 object".into(),
            ));
        }
        let nonce_slice = data
            .get(AEAD_MAGIC.len()..AEAD_MAGIC.len() + NONCE_LEN)
            .ok_or_else(|| MemoryError::Storage("missing AEAD nonce".into()))?;
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(nonce_slice);
        let ciphertext = data
            .get(AEAD_MAGIC.len() + NONCE_LEN..)
            .ok_or_else(|| MemoryError::Storage("missing AEAD ciphertext".into()))?;
        let unbound = UnboundKey::new(&AES_256_GCM, key_bytes)
            .map_err(|_| MemoryError::Storage("initialize AES-256-GCM key failed".into()))?;
        let key = LessSafeKey::new(unbound);
        let mut buf = ciphertext.to_vec();
        let plaintext = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(aad_label.as_bytes()),
                &mut buf,
            )
            .map_err(|_| MemoryError::Storage("AEAD envelope decryption failed".into()))?;
        Ok(plaintext.to_vec())
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<Vec<u8>, MemoryError> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|_| MemoryError::Storage("invalid HMAC key".into()))?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().to_vec())
}

#[async_trait]
impl MemoryStorageAdapter for S3CompatibleAdapter {
    fn capabilities(&self) -> AdapterCapabilities {
        AdapterCapabilities {
            adapter_name: "s3_compatible".into(),
            compression: SegmentCompression::Zstd {
                level: self.config.zstd_level.clamp(1, 19),
            },
            supports_conditional_put: true,
            supports_batch_commit: false,
            supports_per_node_refs: false,
            supports_client_aead: self.config.aead_key.is_some(),
        }
    }

    async fn put_segment(&self, req: PutSegmentRequest) -> Result<PutSegmentReceipt, MemoryError> {
        self.ensure_enabled()?;
        let logical_sha256 = sha256_hex(&req.logical_bytes);
        if logical_sha256 != req.key.segment_sha256 {
            return Err(MemoryError::InvalidInput(
                "segment_sha256 does not match logical_bytes".into(),
            ));
        }

        let level = self.config.zstd_level.clamp(1, 19);
        let locator = req.locator();
        let key = self.object_key(&format!("{}.zst", locator.relative_path()));
        let url = self.object_url(&key);

        let compressed = zstd::stream::encode_all(req.logical_bytes.as_slice(), level)
            .map_err(|e| MemoryError::Storage(format!("zstd compress S3 segment: {e}")))?;
        let (body, encrypted) = self.encrypt_if_configured(&key, &compressed)?;
        let stored_bytes = u64::try_from(body.len()).unwrap_or(u64::MAX);
        let logical_bytes = u64::try_from(req.logical_bytes.len()).unwrap_or(u64::MAX);
        let payload_hash = sha256_hex(&body);
        let (auth, amz_date, session_token) = self.sign_request("PUT", &url, &payload_hash).await?;

        let mut builder = self
            .client
            .put(&url)
            .header(header::AUTHORIZATION, auth)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", payload_hash)
            .header(header::IF_NONE_MATCH, "*")
            .header(
                header::CONTENT_ENCODING,
                if encrypted { "identity" } else { "zstd" },
            )
            .header(
                header::CONTENT_TYPE,
                if encrypted {
                    "application/octet-stream"
                } else {
                    "application/x-ndjson"
                },
            )
            .header(HEADER_LOGICAL_SHA256, &logical_sha256)
            .header(HEADER_ZSTD_LEVEL, level.to_string())
            .header(
                HEADER_AEAD_ENCRYPTED,
                if encrypted { "true" } else { "false" },
            )
            .header(HEADER_STORED_BYTES, stored_bytes.to_string())
            .body(body);

        if let Some(tok) = session_token {
            builder = builder.header("x-amz-security-token", tok);
        }

        let resp = builder
            .send()
            .await
            .map_err(|e| MemoryError::Storage(format!("S3 PUT segment failed: {e}")))?;

        match resp.status() {
            s if s.is_success() => Ok(PutSegmentReceipt {
                outcome: PutOutcome::Created,
                object_path: key,
                logical_sha256,
                logical_bytes,
                stored_bytes,
                compression: SegmentCompression::Zstd { level },
            }),
            StatusCode::PRECONDITION_FAILED => {
                if let Some(existing) = self.head_segment(&locator).await? {
                    if existing.logical_sha256 == logical_sha256 {
                        return Ok(PutSegmentReceipt {
                            outcome: PutOutcome::AlreadyExists,
                            object_path: key,
                            logical_sha256,
                            logical_bytes,
                            stored_bytes: existing.stored_bytes,
                            compression: existing.compression,
                        });
                    }
                }
                Err(MemoryError::ImmutableSegmentConflict {
                    key: req.key.display_key(),
                    reason: "S3 conditional PUT returned 412 with conflicting or missing digest"
                        .into(),
                })
            }
            other => Err(MemoryError::Storage(format!(
                "S3 PUT segment unexpected status: {other}"
            ))),
        }
    }

    async fn put_manifest(
        &self,
        req: PutManifestRequest,
    ) -> Result<PutManifestReceipt, MemoryError> {
        self.ensure_enabled()?;
        let key = self.object_key(&req.manifest.manifest_path());
        let url = self.object_url(&key);
        let body = serde_json::to_vec_pretty(&req.manifest)
            .map_err(|e| MemoryError::Storage(format!("serialize S3 manifest: {e}")))?;
        let manifest_sha256 = sha256_hex(&body);
        let (auth, amz_date, session_token) =
            self.sign_request("PUT", &url, &manifest_sha256).await?;
        let mut builder = self
            .client
            .put(&url)
            .header(header::AUTHORIZATION, auth)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", &manifest_sha256)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(tok) = session_token {
            builder = builder.header("x-amz-security-token", tok);
        }
        let resp = builder
            .send()
            .await
            .map_err(|e| MemoryError::Storage(format!("S3 PUT manifest failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(MemoryError::Storage(format!(
                "S3 PUT manifest unexpected status: {}",
                resp.status()
            )));
        }
        Ok(PutManifestReceipt {
            object_path: key,
            manifest_sha256,
        })
    }

    async fn get_segment(&self, locator: &SegmentLocator) -> Result<RetrievedSegment, MemoryError> {
        self.ensure_enabled()?;
        let key = self.object_key(&format!("{}.zst", locator.relative_path()));
        let url = self.object_url(&key);
        let empty_hash = sha256_hex(&[]);
        let (auth, amz_date, session_token) = self.sign_request("GET", &url, &empty_hash).await?;
        let mut builder = self
            .client
            .get(&url)
            .header(header::AUTHORIZATION, auth)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", empty_hash);
        if let Some(tok) = session_token {
            builder = builder.header("x-amz-security-token", tok);
        }
        let resp = builder
            .send()
            .await
            .map_err(|e| MemoryError::Storage(format!("S3 GET segment failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(MemoryError::Storage(format!(
                "S3 GET segment unexpected status: {}",
                resp.status()
            )));
        }
        let headers = resp.headers().clone();
        let expected_meta_sha = headers
            .get(HEADER_LOGICAL_SHA256)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let level = headers
            .get(HEADER_ZSTD_LEVEL)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or_else(|| self.config.zstd_level.clamp(1, 19));
        let encrypted = headers
            .get(HEADER_AEAD_ENCRYPTED)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("true"));

        let body = resp
            .bytes()
            .await
            .map_err(|e| MemoryError::Storage(format!("read S3 GET body: {e}")))?;
        let stored_bytes = u64::try_from(body.len()).unwrap_or(u64::MAX);
        let compressed = self.decrypt_if_needed(&key, &body, encrypted)?;
        let logical = zstd::stream::decode_all(compressed.as_slice())
            .map_err(|e| MemoryError::Storage(format!("zstd decompress S3 segment: {e}")))?;
        let actual_sha = sha256_hex(&logical);

        if let Some(meta_sha) = expected_meta_sha {
            if actual_sha != meta_sha {
                return Err(MemoryError::Storage(
                    "S3 logical SHA-256 mismatch against object metadata".into(),
                ));
            }
        }
        if let Some(ref req_sha) = locator.expected_sha256 {
            if &actual_sha != req_sha {
                return Err(MemoryError::Storage(
                    "S3 logical SHA-256 mismatch against requested expected_sha256".into(),
                ));
            }
        }
        Ok(RetrievedSegment {
            logical_bytes: logical,
            logical_sha256: actual_sha,
            stored_bytes,
            compression: SegmentCompression::Zstd { level },
        })
    }

    async fn head_segment(
        &self,
        locator: &SegmentLocator,
    ) -> Result<Option<SegmentHead>, MemoryError> {
        self.ensure_enabled()?;
        let key = self.object_key(&format!("{}.zst", locator.relative_path()));
        let url = self.object_url(&key);
        let empty_hash = sha256_hex(&[]);
        let (auth, amz_date, session_token) = self.sign_request("HEAD", &url, &empty_hash).await?;
        let mut builder = self
            .client
            .head(&url)
            .header(header::AUTHORIZATION, auth)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", empty_hash);
        if let Some(tok) = session_token {
            builder = builder.header("x-amz-security-token", tok);
        }
        let resp = builder
            .send()
            .await
            .map_err(|e| MemoryError::Storage(format!("S3 HEAD segment failed: {e}")))?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(MemoryError::Storage(format!(
                "S3 HEAD segment unexpected status: {}",
                resp.status()
            )));
        }
        let logical_sha256 = resp
            .headers()
            .get(HEADER_LOGICAL_SHA256)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let stored_bytes = resp
            .headers()
            .get(HEADER_STORED_BYTES)
            .or_else(|| resp.headers().get(header::CONTENT_LENGTH))
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let level = resp
            .headers()
            .get(HEADER_ZSTD_LEVEL)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or_else(|| self.config.zstd_level.clamp(1, 19));
        Ok(Some(SegmentHead {
            object_path: key,
            logical_sha256,
            stored_bytes,
            compression: SegmentCompression::Zstd { level },
        }))
    }

    async fn list_manifests(
        &self,
        filter: &ManifestFilter,
    ) -> Result<Vec<ConversationManifest>, MemoryError> {
        self.ensure_enabled()?;
        let endpoint = self.config.endpoint.trim_end_matches('/');
        let bucket = self.config.bucket.trim_matches('/');
        let url = format!("{endpoint}/{bucket}/_nession/manifests");
        let empty_hash = sha256_hex(&[]);
        let (auth, amz_date, session_token) = self.sign_request("GET", &url, &empty_hash).await?;
        let mut builder = self
            .client
            .get(&url)
            .header(header::AUTHORIZATION, auth)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", empty_hash);
        if let Some(tok) = session_token {
            builder = builder.header("x-amz-security-token", tok);
        }
        let resp = builder
            .send()
            .await
            .map_err(|e| MemoryError::Storage(format!("S3 list manifests failed: {e}")))?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(Vec::new());
        }
        if !resp.status().is_success() {
            return Err(MemoryError::Storage(format!(
                "S3 list manifests unexpected status: {}",
                resp.status()
            )));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| MemoryError::Storage(format!("read S3 manifests body: {e}")))?;
        let manifests: Vec<ConversationManifest> = serde_json::from_slice(&bytes)
            .map_err(|e| MemoryError::Storage(format!("decode S3 manifests list: {e}")))?;
        Ok(manifests
            .into_iter()
            .filter(|m| filter.matches(m))
            .collect())
    }

    async fn put_tombstone(
        &self,
        req: PutTombstoneRequest,
    ) -> Result<PutTombstoneReceipt, MemoryError> {
        self.ensure_enabled()?;
        let key = self.object_key(&format!(
            "tombstones/{}.json",
            req.tombstone.identity.scope_key_hash()
        ));
        let url = self.object_url(&key);
        let body = serde_json::to_vec_pretty(&req.tombstone)
            .map_err(|e| MemoryError::Storage(format!("serialize S3 tombstone: {e}")))?;
        let payload_hash = sha256_hex(&body);
        let (auth, amz_date, session_token) = self.sign_request("PUT", &url, &payload_hash).await?;
        let mut builder = self
            .client
            .put(&url)
            .header(header::AUTHORIZATION, auth)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", payload_hash)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(tok) = session_token {
            builder = builder.header("x-amz-security-token", tok);
        }
        let resp = builder
            .send()
            .await
            .map_err(|e| MemoryError::Storage(format!("S3 PUT tombstone failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(MemoryError::Storage(format!(
                "S3 PUT tombstone unexpected status: {}",
                resp.status()
            )));
        }
        Ok(PutTombstoneReceipt { object_path: key })
    }
}
