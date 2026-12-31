//! Nession's reusable EROFS and OCI image infrastructure (#3022, #3303,
//! #3494/#3496).
//!
//! This crate owns portable image mechanics:
//!
//! - [`blob::digest`]: byte-level `sha256:` identity and file verification;
//! - [`oci`]: standard OCI Index/Manifest/Config/Descriptor model, exact-byte
//!   import and fail-closed v1 EROFS validation (#3495);
//! - [`blob::store`]: a content-addressed, atomically published blob store;
//! - [`catalog`] (feature `catalog`): repository/tag/reference graph, pins,
//!   durable GC marks and legacy digest migration over the Server's SQLite
//!   transaction authority (#3496);
//! - [`image`] (feature `catalog`): Manifest-addressed publish, resolve and
//!   inspect over the catalog and CAS;
//! - [`build`]/[`git`]: a deterministic, non-executing source snapshot and
//!   fixed `mkfs.erofs` build;
//! - [`cache`] (feature `cache`): a durable authenticated download/resume/
//!   verify/pin cache;
//! - [`mount`] (feature `mount`, Linux): an unprivileged EROFS FUSE
//!   mount/unmount primitive with an owned handle;
//! - [`mount_manager`] (feature `mount`, Linux): content-addressed shared
//!   read-only mounts with identified consumer leases (#3449). Writable
//!   Workspace Overlay ownership is a Sandbox-domain concern (#3695).
//!
//! It deliberately does not depend on `nession-protocol`: wire DTOs, image
//! roles, authorization and runtime orchestration stay with their owners.
//! Features let a consumer compile only the mechanics it uses.

pub mod blob;
pub mod oci;

#[cfg(feature = "store")]
pub mod contracts;

#[cfg(all(test, unix))]
pub(crate) mod testing;

#[cfg(feature = "catalog")]
pub mod catalog;
#[cfg(feature = "catalog")]
pub mod image;

#[cfg(feature = "build")]
pub mod build;
#[cfg(feature = "build")]
pub mod git;

#[cfg(feature = "cache")]
pub mod cache;

#[cfg(feature = "distribution")]
pub mod distribution;

#[cfg(any(feature = "registry-client", feature = "registry-service"))]
pub mod registry;

#[cfg(all(feature = "mount", target_os = "linux"))]
pub mod mount;
#[cfg(all(feature = "mount", target_os = "linux"))]
pub mod mount_manager;

pub use blob::digest;
pub use blob::digest::{
    digest_of_bytes, file_digest, is_valid_digest, regular_file_digest, verify_file, DIGEST_PREFIX,
};
#[cfg(feature = "store")]
pub use blob::store;
#[cfg(feature = "store")]
pub use blob::store::{BlobDigest, FsBlobStore, StoreUsage};
#[cfg(feature = "sources")]
pub use build::archive::{
    fetch_and_extract, ArchiveFetcher, ArchiveFormat, ArchiveLimits, ArchiveReceipt, ArchiveSource,
    ReqwestFetcher,
};
#[cfg(feature = "sources")]
pub use build::compose::{
    compose_mkfs_command, ComposeBuildRequest, ComposeSourceInput, ComposedImage, ErofsComposer,
    ErofsExtractor, ProcessErofsExtractor, MAX_COMPOSE_SOURCES, SOURCE_ANNOTATIONS_KEY,
};
#[cfg(feature = "sources")]
pub use build::import::{
    import_raw_erofs, validate_erofs_file, ImportOutcome, RawErofsImport, EROFS_MAGIC,
    EROFS_MAGIC_BYTES, EROFS_MAGIC_OFFSET, MAX_IMPORT_BYTES,
};
#[cfg(feature = "sources")]
pub use build::oci::{
    pinned_digest, OciConversion, OciConversionRequest, OciErofsConverter, ProcessOciConverter,
};
#[cfg(all(feature = "sources", feature = "registry"))]
pub use build::oci_rootfs::convert_oci_registry_to_erofs;
#[cfg(feature = "sources")]
pub use build::oci_rootfs::{
    convert_oci_layout_to_erofs, mkfs_tar_args, OciFlattenLimits, OciRootfsBuildOptions,
    OciRootfsOutcome, OciRootfsProvenance, PrivilegeMetadataPolicy, XattrPolicy,
    ANNOTATION_ROOTFS_TREE_DIGEST, ANNOTATION_SOURCE_DIGEST, ANNOTATION_SOURCE_MANIFEST,
};
#[cfg(feature = "sources")]
pub use build::publication::{
    host_platform, image_documents, image_documents_with_runtime, publish_composite, publish_layer,
    CompositePublication, CompositePublishOutcome, LayerPublication,
};
#[cfg(feature = "sources")]
pub use build::referenced::{
    referenced_mkfs_command, validate_metadata_image, ErofsReferencedComposer,
    ReferencedBuildRequest, ReferencedImage, ReferencedSourceInput, REFERENCED_IMAGE_FILE,
};
#[cfg(feature = "build")]
pub use build::{
    discard_packaged_image, discard_snapshot_artifacts, manifest_tree, packaged_image_path,
    snapshot_dir, verify_snapshot, BuildObserver, BuildRequest, BuildSource, BuiltImage,
    ComposeImageMetadata, ComposeRuntime, ComposeSnapshotSource, ComposeSourceProvenance,
    ErofsBuilder, MkfsRunner, NoopObserver, Packaging, ProcessControl, ProcessMkfsRunner,
    ReferencedImageMetadata, ResumePoint, SnapshotCheckpoint, SnapshotSource, Stage, TreeManifest,
    TreeStats,
};
#[cfg(feature = "cache")]
pub use cache::repository::CacheRepositoryStore;
#[cfg(feature = "cache")]
pub use cache::store::CacheBlobStore;
#[cfg(feature = "cache")]
pub use cache::{is_ephemeral_mount, CachedImage, DownloadGrant, ErofsCache, PinGuard};
#[cfg(all(feature = "catalog", feature = "registry-service"))]
pub use catalog::CatalogRepositoryPublisher;
#[cfg(feature = "catalog")]
pub use catalog::CatalogRepositoryStore;
#[cfg(feature = "store")]
pub use contracts::{BlobStore, RepositoryManifest, RepositoryStore};
#[cfg(feature = "build")]
pub use git::{GitCommandRunner, GitSnapshot, GitTarget, ProcessGitRunner};
#[cfg(all(feature = "mount", target_os = "linux"))]
pub use mount::{ErofsMount, MountProbeReport};
#[cfg(all(feature = "mount", target_os = "linux"))]
pub use mount_manager::{
    current_mount_namespace_id, BlobPinGuard, BlobPinner, ConsumerRef, MountLease, MountManager,
    MountManagerConfig, MountManagerLayout, MountRecoveryReport, MountState, MountStatus,
    VerifiedImage,
};
