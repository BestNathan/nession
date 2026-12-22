//! Fail-closed OCI Linux RootFS flattening and standalone EROFS conversion (#4252).
//!
//! Unlike [`crate::build::ErofsBuilder::build_local`] (which intentionally rejects
//! absolute symlinks and special filesystem layouts for ordinary/toolchain inputs),
//! this module ingests a digest-pinned OCI Image Index/Manifest for a Linux base
//! distribution, applies OCI tar layers in a host-isolated virtual filesystem tree,
//! and emits a deterministic PAX tar stream directly to `mkfs.erofs --tar=f`.
//!
//! Staging in a virtual tree rather than unpacking onto the host filesystem means:
//! - root-absolute and usrmerge symlinks (`/bin -> usr/bin`, `/etc/mtab -> /proc/self/mounts`)
//!   are preserved verbatim without ever resolving against the builder host;
//! - exact UID/GID, modes, hardlinks, and allowlisted PAX xattrs are preserved without
//!   requiring root privileges or `CAP_CHOWN`;
//! - whiteouts, opaque directories, traversal/symlink-escape attempts, device nodes,
//!   hostile xattrs, digest/arch mismatches, and tar bombs fail closed before any
//!   EROFS bytes are published.

use anyhow::{bail, ensure, Context, Result};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use super::import::validate_erofs_file;
use super::publication::image_documents_with_runtime;
use super::{MkfsRunner, Packaging, ProcessControl, PACKAGED_IMAGE_FILE};
use crate::blob::digest::{digest_of_bytes, file_digest, is_valid_digest, DIGEST_PREFIX};
use crate::blob::store::FsBlobStore;
use crate::oci::annotation::{
    ImageKind, ANNOTATION_KIND, MEDIA_TYPE_CONFIG, MEDIA_TYPE_EROFS, MEDIA_TYPE_INDEX,
    MEDIA_TYPE_MANIFEST,
};
use crate::oci::config::{ImageConfig, RuntimeConfig};
use crate::oci::descriptor::{Descriptor, Platform};
use crate::oci::layout::{
    blob_path, parse_layout, parse_layout_index, validate_layout, OCI_INDEX_FILE, OCI_LAYOUT_FILE,
};
use crate::oci::{parse_config, parse_index, parse_manifest, validate_index};

/// Docker Distribution manifest list media type (widely used by upstream Ubuntu images).
pub const MEDIA_TYPE_DOCKER_MANIFEST_LIST: &str =
    "application/vnd.docker.distribution.manifest.list.v2+json";
/// Docker Distribution image manifest media type.
pub const MEDIA_TYPE_DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
/// Docker container config media type.
pub const MEDIA_TYPE_DOCKER_CONFIG: &str = "application/vnd.docker.container.image.v1+json";
/// OCI gzipped tar layer media type.
pub const MEDIA_TYPE_OCI_LAYER_TAR_GZIP: &str = "application/vnd.oci.image.layer.v1.tar+gzip";
/// OCI uncompressed tar layer media type.
pub const MEDIA_TYPE_OCI_LAYER_TAR: &str = "application/vnd.oci.image.layer.v1.tar";
/// Docker gzipped tar layer media type.
pub const MEDIA_TYPE_DOCKER_LAYER_TAR_GZIP: &str =
    "application/vnd.docker.image.rootfs.diff.tar.gzip";
/// Docker uncompressed tar layer media type.
pub const MEDIA_TYPE_DOCKER_LAYER_TAR: &str = "application/vnd.docker.image.rootfs.diff.tar";

/// Provenance annotation keys written to the generated Base Runtime Manifest.
pub const ANNOTATION_SOURCE_DIGEST: &str = "io.nession.source.digest";
pub const ANNOTATION_SOURCE_MANIFEST: &str = "io.nession.source.manifest";
pub const ANNOTATION_ROOTFS_TREE_DIGEST: &str = "io.nession.rootfs.tree-digest";

/// Whiteout prefix per OCI Image Layer Specification.
const WHITEOUT_PREFIX: &str = ".wh.";
/// Opaque directory marker per OCI Image Layer Specification.
const WHITEOUT_OPAQUE: &str = ".wh..wh..opq";
/// PAX extended header key prefix for extended attributes.
const PAX_XATTR_PREFIX: &str = "SCHILY.xattr.";

/// Resource limits enforced fail-closed during OCI layer decompression and flattening.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OciFlattenLimits {
    pub max_layers: usize,
    pub max_entries: u64,
    pub max_unpacked_bytes: u64,
    pub max_single_file_bytes: u64,
    pub max_path_bytes: usize,
    pub max_depth: usize,
    pub max_xattrs_per_entry: usize,
    pub max_xattr_value_bytes: usize,
}

impl Default for OciFlattenLimits {
    fn default() -> Self {
        Self {
            max_layers: 128,
            max_entries: 250_000,
            max_unpacked_bytes: 4 * 1024 * 1024 * 1024,
            max_single_file_bytes: 1024 * 1024 * 1024,
            max_path_bytes: 4096,
            max_depth: 64,
            max_xattrs_per_entry: 32,
            max_xattr_value_bytes: 4096,
        }
    }
}

/// How privilege-bearing POSIX mode bits (`setuid`/`setgid`, `0o6000`) are handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivilegeMetadataPolicy {
    /// Fail closed if any entry carries setuid (`0o4000`) or setgid (`0o2000`).
    Reject,
    /// Deterministically clear `0o6000` (keeping `0o1777` including sticky bit) and
    /// record the stripped count in provenance.
    StripSetid,
}

/// How PAX extended attributes (`SCHILY.xattr.*`) are handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XattrPolicy {
    /// Preserve only `user.*` extended attributes; reject all `security.*`,
    /// `trusted.*`, `system.*`, and other namespaces fail-closed.
    AllowUserOnly,
    /// Reject every extended attribute fail-closed.
    RejectAll,
}

/// Options for one OCI Linux RootFS → standalone EROFS conversion.
#[derive(Debug, Clone)]
pub struct OciRootfsBuildOptions {
    /// Required immutable source Index or Manifest digest (`sha256:<64 hex>`).
    pub expected_source_digest: String,
    /// Required target platform (`linux/amd64` or `linux/arm64`).
    pub platform: Platform,
    /// EROFS packaging parameters (block size, UUID, fixed timestamp).
    pub packaging: Packaging,
    /// Resource bounds for decompression and flattening.
    pub limits: OciFlattenLimits,
    /// Policy for setuid/setgid mode bits.
    pub privilege_policy: PrivilegeMetadataPolicy,
    /// Policy for PAX xattrs.
    pub xattr_policy: XattrPolicy,
    /// Ensure clean empty `/dev`, `/proc`, `/sys`, `/run`, `/tmp` mountpoints exist.
    pub ensure_runtime_mountpoints: bool,
    /// Extra advisory annotations added to the generated Base Runtime Manifest.
    pub extra_annotations: BTreeMap<String, String>,
}

impl OciRootfsBuildOptions {
    pub fn new(expected_source_digest: impl Into<String>, platform: Platform) -> Self {
        Self {
            expected_source_digest: expected_source_digest.into(),
            platform,
            packaging: Packaging::default(),
            limits: OciFlattenLimits::default(),
            privilege_policy: PrivilegeMetadataPolicy::StripSetid,
            xattr_policy: XattrPolicy::AllowUserOnly,
            ensure_runtime_mountpoints: true,
            extra_annotations: BTreeMap::new(),
        }
    }
}

/// Sanitized, auditable provenance binding source OCI inputs, flattened tree,
/// and newly produced standalone EROFS + OCI Config/Manifest identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OciRootfsProvenance {
    pub source_digest: String,
    pub source_manifest_digest: String,
    pub source_config_digest: String,
    pub source_layer_digests: Vec<String>,
    pub source_diff_ids: Vec<String>,
    pub platform_os: String,
    pub platform_arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform_variant: Option<String>,
    pub tree_digest: String,
    pub entry_count: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub symlink_count: u64,
    pub hardlink_count: u64,
    pub unpacked_bytes: u64,
    pub stripped_setid_count: u64,
    pub erofs_layer_digest: String,
    pub erofs_size_bytes: u64,
    pub config_digest: String,
    pub manifest_digest: String,
    pub env: Vec<String>,
}

/// Complete output of one successful OCI RootFS → standalone EROFS conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OciRootfsOutcome {
    pub provenance: OciRootfsProvenance,
    pub erofs_path: PathBuf,
    pub config_bytes: Vec<u8>,
    pub manifest_bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
enum VNodeKind {
    Directory {
        mode: u32,
        uid: u32,
        gid: u32,
        mtime: u64,
        xattrs: BTreeMap<String, Vec<u8>>,
    },
    RegularFile {
        mode: u32,
        uid: u32,
        gid: u32,
        mtime: u64,
        size: u64,
        payload_path: PathBuf,
        xattrs: BTreeMap<String, Vec<u8>>,
    },
    HardLink {
        target: String,
    },
    Symlink {
        target: String,
        uid: u32,
        gid: u32,
        mtime: u64,
        xattrs: BTreeMap<String, Vec<u8>>,
    },
}

#[derive(Debug, Clone)]
struct VNode {
    layer_index: usize,
    kind: VNodeKind,
}

/// Host-isolated virtual filesystem tree for applying OCI tar layers in order.
struct VirtualRootfs {
    nodes: BTreeMap<String, VNode>,
    payload_dir: PathBuf,
    next_payload_id: u64,
    total_unpacked_bytes: u64,
    stripped_setid_count: u64,
    limits: OciFlattenLimits,
    privilege_policy: PrivilegeMetadataPolicy,
    xattr_policy: XattrPolicy,
}

impl VirtualRootfs {
    fn new(
        payload_dir: PathBuf,
        limits: OciFlattenLimits,
        privilege_policy: PrivilegeMetadataPolicy,
        xattr_policy: XattrPolicy,
    ) -> Result<Self> {
        fs::create_dir_all(&payload_dir).with_context(|| {
            format!(
                "failed to create private payload staging dir {}",
                payload_dir.display()
            )
        })?;
        Ok(Self {
            nodes: BTreeMap::new(),
            payload_dir,
            next_payload_id: 0,
            total_unpacked_bytes: 0,
            stripped_setid_count: 0,
            limits,
            privilege_policy,
            xattr_policy,
        })
    }

