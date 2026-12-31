//! `LocalCasAdapter`: content-addressed local disk store using `zstd`
//! compression (default level 3; optional cold compaction to level 19) with
//! logical SHA-256 verification on read (`SC-03`).

use std::fs;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::adapter::{
    AdapterCapabilities, ManifestFilter, MemoryStorageAdapter, PutManifestReceipt,
    PutManifestRequest, PutOutcome, PutSegmentReceipt, PutSegmentRequest, PutTombstoneReceipt,
    PutTombstoneRequest, RetrievedSegment, SegmentCompression, SegmentHead, SegmentLocator,
};
use crate::error::MemoryError;
use crate::identity::{sha256_hex, ConversationManifest};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CasSegmentIndex {
    logical_sha256: String,
    logical_bytes: u64,
    stored_bytes: u64,
    zstd_level: i32,
    blob_rel_path: String,
}

/// Content-addressed local disk adapter storing `zstd`-compressed segments.
#[derive(Debug, Clone)]
pub struct LocalCasAdapter {
    root: PathBuf,
    zstd_level: i32,
}

impl LocalCasAdapter {
    pub fn new(root: impl Into<PathBuf>, zstd_level: i32) -> Result<Self, MemoryError> {
        let root = root.into();
        let clamped_level = zstd_level.clamp(1, 19);
        fs::create_dir_all(root.join("blobs"))
            .map_err(|e| MemoryError::io("create local cas blobs dir", e))?;
        fs::create_dir_all(root.join("segments"))
            .map_err(|e| MemoryError::io("create local cas segments dir", e))?;
        fs::create_dir_all(root.join("manifests"))
            .map_err(|e| MemoryError::io("create local cas manifests dir", e))?;
        fs::create_dir_all(root.join("tombstones"))
            .map_err(|e| MemoryError::io("create local cas tombstones dir", e))?;
        Ok(Self {
            root,
            zstd_level: clamped_level,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Re-compress an existing segment blob to a higher `zstd` level (e.g. 19
    /// for cold spillover) while preserving the exact logical SHA-256 digest.
    pub fn compact_segment(
        &self,
        locator: &SegmentLocator,
        target_level: i32,
    ) -> Result<PutSegmentReceipt, MemoryError> {
        let level = target_level.clamp(1, 19);
        let index_path = self.segment_index_path(locator);
        let raw_index = fs::read(&index_path)
            .map_err(|e| MemoryError::io("read cas segment index for compaction", e))?;
        let mut index: CasSegmentIndex = serde_json::from_slice(&raw_index)
            .map_err(|e| MemoryError::Storage(format!("decode cas segment index: {e}")))?;

        let blob_path = self.root.join(&index.blob_rel_path);
        let compressed =
            fs::read(&blob_path).map_err(|e| MemoryError::io("read cas blob for compaction", e))?;
        let logical = zstd::stream::decode_all(compressed.as_slice())
            .map_err(|e| MemoryError::Storage(format!("decompress cas blob: {e}")))?;
        if sha256_hex(&logical) != index.logical_sha256 {
            return Err(MemoryError::Storage(
                "logical SHA-256 mismatch before compaction".into(),
            ));
        }

        let recompressed = zstd::stream::encode_all(logical.as_slice(), level)
            .map_err(|e| MemoryError::Storage(format!("recompress cas blob: {e}")))?;
        let stored_bytes = u64::try_from(recompressed.len()).unwrap_or(u64::MAX);
        atomic_write(&blob_path, &recompressed)?;
        index.stored_bytes = stored_bytes;
        index.zstd_level = level;
        let updated_index = serde_json::to_vec_pretty(&index)
            .map_err(|e| MemoryError::Storage(format!("encode cas index: {e}")))?;
        atomic_write(&index_path, &updated_index)?;

        Ok(PutSegmentReceipt {
            outcome: PutOutcome::AlreadyExists,
            object_path: index.blob_rel_path,
            logical_sha256: index.logical_sha256,
            logical_bytes: index.logical_bytes,
            stored_bytes,
            compression: SegmentCompression::Zstd { level },
        })
    }

    pub fn raw_blob_path(&self, logical_sha256: &str) -> PathBuf {
        self.root.join(blob_rel_path(logical_sha256))
    }

    fn segment_index_path(&self, locator: &SegmentLocator) -> PathBuf {
        let rel = locator.relative_path();
        self.root.join("segments").join(format!("{rel}.idx.json"))
    }

    fn manifest_disk_path(&self, manifest: &ConversationManifest) -> PathBuf {
        self.root
            .join("manifests")
            .join(format!("{}.json", manifest.identity.scope_key_hash()))
    }
}

#[async_trait]
impl MemoryStorageAdapter for LocalCasAdapter {
    fn capabilities(&self) -> AdapterCapabilities {
        AdapterCapabilities {
            adapter_name: "local_cas".into(),
            compression: SegmentCompression::Zstd {
                level: self.zstd_level,
            },
            supports_conditional_put: true,
            supports_batch_commit: false,
            supports_per_node_refs: false,
            supports_client_aead: false,
        }
    }

    async fn put_segment(&self, req: PutSegmentRequest) -> Result<PutSegmentReceipt, MemoryError> {
        let logical_sha256 = sha256_hex(&req.logical_bytes);
        if logical_sha256 != req.key.segment_sha256 {
            return Err(MemoryError::InvalidInput(
                "segment_sha256 does not match logical_bytes".into(),
            ));
        }

        let locator = req.locator();
        let index_path = self.segment_index_path(&locator);
        if index_path.is_file() {
            let raw =
                fs::read(&index_path).map_err(|e| MemoryError::io("read existing cas index", e))?;
            let existing: CasSegmentIndex = serde_json::from_slice(&raw)
                .map_err(|e| MemoryError::Storage(format!("decode existing cas index: {e}")))?;
            if existing.logical_sha256 == logical_sha256 {
                return Ok(PutSegmentReceipt {
                    outcome: PutOutcome::AlreadyExists,
                    object_path: existing.blob_rel_path,
                    logical_sha256: existing.logical_sha256,
                    logical_bytes: existing.logical_bytes,
                    stored_bytes: existing.stored_bytes,
                    compression: SegmentCompression::Zstd {
                        level: existing.zstd_level,
                    },
                });
            }
            return Err(MemoryError::ImmutableSegmentConflict {
                key: req.key.display_key(),
                reason: "existing local CAS segment has different logical SHA-256".into(),
            });
        }

        let rel_blob = blob_rel_path(&logical_sha256);
        let blob_path = self.root.join(&rel_blob);
        let stored_bytes = if blob_path.is_file() {
            fs::metadata(&blob_path)
                .map_err(|e| MemoryError::io("stat existing cas blob", e))?
                .len()
        } else {
            let compressed =
                zstd::stream::encode_all(req.logical_bytes.as_slice(), self.zstd_level)
                    .map_err(|e| MemoryError::Storage(format!("zstd compress segment: {e}")))?;
            let len = u64::try_from(compressed.len()).unwrap_or(u64::MAX);
            atomic_write(&blob_path, &compressed)?;
            len
        };

        let logical_bytes = u64::try_from(req.logical_bytes.len()).unwrap_or(u64::MAX);
        let index = CasSegmentIndex {
            logical_sha256: logical_sha256.clone(),
            logical_bytes,
            stored_bytes,
            zstd_level: self.zstd_level,
            blob_rel_path: rel_blob.clone(),
        };
        let encoded_index = serde_json::to_vec_pretty(&index)
            .map_err(|e| MemoryError::Storage(format!("serialize cas index: {e}")))?;
        atomic_write(&index_path, &encoded_index)?;

        Ok(PutSegmentReceipt {
            outcome: PutOutcome::Created,
            object_path: rel_blob,
            logical_sha256,
            logical_bytes,
            stored_bytes,
            compression: SegmentCompression::Zstd {
                level: self.zstd_level,
            },
        })
    }

    async fn put_manifest(
        &self,
        req: PutManifestRequest,
    ) -> Result<PutManifestReceipt, MemoryError> {
        let path = self.manifest_disk_path(&req.manifest);
        let bytes = serde_json::to_vec_pretty(&req.manifest)
            .map_err(|e| MemoryError::Storage(format!("serialize cas manifest: {e}")))?;
        let manifest_sha256 = sha256_hex(&bytes);
        atomic_write(&path, &bytes)?;
        Ok(PutManifestReceipt {
            object_path: format!("manifests/{}.json", req.manifest.identity.scope_key_hash()),
            manifest_sha256,
        })
    }

    async fn get_segment(&self, locator: &SegmentLocator) -> Result<RetrievedSegment, MemoryError> {
        let index_path = self.segment_index_path(locator);
        let raw_index =
            fs::read(&index_path).map_err(|e| MemoryError::io("read cas segment index", e))?;
        let index: CasSegmentIndex = serde_json::from_slice(&raw_index)
            .map_err(|e| MemoryError::Storage(format!("decode cas segment index: {e}")))?;
        let compressed = fs::read(self.root.join(&index.blob_rel_path))
            .map_err(|e| MemoryError::io("read cas segment blob", e))?;
        let logical = zstd::stream::decode_all(compressed.as_slice())
            .map_err(|e| MemoryError::Storage(format!("zstd decompress cas segment: {e}")))?;
        let actual_sha = sha256_hex(&logical);
        if actual_sha != index.logical_sha256 {
            return Err(MemoryError::Storage(
                "local CAS logical SHA-256 verification failed after zstd decode".into(),
            ));
        }
        if let Some(ref expected) = locator.expected_sha256 {
            if &actual_sha != expected {
                return Err(MemoryError::Storage(
                    "local CAS segment does not match requested expected_sha256".into(),
                ));
            }
        }
        Ok(RetrievedSegment {
            logical_bytes: logical,
            logical_sha256: actual_sha,
            stored_bytes: u64::try_from(compressed.len()).unwrap_or(u64::MAX),
            compression: SegmentCompression::Zstd {
                level: index.zstd_level,
            },
        })
    }

    async fn head_segment(
        &self,
        locator: &SegmentLocator,
    ) -> Result<Option<SegmentHead>, MemoryError> {
        let index_path = self.segment_index_path(locator);
        if !index_path.is_file() {
            return Ok(None);
        }
        let raw =
            fs::read(&index_path).map_err(|e| MemoryError::io("read cas segment index", e))?;
        let index: CasSegmentIndex = serde_json::from_slice(&raw)
            .map_err(|e| MemoryError::Storage(format!("decode cas segment index: {e}")))?;
        Ok(Some(SegmentHead {
            object_path: index.blob_rel_path,
            logical_sha256: index.logical_sha256,
            stored_bytes: index.stored_bytes,
            compression: SegmentCompression::Zstd {
                level: index.zstd_level,
            },
        }))
    }

    async fn list_manifests(
        &self,
        filter: &ManifestFilter,
    ) -> Result<Vec<ConversationManifest>, MemoryError> {
        let dir = self.root.join("manifests");
        let mut out = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|e| MemoryError::io("read cas manifests dir", e))? {
            let entry = entry.map_err(|e| MemoryError::io("read cas manifest entry", e))?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let bytes = fs::read(&path).map_err(|e| MemoryError::io("read cas manifest", e))?;
            if let Ok(manifest) = serde_json::from_slice::<ConversationManifest>(&bytes) {
                if filter.matches(&manifest) {
                    out.push(manifest);
                }
            }
        }
        out.sort_by(|a, b| a.identity.cmp(&b.identity));
        Ok(out)
    }

    async fn put_tombstone(
        &self,
        req: PutTombstoneRequest,
    ) -> Result<PutTombstoneReceipt, MemoryError> {
        let rel = format!(
            "tombstones/{}.json",
            req.tombstone.identity.scope_key_hash()
        );
        let path = self.root.join(&rel);
        let bytes = serde_json::to_vec_pretty(&req.tombstone)
            .map_err(|e| MemoryError::Storage(format!("serialize cas tombstone: {e}")))?;
        atomic_write(&path, &bytes)?;
        Ok(PutTombstoneReceipt { object_path: rel })
    }
}

fn blob_rel_path(logical_sha256: &str) -> String {
    let bucket = logical_sha256.get(..2).unwrap_or("00");
    format!("blobs/{bucket}/{logical_sha256}.jsonl.zst")
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), MemoryError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| MemoryError::io("create cas parent dir", e))?;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    fs::write(&tmp, bytes).map_err(|e| MemoryError::io("write cas temp file", e))?;
    fs::rename(&tmp, path).map_err(|e| MemoryError::io("rename cas temp file", e))?;
    Ok(())
}