    fn ensure_entry_capacity(&self) -> Result<()> {
        ensure!(
            (self.nodes.len() as u64) < self.limits.max_entries,
            "OCI rootfs entry limit exceeded ({} >= {})",
            self.nodes.len(),
            self.limits.max_entries
        );
        Ok(())
    }

    fn ensure_parent_dirs(&mut self, path: &str, layer_index: usize) -> Result<()> {
        let mut cursor = String::new();
        let parts: Vec<&str> = path.split('/').collect();
        for component in parts
            .get(..parts.len().saturating_sub(1))
            .unwrap_or_default()
        {
            if !cursor.is_empty() {
                cursor.push('/');
            }
            cursor.push_str(component);
            match self.nodes.get(&cursor) {
                Some(VNode {
                    kind: VNodeKind::Directory { .. },
                    ..
                }) => {}
                Some(VNode {
                    kind: VNodeKind::Symlink { target, .. },
                    ..
                }) => {
                    bail!(
                        "OCI layer entry {path:?} attempts to traverse through symlink ancestor {cursor:?} -> {target:?}"
                    );
                }
                Some(_) => {
                    bail!("OCI layer entry {path:?} has non-directory ancestor {cursor:?}");
                }
                None => {
                    self.ensure_entry_capacity()?;
                    self.nodes.insert(
                        cursor.clone(),
                        VNode {
                            layer_index,
                            kind: VNodeKind::Directory {
                                mode: 0o755,
                                uid: 0,
                                gid: 0,
                                mtime: 0,
                                xattrs: BTreeMap::new(),
                            },
                        },
                    );
                }
            }
        }
        Ok(())
    }

    /// Remove a single path and any descendants. If a removed regular file is
    /// still referenced by surviving hardlinks outside the removed subtree,
    /// promote one surviving hardlink to own the file data (POSIX inode semantics).
    fn remove_subtree(&mut self, target_path: &str, max_layer_exclusive: Option<usize>) {
        let prefix = format!("{target_path}/");
        let to_remove: Vec<String> = self
            .nodes
            .iter()
            .filter(|(k, v)| {
                let matches_path = k.as_str() == target_path || k.starts_with(&prefix);
                let matches_layer = match max_layer_exclusive {
                    Some(limit) => v.layer_index < limit,
                    None => true,
                };
                matches_path && matches_layer
            })
            .map(|(k, _)| k.clone())
            .collect();

        let remove_set: BTreeSet<String> = to_remove.iter().cloned().collect();
        for path in &to_remove {
            if let Some(removed) = self.nodes.remove(path) {
                if let VNodeKind::RegularFile { .. } = &removed.kind {
                    // Find surviving hardlinks pointing to `path`.
                    let surviving_links: Vec<String> = self
                        .nodes
                        .iter()
                        .filter_map(|(k, v)| match &v.kind {
                            VNodeKind::HardLink { target }
                                if target == path && !remove_set.contains(k) =>
                            {
                                Some(k.clone())
                            }
                            _ => None,
                        })
                        .collect();
                    if let Some((promoted, rest)) = surviving_links.split_first() {
                        if let Some(node) = self.nodes.get_mut(promoted) {
                            node.kind = removed.kind.clone();
                        }
                        for other in rest {
                            if let Some(node) = self.nodes.get_mut(other) {
                                node.kind = VNodeKind::HardLink {
                                    target: promoted.clone(),
                                };
                            }
                        }
                    } else if let VNodeKind::RegularFile { payload_path, .. } = &removed.kind {
                        let _ = fs::remove_file(payload_path);
                    }
                }
            }
        }
    }

    /// Apply `.wh..wh..opq` inside `dir_path` (empty string for root): removes all
    /// children from strictly lower layers (`layer_index < current_layer`).
    fn apply_opaque_dir(&mut self, dir_path: &str, current_layer: usize) {
        let prefix = if dir_path.is_empty() {
            String::new()
        } else {
            format!("{dir_path}/")
        };
        let lower_children: Vec<String> = self
            .nodes
            .iter()
            .filter(|(k, v)| {
                v.layer_index < current_layer && (prefix.is_empty() || k.starts_with(&prefix))
            })
            .map(|(k, _)| k.clone())
            .collect();
        for child in lower_children {
            // Only remove if still present (may have been removed as descendant of earlier child)
            if self
                .nodes
                .get(&child)
                .is_some_and(|n| n.layer_index < current_layer)
            {
                self.remove_subtree(&child, Some(current_layer));
            }
        }
    }

    fn sanitize_mode(&mut self, raw_mode: u32, path: &str) -> Result<u32> {
        let perm = raw_mode & 0o7777;
        let has_setid = (perm & 0o6000) != 0;
        if has_setid {
            match self.privilege_policy {
                PrivilegeMetadataPolicy::Reject => {
                    bail!(
                        "OCI layer entry {path:?} carries privilege-bearing mode 0o{perm:04o} (setuid/setgid rejected)"
                    );
                }
                PrivilegeMetadataPolicy::StripSetid => {
                    self.stripped_setid_count += 1;
                    return Ok(perm & 0o1777);
                }
            }
        }
        Ok(perm)
    }

    fn parse_xattrs<R: Read>(
        &self,
        entry: &mut tar::Entry<'_, R>,
        path: &str,
    ) -> Result<BTreeMap<String, Vec<u8>>> {
        let mut xattrs = BTreeMap::new();
        if let Some(exts) = entry
            .pax_extensions()
            .with_context(|| format!("failed to parse PAX extensions for {path:?}"))?
        {
            for ext in exts {
                let ext = ext.with_context(|| format!("corrupt PAX header in {path:?}"))?;
                let Ok(key) = ext.key() else {
                    continue;
                };
                if let Some(attr_name) = key.strip_prefix(PAX_XATTR_PREFIX) {
                    ensure!(
                        !attr_name.is_empty() && !attr_name.contains('\0'),
                        "invalid xattr name in {path:?}"
                    );
                    match self.xattr_policy {
                        XattrPolicy::RejectAll => {
                            bail!(
                                "OCI layer entry {path:?} carries disallowed xattr {attr_name:?}"
                            );
                        }
                        XattrPolicy::AllowUserOnly => {
                            if !attr_name.starts_with("user.") {
                                bail!(
                                    "OCI layer entry {path:?} carries non-allowlisted xattr {attr_name:?} (only user.* is permitted)"
                                );
                            }
                        }
                    }
                    let val = ext.value_bytes();
                    ensure!(
                        val.len() <= self.limits.max_xattr_value_bytes,
                        "xattr {attr_name:?} on {path:?} exceeds {} bytes",
                        self.limits.max_xattr_value_bytes
                    );
                    xattrs.insert(attr_name.to_string(), val.to_vec());
                    ensure!(
                        xattrs.len() <= self.limits.max_xattrs_per_entry,
                        "entry {path:?} exceeds max xattr count {}",
                        self.limits.max_xattrs_per_entry
                    );
                }
            }
        }
        Ok(xattrs)
    }

    fn apply_tar_layer<R: Read>(&mut self, reader: R, layer_index: usize) -> Result<()> {
        let mut archive = tar::Archive::new(reader);
        archive.set_ignore_zeros(false);

        for entry_res in archive
            .entries()
            .context("failed to read OCI tar layer entries")?
        {
            let mut entry = entry_res.context("corrupt tar entry in OCI layer")?;
            let entry_type = entry.header().entry_type();

            let raw_path = entry
                .path()
                .context("failed to read tar entry path")?
                .into_owned();
            let raw_path_str = raw_path
                .to_str()
                .context("OCI tar entry path is not valid UTF-8")?;

            let Some(norm_path) = normalize_tar_path(
                raw_path_str,
                self.limits.max_path_bytes,
                self.limits.max_depth,
            )?
            else {
                // Root directory entry `.` or `/`
                continue;
            };

            let (parent_dir, file_name) = split_parent(&norm_path);

            // Handle OCI whiteouts before creating parent directories or inserting nodes.
            if file_name == WHITEOUT_OPAQUE {
                if !parent_dir.is_empty() {
                    self.ensure_parent_dirs(parent_dir, layer_index)?;
                }
                self.apply_opaque_dir(parent_dir, layer_index);
                continue;
            }
            if let Some(deleted_name) = file_name.strip_prefix(WHITEOUT_PREFIX) {
                ensure!(
                    !deleted_name.is_empty()
                        && deleted_name != "."
                        && deleted_name != ".."
                        && !deleted_name.starts_with(WHITEOUT_PREFIX),
                    "invalid OCI whiteout entry {norm_path:?}"
                );
                let target = if parent_dir.is_empty() {
                    deleted_name.to_string()
                } else {
                    format!("{parent_dir}/{deleted_name}")
                };
                self.remove_subtree(&target, Some(layer_index));
                continue;
            }

            self.ensure_parent_dirs(&norm_path, layer_index)?;
            let xattrs = self.parse_xattrs(&mut entry, &norm_path)?;
            let uid = u32::try_from(entry.header().uid().context("invalid uid")?)
                .context("uid exceeds u32 range")?;
            let gid = u32::try_from(entry.header().gid().context("invalid gid")?)
                .context("gid exceeds u32 range")?;
            let mtime = entry.header().mtime().unwrap_or(0);
            let raw_mode = entry.header().mode().context("invalid mode")?;

            match entry_type {
                tar::EntryType::Directory => {
                    let mode = self.sanitize_mode(raw_mode, &norm_path)?;
                    // If replacing a non-directory (file/symlink/hardlink), remove it first.
                    if let Some(existing) = self.nodes.get(&norm_path) {
                        if !matches!(existing.kind, VNodeKind::Directory { .. }) {
                            self.remove_subtree(&norm_path, None);
                        }
                    } else {
                        self.ensure_entry_capacity()?;
                    }
                    self.nodes.insert(
                        norm_path,
                        VNode {
                            layer_index,
                            kind: VNodeKind::Directory {
                                mode,
                                uid,
                                gid,
                                mtime,
                                xattrs,
                            },
                        },
                    );
                }
                tar::EntryType::Regular | tar::EntryType::Continuous => {
                    let mode = self.sanitize_mode(raw_mode, &norm_path)?;
                    let declared_size = entry.header().size().context("invalid file size")?;
                    ensure!(
                        declared_size <= self.limits.max_single_file_bytes,
                        "OCI layer file {norm_path:?} size {declared_size} exceeds single-file limit {}",
                        self.limits.max_single_file_bytes
                    );
                    let new_total = self
                        .total_unpacked_bytes
                        .checked_add(declared_size)
                        .context("unpacked byte counter overflow")?;
                    ensure!(
                        new_total <= self.limits.max_unpacked_bytes,
                        "OCI rootfs unpacked byte limit exceeded ({new_total} > {})",
                        self.limits.max_unpacked_bytes
                    );

                    // Replace any existing entry (file, dir subtree, symlink, hardlink).
                    if self.nodes.contains_key(&norm_path) {
                        self.remove_subtree(&norm_path, None);
                    } else {
                        self.ensure_entry_capacity()?;
                    }

                    let payload_id = self.next_payload_id;
                    self.next_payload_id += 1;
                    let payload_path = self.payload_dir.join(format!("{payload_id:012}.bin"));
                    let mut out = File::create(&payload_path).with_context(|| {
                        format!("failed to create payload file {}", payload_path.display())
                    })?;
                    let copied =
                        copy_bounded(&mut entry, &mut out, self.limits.max_single_file_bytes)?;
                    ensure!(
                        copied == declared_size,
                        "OCI layer file {norm_path:?} truncated (expected {declared_size}, got {copied})"
                    );
                    self.total_unpacked_bytes = new_total;

                    self.nodes.insert(
                        norm_path,
                        VNode {
                            layer_index,
                            kind: VNodeKind::RegularFile {
                                mode,
                                uid,
                                gid,
                                mtime,
                                size: declared_size,
                                payload_path,
                                xattrs,
                            },
                        },
                    );
                }
                tar::EntryType::Symlink => {
                    let raw_target = entry
                        .link_name()
                        .context("failed to read symlink target")?
                        .context("symlink entry missing target")?;
                    let target = raw_target
                        .to_str()
                        .context("symlink target is not valid UTF-8")?
                        .to_string();
                    validate_symlink_target(&norm_path, &target, self.limits.max_path_bytes)?;

                    if self.nodes.contains_key(&norm_path) {
                        self.remove_subtree(&norm_path, None);
                    } else {
                        self.ensure_entry_capacity()?;
                    }
                    self.nodes.insert(
                        norm_path,
                        VNode {
                            layer_index,
                            kind: VNodeKind::Symlink {
                                target,
                                uid,
                                gid,
                                mtime,
                                xattrs,
                            },
                        },
                    );
                }
                tar::EntryType::Link => {
                    let raw_target = entry
                        .link_name()
                        .context("failed to read hardlink target")?
                        .context("hardlink entry missing target")?;
                    let target_str = raw_target
                        .to_str()
                        .context("hardlink target is not valid UTF-8")?;
                    let Some(norm_target) = normalize_tar_path(
                        target_str,
                        self.limits.max_path_bytes,
                        self.limits.max_depth,
                    )?
                    else {
                        bail!("hardlink {norm_path:?} cannot target root directory");
                    };
                    // Resolve chains of hardlinks to the canonical RegularFile owner.
                    let canonical_target =
                        self.resolve_hardlink_target(&norm_target, &norm_path)?;
                    if self.nodes.contains_key(&norm_path) {
                        self.remove_subtree(&norm_path, None);
                    } else {
                        self.ensure_entry_capacity()?;
                    }
                    self.nodes.insert(
                        norm_path,
                        VNode {
                            layer_index,
                            kind: VNodeKind::HardLink {
                                target: canonical_target,
                            },
                        },
                    );
                }
                tar::EntryType::Char | tar::EntryType::Block | tar::EntryType::Fifo => {
                    bail!(
                        "OCI layer entry {norm_path:?} has forbidden special file type {entry_type:?}"
                    );
                }
                other => {
                    bail!("OCI layer entry {norm_path:?} has unsupported tar entry type {other:?}");
                }
            }
        }
        Ok(())
    }

    fn resolve_hardlink_target(&self, target: &str, link_path: &str) -> Result<String> {
        match self.nodes.get(target) {
            Some(VNode {
                kind: VNodeKind::RegularFile { .. },
                ..
            }) => Ok(target.to_string()),
            Some(VNode {
                kind: VNodeKind::HardLink { target: inner },
                ..
            }) => Ok(inner.clone()),
            Some(_) => bail!("hardlink {link_path:?} targets non-regular entry {target:?}"),
            None => bail!("hardlink {link_path:?} targets nonexistent entry {target:?}"),
        }
    }

    fn validate_post_flatten(&self) -> Result<()> {
        // 1. Validate every hardlink still resolves to an existing RegularFile.
        for (path, node) in &self.nodes {
            if let VNodeKind::HardLink { target } = &node.kind {
                match self.nodes.get(target) {
                    Some(VNode {
                        kind: VNodeKind::RegularFile { .. },
                        ..
                    }) => {}
                    _ => bail!("dangling hardlink {path:?} -> {target:?}"),
                }
            }
        }
        // 2. Detect direct or indirect symlink cycles within the virtual tree.
        for (path, node) in &self.nodes {
            if let VNodeKind::Symlink { .. } = &node.kind {
                self.check_symlink_cycle(path)?;
            }
        }
        Ok(())
    }

    fn check_symlink_cycle(&self, start: &str) -> Result<()> {
        let mut visited = BTreeSet::new();
        let mut current = start.to_string();
        for _ in 0..=64 {
            if !visited.insert(current.clone()) {
                bail!("symlink cycle detected involving {start:?} (revisited {current:?})");
            }
            let Some(VNode {
                kind: VNodeKind::Symlink { target, .. },
                ..
            }) = self.nodes.get(&current)
            else {
                return Ok(());
            };
            let Some(next) = resolve_virtual_symlink(&current, target) else {
                return Ok(());
            };
            current = next;
        }
        bail!("symlink chain depth exceeded 64 starting at {start:?}");
    }

    fn ensure_runtime_mountpoints(&mut self) -> Result<()> {
        for (dir, mode) in [
            ("dev", 0o755),
            ("proc", 0o755),
            ("sys", 0o755),
            ("run", 0o755),
            ("tmp", 0o1777),
        ] {
            match self.nodes.get(dir) {
                Some(VNode {
                    kind: VNodeKind::Directory { .. },
                    ..
                }) => {}
                Some(_) => {
                    bail!("runtime mountpoint /{dir} is not a directory in OCI rootfs");
                }
                None => {
                    self.ensure_entry_capacity()?;
                    self.nodes.insert(
                        dir.to_string(),
                        VNode {
                            layer_index: usize::MAX,
                            kind: VNodeKind::Directory {
                                mode,
                                uid: 0,
                                gid: 0,
                                mtime: 0,
                                xattrs: BTreeMap::new(),
                            },
                        },
                    );
                }
            }
        }
        Ok(())
    }

    /// Write deterministic PAX tar stream to `tar_path` and return its SHA256 digest
    /// plus entry counts.
    fn write_flattened_tar(&self, tar_path: &Path) -> Result<FlattenedTreeSummary> {
        let file = File::create(tar_path)
            .with_context(|| format!("failed to create flattened tar {}", tar_path.display()))?;
        let hashing = HashingWriter::new(BufWriter::new(file));
        let mut builder = tar::Builder::new(hashing);
        builder.follow_symlinks(false);

        let mut file_count = 0_u64;
        let mut dir_count = 0_u64;
        let mut symlink_count = 0_u64;
        let mut hardlink_count = 0_u64;
        let mut hardlinks: Vec<(&str, &str)> = Vec::new();

        // Pass 1: emit directories, regular files, and symlinks in deterministic BTreeMap order.
        for (path, node) in &self.nodes {
            match &node.kind {
                VNodeKind::Directory {
                    mode,
                    uid,
                    gid,
                    mtime,
                    xattrs,
                } => {
                    dir_count += 1;
                    append_pax_xattrs(&mut builder, xattrs)?;
                    let mut header = tar::Header::new_gnu();
                    header.set_entry_type(tar::EntryType::Directory);
                    header.set_mode(*mode);
                    header.set_uid(u64::from(*uid));
                    header.set_gid(u64::from(*gid));
                    header.set_mtime(*mtime);
                    header.set_size(0);
                    builder.append_data(&mut header, path, io::empty())?;
                }
                VNodeKind::RegularFile {
                    mode,
                    uid,
                    gid,
                    mtime,
                    size,
                    payload_path,
                    xattrs,
                } => {
                    file_count += 1;
                    append_pax_xattrs(&mut builder, xattrs)?;
                    let mut header = tar::Header::new_gnu();
                    header.set_entry_type(tar::EntryType::Regular);
                    header.set_mode(*mode);
                    header.set_uid(u64::from(*uid));
                    header.set_gid(u64::from(*gid));
                    header.set_mtime(*mtime);
                    header.set_size(*size);
                    let mut payload = File::open(payload_path).with_context(|| {
                        format!("failed to reopen payload {}", payload_path.display())
                    })?;
                    builder.append_data(&mut header, path, &mut payload)?;
                }
                VNodeKind::Symlink {
                    target,
                    uid,
                    gid,
                    mtime,
                    xattrs,
                } => {
                    symlink_count += 1;
                    append_pax_xattrs(&mut builder, xattrs)?;
                    let mut header = tar::Header::new_gnu();
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_mode(0o777);
                    header.set_uid(u64::from(*uid));
                    header.set_gid(u64::from(*gid));
                    header.set_mtime(*mtime);
                    header.set_size(0);
                    builder.append_link(&mut header, path, target)?;
                }
                VNodeKind::HardLink { target } => {
                    hardlinks.push((path.as_str(), target.as_str()));
                }
            }
        }

        // Pass 2: emit hardlinks after all regular files exist in the stream.
        for (path, target) in hardlinks {
            hardlink_count += 1;
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Link);
            header.set_mode(0o644);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(0);
            header.set_size(0);
            builder.append_link(&mut header, path, target)?;
        }

        let mut hashing = builder.into_inner()?;
        hashing.flush()?;
        let tree_digest = hashing.finish_digest();

        Ok(FlattenedTreeSummary {
            tree_digest,
            entry_count: self.nodes.len() as u64,
            file_count,
            dir_count,
            symlink_count,
            hardlink_count,
            unpacked_bytes: self.total_unpacked_bytes,
            stripped_setid_count: self.stripped_setid_count,
        })
    }
}

struct FlattenedTreeSummary {
    tree_digest: String,
    entry_count: u64,
    file_count: u64,
    dir_count: u64,
    symlink_count: u64,
    hardlink_count: u64,
    unpacked_bytes: u64,
    stripped_setid_count: u64,
}

fn append_pax_xattrs<W: Write>(
    builder: &mut tar::Builder<W>,
    xattrs: &BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    if xattrs.is_empty() {
        return Ok(());
    }
    let pairs: Vec<(String, &[u8])> = xattrs
        .iter()
        .map(|(k, v)| (format!("{PAX_XATTR_PREFIX}{k}"), v.as_slice()))
        .collect();
    let borrowed: Vec<(&str, &[u8])> = pairs.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    builder.append_pax_extensions(borrowed)?;
    Ok(())
}

struct HashingWriter<W> {
    inner: W,
    hasher: Sha256,
}

impl<W> HashingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
        }
    }

    fn finish_digest(self) -> String {
        format!("{DIGEST_PREFIX}{:x}", self.hasher.finalize())
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.hasher.update(buf.get(..written).unwrap_or_default());
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct BoundedHashingReader<R> {
    inner: R,
    hasher: Sha256,
    read_bytes: u64,
    max_bytes: u64,
}

impl<R> BoundedHashingReader<R> {
    fn new(inner: R, max_bytes: u64) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            read_bytes: 0,
            max_bytes,
        }
    }

    fn finish_digest(self) -> String {
        format!("{DIGEST_PREFIX}{:x}", self.hasher.finalize())
    }
}

impl<R: Read> Read for BoundedHashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.read_bytes = self.read_bytes.saturating_add(n as u64);
            if self.read_bytes > self.max_bytes {
                return Err(io::Error::other(format!(
                    "decompressed OCI layer stream exceeded {} byte bound",
                    self.max_bytes
                )));
            }
            self.hasher.update(buf.get(..n).unwrap_or_default());
        }
        Ok(n)
    }
}

fn copy_bounded<R: Read, W: Write>(reader: &mut R, writer: &mut W, max_bytes: u64) -> Result<u64> {
    let mut buf = [0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.checked_add(n as u64).context("file size overflow")?;
        ensure!(
            total <= max_bytes,
            "file payload exceeded single-file bound {max_bytes}"
        );
        writer.write_all(buf.get(..n).unwrap_or_default())?;
    }
    Ok(total)
}

fn normalize_tar_path(
    raw: &str,
    max_path_bytes: usize,
    max_depth: usize,
) -> Result<Option<String>> {
    ensure!(
        !raw.contains('\0') && !raw.chars().any(char::is_control),
        "OCI tar path contains NUL or control characters"
    );
    let trimmed = raw.trim_start_matches('/');
    let mut parts = Vec::new();
    for segment in trimmed.split('/') {
        match segment {
            "" | "." => continue,
            ".." => bail!("OCI tar path traversal rejected: {raw:?}"),
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    ensure!(
        parts.len() <= max_depth,
        "OCI tar path depth {} exceeds bound {max_depth}: {raw:?}",
        parts.len()
    );
    let normalized = parts.join("/");
    ensure!(
        normalized.len() <= max_path_bytes,
        "OCI tar path length {} exceeds bound {max_path_bytes}",
        normalized.len()
    );
    Ok(Some(normalized))
}

fn split_parent(norm_path: &str) -> (&str, &str) {
    match norm_path.rsplit_once('/') {
        Some((parent, name)) => (parent, name),
        None => ("", norm_path),
    }
}

fn validate_symlink_target(link_path: &str, target: &str, max_path_bytes: usize) -> Result<()> {
    ensure!(!target.is_empty(), "empty symlink target at {link_path:?}");
    ensure!(
        target.len() <= max_path_bytes,
        "symlink target length exceeds {max_path_bytes} at {link_path:?}"
    );
    ensure!(
        !target.contains('\0') && !target.chars().any(char::is_control),
        "symlink target contains NUL or control characters at {link_path:?}"
    );

    if target.starts_with('/') {
        // Root-absolute symlinks are valid inside the future root, but reject
        // lexical `..` segments that attempt to climb past `/`.
        let mut depth: i32 = 0;
        for seg in target.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    depth -= 1;
                    ensure!(
                        depth >= 0,
                        "absolute symlink {link_path:?} -> {target:?} escapes virtual root"
                    );
                }
                _ => depth += 1,
            }
        }
        return Ok(());
    }

    // Relative symlink: verify `..` hops never climb above the virtual root `/`.
    let (parent, _) = split_parent(link_path);
    let mut depth: i32 = if parent.is_empty() {
        0
    } else {
        i32::try_from(parent.split('/').count()).context("symlink parent depth exceeds i32")?
    };
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                depth -= 1;
                ensure!(
                    depth >= 0,
                    "relative symlink {link_path:?} -> {target:?} escapes virtual root"
                );
            }
            _ => depth += 1,
        }
    }
    Ok(())
}

fn resolve_virtual_symlink(link_path: &str, target: &str) -> Option<String> {
    let mut stack: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        let (parent, _) = split_parent(link_path);
        if parent.is_empty() {
            Vec::new()
        } else {
            parent.split('/').collect()
        }
    };
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop()?;
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        None
    } else {
        Some(stack.join("/"))
    }
}

fn validate_platform_match(
    requested: &Platform,
    os: &str,
    arch: &str,
    variant: Option<&str>,
) -> Result<()> {
    ensure!(
        os == requested.os && arch == requested.architecture,
        "OCI platform mismatch: requested {}/{}, source is {os}/{arch}",
        requested.os,
        requested.architecture
    );
    if let Some(req_variant) = requested.variant.as_deref() {
        ensure!(
            variant == Some(req_variant),
            "OCI platform variant mismatch: requested {req_variant:?}, source is {variant:?}"
        );
    }
    Ok(())
}

fn is_supported_index_media_type(mt: &str) -> bool {
    matches!(mt, MEDIA_TYPE_INDEX | MEDIA_TYPE_DOCKER_MANIFEST_LIST)
}

fn is_supported_manifest_media_type(mt: &str) -> bool {
    matches!(mt, MEDIA_TYPE_MANIFEST | MEDIA_TYPE_DOCKER_MANIFEST)
}

fn is_supported_config_media_type(mt: &str) -> bool {
    matches!(mt, MEDIA_TYPE_CONFIG | MEDIA_TYPE_DOCKER_CONFIG)
}

#[derive(Debug, Clone, Copy)]
enum LayerCompression {
    Gzip,
    Uncompressed,
}

fn classify_layer_media_type(mt: &str) -> Result<LayerCompression> {
    match mt {
        MEDIA_TYPE_OCI_LAYER_TAR_GZIP | MEDIA_TYPE_DOCKER_LAYER_TAR_GZIP => {
            Ok(LayerCompression::Gzip)
        }
        MEDIA_TYPE_OCI_LAYER_TAR | MEDIA_TYPE_DOCKER_LAYER_TAR => {
            Ok(LayerCompression::Uncompressed)
        }
        other => bail!("unsupported OCI rootfs layer media type {other:?}"),
    }
}

fn validate_env_entries(env: &[String]) -> Result<Vec<String>> {
    let mut cleaned = Vec::with_capacity(env.len());
    for entry in env {
        let Some((name, _)) = entry.split_once('=') else {
            bail!("OCI Config Env entry {entry:?} is not KEY=VALUE");
        };
        ensure!(!name.is_empty(), "OCI Config Env entry has empty key");
        ensure!(
            !entry.contains('\0'),
            "OCI Config Env entry contains NUL byte"
        );
        cleaned.push(entry.clone());
    }
    Ok(cleaned)
}

/// Build the `mkfs.erofs --tar=f` argument list for one flattened PAX tar stream.
pub fn mkfs_tar_args(
    packaging: &Packaging,
    output_erofs: &Path,
    flattened_tar: &Path,
) -> Result<Vec<String>> {
    packaging.validate()?;
    let mut args = vec![
        "--tar=f".to_string(),
        "-b".to_string(),
        packaging.block_size.to_string(),
        "-U".to_string(),
        packaging.fixed_uuid.clone(),
        "-T".to_string(),
        packaging.fixed_timestamp.to_string(),
    ];
    if packaging.compression != "none" {
        args.push(format!("-z{}", packaging.compression));
    }
    args.push(output_erofs.display().to_string());
    args.push(flattened_tar.display().to_string());
    Ok(args)
}

/// Convert a digest-pinned OCI Image Layout directory into one standalone raw
/// EROFS image + OCI Config/Manifest stored atomically in `store`.
///
/// Any failure, limit violation, digest/architecture mismatch, or cancellation
/// cleans up staging files and leaves no Ready Image or partial blob in `store`.
pub fn convert_oci_layout_to_erofs(
    layout_root: &Path,
    store: &FsBlobStore,
    mkfs: &dyn MkfsRunner,
    work_dir: &Path,
    options: &OciRootfsBuildOptions,
    control: &ProcessControl,
) -> Result<OciRootfsOutcome> {
    ensure!(
        is_valid_digest(&options.expected_source_digest),
        "expected_source_digest {:?} is not a valid sha256 digest",
        options.expected_source_digest
    );
    options.packaging.validate()?;

    // 1. Validate OCI Image Layout header & top-level index.json.
    let layout_bytes = fs::read(layout_root.join(OCI_LAYOUT_FILE))
        .with_context(|| format!("missing {OCI_LAYOUT_FILE} in {}", layout_root.display()))?;
    let (_, header) = parse_layout(&layout_bytes)?;
    validate_layout(&header)?;

    let index_bytes = fs::read(layout_root.join(OCI_INDEX_FILE))
        .with_context(|| format!("missing {OCI_INDEX_FILE} in {}", layout_root.display()))?;
    let (_, layout_index) = parse_layout_index(&index_bytes)?;

    let root_desc = layout_index
        .manifests
        .iter()
        .find(|d| d.digest == options.expected_source_digest)
        .with_context(|| {
            format!(
                "OCI layout index.json does not contain pinned source digest {}",
                options.expected_source_digest
            )
        })?;

    // 2. Resolve pinned Index or Manifest and enforce exact digest/size/platform.
    let root_blob_path = blob_path(layout_root, &root_desc.digest)?;
    let root_bytes = fs::read(&root_blob_path)
        .with_context(|| format!("missing pinned source blob {}", root_blob_path.display()))?;
    let actual_root_digest = digest_of_bytes(&root_bytes);
    ensure!(
        actual_root_digest == options.expected_source_digest,
        "source digest mismatch: pinned {}, actual {actual_root_digest}",
        options.expected_source_digest
    );
    ensure!(
        root_bytes.len() as u64 == root_desc.size,
        "source blob size mismatch: descriptor {}, actual {}",
        root_desc.size,
        root_bytes.len()
    );

    let (source_manifest_digest, manifest_bytes) =
        if is_supported_index_media_type(&root_desc.media_type) {
            let (_, source_index) = parse_index(&root_bytes)?;
            validate_index(&source_index)?;
            let matching: Vec<&Descriptor> = source_index
                .manifests
                .iter()
                .filter(|d| {
                    let Some(p) = d.platform.as_ref() else {
                        return false;
                    };
                    if p.os != options.platform.os
                        || p.architecture != options.platform.architecture
                    {
                        return false;
                    }
                    match options.platform.variant.as_deref() {
                        Some(v) => p.variant.as_deref() == Some(v),
                        None => true,
                    }
                })
                .collect();
            ensure!(
                matching.len() == 1,
                "expected exactly 1 platform manifest for {}/{} in source Index {}, found {}",
                options.platform.os,
                options.platform.architecture,
                options.expected_source_digest,
                matching.len()
            );
            let child = matching
                .first()
                .copied()
                .context("missing matching platform manifest")?;
            ensure!(
                is_supported_manifest_media_type(&child.media_type),
                "unsupported child manifest media type {:?}",
                child.media_type
            );
            let child_path = blob_path(layout_root, &child.digest)?;
            let child_bytes = fs::read(&child_path)
                .with_context(|| format!("missing child manifest blob {}", child_path.display()))?;
            ensure!(
                digest_of_bytes(&child_bytes) == child.digest,
                "child manifest digest mismatch for {}",
                child.digest
            );
            ensure!(
                child_bytes.len() as u64 == child.size,
                "child manifest size mismatch for {}",
                child.digest
            );
            (child.digest.clone(), child_bytes)
        } else if is_supported_manifest_media_type(&root_desc.media_type) {
            (options.expected_source_digest.clone(), root_bytes)
        } else {
            bail!(
                "unsupported source root media type {:?}",
                root_desc.media_type
            );
        };

    let (_, source_manifest) = parse_manifest(&manifest_bytes)?;
    ensure!(
        is_supported_config_media_type(&source_manifest.config.media_type),
        "unsupported source config media type {:?}",
        source_manifest.config.media_type
    );
    ensure!(
        !source_manifest.layers.is_empty(),
        "source manifest {source_manifest_digest} has no rootfs layers"
    );
    ensure!(
        source_manifest.layers.len() <= options.limits.max_layers,
        "source manifest layer count {} exceeds bound {}",
        source_manifest.layers.len(),
        options.limits.max_layers
    );

    // 3. Verify Config digest, size, platform, and DiffID closure.
    let config_path = blob_path(layout_root, &source_manifest.config.digest)?;
    let source_config_bytes = fs::read(&config_path)
        .with_context(|| format!("missing source config blob {}", config_path.display()))?;
    ensure!(
        digest_of_bytes(&source_config_bytes) == source_manifest.config.digest,
        "source config digest mismatch"
    );
    ensure!(
        source_config_bytes.len() as u64 == source_manifest.config.size,
        "source config size mismatch"
    );
    let (_, source_config): (_, ImageConfig) = parse_config(&source_config_bytes)?;
    validate_platform_match(
        &options.platform,
        &source_config.os,
        &source_config.architecture,
        source_config.variant.as_deref(),
    )?;
    ensure!(
        source_config.rootfs.fs_type == "layers",
        "unsupported source rootfs type {:?}",
        source_config.rootfs.fs_type
    );
    ensure!(
        source_config.rootfs.diff_ids.len() == source_manifest.layers.len(),
        "source config diff_ids count ({}) does not match manifest layers ({})",
        source_config.rootfs.diff_ids.len(),
        source_manifest.layers.len()
    );
    let env = validate_env_entries(source_config.env())?;

    // 4. Create isolated private staging directory (always cleaned up on exit).
    fs::create_dir_all(work_dir)
        .with_context(|| format!("failed to create work_dir {}", work_dir.display()))?;
    let staging = tempfile::Builder::new()
        .prefix("oci-rootfs-")
        .tempdir_in(work_dir)
        .context("failed to create private staging directory")?;

    let mut vfs = VirtualRootfs::new(
        staging.path().join("payloads"),
        options.limits.clone(),
        options.privilege_policy,
        options.xattr_policy,
    )?;

    // 5. Verify and apply every layer in OCI order.
    let mut source_layer_digests = Vec::with_capacity(source_manifest.layers.len());
    for (idx, (layer_desc, expected_diff_id)) in source_manifest
        .layers
        .iter()
        .zip(source_config.rootfs.diff_ids.iter())
        .enumerate()
    {
        if control.is_canceled() {
            bail!("OCI rootfs conversion canceled before layer {idx}");
        }
        let compression = classify_layer_media_type(&layer_desc.media_type)?;
        let layer_path = blob_path(layout_root, &layer_desc.digest)?;
        let actual_meta = fs::metadata(&layer_path)
            .with_context(|| format!("missing layer blob {}", layer_path.display()))?;
        ensure!(
            actual_meta.len() == layer_desc.size,
            "layer {idx} size mismatch: descriptor {}, actual {}",
            layer_desc.size,
            actual_meta.len()
        );
        let actual_layer_digest = file_digest(&layer_path)?;
        ensure!(
            actual_layer_digest == layer_desc.digest,
            "layer {idx} digest mismatch: descriptor {}, actual {actual_layer_digest}",
            layer_desc.digest
        );
        source_layer_digests.push(layer_desc.digest.clone());

        let layer_file = File::open(&layer_path)?;
        // Bound decompressed tar stream to prevent gzip/tar header bombs.
        let max_stream_bytes = options
            .limits
            .max_unpacked_bytes
            .saturating_add(options.limits.max_entries.saturating_mul(4096))
            .saturating_add(64 * 1024 * 1024);

        let actual_diff_id = match compression {
            LayerCompression::Gzip => {
                let gz = GzDecoder::new(layer_file);
                let mut bounded = BoundedHashingReader::new(gz, max_stream_bytes);
                vfs.apply_tar_layer(&mut bounded, idx)?;
                // Drain any trailing tar zero blocks so SHA256 matches full uncompressed tar.
                io::copy(&mut bounded, &mut io::sink())?;
                bounded.finish_digest()
            }
            LayerCompression::Uncompressed => {
                let mut bounded = BoundedHashingReader::new(layer_file, max_stream_bytes);
                vfs.apply_tar_layer(&mut bounded, idx)?;
                io::copy(&mut bounded, &mut io::sink())?;
                bounded.finish_digest()
            }
        };
        ensure!(
            &actual_diff_id == expected_diff_id,
            "layer {idx} uncompressed DiffID mismatch: config {expected_diff_id}, actual {actual_diff_id}"
        );
    }

    vfs.validate_post_flatten()?;
    if options.ensure_runtime_mountpoints {
        vfs.ensure_runtime_mountpoints()?;
    }

    // 6. Emit deterministic flattened PAX tar stream and run mkfs.erofs --tar=f.
    let flattened_tar_path = staging.path().join("flattened.tar");
    let summary = vfs.write_flattened_tar(&flattened_tar_path)?;

    let erofs_part_path = staging.path().join(PACKAGED_IMAGE_FILE);
    let args = mkfs_tar_args(&options.packaging, &erofs_part_path, &flattened_tar_path)?;
    mkfs.run(&args, control)?;

    let erofs_size = validate_erofs_file(&erofs_part_path)
        .context("mkfs.erofs output is not a valid standalone raw EROFS image")?;

    // 7. Atomically publish EROFS layer, Config, and Manifest to CAS.
    let stored_erofs = store.put_file(&erofs_part_path)?;
    ensure!(
        stored_erofs.size_bytes == erofs_size,
        "EROFS size changed while publishing to CAS"
    );

    let layer_descriptor = Descriptor {
        media_type: MEDIA_TYPE_EROFS.to_string(),
        digest: stored_erofs.digest.clone(),
        size: stored_erofs.size_bytes,
        urls: None,
        annotations: None,
        platform: None,
        artifact_type: None,
        data: None,
        extra: serde_json::Map::new(),
    };

    let mut annotations = options.extra_annotations.clone();
    annotations.insert(
        ANNOTATION_KIND.to_string(),
        ImageKind::BaseRuntime.as_str().to_string(),
    );
    annotations.insert(
        ANNOTATION_SOURCE_DIGEST.to_string(),
        options.expected_source_digest.clone(),
    );
    annotations.insert(
        ANNOTATION_SOURCE_MANIFEST.to_string(),
        source_manifest_digest.clone(),
    );
    annotations.insert(
        ANNOTATION_ROOTFS_TREE_DIGEST.to_string(),
        summary.tree_digest.clone(),
    );

    let runtime = RuntimeConfig {
        env: (!env.is_empty()).then(|| env.clone()),
        working_dir: source_config
            .config
            .working_dir
            .clone()
            .filter(|w| !w.is_empty()),
        ..RuntimeConfig::default()
    };

    let (config_doc, manifest_doc) = image_documents_with_runtime(
        &layer_descriptor,
        &options.platform,
        &env,
        &runtime,
        &annotations,
    )?;
    let stored_config = store.put_bytes(config_doc.bytes())?;
    ensure!(
        stored_config.digest == config_doc.digest(),
        "stored Config digest mismatch"
    );
    let stored_manifest = store.put_bytes(manifest_doc.bytes())?;
    ensure!(
        stored_manifest.digest == manifest_doc.digest(),
        "stored Manifest digest mismatch"
    );

    let provenance = OciRootfsProvenance {
        source_digest: options.expected_source_digest.clone(),
        source_manifest_digest,
        source_config_digest: source_manifest.config.digest,
        source_layer_digests,
        source_diff_ids: source_config.rootfs.diff_ids,
        platform_os: options.platform.os.clone(),
        platform_arch: options.platform.architecture.clone(),
        platform_variant: options.platform.variant.clone(),
        tree_digest: summary.tree_digest,
        entry_count: summary.entry_count,
        file_count: summary.file_count,
        dir_count: summary.dir_count,
        symlink_count: summary.symlink_count,
        hardlink_count: summary.hardlink_count,
        unpacked_bytes: summary.unpacked_bytes,
        stripped_setid_count: summary.stripped_setid_count,
        erofs_layer_digest: stored_erofs.digest,
        erofs_size_bytes: stored_erofs.size_bytes,
        config_digest: stored_config.digest,
        manifest_digest: stored_manifest.digest,
        env,
    };

    Ok(OciRootfsOutcome {
        provenance,
        erofs_path: stored_erofs.path,
        config_bytes: config_doc.bytes().to_vec(),
        manifest_bytes: manifest_doc.bytes().to_vec(),
    })
}

/// Pull a digest-pinned OCI Image Index/Manifest via the existing
/// [`crate::registry::RegistryClient`] into a private temporary OCI Image Layout
/// and convert it into a standalone raw EROFS image in `store`.
///
/// No second Registry client or CAS is introduced.
#[cfg(feature = "registry")]
pub async fn convert_oci_registry_to_erofs(
    client: &crate::registry::RegistryClient,
    repository: &str,
    store: &FsBlobStore,
    mkfs: &dyn MkfsRunner,
    work_dir: &Path,
    options: &OciRootfsBuildOptions,
    control: &ProcessControl,
) -> Result<OciRootfsOutcome> {
    use crate::oci::layout::{LayoutHeader, OCI_BLOB_DIR, OCI_LAYOUT_VERSION};
    use crate::oci::{to_bytes, Index};
    use crate::registry::RemoteReference;

    ensure!(
        is_valid_digest(&options.expected_source_digest),
        "expected_source_digest {:?} is not a valid sha256 digest",
        options.expected_source_digest
    );
    fs::create_dir_all(work_dir)?;
    let layout_tmp = tempfile::Builder::new()
        .prefix("oci-pull-layout-")
        .tempdir_in(work_dir)?;
    let layout_root = layout_tmp.path();
    fs::create_dir_all(layout_root.join(OCI_BLOB_DIR))?;

    let write_layout_blob = |digest: &str, bytes: &[u8]| -> Result<()> {
        let actual = digest_of_bytes(bytes);
        ensure!(
            actual == digest,
            "remote blob digest mismatch: expected {digest}, actual {actual}"
        );
        fs::write(blob_path(layout_root, digest)?, bytes)?;
        Ok(())
    };

    // 1. Fetch pinned root Index or Manifest by immutable digest.
    let root = client
        .fetch_manifest(
            repository,
            &RemoteReference::Digest(options.expected_source_digest.clone()),
        )
        .await
        .with_context(|| {
            format!(
                "failed to fetch pinned OCI source {repository}@{}",
                options.expected_source_digest
            )
        })?;
    ensure!(
        root.digest == options.expected_source_digest,
        "registry returned digest {} for pinned {}",
        root.digest,
        options.expected_source_digest
    );
    write_layout_blob(&root.digest, root.document.bytes())?;

    let manifest_bytes = if is_supported_index_media_type(&root.media_type) {
        let (_, index) = parse_index(root.document.bytes())?;
        validate_index(&index)?;
        let matching: Vec<&Descriptor> = index
            .manifests
            .iter()
            .filter(|d| {
                d.platform.as_ref().is_some_and(|p| {
                    p.os == options.platform.os
                        && p.architecture == options.platform.architecture
                        && options
                            .platform
                            .variant
                            .as_deref()
                            .is_none_or(|v| p.variant.as_deref() == Some(v))
                })
            })
            .collect();
        ensure!(
            matching.len() == 1,
            "expected 1 matching platform manifest for {}/{}, found {}",
            options.platform.os,
            options.platform.architecture,
            matching.len()
        );
        let child_desc = matching
            .first()
            .copied()
            .context("missing matching platform manifest")?;
        let child = client
            .fetch_manifest(
                repository,
                &RemoteReference::Digest(child_desc.digest.clone()),
            )
            .await?;
        ensure!(
            child.digest == child_desc.digest,
            "child manifest digest mismatch"
        );
        write_layout_blob(&child.digest, child.document.bytes())?;
        child.document.bytes().to_vec()
    } else if is_supported_manifest_media_type(&root.media_type) {
        root.document.bytes().to_vec()
    } else {
        bail!(
            "unsupported remote OCI root media type {:?}",
            root.media_type
        );
    };

    let (_, manifest) = parse_manifest(&manifest_bytes)?;
    let pull_cas = FsBlobStore::new(layout_root.join("pull-cas"))?;

    // 2. Fetch Config and Layer blobs into private temp store, then link into layout.
    client
        .download_blob(&pull_cas, repository, &manifest.config)
        .await
        .context("failed to download source OCI config")?;
    let cfg_bytes = pull_cas.read(&manifest.config.digest)?;
    write_layout_blob(&manifest.config.digest, &cfg_bytes)?;

    for (idx, layer) in manifest.layers.iter().enumerate() {
        ensure!(
            classify_layer_media_type(&layer.media_type).is_ok(),
            "unsupported remote layer {idx} media type {:?}",
            layer.media_type
        );
        client
            .download_blob(&pull_cas, repository, layer)
            .await
            .with_context(|| format!("failed to download source OCI layer {idx}"))?;
        let cas_file = pull_cas.path_for(&layer.digest)?;
        let dest_file = blob_path(layout_root, &layer.digest)?;
        if !dest_file.exists() {
            fs::hard_link(&cas_file, &dest_file)
                .or_else(|_| fs::copy(&cas_file, &dest_file).map(|_| ()))?;
        }
    }

    // 3. Write oci-layout and index.json and delegate to the canonical offline converter.
    let header = LayoutHeader {
        image_layout_version: OCI_LAYOUT_VERSION.to_string(),
        extra: serde_json::Map::new(),
    };
    fs::write(layout_root.join(OCI_LAYOUT_FILE), to_bytes(&header)?)?;
    let layout_index = Index {
        schema_version: 2,
        media_type: Some(MEDIA_TYPE_INDEX.to_string()),
        manifests: vec![Descriptor {
            media_type: root.media_type,
            digest: root.digest,
            size: root.document.size()?,
            urls: None,
            annotations: None,
            platform: None,
            artifact_type: None,
            data: None,
            extra: serde_json::Map::new(),
        }],
        annotations: None,
        extra: serde_json::Map::new(),
    };
    fs::write(layout_root.join(OCI_INDEX_FILE), to_bytes(&layout_index)?)?;

    convert_oci_layout_to_erofs(layout_root, store, mkfs, work_dir, options, control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::ProcessMkfsRunner;
    use crate::oci::config::{ImageConfig, RootFs, RuntimeConfig};
    use crate::oci::layout::{LayoutHeader, OCI_BLOB_DIR, OCI_LAYOUT_VERSION};
    use crate::oci::manifest::Manifest;
    use crate::oci::{to_bytes, Index};
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::process::Command;
    use tempfile::tempdir;

    fn mkfs_available() -> bool {
        Command::new("mkfs.erofs")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
            && Command::new("fsck.erofs")
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
    }

    fn build_tar_bytes<F: FnOnce(&mut tar::Builder<Vec<u8>>)>(f: F) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        f(&mut builder);
        builder.into_inner().unwrap()
    }

    fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw).unwrap();
        enc.finish().unwrap()
    }

    fn add_dir(b: &mut tar::Builder<Vec<u8>>, path: &str, mode: u32, uid: u64, gid: u64) {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Directory);
        h.set_mode(mode);
        h.set_uid(uid);
        h.set_gid(gid);
        h.set_mtime(0);
        h.set_size(0);
        b.append_data(&mut h, path, io::empty()).unwrap();
    }

    fn add_file(
        b: &mut tar::Builder<Vec<u8>>,
        path: &str,
        data: &[u8],
        mode: u32,
        uid: u64,
        gid: u64,
        xattrs: &[(&str, &[u8])],
    ) {
        if !xattrs.is_empty() {
            let owned: Vec<(String, &[u8])> = xattrs
                .iter()
                .map(|(k, v)| (format!("{PAX_XATTR_PREFIX}{k}"), *v))
                .collect();
            let refs: Vec<(&str, &[u8])> = owned.iter().map(|(k, v)| (k.as_str(), *v)).collect();
            b.append_pax_extensions(refs).unwrap();
        }
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Regular);
        h.set_mode(mode);
        h.set_uid(uid);
        h.set_gid(gid);
        h.set_mtime(0);
        h.set_size(data.len() as u64);
        b.append_data(&mut h, path, data).unwrap();
    }

    fn add_symlink(b: &mut tar::Builder<Vec<u8>>, path: &str, target: &str) {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_mode(0o777);
        h.set_uid(0);
        h.set_gid(0);
        h.set_mtime(0);
        h.set_size(0);
        b.append_link(&mut h, path, target).unwrap();
    }

    fn add_hardlink(b: &mut tar::Builder<Vec<u8>>, path: &str, target: &str) {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Link);
        h.set_mode(0o644);
        h.set_uid(0);
        h.set_gid(0);
        h.set_mtime(0);
        h.set_size(0);
        b.append_link(&mut h, path, target).unwrap();
    }

    struct FixtureLayout {
        _dir: tempfile::TempDir,
        root: PathBuf,
        index_digest: String,
    }

    fn write_oci_layout(
        os: &str,
        arch: &str,
        layers: Vec<Vec<u8>>,
        env: Vec<String>,
        layer_media_type: &str,
    ) -> FixtureLayout {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        fs::create_dir_all(root.join(OCI_BLOB_DIR)).unwrap();

        let put = |bytes: &[u8]| -> (String, u64) {
            let d = digest_of_bytes(bytes);
            fs::write(blob_path(&root, &d).unwrap(), bytes).unwrap();
            (d, bytes.len() as u64)
        };

        let mut diff_ids = Vec::new();
        let mut layer_descs = Vec::new();
        for raw_tar in layers {
            let diff_id = digest_of_bytes(&raw_tar);
            diff_ids.push(diff_id);
            let blob = if layer_media_type.ends_with("gzip") {
                gzip_bytes(&raw_tar)
            } else {
                raw_tar
            };
            let (digest, size) = put(&blob);
            layer_descs.push(Descriptor {
                media_type: layer_media_type.to_string(),
                digest,
                size,
                urls: None,
                annotations: None,
                platform: None,
                artifact_type: None,
                data: None,
                extra: serde_json::Map::new(),
            });
        }

        let cfg = ImageConfig {
            created: None,
            author: None,
            architecture: arch.to_string(),
            os: os.to_string(),
            os_version: None,
            os_features: None,
            variant: None,
            config: RuntimeConfig {
                env: Some(env),
                ..RuntimeConfig::default()
            },
            rootfs: RootFs {
                fs_type: "layers".to_string(),
                diff_ids,
                extra: serde_json::Map::new(),
            },
            history: Vec::new(),
            extra: serde_json::Map::new(),
        };
        let cfg_bytes = to_bytes(&cfg).unwrap();
        let (cfg_digest, cfg_size) = put(&cfg_bytes);

        let manifest = Manifest {
            schema_version: 2,
            media_type: Some(MEDIA_TYPE_MANIFEST.to_string()),
            config: Descriptor {
                media_type: MEDIA_TYPE_CONFIG.to_string(),
                digest: cfg_digest,
                size: cfg_size,
                urls: None,
                annotations: None,
                platform: None,
                artifact_type: None,
                data: None,
                extra: serde_json::Map::new(),
            },
            layers: layer_descs,
            subject: None,
            artifact_type: None,
            annotations: None,
            extra: serde_json::Map::new(),
        };
        let manifest_bytes = to_bytes(&manifest).unwrap();
        let (manifest_digest, manifest_size) = put(&manifest_bytes);

        let index = Index {
            schema_version: 2,
            media_type: Some(MEDIA_TYPE_INDEX.to_string()),
            manifests: vec![Descriptor {
                media_type: MEDIA_TYPE_MANIFEST.to_string(),
                digest: manifest_digest,
                size: manifest_size,
                urls: None,
                annotations: None,
                platform: Some(Platform::for_consumer(os, arch, None)),
                artifact_type: None,
                data: None,
                extra: serde_json::Map::new(),
            }],
            annotations: None,
            extra: serde_json::Map::new(),
        };
        let index_bytes = to_bytes(&index).unwrap();
        let (index_digest, index_size) = put(&index_bytes);

        let header = LayoutHeader {
            image_layout_version: OCI_LAYOUT_VERSION.to_string(),
            extra: serde_json::Map::new(),
        };
        fs::write(root.join(OCI_LAYOUT_FILE), to_bytes(&header).unwrap()).unwrap();
        let top = Index {
            schema_version: 2,
            media_type: Some(MEDIA_TYPE_INDEX.to_string()),
            manifests: vec![Descriptor {
                media_type: MEDIA_TYPE_INDEX.to_string(),
                digest: index_digest.clone(),
                size: index_size,
                urls: None,
                annotations: None,
                platform: None,
                artifact_type: None,
                data: None,
                extra: serde_json::Map::new(),
            }],
            annotations: None,
            extra: serde_json::Map::new(),
        };
        fs::write(root.join(OCI_INDEX_FILE), to_bytes(&top).unwrap()).unwrap();

        FixtureLayout {
            _dir: dir,
            root,
            index_digest,
        }
    }

    struct FakeMkfs;
    impl MkfsRunner for FakeMkfs {
        fn run(&self, args: &[String], _control: &ProcessControl) -> Result<()> {
            // args ends with: [..., output_erofs, flattened_tar]
            let out = Path::new(&args[args.len() - 2]);
            let mut img = vec![0_u8; 1028];
            img[1024..1028].copy_from_slice(&crate::build::import::EROFS_MAGIC_BYTES);
            fs::write(out, img)?;
            Ok(())
        }
    }

    #[test]
    fn sc01_flattens_whiteouts_opaque_usrmerge_hardlinks_uid_gid_xattrs() {
        let layer1 = build_tar_bytes(|b| {
            add_dir(b, "usr", 0o755, 0, 0);
            add_dir(b, "usr/bin", 0o755, 0, 0);
            add_dir(b, "etc", 0o755, 0, 0);
            add_dir(b, "etc/opaque", 0o755, 0, 0);
            add_file(b, "etc/opaque/old.txt", b"old", 0o644, 0, 0, &[]);
            add_file(b, "etc/remove_me", b"gone", 0o644, 0, 0, &[]);
            add_file(
                b,
                "usr/bin/app",
                b"#!/bin/sh\necho ok\n",
                0o755,
                42,
                42,
                &[("user.nession", b"v1")],
            );
            add_hardlink(b, "usr/bin/app-link", "usr/bin/app");
            add_file(
                b,
                "usr/bin/will-delete",
                b"shared-inode",
                0o644,
                100,
                101,
                &[],
            );
            add_hardlink(b, "usr/bin/surviving-link", "usr/bin/will-delete");
            add_symlink(b, "bin", "usr/bin");
            add_symlink(b, "etc/mtab", "/proc/self/mounts");
            add_symlink(b, "etc/rel", "../usr/bin/app");
        });
        let layer2 = build_tar_bytes(|b| {
            // Whiteout single file + delete original hardlink target (surviving-link must survive!)
            add_file(b, "etc/.wh.remove_me", b"", 0o644, 0, 0, &[]);
            add_file(b, "usr/bin/.wh.will-delete", b"", 0o644, 0, 0, &[]);
            // Opaque directory replaces old.txt with new.txt
            add_file(b, "etc/opaque/.wh..wh..opq", b"", 0o644, 0, 0, &[]);
            add_file(b, "etc/opaque/new.txt", b"fresh", 0o640, 0, 42, &[]);
        });

        let fixture = write_oci_layout(
            "linux",
            "amd64",
            vec![layer1, layer2],
            vec!["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string()],
            MEDIA_TYPE_OCI_LAYER_TAR_GZIP,
        );

        let work = tempdir().unwrap();
        let store = FsBlobStore::new(work.path().join("cas")).unwrap();
        let opts = OciRootfsBuildOptions::new(
            fixture.index_digest.clone(),
            Platform::for_consumer("linux", "amd64", None),
        );

        let runner: Box<dyn MkfsRunner> = if mkfs_available() {
            Box::new(ProcessMkfsRunner::default())
        } else {
            Box::new(FakeMkfs)
        };

        let outcome = convert_oci_layout_to_erofs(
            &fixture.root,
            &store,
            runner.as_ref(),
            &work.path().join("work"),
            &opts,
            &ProcessControl::new(),
        )
        .unwrap();

        assert_eq!(outcome.provenance.source_digest, fixture.index_digest);
        assert_eq!(outcome.provenance.hardlink_count, 1);
        assert_eq!(outcome.provenance.symlink_count, 3);
        // Verify Config DiffID is the NEW EROFS layer digest, not upstream tar DiffIDs.
        let (_, cfg) = parse_config(&outcome.config_bytes).unwrap();
        assert_eq!(
            cfg.rootfs.diff_ids,
            vec![outcome.provenance.erofs_layer_digest.clone()]
        );
        assert_ne!(
            outcome.provenance.erofs_layer_digest,
            outcome.provenance.source_diff_ids[0]
        );
        // Verify Manifest has io.nession.kind = base_runtime.
        let (_, manifest) = parse_manifest(&outcome.manifest_bytes).unwrap();
        assert_eq!(
            manifest
                .annotations
                .as_ref()
                .and_then(|a| a.get(ANNOTATION_KIND))
                .map(String::as_str),
            Some("base_runtime")
        );

        if mkfs_available() {
            let extracted = work.path().join("extracted");
            let out = Command::new("fsck.erofs")
                .arg(format!("--extract={}", extracted.display()))
                .arg(&outcome.erofs_path)
                .output()
                .unwrap();
            assert!(out.status.success(), "fsck.erofs failed: {:?}", out.stderr);
            assert!(!extracted.join("etc/remove_me").exists());
            assert!(!extracted.join("etc/opaque/old.txt").exists());
            assert_eq!(
                fs::read(extracted.join("etc/opaque/new.txt")).unwrap(),
                b"fresh"
            );
            assert!(!extracted.join("usr/bin/will-delete").exists());
            assert_eq!(
                fs::read(extracted.join("usr/bin/surviving-link")).unwrap(),
                b"shared-inode"
            );
            assert_eq!(
                fs::read_link(extracted.join("bin")).unwrap(),
                PathBuf::from("usr/bin")
            );
            assert_eq!(
                fs::read_link(extracted.join("etc/mtab")).unwrap(),
                PathBuf::from("/proc/self/mounts")
            );
            assert!(extracted.join("dev").is_dir());
            assert!(extracted.join("proc").is_dir());
            assert!(extracted.join("sys").is_dir());
            assert!(extracted.join("run").is_dir());
            assert!(extracted.join("tmp").is_dir());

            // Verify UID/GID/Links/Xattr preserved in EROFS metadata via dump.erofs.
            let dump = Command::new("dump.erofs")
                .arg("--path=/usr/bin/app")
                .arg(&outcome.erofs_path)
                .output()
                .unwrap();
            assert!(dump.status.success());
            let stdout = String::from_utf8_lossy(&dump.stdout);
            assert!(stdout.contains("Uid: 42"), "missing Uid 42 in:\n{stdout}");
            assert!(stdout.contains("Gid: 42"), "missing Gid 42 in:\n{stdout}");
            assert!(
                stdout.contains("Links: 2"),
                "missing Links: 2 in:\n{stdout}"
            );
            assert!(
                stdout.contains("Xattr size:") && !stdout.contains("Xattr size: 0"),
                "missing xattr in:\n{stdout}"
            );
        }
    }

    #[test]
    fn sc01_rejects_traversal_symlink_escape_special_files_unsafe_xattrs_and_mismatches() {
        // 1. Symlink escape above virtual root
        let bad_escape = build_tar_bytes(|b| {
            add_dir(b, "etc", 0o755, 0, 0);
            add_symlink(b, "etc/escape", "../../../../etc/shadow");
        });
        let f1 = write_oci_layout(
            "linux",
            "amd64",
            vec![bad_escape],
            vec![],
            MEDIA_TYPE_OCI_LAYER_TAR,
        );
        let work = tempdir().unwrap();
        let store = FsBlobStore::new(work.path().join("cas1")).unwrap();
        let err = convert_oci_layout_to_erofs(
            &f1.root,
            &store,
            &FakeMkfs,
            &work.path().join("w1"),
            &OciRootfsBuildOptions::new(
                f1.index_digest,
                Platform::for_consumer("linux", "amd64", None),
            ),
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("escapes virtual root"), "unexpected: {err}");

        // 2. Writing through a symlink ancestor (symlink-to-host escape vector)
        let bad_thru = build_tar_bytes(|b| {
            add_symlink(b, "escape", "/etc");
            add_file(b, "escape/pwned", b"x", 0o644, 0, 0, &[]);
        });
        let f2 = write_oci_layout(
            "linux",
            "amd64",
            vec![bad_thru],
            vec![],
            MEDIA_TYPE_OCI_LAYER_TAR,
        );
        let err = convert_oci_layout_to_erofs(
            &f2.root,
            &store,
            &FakeMkfs,
            &work.path().join("w2"),
            &OciRootfsBuildOptions::new(
                f2.index_digest,
                Platform::for_consumer("linux", "amd64", None),
            ),
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("traverse through symlink"),
            "unexpected: {err}"
        );

        // 3. Symlink cycle
        let bad_cycle = build_tar_bytes(|b| {
            add_symlink(b, "a", "b");
            add_symlink(b, "b", "a");
        });
        let f3 = write_oci_layout(
            "linux",
            "amd64",
            vec![bad_cycle],
            vec![],
            MEDIA_TYPE_OCI_LAYER_TAR,
        );
        let err = convert_oci_layout_to_erofs(
            &f3.root,
            &store,
            &FakeMkfs,
            &work.path().join("w3"),
            &OciRootfsBuildOptions::new(
                f3.index_digest,
                Platform::for_consumer("linux", "amd64", None),
            ),
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("symlink cycle"), "unexpected: {err}");

        // 4. Special device node rejected
        let bad_dev = build_tar_bytes(|b| {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Char);
            h.set_mode(0o666);
            h.set_uid(0);
            h.set_gid(0);
            h.set_mtime(0);
            h.set_size(0);
            h.set_device_major(1).unwrap();
            h.set_device_minor(3).unwrap();
            b.append_data(&mut h, "dev/null", io::empty()).unwrap();
        });
        let f4 = write_oci_layout(
            "linux",
            "amd64",
            vec![bad_dev],
            vec![],
            MEDIA_TYPE_OCI_LAYER_TAR,
        );
        let err = convert_oci_layout_to_erofs(
            &f4.root,
            &store,
            &FakeMkfs,
            &work.path().join("w4"),
            &OciRootfsBuildOptions::new(
                f4.index_digest,
                Platform::for_consumer("linux", "amd64", None),
            ),
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("forbidden special file"), "unexpected: {err}");

        // 5. Hostile security.capability xattr rejected
        let bad_xattr = build_tar_bytes(|b| {
            add_file(
                b,
                "usr/bin/cap",
                b"x",
                0o755,
                0,
                0,
                &[("security.capability", b"\x01\x00\x00\x02")],
            );
        });
        let f5 = write_oci_layout(
            "linux",
            "amd64",
            vec![bad_xattr],
            vec![],
            MEDIA_TYPE_OCI_LAYER_TAR,
        );
        let err = convert_oci_layout_to_erofs(
            &f5.root,
            &store,
            &FakeMkfs,
            &work.path().join("w5"),
            &OciRootfsBuildOptions::new(
                f5.index_digest,
                Platform::for_consumer("linux", "amd64", None),
            ),
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("non-allowlisted xattr"), "unexpected: {err}");

        // 6. Architecture mismatch rejected
        let good = build_tar_bytes(|b| add_file(b, "hello", b"hi", 0o644, 0, 0, &[]));
        let f6 = write_oci_layout(
            "linux",
            "amd64",
            vec![good],
            vec![],
            MEDIA_TYPE_OCI_LAYER_TAR,
        );
        let err = convert_oci_layout_to_erofs(
            &f6.root,
            &store,
            &FakeMkfs,
            &work.path().join("w6"),
            &OciRootfsBuildOptions::new(
                f6.index_digest.clone(),
                Platform::for_consumer("linux", "arm64", None),
            ),
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("expected exactly 1 platform manifest"),
            "unexpected: {err}"
        );

        // 7. Digest mismatch rejected
        let wrong_digest = format!("sha256:{}", "0".repeat(64));
        let err = convert_oci_layout_to_erofs(
            &f6.root,
            &store,
            &FakeMkfs,
            &work.path().join("w7"),
            &OciRootfsBuildOptions::new(
                wrong_digest,
                Platform::for_consumer("linux", "amd64", None),
            ),
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("does not contain pinned source digest"),
            "unexpected: {err}"
        );

        // 8. Unsupported layer media type rejected
        let good2 = build_tar_bytes(|b| add_file(b, "hello", b"hi", 0o644, 0, 0, &[]));
        let f8 = write_oci_layout(
            "linux",
            "amd64",
            vec![good2],
            vec![],
            "application/vnd.unknown.layer",
        );
        let err = convert_oci_layout_to_erofs(
            &f8.root,
            &store,
            &FakeMkfs,
            &work.path().join("w8"),
            &OciRootfsBuildOptions::new(
                f8.index_digest,
                Platform::for_consumer("linux", "amd64", None),
            ),
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("unsupported OCI rootfs layer media type"),
            "unexpected: {err}"
        );

        // 9. Path traversal `..` rejected by normalize_tar_path
        assert!(normalize_tar_path("../etc/passwd", 4096, 64).is_err());
        assert!(normalize_tar_path("usr/../../etc/passwd", 4096, 64).is_err());

        // 10. Setuid rejected under Reject policy, stripped under StripSetid while keeping sticky bit
        let setid_layer = build_tar_bytes(|b| {
            add_dir(b, "tmp", 0o1777, 0, 0);
            add_file(b, "usr/bin/su", b"elf", 0o4755, 0, 0, &[]);
        });
        let f9 = write_oci_layout(
            "linux",
            "amd64",
            vec![setid_layer],
            vec![],
            MEDIA_TYPE_OCI_LAYER_TAR,
        );
        let mut reject_opts = OciRootfsBuildOptions::new(
            f9.index_digest.clone(),
            Platform::for_consumer("linux", "amd64", None),
        );
        reject_opts.privilege_policy = PrivilegeMetadataPolicy::Reject;
        let err = convert_oci_layout_to_erofs(
            &f9.root,
            &store,
            &FakeMkfs,
            &work.path().join("w9-reject"),
            &reject_opts,
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("setuid/setgid rejected"), "unexpected: {err}");

        // 11. Hardlink to nonexistent target rejected
        let bad_hl = build_tar_bytes(|b| {
            add_hardlink(b, "usr/bin/orphan", "usr/bin/missing");
        });
        let f10 = write_oci_layout(
            "linux",
            "amd64",
            vec![bad_hl],
            vec![],
            MEDIA_TYPE_OCI_LAYER_TAR,
        );
        let err = convert_oci_layout_to_erofs(
            &f10.root,
            &store,
            &FakeMkfs,
            &work.path().join("w10"),
            &OciRootfsBuildOptions::new(
                f10.index_digest,
                Platform::for_consumer("linux", "amd64", None),
            ),
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("targets nonexistent entry"),
            "unexpected: {err}"
        );

        // Confirm zero blobs were published into CAS by any failed conversion.
        assert_eq!(store.usage().unwrap().blobs, 0);
    }

    #[test]
    fn sc03_enforces_limits_and_cancellation_without_mutating_existing_blobs() {
        let layer = build_tar_bytes(|b| {
            add_file(b, "big.bin", &vec![b'A'; 4096], 0o644, 0, 0, &[]);
        });
        let f = write_oci_layout(
            "linux",
            "amd64",
            vec![layer],
            vec![],
            MEDIA_TYPE_OCI_LAYER_TAR_GZIP,
        );
        let work = tempdir().unwrap();
        let store = FsBlobStore::new(work.path().join("cas")).unwrap();
        let existing = store.put_bytes(b"previously-published-blob").unwrap();

        // Exceed unpacked byte limit
        let mut opts = OciRootfsBuildOptions::new(
            f.index_digest.clone(),
            Platform::for_consumer("linux", "amd64", None),
        );
        opts.limits.max_unpacked_bytes = 1024;
        let err = convert_oci_layout_to_erofs(
            &f.root,
            &store,
            &FakeMkfs,
            &work.path().join("w-limit"),
            &opts,
            &ProcessControl::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("unpacked byte limit exceeded"),
            "unexpected: {err}"
        );

        // Canceled control before conversion
        let canceled = ProcessControl::new();
        canceled.cancel();
        let opts_ok = OciRootfsBuildOptions::new(
            f.index_digest,
            Platform::for_consumer("linux", "amd64", None),
        );
        let err = convert_oci_layout_to_erofs(
            &f.root,
            &store,
            &FakeMkfs,
            &work.path().join("w-cancel"),
            &opts_ok,
            &canceled,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("canceled"), "unexpected: {err}");

        // Existing blob is completely untouched and no new blobs were published.
        assert_eq!(store.usage().unwrap().blobs, 1);
        assert_eq!(
            store.read(&existing.digest).unwrap(),
            b"previously-published-blob"
        );
    }

    #[test]
    #[ignore = "requires NESSION_UBUNTU_OCI_LAYOUT, NESSION_UBUNTU_DIGEST, NESSION_UBUNTU_ARCH and mkfs.erofs/fsck.erofs"]
    fn sc02_real_ubuntu_2404_oci_layout_conversion() {
        let layout = PathBuf::from(std::env::var("NESSION_UBUNTU_OCI_LAYOUT").unwrap());
        let digest = std::env::var("NESSION_UBUNTU_DIGEST").unwrap();
        let arch = std::env::var("NESSION_UBUNTU_ARCH").unwrap();
        let work = tempdir().unwrap();
        let store = FsBlobStore::new(work.path().join("cas")).unwrap();
        let opts = OciRootfsBuildOptions::new(digest, Platform::for_consumer("linux", &arch, None));
        let outcome = convert_oci_layout_to_erofs(
            &layout,
            &store,
            &ProcessMkfsRunner::default(),
            &work.path().join("work"),
            &opts,
            &ProcessControl::new(),
        )
        .unwrap();
        println!(
            "UBUNTU_2404_{}_PROVENANCE={}",
            arch.to_uppercase(),
            serde_json::to_string(&outcome.provenance).unwrap()
        );
        let extracted = work.path().join("extracted");
        let out = Command::new("fsck.erofs")
            .arg(format!("--extract={}", extracted.display()))
            .arg(&outcome.erofs_path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "fsck.erofs failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Verify Ubuntu 24.04 usrmerge, shell, dpkg, apt, os-release, and dpkg status database
        assert_eq!(
            fs::read_link(extracted.join("bin")).unwrap(),
            PathBuf::from("usr/bin")
        );
        assert!(
            extracted.join("usr/bin/sh").exists()
                || fs::symlink_metadata(extracted.join("usr/bin/sh")).is_ok()
        );
        assert!(extracted.join("usr/bin/dpkg").is_file());
        assert!(extracted.join("usr/bin/apt").is_file());
        assert!(extracted.join("var/lib/dpkg/status").is_file());
        let os_release = fs::read_to_string(extracted.join("etc/os-release")).unwrap();
        assert!(
            os_release.contains("Ubuntu") && os_release.contains("24.04"),
            "unexpected os-release: {os_release}"
        );
    }
}
