//! Server-owned global EROFS Image Manager (#3022, #3334).
//!
//! The manager composes canonical source validation, durable directory-backed
//! background builds, the content-addressed blob store, Project-scoped access
//! grants and GC. It is the only writer of image metadata and blob bytes;
//! Projects reference a digest and never own either.
//!
//! # Build lifecycle (#3334)
//!
//! Every build is asynchronous. `submit` validates the input, creates one
//! durable directory under the configured build root, records the `building`
//! registry row, starts a background worker and returns the build identity
//! immediately. `get`/`list` read the directory state, which is the
//! authoritative execution snapshot after a reconnect or restart. The legacy
//! `server.image.build` unit remains a documented compatibility path: it
//! submits the same durable build and waits for the terminal state instead of
//! reinterpreting a legacy reply as a job.

pub mod builds;
pub mod http;
pub mod preload;
pub mod pull;
pub mod registry;

#[cfg(test)]
mod async_build_tests;
pub use builds::{
    BuildCleanupReport, BuildState, BuildStore, ComposeBuildState, ComposePinnedSource,
    DEFAULT_BUILD_LOG_MAX_BYTES, DEFAULT_BUILD_RETENTION_SECS,
};
pub use http::ImageHttpService;

use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

use nession_erofs::build::Packaging as ErofsPackaging;
use nession_erofs::catalog::{
    reference, repository as catalog_repository, tag, ObjectKind, StoredObject,
};
use nession_erofs::oci::config::{ImageConfig, RuntimeConfig};
use nession_erofs::oci::descriptor::{Descriptor, Platform};
use nession_erofs::{
    discard_packaged_image, discard_snapshot_artifacts, verify_snapshot, BuildObserver,
    BuildRequest, BuildSource, BuiltImage, ErofsBuilder, FsBlobStore, ProcessControl, ResumePoint,
    SnapshotSource, Stage, TreeStats,
};
use nession_protocol::contracts::image::v1::{
    is_valid_image_digest, normalize_alias, normalize_client_request_id, normalize_image_build_id,
    normalize_image_digest, normalize_image_source, validate_packaging, ImageBuildDescriptor,
    ImageBuildProgress, ImageBuildStage, ImageBuildStatus, ImageComposeRepresentation,
    ImageDescriptor, ImageLibraryEntry, ImageLibraryLayer, ImageLibraryRepresentation,
    ImagePackaging, ImageReferenceImpact, ImageSource, ImageStatus, ImageTagRemovePayload,
    ImageTagSetPayload, ImageTagUpdate, NormalizedComposeSource, NormalizedImageSource,
    IMAGE_BLOB_PATH_PREFIX, IMAGE_BUILD_LIST_MAX_LIMIT, IMAGE_DIAGNOSTIC_MAX_CHARS,
    IMAGE_LIBRARY_MAX_LIMIT, IMAGE_LIST_MAX_LIMIT,
};
use nession_protocol::contracts::project::v1::is_valid_project_id;

use crate::db::{Database, ImageLeaseRow, ImageRow};

/// One pinned Compose source loaded for mechanical execution.
pub struct ComposeSourceExecution {
    pub layer: Descriptor,
    pub path: PathBuf,
    pub repository: String,
    pub reference: String,
    pub manifest_digest: String,
    pub destination: String,
    pub config: ImageConfig,
    /// The source Manifest's advisory annotations.
    pub annotations: std::collections::BTreeMap<String, String>,
}

/// The Compose inputs of one build execution.
pub struct ComposeExecution {
    pub representation: ImageComposeRepresentation,
    pub sources: Vec<ComposeSourceExecution>,
}

/// One stage-level build execution handed to the mechanical backend.
pub struct BuildExecution {
    /// The durable build directory this execution owns.
    pub build_dir: PathBuf,
    pub source: NormalizedImageSource,
    pub packaging: ImagePackaging,
    pub resume: ResumePoint,
    /// The commit a prior attempt pinned, when one exists.
    pub pinned_sha: Option<String>,
    /// Resolved Compose sources when `source` is a Compose declaration.
    pub compose: Option<ComposeExecution>,
    pub control: Arc<ProcessControl>,
    pub observer: Arc<dyn BuildObserver>,
}

/// The bounded build seam. Production is [`ErofsBuilder`]; Server tests inject
/// a deterministic backend so build policy is exercised without `mkfs.erofs`.
pub trait ImageBuildBackend: Send + Sync {
    fn execute(&self, execution: BuildExecution) -> Result<BuiltImage>;
}

impl ImageBuildBackend for ErofsBuilder {
    fn execute(&self, execution: BuildExecution) -> Result<BuiltImage> {
        // This impl is the Server's adapter boundary: the versioned wire DTO is
        // validated here, then translated into the crate's mechanical inputs.
        // `nession-erofs` never learns the wire shape.
        validate_packaging(&execution.packaging)?;
        let packaging = ErofsPackaging {
            compression: execution.packaging.compression.clone(),
            block_size: execution.packaging.block_size,
            fixed_timestamp: execution.packaging.fixed_timestamp,
            fixed_uuid: execution.packaging.fixed_uuid.clone(),
        };
        if let Some(compose) = &execution.compose {
            let source_annotations_key = nession_erofs::build::compose::SOURCE_ANNOTATIONS_KEY;
            let sources = compose
                .sources
                .iter()
                .map(|source| {
                    let mut config = source.config.clone();
                    config.extra.insert(
                        source_annotations_key.to_string(),
                        serde_json::to_value(&source.annotations)
                            .map_err(|error| anyhow::anyhow!("compose annotations: {error}"))?,
                    );
                    let platform = platform_from_config(&config);
                    Ok((
                        config.clone(),
                        nession_erofs::build::compose::ComposeSourceInput {
                            path: source.path.clone(),
                            layer: source.layer.clone(),
                            repository: source.repository.clone(),
                            reference: source.reference.clone(),
                            manifest_digest: source.manifest_digest.clone(),
                            destination: source.destination.clone(),
                            platform,
                            config,
                        },
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            if compose.representation == ImageComposeRepresentation::Referenced {
                let referenced = sources
                    .iter()
                    .map(|(config, source)| {
                        nession_erofs::build::referenced::ReferencedSourceInput {
                            path: source.path.clone(),
                            layer: source.layer.clone(),
                            repository: source.repository.clone(),
                            reference: source.reference.clone(),
                            manifest_digest: source.manifest_digest.clone(),
                            platform: source.platform.clone(),
                            config: config.clone(),
                        }
                    })
                    .collect::<Vec<_>>();
                let composer = nession_erofs::build::referenced::ErofsReferencedComposer::new(
                    self.extractor.clone(),
                    self.mkfs.clone(),
                    self.blobs.clone(),
                    self.work_root.clone(),
                )?;
                return composer
                    .run(nession_erofs::build::referenced::ReferencedBuildRequest {
                        build_dir: &execution.build_dir,
                        sources: &referenced,
                        packaging: &packaging,
                        control: &execution.control,
                        observer: execution.observer.as_ref(),
                    })
                    .map(|referenced| referenced.built);
            }
            let sources = sources
                .into_iter()
                .map(|(_, source)| source)
                .collect::<Vec<_>>();
            let composer = nession_erofs::build::compose::ErofsComposer::new(
                self.extractor.clone(),
                self.mkfs.clone(),
                self.blobs.clone(),
                self.work_root.clone(),
            )?;
            return composer
                .run(nession_erofs::build::compose::ComposeBuildRequest {
                    build_dir: &execution.build_dir,
                    sources: &sources,
                    packaging: &packaging,
                    resume: execution.resume,
                    control: &execution.control,
                    observer: execution.observer.as_ref(),
                })
                .map(|composed| composed.built);
        }
        let source = match &execution.source {
            NormalizedImageSource::GitHub {
                repository_url,
                reference,
                requested_sha,
            } => BuildSource::GitHub {
                repository_url,
                reference,
                requested_sha: requested_sha.as_deref(),
                pinned_sha: execution.pinned_sha.as_deref(),
            },
            NormalizedImageSource::LocalDirectory { path } => BuildSource::LocalDirectory {
                path: Path::new(path),
            },
            NormalizedImageSource::Compose { .. } => {
                anyhow::bail!("compose source requires a resolved Compose execution")
            }
        };
        self.run(BuildRequest {
            build_dir: &execution.build_dir,
            source,
            packaging: &packaging,
            resume: execution.resume,
            control: &execution.control,
            observer: execution.observer.as_ref(),
        })
    }
}

/// Deterministic manager failures the protocol handler maps to `error_kind`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    Invalid(String),
    NotFound(String),
    Forbidden(String),
    Unavailable(String),
    BuildFailed(String),
    /// A Tag Compare-and-Set failed because the Tag moved.
    Conflict(String),
    /// The operation has known references and needs explicit confirmation.
    ImpactRequired(String),
    /// Reference impact could not be observed, so the operation fails closed.
    ImpactUnknown(String),
}

impl ImageError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid",
            Self::NotFound(_) => "not_found",
            Self::Forbidden(_) => "forbidden",
            Self::Unavailable(_) => "unavailable",
            Self::BuildFailed(_) => "build_failed",
            Self::Conflict(_) => "conflict",
            Self::ImpactRequired(_) => "impact_required",
            Self::ImpactUnknown(_) => "impact_unknown",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(message)
            | Self::NotFound(message)
            | Self::Forbidden(message)
            | Self::Unavailable(message)
            | Self::BuildFailed(message)
            | Self::Conflict(message)
            | Self::ImpactRequired(message)
            | Self::ImpactUnknown(message) => message,
        }
    }
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ImageError {}

/// One page of the complete registry inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageListPage {
    pub images: Vec<ImageDescriptor>,
    pub total: u64,
    pub next_offset: Option<u32>,
}

/// The Server build repository. A build publishes an untagged Manifest here;
/// it is the only repository an image can name when no Tag names it.
pub const DEFAULT_CATALOG_REPOSITORY: &str = "builds";

/// One page of the Server Catalog Library (#3799).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageLibraryPage {
    pub entries: Vec<ImageLibraryEntry>,
    pub total: u64,
    pub next_offset: Option<u32>,
}

/// How one revision represents its EROFS bytes (#3799).
fn library_representation(row: &ImageRow, manifest: &StoredObject) -> ImageLibraryRepresentation {
    if manifest.kind == ObjectKind::Composite {
        return ImageLibraryRepresentation::Referenced;
    }
    match serde_json::from_str::<ImageSource>(&row.source_json) {
        Ok(ImageSource::Compose {
            representation: ImageComposeRepresentation::Referenced,
            ..
        }) => ImageLibraryRepresentation::Referenced,
        Ok(ImageSource::Compose {
            representation: ImageComposeRepresentation::Flattened,
            ..
        }) => ImageLibraryRepresentation::Flattened,
        Ok(_) => ImageLibraryRepresentation::SingleLayer,
        Err(_) => ImageLibraryRepresentation::Unknown,
    }
}

/// One page of the durable build inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildListPage {
    pub builds: Vec<ImageBuildDescriptor>,
    pub total: u64,
    pub next_offset: Option<u32>,
}

/// The single consumer context a path grant is scoped to.
enum GrantConsumer<'a> {
    Project(&'a str),
    Session(&'a str),
}

impl From<nession_protocol::contracts::image::v1::ImageValidationError> for ImageError {
    fn from(error: nession_protocol::contracts::image::v1::ImageValidationError) -> Self {
        Self::Invalid(error.message())
    }
}

/// The OCI platform an image Config declares.
fn platform_from_config(config: &ImageConfig) -> Platform {
    Platform {
        architecture: config.architecture.clone(),
        os: config.os.clone(),
        os_version: config.os_version.clone(),
        os_features: config.os_features.clone(),
        variant: config.variant.clone(),
        ..Platform::default()
    }
}

/// The OCI platform an Agent advertised, if it knows one (#3499).
///
/// An Agent built before platform advertisement registers empty fields; the
/// Server then keeps the legacy digest-addressed image path for it.
pub fn agent_platform(agent: &crate::registry::agent::AgentInfo) -> Option<Platform> {
    if agent.metadata.os.is_empty() || agent.metadata.architecture.is_empty() {
        return None;
    }
    Some(Platform::for_consumer(
        &agent.metadata.os,
        &agent.metadata.architecture,
        agent.metadata.variant.clone(),
    ))
}

/// The authorized blob route for one digest (#3440).
///
/// The bearer credential is the Server Token, verified by the HTTP route itself;
/// this value carries only the route the Server resolved for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageAccessGrant {
    pub path: String,
}

/// One reachable OCI object the Server authorized for a resolved Manifest
/// (#3499).
///
/// The set is derived from the resolved Manifest's descriptors after the
/// consumer's catalog reachability was proven; a caller cannot add a digest it
/// merely knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageObjectAccess {
    pub digest: String,
    pub media_type: String,
    pub size_bytes: u64,
    /// Authorized route, `IMAGE_BLOB_PATH_PREFIX<digest>`.
    pub path: String,
}

/// A resolved, authorized Manifest identity, its reachable objects, and its
/// ordered credential-free distribution sources (#5845).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedManifestAccess {
    pub manifest_digest: String,
    pub config_digest: String,
    pub layer_digest: String,
    pub objects: Vec<ImageObjectAccess>,
    pub sources: Vec<nession_protocol::contracts::session::v1::ImageDistributionSource>,
}

/// The Server's resolution for one requested image.
///
/// A historical digest-addressed EROFS blob with no catalog identity keeps the
/// accepted `Legacy` path; a catalog image resolves to a pinned Manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageResolution {
    Manifest(ResolvedManifestAccess),
    Legacy(ImageAccessGrant),
}

/// The outcome of one GC sweep (#3180 SC-02).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Candidates the query returned (before any bound).
    pub candidates: u64,
    /// Candidates actually examined in this sweep.
    pub examined_images: u64,
    pub removed_images: u64,
    pub removed_blobs: u64,
    pub reclaimed_bytes: u64,
    pub skipped_active_transfers: u64,
    /// `building` rows protected by a live durable build directory (#3334).
    pub skipped_active_builds: u64,
    /// Legacy rows protected because a catalog Tag/pin reaches their EROFS
    /// digest through Manifest descriptor edges (#3496).
    pub skipped_catalog_references: u64,
    /// Candidates left for a later sweep by `max_candidates` or
    /// `max_deleted_bytes`. A bounded sweep is resumable: the next call
    /// re-evaluates these from the database, not from in-memory state.
    pub deferred_by_limit: u64,
}

/// Bounds for one GC sweep. Deletion is bounded so a scheduled sweep can never
/// become an unbounded delete loop over a large registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GcLimits {
    pub max_candidates: usize,
    pub max_deleted_bytes: u64,
}

impl Default for GcLimits {
    fn default() -> Self {
        Self {
            max_candidates: 64,
            max_deleted_bytes: 512 * 1024 * 1024,
        }
    }
}

/// Server image storage as operators need to see it: metadata rows by status,
/// ready blob bytes, and unpublished temporary files (#3180 SC-05).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageStorageDiagnostics {
    pub blob_dir: std::path::PathBuf,
    pub ready_images: u64,
    pub failed_images: u64,
    pub building_images: u64,
    pub blobs: u64,
    pub blob_bytes: u64,
    pub temp_files: u64,
    pub temp_bytes: u64,
}

/// Construction options for the image manager.
#[derive(Debug, Clone)]
pub struct ImageManagerOptions {
    pub max_concurrent_builds: usize,
    /// The existing configured Server build root (`image_build_dir`).
    pub build_root: PathBuf,
    /// The one Server-authorized root a `local_directory` source may name
    /// (#3795). `None` disables the local source adapter; a browser cannot
    /// authorize an arbitrary host path.
    pub source_root: Option<PathBuf>,
    /// Bound for one Git/`mkfs.erofs` subprocess.
    pub build_stage_timeout: Option<Duration>,
    pub build_log_max_bytes: u64,
    /// Retention for terminal build directories.
    pub build_retention_secs: u64,
    /// Effective OCI Registry Pull origin & redirect policy (#5790).
    /// Empty by default (fail-closed).
    pub pull_policy: pull::RegistryOriginPolicy,
}

/// The in-process handle for one executing build.
struct BuildRun {
    control: Arc<ProcessControl>,
    done: Arc<tokio::sync::Notify>,
    /// Fired after the worker task released its `Arc<ImageManager>`, which is
    /// what lets a test that simulates a Server restart re-acquire the build
    /// root lock deterministically.
    finished: Arc<tokio::sync::Notify>,
}

/// Durable build state shared with the blocking build thread.
struct SharedBuild {
    store: Arc<BuildStore>,
    state: Mutex<BuildState>,
    notifier: SharedNotifier,
    control: Arc<ProcessControl>,
    storage_error: Mutex<Option<String>>,
}

type BuildNotifier = Arc<dyn Fn(&ImageBuildDescriptor) + Send + Sync>;
type SharedNotifier = Arc<Mutex<Option<BuildNotifier>>>;

impl SharedBuild {
    fn new(
        store: Arc<BuildStore>,
        state: BuildState,
        notifier: SharedNotifier,
        control: Arc<ProcessControl>,
    ) -> Self {
        Self {
            store,
            state: Mutex::new(state),
            notifier,
            control,
            storage_error: Mutex::new(None),
        }
    }

    fn snapshot(&self) -> BuildState {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn storage_error(&self) -> Option<String> {
        self.storage_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn update(&self, change: impl FnOnce(&mut BuildState)) {
        let (state, descriptor) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            change(&mut guard);
            guard.updated_at = now_secs();
            let descriptor = guard.descriptor(now_secs());
            (guard.clone(), descriptor)
        };
        if let Err(error) = self.store.write_state(&state) {
            *self
                .storage_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(format!("build state could not be persisted: {error:#}"));
            // Unwritable durable state means the build must not continue to a
            // publication whose progress it cannot record. The subprocess loop
            // observes this and terminates its owned child.
            self.control.cancel();
        }
        if let Some(notifier) = self
            .notifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            notifier(&descriptor);
        }
    }
}

impl BuildObserver for SharedBuild {
    fn stage(&self, stage: Stage) {
        let stage = protocol_stage(stage);
        self.update(|state| {
            state.status = ImageBuildStatus::Running;
            state.stage = Some(stage);
        });
    }

    fn pinned_source(&self, sha: &str) {
        let sha = sha.to_string();
        self.update(|state| {
            state.pinned_sha = Some(sha);
        });
    }

    fn snapshot_ready(&self, checkpoint: &nession_erofs::SnapshotCheckpoint) {
        let files = checkpoint.files;
        let bytes = checkpoint.bytes;
        self.update(|state| {
            state.progress = ImageBuildProgress {
                files: Some(files),
                bytes: Some(bytes),
                elapsed_ms: 0,
            };
        });
    }

    fn progress(&self, stats: &TreeStats) {
        let files = stats.files;
        let bytes = stats.bytes;
        self.update(|state| {
            state.progress.files = Some(files);
            state.progress.bytes = Some(bytes);
        });
    }

    fn diagnostic(&self, message: &str) {
        let message = bounded_diagnostic(message);
        let build_id = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .build_id
            .clone();
        self.store.append_log(&build_id, &message);
        self.update(|state| {
            state.diagnostic = Some(message);
        });
    }
}

fn protocol_stage(stage: Stage) -> ImageBuildStage {
    match stage {
        Stage::Fetching => ImageBuildStage::Fetching,
        Stage::Snapshotting => ImageBuildStage::Snapshotting,
        Stage::Validating => ImageBuildStage::Validating,
        Stage::Packaging => ImageBuildStage::Packaging,
        Stage::Publishing => ImageBuildStage::Publishing,
    }
}

/// Server-owned image manager.
pub struct ImageManager {
    workers: tokio_util::task::TaskTracker,
    suspend_builds: tokio_util::sync::CancellationToken,
    db: Arc<Database>,
    builder: Arc<dyn ImageBuildBackend>,
    blobs: FsBlobStore,
    semaphore: Arc<Semaphore>,
    /// In-process active transfers, keyed by digest. GC consults this so a
    /// reader is never racing a delete.
    transfers: Arc<Mutex<HashMap<String, usize>>>,
    /// Durable build directories. `None` only on a read-only diagnostics host.
    builds: Option<Arc<BuildStore>>,
    runtime: Mutex<HashMap<String, Arc<BuildRun>>>,
    /// Client idempotency keys, rebuilt from durable state on recovery.
    request_index: Mutex<HashMap<String, String>>,
    /// Latest submitted build per alias, ordered by submission sequence.
    alias_intents: Mutex<HashMap<String, (u64, String)>>,
    notifier: SharedNotifier,
    stage_timeout: Option<Duration>,
    retention_secs: u64,
    /// The Server-authorized local source root (#3795). Only a normalized
    /// `local_directory` path inside it may become a build.
    source_root: Option<PathBuf>,
    /// Serializes publication, dedupe and alias application so one digest
    /// cannot gain competing ready rows or a stale alias write.
    publication: tokio::sync::Mutex<()>,
    /// Serializes the idempotency check and creation of a new build record, so
    /// two concurrent submissions with one client key cannot create two.
    submit_lock: tokio::sync::Mutex<()>,
    /// Bounded OCI Registry Pull manager + origin policy (#4887).
    pull_manager: Arc<pull::ImagePullManager>,
}

/// A backend that refuses every build. Used by handler/integration fixtures
/// that never exercise the image units; production always passes `ErofsBuilder`.
#[derive(Debug, Clone, Copy)]
pub struct UnavailableBackend;

impl ImageBuildBackend for UnavailableBackend {
    fn execute(&self, _execution: BuildExecution) -> Result<BuiltImage> {
        anyhow::bail!("image build backend is unavailable in this test host")
    }
}

impl ImageManagerOptions {
    pub(crate) fn open_build_store(&self) -> Result<BuildStore> {
        BuildStore::open(&self.build_root, self.build_log_max_bytes)
            .context("image build storage is unusable")
    }
}

impl ImageManager {
    /// Build a manager whose backend refuses builds. Test/support only.
    ///
    /// This manager owns no build root: it can answer registry reads and
    /// diagnostics but never submits or recovers a build.
    pub fn unavailable(db: Arc<Database>, blob_dir: impl Into<std::path::PathBuf>) -> Result<Self> {
        let blob_dir = blob_dir.into();
        let blobs = FsBlobStore::new(&blob_dir)?;
        Ok(Self::assemble(
            db,
            Arc::new(UnavailableBackend),
            blobs,
            None,
            1,
            None,
            DEFAULT_BUILD_RETENTION_SECS,
            None,
            pull::RegistryOriginPolicy::empty(),
        ))
    }

    pub fn new(
        db: Arc<Database>,
        builder: Arc<dyn ImageBuildBackend>,
        blobs: FsBlobStore,
        options: ImageManagerOptions,
    ) -> Result<Self> {
        let store = options.open_build_store()?;
        Ok(Self::with_build_store(db, builder, blobs, options, store))
    }

    pub(crate) fn with_build_store(
        db: Arc<Database>,
        builder: Arc<dyn ImageBuildBackend>,
        blobs: FsBlobStore,
        options: ImageManagerOptions,
        store: BuildStore,
    ) -> Self {
        Self::assemble(
            db,
            builder,
            blobs,
            Some(Arc::new(store)),
            options.max_concurrent_builds,
            options.build_stage_timeout,
            options.build_retention_secs,
            options.source_root,
            options.pull_policy,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble(
        db: Arc<Database>,
        builder: Arc<dyn ImageBuildBackend>,
        blobs: FsBlobStore,
        builds: Option<Arc<BuildStore>>,
        max_concurrent_builds: usize,
        stage_timeout: Option<Duration>,
        retention_secs: u64,
        source_root: Option<PathBuf>,
        pull_policy: pull::RegistryOriginPolicy,
    ) -> Self {
        Self {
            workers: tokio_util::task::TaskTracker::new(),
            suspend_builds: tokio_util::sync::CancellationToken::new(),
            db,
            builder,
            blobs,
            semaphore: Arc::new(Semaphore::new(max_concurrent_builds.max(1))),
            transfers: Arc::new(Mutex::new(HashMap::new())),
            builds,
            runtime: Mutex::new(HashMap::new()),
            request_index: Mutex::new(HashMap::new()),
            alias_intents: Mutex::new(HashMap::new()),
            notifier: Arc::new(Mutex::new(None)),
            stage_timeout,
            retention_secs,
            source_root,
            publication: tokio::sync::Mutex::new(()),
            submit_lock: tokio::sync::Mutex::new(()),
            pull_manager: pull::ImagePullManager::new(pull_policy),
        }
    }

    /// Once admission is closed, pause durable builds and join image writers.
    /// The next owner recovers queued and interrupted builds from their
    /// existing records. OCI pulls finish under the existing write fence.
    pub(crate) async fn quiesce_workers(&self) {
        {
            let _submit = self.submit_lock.lock().await;
            self.suspend_builds.cancel();
        }
        self.workers.close();
        self.workers.wait().await;
    }

    /// Access the Server-owned OCI Registry Pull manager (#4887).
    pub fn pull_manager(&self) -> &Arc<pull::ImagePullManager> {
        &self.pull_manager
    }

    /// Access the underlying Catalog SQLite connection.
    pub fn catalog_connection(&self) -> &sea_orm::DatabaseConnection {
        self.db.connection()
    }

    /// Install the one push notifier for build state changes.
    pub fn set_build_notifier(&self, notifier: BuildNotifier) {
        *self
            .notifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(notifier);
    }

    pub(crate) fn build_store(&self) -> Option<&BuildStore> {
        self.builds.as_deref()
    }

    pub fn build_root(&self) -> Option<&Path> {
        self.builds.as_ref().map(|store| store.root())
    }

    fn store(&self) -> std::result::Result<&Arc<BuildStore>, ImageError> {
        self.builds.as_ref().ok_or_else(|| {
            ImageError::Unavailable("image build storage is unavailable".to_string())
        })
    }

    /// Authorize one normalized source against Server-owned policy (#3795).
    ///
    /// Git and Compose sources are authorized by their own canonical
    /// validation. A `local_directory` source is authorized only when the
    /// Server operator configured `image_source_root` and the path lies inside
    /// it. The check happens at submission, before any durable build record
    /// exists, so a browser cannot point a build at an arbitrary host path.
    fn authorize_source(
        &self,
        source: &NormalizedImageSource,
    ) -> std::result::Result<(), ImageError> {
        let NormalizedImageSource::LocalDirectory { path } = source else {
            return Ok(());
        };
        let Some(root) = self.source_root.as_deref() else {
            return Err(ImageError::Forbidden(
                "local directory builds are not authorized on this Server".to_string(),
            ));
        };
        let source_path = Path::new(path);
        // A missing source is a build-time failure, not an authorization
        // bypass: the lexical check still proves the declared path is inside
        // the operator's root. When both exist, canonicalization also refuses
        // a symlinked source that escapes the root.
        let contained = match (source_path.canonicalize(), root.canonicalize()) {
            (Ok(canonical_source), Ok(canonical_root)) => {
                canonical_source.starts_with(canonical_root)
            }
            _ => source_path.starts_with(root),
        };
        if !contained {
            return Err(ImageError::Forbidden(
                "local directory source is outside the Server-authorized image source root"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// Legacy synchronous `server.image.build` compatibility path.
    ///
    /// The build still runs in the durable background worker; this method
    /// submits it and waits for the terminal state before returning the ready
    /// descriptor (or a bounded failure). It is never reinterpreted as a job.
    pub async fn build(
        self: &Arc<Self>,
        source: &ImageSource,
        alias: Option<&str>,
    ) -> std::result::Result<ImageDescriptor, ImageError> {
        let build = self.submit_build(source, alias, None).await?;
        let state = self.wait_terminal(&build.build_id).await?;
        match state.status {
            ImageBuildStatus::Succeeded => {
                let digest = state.digest.clone().ok_or_else(|| {
                    ImageError::Unavailable("image build succeeded without a digest".to_string())
                })?;
                let row = self
                    .db
                    .get_image_by_digest(&digest)
                    .await
                    .map_err(|e| ImageError::Unavailable(format!("image read failed: {e:#}")))?
                    .ok_or_else(|| {
                        ImageError::BuildFailed(
                            "image build succeeded but its registry row is missing".to_string(),
                        )
                    })?;
                self.descriptor_with_aliases(&row, state.alias.clone())
                    .await
            }
            ImageBuildStatus::Canceled => Err(ImageError::BuildFailed(
                "image build was canceled".to_string(),
            )),
            _ => Err(ImageError::BuildFailed(
                state
                    .error
                    .unwrap_or_else(|| "image build failed".to_string()),
            )),
        }
    }

    async fn admit_build_submission(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, ImageError> {
        let submission = self.submit_lock.lock().await;
        if self.suspend_builds.is_cancelled() {
            return Err(ImageError::Unavailable("image builder is draining".into()));
        }
        Ok(submission)
    }

    /// Create one durable asynchronous build and return its record promptly.
    ///
    /// Input validation, the durable state directory and the registry row are
    /// created before this returns; no Git or `mkfs.erofs` work has to finish.
    pub async fn submit_build(
        self: &Arc<Self>,
        source: &ImageSource,
        alias: Option<&str>,
        client_request_id: Option<&str>,
    ) -> std::result::Result<ImageBuildDescriptor, ImageError> {
        let _submit = self.admit_build_submission().await?;
        let store = self.store()?.clone();
        let normalized = normalize_image_source(source)?;
        self.authorize_source(&normalized)?;
        let alias = alias.map(normalize_alias).transpose()?;
        let request_id = client_request_id
            .map(normalize_client_request_id)
            .transpose()?;
        let canonical_source = normalized.source();

        if let Some(request_id) = &request_id {
            if let Some(existing) = self.indexed_build(request_id) {
                match store.try_read_state(&existing) {
                    Ok(Some(state)) => {
                        if state.source != canonical_source || state.alias != alias {
                            return Err(ImageError::Invalid(
                                "client_request_id was already used for a different build request"
                                    .to_string(),
                            ));
                        }
                        return Ok(state.descriptor(now_secs()));
                    }
                    _ => {
                        self.request_index
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .remove(request_id);
                    }
                }
            }
        }

        self.submit_new(store, canonical_source, &normalized, alias, request_id)
            .await
    }

    async fn submit_new(
        self: &Arc<Self>,
        store: Arc<BuildStore>,
        canonical_source: ImageSource,
        normalized: &NormalizedImageSource,
        alias: Option<String>,
        client_request_id: Option<String>,
    ) -> std::result::Result<ImageBuildDescriptor, ImageError> {
        let packaging = ImagePackaging::default();
        let now = now_secs();
        let build_id = format!("build-{}", uuid::Uuid::new_v4().simple());
        let image_id = format!("image-{}", uuid::Uuid::new_v4().simple());
        let sequence = now_sequence();
        // Compose sources are resolved and pinned once, before any durable
        // build record exists. A digest alone is not authority: each source
        // names its catalog Repository and the Server proves it resolves there
        // for this build host's platform.
        let compose = match normalized {
            NormalizedImageSource::Compose {
                representation,
                sources,
            } => Some(
                self.resolve_compose_sources(sources, *representation, &build_id)
                    .await?,
            ),
            _ => None,
        };
        let source_json = serde_json::to_string(&canonical_source)
            .map_err(|e| ImageError::Unavailable(format!("image source encoding failed: {e}")))?;
        let packaging_json = serde_json::to_string(&packaging).map_err(|e| {
            ImageError::Unavailable(format!("image packaging encoding failed: {e}"))
        })?;
        let state = BuildState {
            version: builds::BUILD_STATE_VERSION,
            build_id: build_id.clone(),
            image_id: image_id.clone(),
            attempt: 1,
            sequence,
            client_request_id: client_request_id.clone(),
            source: canonical_source,
            alias: alias.clone(),
            packaging: packaging.clone(),
            compose,
            status: ImageBuildStatus::Queued,
            stage: None,
            pinned_sha: None,
            progress: ImageBuildProgress::default(),
            diagnostic: None,
            error: None,
            digest: None,
            size_bytes: 0,
            deduplicated: false,
            created_at: now,
            updated_at: now,
            started_at: None,
            finished_at: None,
            attempts: Vec::new(),
            recovered: false,
        };
        if let Err(error) = store.create(&state) {
            self.release_compose_pins(state.compose.as_ref(), &build_id)
                .await;
            return Err(ImageError::Unavailable(format!(
                "image build storage is unusable: {error:#}"
            )));
        }
        let row = ImageRow {
            image_id: image_id.clone(),
            digest: None,
            size_bytes: 0,
            source_json,
            source_sha: None,
            packaging_json,
            status: ImageStatus::Building.as_str().to_string(),
            error: None,
            created_at: now_i64(),
            updated_at: now_i64(),
        };
        if let Err(error) = self.db.insert_image(&row).await {
            let _ = store.remove(&build_id);
            self.release_compose_pins(state.compose.as_ref(), &build_id)
                .await;
            return Err(ImageError::Unavailable(format!(
                "image build could not be recorded: {error:#}"
            )));
        }
        if let Some(request_id) = &client_request_id {
            self.request_index
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(request_id.clone(), build_id.clone());
        }
        if let Some(alias) = &alias {
            self.note_alias_intent(alias, sequence, &build_id);
        }
        let descriptor = state.descriptor(now_secs());
        self.start_build(state, ResumePoint::Source).await?;
        self.publish_descriptor(&descriptor);
        Ok(descriptor)
    }

    /// Resolve every Compose source once at submission and pin its immutable
    /// Manifest for the whole build.
    async fn resolve_compose_sources(
        &self,
        sources: &[NormalizedComposeSource],
        representation: ImageComposeRepresentation,
        build_id: &str,
    ) -> std::result::Result<ComposeBuildState, ImageError> {
        let conn = self.db.connection();
        let platform = nession_erofs::build::publication::host_platform();
        let mut pinned = Vec::with_capacity(sources.len());
        for source in sources {
            let label = format!("{}:{}", source.repository, source.reference);
            let root = nession_erofs::image::resolve_root(
                conn,
                Some(&source.repository),
                &source.reference,
            )
            .await
            .map_err(|error| {
                ImageError::Invalid(format!(
                    "compose source {label} does not resolve in its Repository: {error:#}"
                ))
            })?;
            let target = nession_erofs::image::resolve_root_for_platform(
                conn,
                &self.blobs,
                &root,
                &platform,
            )
            .await
            .map_err(|error| {
                ImageError::Invalid(format!(
                    "compose source {label} has no usable image for {}/{}: {error:#}",
                    platform.os, platform.architecture
                ))
            })?;
            if target.layer.media_type != nession_erofs::oci::annotation::MEDIA_TYPE_EROFS {
                return Err(ImageError::Invalid(format!(
                    "compose source {label} is not a flattened raw EROFS image"
                )));
            }
            nession_erofs::catalog::pin::pin(
                conn,
                nession_erofs::catalog::pin::ConsumerKind::Build,
                build_id,
                &target.manifest_digest,
                now_i64(),
                None,
            )
            .await
            .map_err(|error| {
                ImageError::Unavailable(format!(
                    "compose source {label} could not be pinned: {error:#}"
                ))
            })?;
            pinned.push(ComposePinnedSource {
                repository: source.repository.clone(),
                reference: source.reference.clone(),
                destination: source.destination.clone(),
                manifest_digest: target.manifest_digest,
                config_digest: target.config_digest,
                layer_digest: target.layer.digest,
                layer_size: target.layer.size,
            });
        }
        Ok(ComposeBuildState {
            representation,
            sources: pinned,
        })
    }

    /// Drop the GC pins one Compose build placed on its sources.
    async fn release_compose_pins(&self, compose: Option<&ComposeBuildState>, build_id: &str) {
        let Some(compose) = compose else {
            return;
        };
        let conn = self.db.connection();
        for source in &compose.sources {
            let Ok(pin_id) = nession_erofs::catalog::pin::pin_id(
                nession_erofs::catalog::pin::ConsumerKind::Build,
                build_id,
                &source.manifest_digest,
            ) else {
                continue;
            };
            if let Err(error) = nession_erofs::catalog::pin::unpin(conn, &pin_id).await {
                tracing::warn!(
                    build_id = %build_id,
                    error = %format!("{error:#}"),
                    "compose source pin could not be released"
                );
            }
        }
    }

    /// Re-read and verify the pinned source objects before a Compose execution.
    async fn load_compose_execution(
        &self,
        state: &BuildState,
    ) -> std::result::Result<ComposeExecution, ImageError> {
        let Some(compose) = &state.compose else {
            return Err(ImageError::BuildFailed(
                "compose build has no pinned source identities".to_string(),
            ));
        };
        let conn = self.db.connection();
        let expected = nession_erofs::build::publication::host_platform();
        let mut sources = Vec::with_capacity(compose.sources.len());
        for source in &compose.sources {
            let label = format!("{}:{}", source.repository, source.reference);
            let manifest_object =
                nession_erofs::catalog::reference::get_object(conn, &source.manifest_digest)
                    .await
                    .map_err(|error| {
                        ImageError::Unavailable(format!("compose source read failed: {error:#}"))
                    })?
                    .filter(|object| {
                        object.kind == nession_erofs::catalog::reference::ObjectKind::Manifest
                    })
                    .ok_or_else(|| {
                        ImageError::BuildFailed(format!(
                            "compose source {label} Manifest is no longer available"
                        ))
                    })?;
            self.blobs
                .verify_named_size(&source.manifest_digest, manifest_object.size_bytes)
                .map_err(|error| {
                    ImageError::BuildFailed(format!(
                        "compose source {label} Manifest bytes do not verify: {error:#}"
                    ))
                })?;
            let manifest_bytes = self.blobs.read(&source.manifest_digest).map_err(|error| {
                ImageError::BuildFailed(format!(
                    "compose source {label} Manifest cannot be read: {error:#}"
                ))
            })?;
            let (_, manifest) =
                nession_erofs::oci::parse_manifest(&manifest_bytes).map_err(|error| {
                    ImageError::BuildFailed(format!(
                        "compose source {label} Manifest is invalid: {error:#}"
                    ))
                })?;
            if manifest.config.digest != source.config_digest {
                return Err(ImageError::BuildFailed(format!(
                    "compose source {label} Config identity changed after pinning"
                )));
            }
            let config_object =
                nession_erofs::catalog::reference::get_object(conn, &source.config_digest)
                    .await
                    .map_err(|error| {
                        ImageError::Unavailable(format!("compose source read failed: {error:#}"))
                    })?
                    .filter(|object| {
                        object.kind == nession_erofs::catalog::reference::ObjectKind::Config
                    })
                    .ok_or_else(|| {
                        ImageError::BuildFailed(format!(
                            "compose source {label} Config is no longer available"
                        ))
                    })?;
            self.blobs
                .verify_named_size(&source.config_digest, config_object.size_bytes)
                .map_err(|error| {
                    ImageError::BuildFailed(format!(
                        "compose source {label} Config bytes do not verify: {error:#}"
                    ))
                })?;
            let config_bytes = self.blobs.read(&source.config_digest).map_err(|error| {
                ImageError::BuildFailed(format!(
                    "compose source {label} Config cannot be read: {error:#}"
                ))
            })?;
            let (_, config) = nession_erofs::oci::parse_config(&config_bytes).map_err(|error| {
                ImageError::BuildFailed(format!(
                    "compose source {label} Config is invalid: {error:#}"
                ))
            })?;
            let layer = manifest.layers.first().ok_or_else(|| {
                ImageError::BuildFailed(format!("compose source {label} Manifest has no layer"))
            })?;
            if layer.media_type != nession_erofs::oci::annotation::MEDIA_TYPE_EROFS
                || layer.digest != source.layer_digest
                || layer.size != source.layer_size
            {
                return Err(ImageError::BuildFailed(format!(
                    "compose source {label} layer identity changed after pinning"
                )));
            }
            let platform = platform_from_config(&config);
            if !platform.matches(&expected) {
                return Err(ImageError::BuildFailed(format!(
                    "compose source {label} targets {}/{} variant {:?}, not the build host's {}/{}",
                    platform.os,
                    platform.architecture,
                    platform.variant,
                    expected.os,
                    expected.architecture
                )));
            }
            self.blobs
                .verify_named_size(&source.layer_digest, source.layer_size)
                .map_err(|error| {
                    ImageError::BuildFailed(format!(
                        "compose source {label} EROFS bytes do not verify: {error:#}"
                    ))
                })?;
            let path = self.blobs.path_for(&source.layer_digest).map_err(|error| {
                ImageError::BuildFailed(format!(
                    "compose source {label} EROFS payload has no local path: {error:#}"
                ))
            })?;
            sources.push(ComposeSourceExecution {
                layer: layer.clone(),
                path,
                repository: source.repository.clone(),
                reference: source.reference.clone(),
                manifest_digest: source.manifest_digest.clone(),
                destination: source.destination.clone(),
                config,
                annotations: manifest.annotations.clone().unwrap_or_default(),
            });
        }
        Ok(ComposeExecution {
            representation: compose.representation,
            sources,
        })
    }

    fn indexed_build(&self, request_id: &str) -> Option<String> {
        self.request_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(request_id)
            .cloned()
    }

    fn note_alias_intent(&self, alias: &str, sequence: u64, build_id: &str) {
        let mut intents = self
            .alias_intents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match intents.get(alias) {
            Some((existing, _)) if *existing > sequence => {}
            _ => {
                intents.insert(alias.to_string(), (sequence, build_id.to_string()));
            }
        }
    }

    fn alias_intent_is_current(&self, alias: &str, build_id: &str) -> bool {
        self.alias_intents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(alias)
            .is_some_and(|(_, owner)| owner == build_id)
    }

    fn publish_descriptor(&self, descriptor: &ImageBuildDescriptor) {
        if let Some(notifier) = self
            .notifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            notifier(descriptor);
        }
    }

    fn publish_state(&self, state: &BuildState) {
        self.publish_descriptor(&state.descriptor(now_secs()));
    }

    /// Start one build worker. A build ID can have at most one execution.
    async fn start_build(
        self: &Arc<Self>,
        state: BuildState,
        resume: ResumePoint,
    ) -> std::result::Result<(), ImageError> {
        let control = match self.stage_timeout {
            Some(timeout) => ProcessControl::with_timeout(timeout),
            None => ProcessControl::new(),
        };
        let run = Arc::new(BuildRun {
            control: Arc::new(control),
            done: Arc::new(tokio::sync::Notify::new()),
            finished: Arc::new(tokio::sync::Notify::new()),
        });
        {
            let mut runtime = self
                .runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if runtime.contains_key(&state.build_id) {
                return Err(ImageError::Invalid(
                    "this build already has an active execution".to_string(),
                ));
            }
            runtime.insert(state.build_id.clone(), Arc::clone(&run));
        }
        let worker_manager = Arc::clone(self);
        let runner = Arc::clone(&run);
        let finished = Arc::clone(&run.finished);
        let worker_state = state;
        self.workers.spawn(async move {
            let manager = worker_manager;
            manager.run_build(worker_state, runner, resume).await;
            drop(manager);
            finished.notify_one();
        });
        Ok(())
    }

    /// Wait for one build's terminal record (including worker quiescence).
    pub async fn wait_for_build(
        &self,
        build_id: &str,
    ) -> std::result::Result<ImageBuildDescriptor, ImageError> {
        let state = self.wait_terminal(build_id).await?;
        Ok(state.descriptor(now_secs()))
    }

    async fn wait_terminal(&self, build_id: &str) -> std::result::Result<BuildState, ImageError> {
        let Some(store) = self.builds.as_ref() else {
            return Err(ImageError::Unavailable(
                "image build storage is unavailable".to_string(),
            ));
        };
        loop {
            let state = store.read_state(build_id).map_err(|e| {
                ImageError::Unavailable(format!("image build state is unreadable: {e:#}"))
            })?;
            if state.is_terminal() {
                return Ok(state);
            }
            let run = self
                .runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(build_id)
                .cloned();
            let Some(run) = run else {
                return Ok(state);
            };
            run.done.notified().await;
            // Let the worker fully release the manager (and therefore the
            // build-root ownership lock) before the caller observes the
            // terminal record. This is what makes a simulated Server restart
            // deterministic in tests.
            let _ = tokio::time::timeout(Duration::from_secs(5), run.finished.notified()).await;
        }
    }

    /// Read one durable build record.
    pub async fn get_build(
        &self,
        build_id: &str,
    ) -> std::result::Result<ImageBuildDescriptor, ImageError> {
        let build_id = normalize_image_build_id(build_id)?;
        let store = self.store()?;
        let state = store.try_read_state(&build_id).map_err(|e| {
            ImageError::Unavailable(format!("image build state is unreadable: {e:#}"))
        })?;
        state
            .map(|state| state.descriptor(now_secs()))
            .ok_or_else(|| ImageError::NotFound("build not found".to_string()))
    }

    /// Read one page of the durable build inventory, newest first.
    pub async fn list_builds(
        &self,
        offset: u32,
        limit: u32,
    ) -> std::result::Result<BuildListPage, ImageError> {
        self.list_builds_filtered(offset, limit, &builds::BuildListFilter::default())
            .await
    }

    /// Read one filtered page of the durable build inventory, newest first.
    pub async fn list_builds_filtered(
        &self,
        offset: u32,
        limit: u32,
        filter: &builds::BuildListFilter,
    ) -> std::result::Result<BuildListPage, ImageError> {
        let store = self.store()?;
        let limit = limit.clamp(1, IMAGE_BUILD_LIST_MAX_LIMIT);
        let (builds, total) = store
            .list_page(offset, limit, filter)
            .map_err(|e| ImageError::Unavailable(format!("image build list failed: {e:#}")))?;
        let descriptors = builds
            .iter()
            .map(|state| state.descriptor(now_secs()))
            .collect::<Vec<_>>();
        let consumed = u32::try_from(descriptors.len()).map_err(|_| {
            ImageError::Unavailable(
                "image build page is larger than the protocol offset".to_string(),
            )
        })?;
        let next_offset = if u64::from(offset) + u64::from(consumed) < total {
            Some(offset.saturating_add(consumed))
        } else {
            None
        };
        Ok(BuildListPage {
            builds: descriptors,
            total,
            next_offset,
        })
    }

    /// Cancel one build, terminating its owned subprocesses before returning.
    pub async fn cancel_build(
        &self,
        build_id: &str,
    ) -> std::result::Result<ImageBuildDescriptor, ImageError> {
        self.cancel_build_at(build_id, None).await
    }

    /// Cancel the exact attempt the caller observed.
    ///
    /// A stale attempt is a conflict: the Server never cancels whatever
    /// attempt happens to be current when the client was looking at an older
    /// record (#3798).
    pub async fn cancel_build_at(
        &self,
        build_id: &str,
        expected_attempt: Option<u32>,
    ) -> std::result::Result<ImageBuildDescriptor, ImageError> {
        let build_id = normalize_image_build_id(build_id)?;
        let store = self.store()?.clone();
        let state = store.try_read_state(&build_id).map_err(|e| {
            ImageError::Unavailable(format!("image build state is unreadable: {e:#}"))
        })?;
        let Some(state) = state else {
            return Err(ImageError::NotFound("build not found".to_string()));
        };
        if let Some(expected) = expected_attempt {
            if expected != state.attempt {
                return Err(ImageError::Conflict(format!(
                    "build {} is at attempt {}; the requested attempt {} is stale",
                    build_id, state.attempt, expected
                )));
            }
        }
        if state.is_terminal() {
            return Ok(state.descriptor(now_secs()));
        }
        let run = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&build_id)
            .cloned();
        let Some(run) = run else {
            // An orphaned record whose owner is gone: cancel it directly.
            self.finish_failed(state, "build was canceled".to_string(), true, None)
                .await?;
            let state = store.read_state(&build_id).map_err(|e| {
                ImageError::Unavailable(format!("image build state is unreadable: {e:#}"))
            })?;
            return Ok(state.descriptor(now_secs()));
        };
        run.control.cancel();
        // Wait for the worker to reap its subprocess and record the terminal
        // state. The bound keeps a pathological build from blocking the reply;
        // the returned record is truthful either way.
        let _ = tokio::time::timeout(Duration::from_secs(10), run.done.notified()).await;
        let state = store.read_state(&build_id).map_err(|e| {
            ImageError::Unavailable(format!("image build state is unreadable: {e:#}"))
        })?;
        Ok(state.descriptor(now_secs()))
    }

    /// Retry one failed or canceled build as a new attempt in the same record.
    pub async fn retry_build(
        self: &Arc<Self>,
        build_id: &str,
    ) -> std::result::Result<ImageBuildDescriptor, ImageError> {
        self.retry_build_at(build_id, None).await
    }

    /// Retry the exact attempt the caller observed.
    ///
    /// A stale attempt is a conflict: no new attempt is opened for a record
    /// that changed after the client read it (#3798).
    pub async fn retry_build_at(
        self: &Arc<Self>,
        build_id: &str,
        expected_attempt: Option<u32>,
    ) -> std::result::Result<ImageBuildDescriptor, ImageError> {
        let _submit = self.admit_build_submission().await?;
        let build_id = normalize_image_build_id(build_id)?;
        let store = self.store()?.clone();
        let state = store.try_read_state(&build_id).map_err(|e| {
            ImageError::Unavailable(format!("image build state is unreadable: {e:#}"))
        })?;
        let Some(mut state) = state else {
            return Err(ImageError::NotFound("build not found".to_string()));
        };
        if let Some(expected) = expected_attempt {
            if expected != state.attempt {
                return Err(ImageError::Conflict(format!(
                    "build {} is at attempt {}; the requested attempt {} is stale",
                    build_id, state.attempt, expected
                )));
            }
        }
        if !state.is_terminal() {
            return Err(ImageError::Invalid(
                "build is still active; cancel it before retrying".to_string(),
            ));
        }
        if state.status == ImageBuildStatus::Succeeded {
            return Err(ImageError::Invalid(
                "a succeeded build cannot be retried".to_string(),
            ));
        }
        let (resume, checkpoint) = self.resume_point(&state)?;
        // The terminal attempt is already in `state.attempts`; this method only
        // opens the next attempt in the same record.
        state.attempt += 1;
        state.status = ImageBuildStatus::Queued;
        state.stage = None;
        state.error = None;
        state.diagnostic = None;
        state.digest = None;
        state.size_bytes = 0;
        state.deduplicated = false;
        state.started_at = None;
        state.finished_at = None;
        state.updated_at = now_secs();
        if let Some(checkpoint) = checkpoint {
            if state.pinned_sha.is_none() {
                state.pinned_sha = checkpoint.pinned_sha.clone();
            }
            state.progress = ImageBuildProgress {
                files: Some(checkpoint.files),
                bytes: Some(checkpoint.bytes),
                elapsed_ms: 0,
            };
        } else if resume == ResumePoint::Source {
            state.progress = ImageBuildProgress::default();
        }
        store.write_state(&state).map_err(|e| {
            ImageError::Unavailable(format!("image build state is not writable: {e:#}"))
        })?;
        let source_json = serde_json::to_string(&state.source)
            .map_err(|e| ImageError::Unavailable(format!("image source encoding failed: {e}")))?;
        let packaging_json = serde_json::to_string(&state.packaging).map_err(|e| {
            ImageError::Unavailable(format!("image packaging encoding failed: {e}"))
        })?;
        self.db
            .set_image_building(&ImageRow {
                image_id: state.image_id.clone(),
                digest: None,
                size_bytes: 0,
                source_json,
                source_sha: state.pinned_sha.clone(),
                packaging_json,
                status: ImageStatus::Building.as_str().to_string(),
                error: None,
                created_at: state.created_at as i64,
                updated_at: now_i64(),
            })
            .await
            .map_err(|e| {
                ImageError::Unavailable(format!("image retry could not be recorded: {e:#}"))
            })?;
        let descriptor = state.descriptor(now_secs());
        self.start_build(state, resume).await?;
        self.publish_descriptor(&descriptor);
        Ok(descriptor)
    }

    /// The furthest trustworthy stage a failed/canceled record may resume from.
    fn resume_point(
        &self,
        state: &BuildState,
    ) -> std::result::Result<(ResumePoint, Option<nession_erofs::SnapshotCheckpoint>), ImageError>
    {
        let store = self.store()?;
        let decision = resume_decision(store, state);
        match decision {
            Ok((resume, checkpoint)) => Ok((resume, checkpoint)),
            Err(reason) => Err(ImageError::Invalid(reason)),
        }
    }

    /// Reconcile durable build records after a Server restart.
    ///
    /// The exclusive build-root lock this manager holds proves the previous
    /// owner is gone. A record with a verified snapshot resumes at packaging; a
    /// Git record whose commit was pinned may refetch that same commit; a local
    /// record with no trustworthy snapshot fails explicitly rather than
    /// re-copying a possibly changed source. Unreadable state directories were
    /// moved aside by [`BuildStore::scan`] and are never resumed.
    pub async fn recover_builds(self: &Arc<Self>) -> std::result::Result<(), ImageError> {
        let Some(store) = self.builds.clone() else {
            return Ok(());
        };
        let states = store.scan().map_err(|e| {
            ImageError::Unavailable(format!("image build recovery scan failed: {e:#}"))
        })?;
        // Newest intent wins for both indexes.
        for state in &states {
            if let Some(request_id) = &state.client_request_id {
                self.request_index
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .entry(request_id.clone())
                    .or_insert_with(|| state.build_id.clone());
            }
            if let Some(alias) = &state.alias {
                let mut intents = self
                    .alias_intents
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match intents.get(alias) {
                    Some((existing, _)) if *existing > state.sequence => {}
                    _ => {
                        intents.insert(alias.clone(), (state.sequence, state.build_id.clone()));
                    }
                }
            }
        }
        let mut known_images = HashSet::new();
        for mut state in states {
            known_images.insert(state.image_id.clone());
            if state.is_terminal() {
                self.release_compose_pins(state.compose.as_ref(), &state.build_id)
                    .await;
                continue;
            }
            if self
                .runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&state.build_id)
            {
                continue;
            }
            match resume_decision(&store, &state) {
                Ok((resume, checkpoint)) => {
                    state.status = ImageBuildStatus::Queued;
                    state.stage = None;
                    state.recovered = true;
                    state.started_at = None;
                    state.updated_at = now_secs();
                    if let Some(checkpoint) = checkpoint {
                        if state.pinned_sha.is_none() {
                            state.pinned_sha = checkpoint.pinned_sha.clone();
                        }
                        state.progress = ImageBuildProgress {
                            files: Some(checkpoint.files),
                            bytes: Some(checkpoint.bytes),
                            elapsed_ms: 0,
                        };
                    }
                    if let Err(error) = store.write_state(&state) {
                        tracing::error!(
                            build_id = %state.build_id,
                            error = %format!("{error:#}"),
                            "recovered image build state is not writable"
                        );
                        continue;
                    }
                    let descriptor = state.descriptor(now_secs());
                    self.start_build(state, resume).await?;
                    self.publish_descriptor(&descriptor);
                }
                Err(reason) => {
                    let error = reason;
                    self.finish_failed(state, error, false, None).await?;
                }
            }
        }
        // A `building` registry row with no durable build directory is a stale
        // record from an interrupted publication or an older Server; it is not
        // a runnable build and must not be offered as ready.
        let building = self
            .db
            .list_images_by_status("building")
            .await
            .map_err(|e| ImageError::Unavailable(format!("image recovery read failed: {e:#}")))?;
        for row in building {
            if known_images.contains(&row.image_id) {
                continue;
            }
            let error = "image build state is missing; the build cannot be resumed";
            let _ = self.db.fail_image(&row.image_id, error, now_i64()).await;
        }
        Ok(())
    }

    /// Remove expired terminal build directories without touching active work,
    /// published blob bytes, aliases or leases.
    pub async fn cleanup_builds(&self) -> std::result::Result<BuildCleanupReport, ImageError> {
        let Some(store) = self.builds.clone() else {
            return Ok(BuildCleanupReport::default());
        };
        let active = store.active_builds();
        let mut ids = active.keys().cloned().collect::<HashSet<_>>();
        ids.extend(
            self.runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .keys()
                .cloned(),
        );
        store
            .cleanup(self.retention_secs, &ids, now_secs())
            .map_err(|e| ImageError::Unavailable(format!("image build cleanup failed: {e:#}")))
    }

    async fn run_build(
        self: &Arc<Self>,
        mut state: BuildState,
        run: Arc<BuildRun>,
        resume: ResumePoint,
    ) {
        let Some(store) = self.builds.clone() else {
            self.release_runtime(&state.build_id);
            return;
        };
        let permit = tokio::select! {
            biased;
            _ = self.suspend_builds.cancelled() => {
                self.release_runtime(&state.build_id);
                return;
            }
            permit = self.semaphore.clone().acquire_owned() => permit,
        };
        let permit = match permit {
            Ok(permit) => permit,
            Err(_) => {
                let _ = self
                    .finish_failed(
                        state,
                        "image build worker is unavailable".to_string(),
                        false,
                        None,
                    )
                    .await;
                return;
            }
        };
        let now = now_secs();
        state.status = ImageBuildStatus::Running;
        state.stage = None;
        state.error = None;
        state.updated_at = now;
        if state.started_at.is_none() {
            state.started_at = Some(now);
        }
        if let Err(error) = store.write_state(&state) {
            tracing::error!(
                build_id = %state.build_id,
                error = %format!("{error:#}"),
                "image build state is not writable; refusing to run the build"
            );
            let _ = self
                .db
                .fail_image(
                    &state.image_id,
                    "image build storage is not writable",
                    now_i64(),
                )
                .await;
            self.release_runtime(&state.build_id);
            drop(permit);
            return;
        }
        self.publish_state(&state);

        let source = match normalize_image_source(&state.source) {
            Ok(source) => source,
            Err(error) => {
                let _ = self
                    .finish_failed(state, error.message(), false, None)
                    .await;
                drop(permit);
                return;
            }
        };
        let compose = if matches!(&source, NormalizedImageSource::Compose { .. }) {
            match self.load_compose_execution(&state).await {
                Ok(compose) => Some(compose),
                Err(error) => {
                    let _ = self
                        .finish_failed(state, error.message().to_string(), false, None)
                        .await;
                    drop(permit);
                    return;
                }
            }
        } else {
            None
        };
        let observer = Arc::new(SharedBuild::new(
            Arc::clone(&store),
            state.clone(),
            Arc::clone(&self.notifier),
            Arc::clone(&run.control),
        ));
        let observer_dyn: Arc<dyn BuildObserver> = observer.clone();
        let execution = BuildExecution {
            build_dir: store.build_dir(&state.build_id),
            source,
            packaging: state.packaging.clone(),
            resume,
            pinned_sha: state.pinned_sha.clone(),
            compose,
            control: Arc::clone(&run.control),
            observer: observer_dyn,
        };
        let builder = Arc::clone(&self.builder);
        let mut execution = tokio::task::spawn_blocking(move || builder.execute(execution));
        let (suspended, outcome) = tokio::select! {
            biased;
            outcome = &mut execution => (false, outcome),
            _ = self.suspend_builds.cancelled() => {
                // A cancellation requested by a client still owns its
                // terminal result. A shutdown leaves recoverable state only
                // when shutdown was the cause of the interruption.
                let suspended = !run.control.is_canceled();
                run.control.cancel();
                (suspended, execution.await)
            }
        };
        drop(permit);
        let observed = observer.snapshot();
        if let Some(error) = observer.storage_error() {
            let _ = self
                .finish_failed(observed, bounded_error(&error), false, None)
                .await;
            return;
        }
        match outcome {
            Ok(Ok(built)) => {
                self.finish_success(observed, built).await;
            }
            Ok(Err(_)) if suspended => {
                // The blocking worker and its subprocess have settled. Keep
                // the checkpoint, compose pins, and attempt for recovery.
                self.release_runtime(&observed.build_id);
            }
            Ok(Err(error)) => {
                let text = bounded_error(&format!("{error:#}"));
                let canceled = run.control.is_canceled();
                let _ = self
                    .finish_failed(observed, text, canceled, Some(run))
                    .await;
            }
            Err(join_error) => {
                let text = format!("image build worker failed: {join_error}");
                let _ = self.finish_failed(observed, text, false, Some(run)).await;
            }
        }
    }

    async fn finish_success(&self, mut state: BuildState, built: BuiltImage) {
        let Some(store) = self.builds.clone() else {
            return;
        };
        let _publication = self.publication.lock().await;
        let now = now_secs();
        let referenced = built
            .compose
            .as_ref()
            .and_then(|compose| compose.referenced.as_ref());
        let digest = referenced
            .map(|referenced| referenced.manifest_digest.clone())
            .unwrap_or_else(|| built.blob.digest.clone());
        let size_bytes = referenced
            .map(|referenced| referenced.size_bytes)
            .unwrap_or(built.blob.size_bytes);
        let mut deduplicated = false;
        let existing = self.db.get_image_by_digest(&digest).await.ok().flatten();
        if existing.is_some_and(|row| row.status == ImageStatus::Ready.as_str()) {
            // One immutable metadata row and one physical blob are the
            // identity; this attempt is retired rather than duplicated.
            let _ = self.db.delete_image_row(&state.image_id).await;
            deduplicated = true;
        } else {
            let finished = self
                .db
                .finish_image(
                    &state.image_id,
                    &digest,
                    size_bytes,
                    built.source_sha.as_deref(),
                    now_i64(),
                )
                .await;
            match finished {
                Ok(Some(_)) => {}
                Ok(None) => {
                    // The registry row was removed (for example by a GC sweep
                    // that raced recovery). The bytes are already verified and
                    // published, so recreate the ready row rather than dropping
                    // a completed immutable image.
                    let source_json = match serde_json::to_string(&state.source) {
                        Ok(value) => value,
                        Err(_) => String::from("{}"),
                    };
                    let packaging_json = match serde_json::to_string(&state.packaging) {
                        Ok(value) => value,
                        Err(_) => String::from("{}"),
                    };
                    let row = ImageRow {
                        image_id: state.image_id.clone(),
                        digest: Some(digest.clone()),
                        size_bytes,
                        source_json,
                        source_sha: built.source_sha.clone(),
                        packaging_json,
                        status: ImageStatus::Ready.as_str().to_string(),
                        error: None,
                        created_at: state.created_at as i64,
                        updated_at: now_i64(),
                    };
                    if let Err(error) = self.db.insert_image(&row).await {
                        tracing::error!(
                            build_id = %state.build_id,
                            error = %format!("{error:#}"),
                            "completed image ready row could not be recreated"
                        );
                    }
                }
                Err(error) => {
                    tracing::error!(
                        build_id = %state.build_id,
                        error = %format!("{error:#}"),
                        "image publication could not finish its registry row"
                    );
                }
            }
        }
        if let Some(alias) = state.alias.clone() {
            if self.alias_intent_is_current(&alias, &state.build_id) {
                if let Err(error) = self.db.upsert_image_alias(&alias, &digest, now_i64()).await {
                    tracing::error!(
                        build_id = %state.build_id,
                        error = %format!("{error:#}"),
                        "image alias could not be applied"
                    );
                }
            } else {
                state.diagnostic = Some(
                    "a newer build requested this alias; the stale completion did not move it"
                        .to_string(),
                );
                store.append_log(
                    &state.build_id,
                    "a newer build requested this alias; the stale completion did not move it",
                );
            }
        }
        if let Err(error) = discard_snapshot_artifacts(&store.build_dir(&state.build_id)) {
            tracing::warn!(
                build_id = %state.build_id,
                error = %format!("{error:#}"),
                "successful image build scratch bytes could not be released"
            );
        }
        self.publish_catalog_identity(&state, &digest, size_bytes, built.compose.as_ref())
            .await;
        self.release_compose_pins(state.compose.as_ref(), &state.build_id)
            .await;
        state.status = ImageBuildStatus::Succeeded;
        state.digest = Some(digest);
        state.size_bytes = size_bytes;
        state.deduplicated = deduplicated;
        state.error = None;
        state.finished_at = Some(now);
        state.updated_at = now;
        push_attempt(&mut state, ImageBuildStatus::Succeeded, None);
        state.stage = None;
        if let Err(error) = store.write_state(&state) {
            tracing::error!(
                build_id = %state.build_id,
                error = %format!("{error:#}"),
                "successful image build state could not be persisted"
            );
        }
        // Release the runtime slot before announcing the terminal state: a
        // client that reacts to the push with a retry must not race a worker
        // that is only finalizing.
        self.release_runtime(&state.build_id);
        self.publish_state(&state);
    }

    /// Publish the standard Config+Manifest identity for a successful build
    /// (#3497). The legacy digest/alias registry remains authoritative for old
    /// consumers; this adds the Manifest-addressed identity beside it.
    async fn publish_catalog_identity(
        &self,
        state: &BuildState,
        digest: &str,
        size_bytes: u64,
        compose: Option<&nession_erofs::ComposeImageMetadata>,
    ) {
        let conn = self.db.connection();
        let mut annotations = std::collections::BTreeMap::new();
        let runtime = match compose {
            Some(compose) => RuntimeConfig {
                env: (!compose.runtime.env.is_empty()).then(|| compose.runtime.env.clone()),
                entrypoint: compose.runtime.entrypoint.clone(),
                cmd: compose.runtime.cmd.clone(),
                working_dir: compose.runtime.working_dir.clone(),
                ..RuntimeConfig::default()
            },
            None => RuntimeConfig::default(),
        };
        match compose {
            Some(compose) => annotations.extend(compose.runtime.annotations.clone()),
            None => {
                annotations.insert(
                    nession_erofs::oci::annotation::ANNOTATION_KIND.to_string(),
                    "directory".to_string(),
                );
            }
        }
        if let Some(referenced) = compose.and_then(|compose| compose.referenced.as_ref()) {
            let publication = nession_erofs::build::publication::CompositePublication {
                repository: "builds".to_string(),
                tag: None,
                expectation: nession_erofs::catalog::tag::TagExpectation::Absent,
                composite: referenced.descriptor.clone(),
                metadata: referenced.metadata.clone(),
                devices: referenced.devices.clone(),
                config: referenced.config.clone(),
                manifest: referenced.manifest.clone(),
            };
            if let Err(error) = nession_erofs::build::publication::publish_composite(
                conn,
                &self.blobs,
                &publication,
                now_i64(),
            )
            .await
            {
                tracing::warn!(
                    build_id = %state.build_id,
                    image_id = %state.image_id,
                    error = %format!("{error:#}"),
                    "referenced Composite Manifest identity could not be published"
                );
            }
            return;
        }
        let publication = nession_erofs::build::publication::LayerPublication {
            repository: "builds".to_string(),
            tag: None,
            expectation: nession_erofs::catalog::tag::TagExpectation::Absent,
            layer: nession_erofs::oci::descriptor::Descriptor {
                media_type: nession_erofs::oci::annotation::MEDIA_TYPE_EROFS.to_string(),
                digest: digest.to_string(),
                size: size_bytes,
                urls: None,
                annotations: None,
                platform: None,
                artifact_type: None,
                data: None,
                extra: serde_json::Map::new(),
            },
            platform: nession_erofs::build::publication::host_platform(),
            env: Vec::new(),
            runtime,
            annotations,
        };
        if let Err(error) =
            nession_erofs::build::publication::publish_layer(conn, &self.blobs, &publication).await
        {
            tracing::warn!(
                build_id = %state.build_id,
                image_id = %state.image_id,
                error = %format!("{error:#}"),
                "standard image Manifest identity could not be published"
            );
        }
    }

    async fn finish_failed(
        &self,
        mut state: BuildState,
        error: String,
        canceled: bool,
        run: Option<Arc<BuildRun>>,
    ) -> std::result::Result<(), ImageError> {
        let Some(store) = self.builds.clone() else {
            return Ok(());
        };
        let now = now_secs();
        let text = bounded_error(&error);
        state.status = if canceled {
            ImageBuildStatus::Canceled
        } else {
            ImageBuildStatus::Failed
        };
        state.error = Some(text.clone());
        if state.diagnostic.is_none() {
            state.diagnostic = Some(bounded_diagnostic(&text));
        }
        state.finished_at = Some(now);
        state.updated_at = now;
        let terminal_status = state.status;
        push_attempt(&mut state, terminal_status, Some(text.clone()));
        state.stage = None;
        self.release_compose_pins(state.compose.as_ref(), &state.build_id)
            .await;
        // A failed/canceled build never changes a Project reference or a
        // published digest; it only fails its own registry row.
        if let Ok(Some(row)) = self.db.get_image_by_id(&state.image_id).await {
            if row.status == ImageStatus::Building.as_str() {
                let _ = self.db.fail_image(&state.image_id, &text, now_i64()).await;
            }
        }
        if let Err(error) = discard_packaged_image(&store.build_dir(&state.build_id)) {
            tracing::warn!(
                build_id = %state.build_id,
                error = %format!("{error:#}"),
                "incomplete image build output could not be removed"
            );
        }
        store.append_log(&state.build_id, &text);
        if let Err(error) = store.write_state(&state) {
            tracing::error!(
                build_id = %state.build_id,
                error = %format!("{error:#}"),
                "failed image build state could not be persisted"
            );
        }
        if let Some(run) = run {
            run.done.notify_one();
        }
        // A retry may follow the terminal push immediately; the runtime slot is
        // free before that push is sent.
        self.release_runtime(&state.build_id);
        self.publish_state(&state);
        Ok(())
    }

    fn release_runtime(&self, build_id: &str) {
        let run = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(build_id);
        if let Some(run) = run {
            run.done.notify_one();
        }
    }

    pub async fn list(
        &self,
        offset: u32,
        limit: u32,
        query: &str,
    ) -> Result<ImageListPage, ImageError> {
        let limit = limit.clamp(1, IMAGE_LIST_MAX_LIMIT);
        let total = self
            .db
            .count_images(query)
            .await
            .map_err(|e| ImageError::Unavailable(format!("image list failed: {e:#}")))?;
        let rows = self
            .db
            .list_images_page(u64::from(offset), u64::from(limit), query)
            .await
            .map_err(|e| ImageError::Unavailable(format!("image list failed: {e:#}")))?;
        let aliases = self
            .db
            .list_image_aliases()
            .await
            .map_err(|e| ImageError::Unavailable(format!("image list failed: {e:#}")))?;
        let mut aliases_by_digest: HashMap<String, Vec<String>> = HashMap::new();
        for (alias, digest) in aliases {
            aliases_by_digest.entry(digest).or_default().push(alias);
        }
        let images = rows
            .iter()
            .map(|row| {
                let digest_aliases = row
                    .digest
                    .as_ref()
                    .and_then(|digest| aliases_by_digest.get(digest))
                    .cloned()
                    .unwrap_or_default();
                self.descriptor(row, None, digest_aliases)
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let consumed = u32::try_from(images.len()).map_err(|_| {
            ImageError::Unavailable("image page is larger than the protocol offset".to_string())
        })?;
        let next_offset = if u64::from(offset) + u64::from(consumed) < total {
            Some(offset.saturating_add(consumed))
        } else {
            None
        };
        Ok(ImageListPage {
            images,
            total,
            next_offset,
        })
    }

    pub async fn get(
        &self,
        digest: Option<&str>,
        alias: Option<&str>,
    ) -> std::result::Result<ImageDescriptor, ImageError> {
        let (row, used_alias) = match (digest, alias) {
            (Some(digest), None) => {
                let digest = normalize_image_digest(digest)?;
                let row = self
                    .db
                    .get_image_by_digest(&digest)
                    .await
                    .map_err(|e| ImageError::Unavailable(format!("image read failed: {e:#}")))?
                    .ok_or_else(|| ImageError::NotFound("image not found".to_string()))?;
                (row, None)
            }
            (None, Some(alias)) => {
                let alias = normalize_alias(alias)?;
                let row = self
                    .db
                    .get_image_by_alias(&alias)
                    .await
                    .map_err(|e| ImageError::Unavailable(format!("image read failed: {e:#}")))?
                    .ok_or_else(|| ImageError::NotFound("image alias not found".to_string()))?;
                (row, Some(alias))
            }
            _ => {
                return Err(ImageError::Invalid(
                    "server.image.get requires exactly one of digest or alias".to_string(),
                ))
            }
        };
        self.descriptor_with_aliases(&row, used_alias).await
    }

    /// Read one Server Catalog Library page (#3799).
    ///
    /// The legacy registry owns the paginated image inventory; the catalog
    /// supplies the Manifest/Index identity, Tags, representation, closure and
    /// known reference impact for each row. A repository filter scans the
    /// query-filtered registry and keeps only revisions reachable from that
    /// repository's Tags; `builds` is the Server build repository and therefore
    /// names every untagged build identity.
    pub async fn library(
        &self,
        offset: u32,
        limit: u32,
        query: &str,
        repository: &str,
    ) -> std::result::Result<ImageLibraryPage, ImageError> {
        let limit = limit.clamp(1, IMAGE_LIBRARY_MAX_LIMIT);
        let repository = repository.trim();
        let (rows, total) =
            if repository.is_empty() || repository == DEFAULT_CATALOG_REPOSITORY {
                let total =
                    self.db.count_images(query).await.map_err(|e| {
                        ImageError::Unavailable(format!("image list failed: {e:#}"))
                    })?;
                let rows = self
                    .db
                    .list_images_page(u64::from(offset), u64::from(limit), query)
                    .await
                    .map_err(|e| ImageError::Unavailable(format!("image list failed: {e:#}")))?;
                (rows, total)
            } else {
                let allowed = self.repository_legacy_digests(repository).await?;
                if allowed.is_empty() {
                    (Vec::new(), 0)
                } else {
                    let all_total = self.db.count_images(query).await.map_err(|e| {
                        ImageError::Unavailable(format!("image list failed: {e:#}"))
                    })?;
                    let mut matched = Vec::new();
                    let mut cursor = 0u64;
                    while cursor < all_total {
                        let page = self
                            .db
                            .list_images_page(cursor, u64::from(IMAGE_LIST_MAX_LIMIT), query)
                            .await
                            .map_err(|e| {
                                ImageError::Unavailable(format!("image list failed: {e:#}"))
                            })?;
                        if page.is_empty() {
                            break;
                        }
                        cursor += u64::try_from(page.len()).unwrap_or(0);
                        for row in page {
                            if row
                                .digest
                                .as_ref()
                                .is_some_and(|digest| allowed.contains(digest))
                            {
                                matched.push(row);
                            }
                        }
                    }
                    let total = u64::try_from(matched.len()).unwrap_or(u64::MAX);
                    let start = usize::try_from(offset)
                        .unwrap_or(usize::MAX)
                        .min(matched.len());
                    let end = start
                        .saturating_add(usize::try_from(limit).unwrap_or(usize::MAX))
                        .min(matched.len());
                    (matched.get(start..end).unwrap_or_default().to_vec(), total)
                }
            };

        let aliases = self
            .db
            .list_image_aliases()
            .await
            .map_err(|e| ImageError::Unavailable(format!("image list failed: {e:#}")))?;
        let mut aliases_by_digest: HashMap<String, Vec<String>> = HashMap::new();
        for (alias, digest) in aliases {
            aliases_by_digest.entry(digest).or_default().push(alias);
        }
        let mut entries = Vec::with_capacity(rows.len());
        let mut seen_manifests: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for row in &rows {
            let digest_aliases = row
                .digest
                .as_ref()
                .and_then(|digest| aliases_by_digest.get(digest))
                .cloned()
                .unwrap_or_default();
            let entry = self.library_entry(row, digest_aliases).await?;
            if let Some(ref md) = entry.manifest_digest {
                seen_manifests.insert(md.clone());
            }
            entries.push(entry);
        }

        // Converge catalog-published manifests (e.g. pulled via OCI Registry
        // Pull or pushed via `/v2/`) that have no legacy `images` DB row so
        // Library visibility reflects the canonical Catalog (#4887).
        let catalog_extra = self
            .catalog_only_library_entries(query, repository, &seen_manifests)
            .await?;
        let extra_total = u64::try_from(catalog_extra.len()).unwrap_or(0);
        let combined_total = total.saturating_add(extra_total);
        if entries.len() < usize::try_from(limit).unwrap_or(usize::MAX) {
            let legacy_end = u64::from(offset).saturating_add(entries.len() as u64);
            let extra_skip = if legacy_end > total {
                usize::try_from(legacy_end.saturating_sub(total)).unwrap_or(0)
            } else if u64::from(offset) >= total {
                usize::try_from(u64::from(offset).saturating_sub(total)).unwrap_or(0)
            } else {
                0
            };
            let remaining = (limit as usize).saturating_sub(entries.len());
            for extra in catalog_extra.into_iter().skip(extra_skip).take(remaining) {
                entries.push(extra);
            }
        }

        let consumed = u32::try_from(entries.len()).unwrap_or(u32::MAX);
        let next_offset = if u64::from(offset) + u64::from(consumed) < combined_total {
            Some(offset.saturating_add(consumed))
        } else {
            None
        };
        Ok(ImageLibraryPage {
            entries,
            total: combined_total,
            next_offset,
        })
    }

    /// Read one canonical Server Catalog Library entry (#5791).
    ///
    /// Shares the exact same read model as [`Self::library`]. Accepts an
    /// immutable `manifest_digest`, an EROFS `layer_digest`, a
    /// `<repository>:<tag>` reference, an explicit `repository` + bare tag, or
    /// an unambiguous legacy alias/tag.
    pub async fn library_get(
        &self,
        reference: &str,
        repository: Option<&str>,
    ) -> std::result::Result<ImageLibraryEntry, ImageError> {
        let raw_ref = reference.trim();
        if raw_ref.is_empty() {
            return Err(ImageError::Invalid(
                "server.image.library.get requires a non-empty reference".to_string(),
            ));
        }
        let repo_filter = repository.map(str::trim).filter(|s| !s.is_empty());
        let conn = self.db.connection();

        if let Some(repo) = repo_filter {
            catalog_repository::validate_repository_name(repo)
                .map_err(|e| ImageError::Invalid(format!("invalid repository: {e:#}")))?;
            if raw_ref.starts_with("sha256:") {
                let digest = normalize_image_digest(raw_ref)?;
                let manifest = self.resolve_catalog_manifest_for_digest(&digest).await?;
                let tags = reference::tags_for_manifest(conn, &manifest.digest)
                    .await
                    .map_err(|e| {
                        ImageError::Unavailable(format!("catalog tag read failed: {e:#}"))
                    })?;
                if !tags.iter().any(|(r, _)| r == repo) {
                    return Err(ImageError::NotFound(format!(
                        "image '{digest}' not found in repository '{repo}'"
                    )));
                }
                return self.library_entry_for_manifest_object(&manifest).await;
            }
            tag::validate_tag(raw_ref)
                .map_err(|e| ImageError::Invalid(format!("invalid tag: {e:#}")))?;
            let Some(manifest_digest) = tag::get_tag(conn, repo, raw_ref)
                .await
                .map_err(|e| ImageError::Unavailable(format!("catalog tag read failed: {e:#}")))?
            else {
                return Err(ImageError::NotFound(format!(
                    "image '{repo}:{raw_ref}' not found"
                )));
            };
            return self.library_entry_for_manifest(&manifest_digest).await;
        }

        if raw_ref.starts_with("sha256:") {
            let digest = normalize_image_digest(raw_ref)?;
            if let Some(object) = reference::get_object(conn, &digest)
                .await
                .map_err(|e| ImageError::Unavailable(format!("catalog read failed: {e:#}")))?
            {
                return match object.kind {
                    ObjectKind::Manifest | ObjectKind::Index | ObjectKind::Composite => {
                        self.library_entry_for_manifest_object(&object).await
                    }
                    ObjectKind::Erofs => {
                        if let Some(row) =
                            self.db.get_image_by_digest(&digest).await.map_err(|e| {
                                ImageError::Unavailable(format!("image read failed: {e:#}"))
                            })?
                        {
                            return self.library_entry_for_row(&row).await;
                        }
                        let ancestors = reference::manifest_ancestors(conn, &digest)
                            .await
                            .map_err(|e| {
                                ImageError::Unavailable(format!(
                                    "catalog ancestor read failed: {e:#}"
                                ))
                            })?;
                        let Some(first) = ancestors.first() else {
                            return Err(ImageError::NotFound(format!(
                                "image '{digest}' not found"
                            )));
                        };
                        let mut chosen = first;
                        if ancestors.len() > 1 {
                            for candidate in &ancestors {
                                if let Ok(tags) =
                                    reference::tags_for_manifest(conn, &candidate.digest).await
                                {
                                    if !tags.is_empty() {
                                        chosen = candidate;
                                        break;
                                    }
                                }
                            }
                        }
                        self.library_entry_for_manifest_object(chosen).await
                    }
                    _ => Err(ImageError::NotFound(format!("image '{digest}' not found"))),
                };
            }
            if let Some(row) = self
                .db
                .get_image_by_digest(&digest)
                .await
                .map_err(|e| ImageError::Unavailable(format!("image read failed: {e:#}")))?
            {
                return self.library_entry_for_row(&row).await;
            }
            return Err(ImageError::NotFound(format!("image '{digest}' not found")));
        }

        if let Some((repo, tag_name)) = raw_ref.rsplit_once(':') {
            catalog_repository::validate_repository_name(repo)
                .map_err(|e| ImageError::Invalid(format!("invalid repository: {e:#}")))?;
            tag::validate_tag(tag_name)
                .map_err(|e| ImageError::Invalid(format!("invalid tag: {e:#}")))?;
            let Some(manifest_digest) = tag::get_tag(conn, repo, tag_name)
                .await
                .map_err(|e| ImageError::Unavailable(format!("catalog tag read failed: {e:#}")))?
            else {
                return Err(ImageError::NotFound(format!(
                    "image '{repo}:{tag_name}' not found"
                )));
            };
            return self.library_entry_for_manifest(&manifest_digest).await;
        }

        if let Ok(alias) = normalize_alias(raw_ref) {
            if let Some(row) = self
                .db
                .get_image_by_alias(&alias)
                .await
                .map_err(|e| ImageError::Unavailable(format!("image read failed: {e:#}")))?
            {
                return self.library_entry_for_row(&row).await;
            }
        }

        if tag::validate_tag(raw_ref).is_ok() {
            use sea_orm::{ConnectionTrait, DbBackend, Statement};
            let rows = conn
                .query_all_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "SELECT repository, manifest_digest FROM catalog_tags WHERE tag = ?1 ORDER BY repository",
                    [raw_ref.into()],
                ))
                .await
                .map_err(|e| ImageError::Unavailable(format!("catalog tag scan failed: {e:#}")))?;
            let mut distinct_manifests: Vec<String> = Vec::new();
            let mut repos: Vec<String> = Vec::new();
            for row in rows {
                let repo: String = row.try_get("", "repository").map_err(|e| {
                    ImageError::Unavailable(format!("catalog tag row invalid: {e}"))
                })?;
                let md: String = row.try_get("", "manifest_digest").map_err(|e| {
                    ImageError::Unavailable(format!("catalog tag row invalid: {e}"))
                })?;
                if !distinct_manifests.contains(&md) {
                    distinct_manifests.push(md);
                }
                if !repos.contains(&repo) {
                    repos.push(repo);
                }
            }
            return match distinct_manifests.as_slice() {
                [] => Err(ImageError::NotFound(format!("image '{raw_ref}' not found"))),
                [only] => self.library_entry_for_manifest(only).await,
                _ => Err(ImageError::Invalid(format!(
                    "tag '{raw_ref}' is ambiguous across repositories ({}); pass '<repository>:<tag>' or a sha256 digest",
                    repos.join(", ")
                ))),
            };
        }

        Err(ImageError::Invalid(format!(
            "invalid image reference '{raw_ref}': expected sha256 digest, '<repository>:<tag>', or legacy alias"
        )))
    }

    async fn resolve_catalog_manifest_for_digest(
        &self,
        digest: &str,
    ) -> std::result::Result<StoredObject, ImageError> {
        let conn = self.db.connection();
        let Some(object) = reference::get_object(conn, digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog read failed: {e:#}")))?
        else {
            return Err(ImageError::NotFound(format!("image '{digest}' not found")));
        };
        match object.kind {
            ObjectKind::Manifest | ObjectKind::Index | ObjectKind::Composite => Ok(object),
            ObjectKind::Erofs => {
                let ancestors = reference::manifest_ancestors(conn, digest)
                    .await
                    .map_err(|e| {
                        ImageError::Unavailable(format!("catalog ancestor read failed: {e:#}"))
                    })?;
                ancestors
                    .into_iter()
                    .next()
                    .ok_or_else(|| ImageError::NotFound(format!("image '{digest}' not found")))
            }
            _ => Err(ImageError::NotFound(format!("image '{digest}' not found"))),
        }
    }

    async fn library_entry_for_row(
        &self,
        row: &ImageRow,
    ) -> std::result::Result<ImageLibraryEntry, ImageError> {
        let mut digest_aliases = Vec::new();
        if let Some(digest) = row.digest.as_deref() {
            let aliases =
                self.db.list_image_aliases().await.map_err(|e| {
                    ImageError::Unavailable(format!("image alias read failed: {e:#}"))
                })?;
            for (alias, target) in aliases {
                if target == digest {
                    digest_aliases.push(alias);
                }
            }
        }
        self.library_entry(row, digest_aliases).await
    }

    async fn library_entry_for_manifest_object(
        &self,
        manifest: &StoredObject,
    ) -> std::result::Result<ImageLibraryEntry, ImageError> {
        let conn = self.db.connection();
        let mut candidate_digests = reference::reachable_erofs_digests(conn, &manifest.digest)
            .await
            .unwrap_or_default();
        if let Ok(edges) = reference::references_of(conn, &manifest.digest).await {
            for (obj, role) in edges {
                if role == "layer" && !candidate_digests.contains(&obj.digest) {
                    candidate_digests.push(obj.digest);
                }
            }
        }
        for digest in candidate_digests {
            if let Ok(Some(row)) = self.db.get_image_by_digest(&digest).await {
                return self.library_entry_for_row(&row).await;
            }
        }
        self.catalog_library_entry(manifest).await
    }

    async fn library_entry_for_manifest(
        &self,
        manifest_digest: &str,
    ) -> std::result::Result<ImageLibraryEntry, ImageError> {
        let conn = self.db.connection();
        let Some(manifest) = reference::get_object(conn, manifest_digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog read failed: {e:#}")))?
        else {
            return Err(ImageError::NotFound(format!(
                "image '{manifest_digest}' not found"
            )));
        };
        self.library_entry_for_manifest_object(&manifest).await
    }

    async fn catalog_only_library_entries(
        &self,
        query: &str,
        repository: &str,
        seen_manifests: &std::collections::HashSet<String>,
    ) -> std::result::Result<Vec<ImageLibraryEntry>, ImageError> {
        let conn = self.db.connection();
        let digests = if repository.is_empty() {
            tag::all_tag_digests(conn)
                .await
                .map_err(|e| ImageError::Unavailable(format!("catalog tag scan failed: {e:#}")))?
        } else {
            reference::repository_manifest_digests(conn, repository)
                .await
                .map_err(|e| {
                    ImageError::Unavailable(format!("catalog repository scan failed: {e:#}"))
                })?
        };
        let query_lower = query.trim().to_ascii_lowercase();
        let mut unique = std::collections::BTreeSet::new();
        for digest in digests {
            if !seen_manifests.contains(&digest) {
                unique.insert(digest);
            }
        }
        let mut results = Vec::new();
        for digest in unique {
            let Ok(Some(manifest)) = reference::get_object(conn, &digest).await else {
                continue;
            };
            let entry = self.catalog_library_entry(&manifest).await?;
            if !query_lower.is_empty() {
                let matches_query = entry.repository.to_ascii_lowercase().contains(&query_lower)
                    || entry
                        .tags
                        .iter()
                        .any(|t| t.to_ascii_lowercase().contains(&query_lower))
                    || entry
                        .manifest_digest
                        .as_deref()
                        .is_some_and(|d| d.to_ascii_lowercase().contains(&query_lower))
                    || entry
                        .origin_ref
                        .as_deref()
                        .is_some_and(|o| o.to_ascii_lowercase().contains(&query_lower));
                if !matches_query {
                    continue;
                }
            }
            results.push(entry);
        }
        Ok(results)
    }

    async fn catalog_library_entry(
        &self,
        manifest: &StoredObject,
    ) -> std::result::Result<ImageLibraryEntry, ImageError> {
        let conn = self.db.connection();
        let tags = reference::tags_for_manifest(conn, &manifest.digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog tag read failed: {e:#}")))?;
        let repository = tags
            .first()
            .map(|(repo, _)| repo.clone())
            .unwrap_or_else(|| DEFAULT_CATALOG_REPOSITORY.to_string());
        let tag_names: Vec<String> = tags.iter().map(|(_, tag)| tag.clone()).collect();
        let edges = reference::references_of(conn, &manifest.digest)
            .await
            .unwrap_or_default();
        let layers: Vec<ImageLibraryLayer> = edges
            .into_iter()
            .map(|(object, role)| ImageLibraryLayer {
                digest: object.digest,
                media_type: object.media_type,
                size_bytes: object.size_bytes,
                role,
            })
            .collect();
        let closure = reference::reachable_erofs_digests(conn, &manifest.digest)
            .await
            .unwrap_or_default();
        let size_bytes = layers
            .iter()
            .find(|l| l.role == "layer")
            .map(|l| l.size_bytes)
            .unwrap_or(manifest.size_bytes);
        let platform = self.manifest_platform(manifest).await.ok().flatten();
        let (image_kind, mount_default) = if manifest.kind == ObjectKind::Manifest {
            if let Ok(inspection) =
                nession_erofs::image::inspect_manifest(&self.blobs, &manifest.digest)
            {
                (
                    inspection.usage.kind.map(|kind| kind.as_str().to_string()),
                    inspection.usage.mount_default,
                )
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        let remote_records =
            nession_erofs::catalog::remote_source::list_remote_sources(conn, &manifest.digest)
                .await
                .unwrap_or_default();
        let remote_sources: Vec<
            nession_protocol::contracts::session::v1::ImageDistributionSource,
        > = remote_records
            .iter()
            .filter(|r| r.auth_mode == "anonymous")
            .map(|r| {
                nession_protocol::contracts::session::v1::ImageDistributionSource {
                    kind: nession_protocol::contracts::session::v1::ImageDistributionSourceKind::OciRegistry,
                    origin: Some(r.origin.clone()),
                    repository: r.repository.clone(),
                    auth_mode: nession_protocol::contracts::session::v1::ImageDistributionAuthMode::Anonymous,
                    redirect_hosts: r.redirect_hosts.clone(),
                }
            })
            .collect();
        let layer_cached = layers
            .iter()
            .find(|l| l.role == "layer")
            .is_some_and(|l| self.blobs.contains(&l.digest).unwrap_or(false));
        let storage_mode = if !layer_cached && !remote_records.is_empty() {
            nession_protocol::contracts::image::v1::ImagePullStorageMode::ReferenceOnly
        } else {
            nession_protocol::contracts::image::v1::ImagePullStorageMode::CacheOnServer
        };
        let (origin_ref, source_digest) = if let Some(first) = remote_records.first() {
            (
                Some(first.origin_ref.clone()),
                Some(first.source_digest.clone()),
            )
        } else if let Some(prov) = self.pull_manager.provenance_for(&manifest.digest) {
            (Some(prov.origin_ref), Some(prov.source_digest))
        } else {
            (None, None)
        };
        let provenance_ref = origin_ref.clone();
        let impact = match self.tag_impact_for_manifest(manifest, None).await {
            Ok(mut impact) => {
                impact.other_tags.clear();
                impact
            }
            Err(_) => ImageReferenceImpact {
                manifest_digest: manifest.digest.clone(),
                unknown: true,
                ..ImageReferenceImpact::default()
            },
        };
        let created_at = {
            use sea_orm::{ConnectionTrait, DbBackend, Statement};
            conn.query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT created_at FROM catalog_objects WHERE digest = ?1",
                [manifest.digest.as_str().into()],
            ))
            .await
            .ok()
            .flatten()
            .and_then(|row| row.try_get::<i64>("", "created_at").ok())
            .and_then(|ts| u64::try_from(ts).ok())
            .unwrap_or_else(now_secs)
        };
        let representation = if manifest.kind == ObjectKind::Composite
            || layers
                .iter()
                .any(|l| l.media_type == nession_erofs::oci::MEDIA_TYPE_COMPOSITE)
        {
            ImageLibraryRepresentation::Referenced
        } else if manifest.kind == ObjectKind::Manifest && layers.iter().any(|l| l.role == "layer")
        {
            ImageLibraryRepresentation::SingleLayer
        } else {
            ImageLibraryRepresentation::Unknown
        };
        let image = ImageDescriptor {
            image_id: manifest.digest.clone(),
            digest: Some(manifest.digest.clone()),
            status: ImageStatus::Ready,
            source: ImageSource::LocalDirectory {
                path: provenance_ref.unwrap_or_else(|| format!("oci://{repository}")),
            },
            source_sha: None,
            size_bytes,
            alias: tag_names.first().cloned(),
            aliases: tag_names.clone(),
            created_at,
            updated_at: created_at,
            error: None,
            packaging: ImagePackaging::default(),
        };
        Ok(ImageLibraryEntry {
            image,
            repository,
            tags: tag_names,
            manifest_digest: Some(manifest.digest.clone()),
            media_type: Some(manifest.media_type.clone()),
            kind: Some(manifest.kind.as_str().to_string()),
            image_kind,
            mount_default,
            platform,
            representation,
            layers,
            closure,
            impact: Some(impact),
            origin_ref,
            source_digest,
            storage_mode: Some(storage_mode),
            remote_sources: (!remote_sources.is_empty()).then_some(remote_sources),
        })
    }

    /// Create or move one Tag with an expected-previous Compare-and-Set.
    pub async fn tag_set(
        &self,
        payload: &ImageTagSetPayload,
    ) -> std::result::Result<ImageTagUpdate, ImageError> {
        catalog_repository::validate_repository_name(&payload.repository)
            .map_err(|e| ImageError::Invalid(format!("invalid repository: {e:#}")))?;
        tag::validate_tag(&payload.tag)
            .map_err(|e| ImageError::Invalid(format!("invalid tag: {e:#}")))?;
        if !is_valid_image_digest(&payload.digest) {
            return Err(ImageError::Invalid(
                "a Tag target must be an immutable sha256 digest".to_string(),
            ));
        }
        if let Some(expected) = &payload.expected_digest {
            if !is_valid_image_digest(expected) {
                return Err(ImageError::Invalid(
                    "the expected previous Tag digest is not a sha256 digest".to_string(),
                ));
            }
        }
        let conn = self.db.connection();
        let target = reference::get_object(conn, &payload.digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog read failed: {e:#}")))?
            .ok_or_else(|| {
                ImageError::NotFound("the Tag target is not published in the catalog".to_string())
            })?;
        if !matches!(
            target.kind,
            ObjectKind::Manifest | ObjectKind::Index | ObjectKind::Composite
        ) {
            return Err(ImageError::Invalid(
                "a Tag may only name a Manifest, Index or Composite".to_string(),
            ));
        }
        let expectation = match &payload.expected_digest {
            Some(expected) => tag::TagExpectation::Exact(expected.clone()),
            None => tag::TagExpectation::Absent,
        };
        tag::set_tag(
            conn,
            &payload.repository,
            &payload.tag,
            &payload.digest,
            &expectation,
            now_i64(),
        )
        .await
        .map(|update| ImageTagUpdate {
            repository: update.repository,
            tag: update.tag,
            previous: update.previous,
            digest: update.digest,
        })
        .map_err(|error| {
            let message = format!("{error:#}");
            if message.contains("already exists") || message.contains("conflict") {
                ImageError::Conflict(message)
            } else {
                ImageError::Invalid(message)
            }
        })
    }

    /// Remove one Tag only when it still resolves to the expected digest.
    ///
    /// Removal is a logical unlink: it never deletes CAS bytes, moves a running
    /// consumer or evicts Agent cache. Known references require explicit
    /// confirmation; unobservable impact fails closed.
    pub async fn tag_remove(
        &self,
        payload: &ImageTagRemovePayload,
    ) -> std::result::Result<ImageReferenceImpact, ImageError> {
        catalog_repository::validate_repository_name(&payload.repository)
            .map_err(|e| ImageError::Invalid(format!("invalid repository: {e:#}")))?;
        tag::validate_tag(&payload.tag)
            .map_err(|e| ImageError::Invalid(format!("invalid tag: {e:#}")))?;
        if !is_valid_image_digest(&payload.expected_digest) {
            return Err(ImageError::Invalid(
                "the expected Tag digest is not a sha256 digest".to_string(),
            ));
        }
        let conn = self.db.connection();
        let current = tag::get_tag(conn, &payload.repository, &payload.tag)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog read failed: {e:#}")))?
            .ok_or_else(|| ImageError::NotFound("Tag not found".to_string()))?;
        if current != payload.expected_digest {
            return Err(ImageError::Conflict(format!(
                "tag conflict for {}:{}: expected {}, found {current}",
                payload.repository, payload.tag, payload.expected_digest
            )));
        }
        let manifest = reference::get_object(conn, &current)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog read failed: {e:#}")))?
            .ok_or_else(|| {
                ImageError::NotFound("the Tag target is not published in the catalog".to_string())
            })?;
        if !matches!(
            manifest.kind,
            ObjectKind::Manifest | ObjectKind::Index | ObjectKind::Composite
        ) {
            return Err(ImageError::Invalid(
                "a Tag may only name a Manifest, Index or Composite".to_string(),
            ));
        }
        let impact = self.tag_impact_for_manifest(&manifest, None).await?;
        if impact.unknown {
            return Err(ImageError::ImpactUnknown(
                "reference impact is not observable; refusing to unlink".to_string(),
            ));
        }
        if impact.requires_confirmation() && !payload.accept_reference_impact {
            return Err(ImageError::ImpactRequired(
                "Tag removal has references; review and confirm the reference impact".to_string(),
            ));
        }
        let removed = tag::delete_tag_if_matches(
            conn,
            &payload.repository,
            &payload.tag,
            &payload.expected_digest,
        )
        .await
        .map_err(|e| ImageError::Unavailable(format!("catalog write failed: {e:#}")))?;
        if !removed {
            return Err(ImageError::Conflict(
                "the Tag changed during removal".to_string(),
            ));
        }
        Ok(impact)
    }

    /// Known reference impact for one repository Tag.
    pub async fn tag_impact(
        &self,
        repository: &str,
        tag: &str,
    ) -> std::result::Result<ImageReferenceImpact, ImageError> {
        catalog_repository::validate_repository_name(repository)
            .map_err(|e| ImageError::Invalid(format!("invalid repository: {e:#}")))?;
        tag::validate_tag(tag).map_err(|e| ImageError::Invalid(format!("invalid tag: {e:#}")))?;
        let conn = self.db.connection();
        let digest = tag::get_tag(conn, repository, tag)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog read failed: {e:#}")))?
            .ok_or_else(|| ImageError::NotFound("Tag not found".to_string()))?;
        let manifest = reference::get_object(conn, &digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog read failed: {e:#}")))?
            .ok_or_else(|| {
                ImageError::NotFound("the Tag target is not published in the catalog".to_string())
            })?;
        self.tag_impact_for_manifest(&manifest, Some((repository, tag)))
            .await
    }

    /// The digest a Tag currently resolves to, for conflict readback.
    pub async fn tag_current(&self, repository: &str, tag: &str) -> Option<String> {
        tag::get_tag(self.db.connection(), repository, tag)
            .await
            .ok()
            .flatten()
    }

    async fn library_entry(
        &self,
        row: &ImageRow,
        aliases: Vec<String>,
    ) -> std::result::Result<ImageLibraryEntry, ImageError> {
        let image = self.descriptor(row, None, aliases)?;
        let mut entry = ImageLibraryEntry {
            image,
            repository: String::new(),
            tags: Vec::new(),
            manifest_digest: None,
            media_type: None,
            kind: None,
            image_kind: None,
            mount_default: None,
            platform: None,
            representation: ImageLibraryRepresentation::Unknown,
            layers: Vec::new(),
            closure: Vec::new(),
            impact: None,
            origin_ref: None,
            source_digest: None,
            storage_mode: None,
            remote_sources: None,
        };
        let Some(digest) = row.digest.as_deref() else {
            return Ok(entry);
        };
        let conn = self.db.connection();
        let manifests = reference::manifest_ancestors(conn, digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog identity read failed: {e:#}")))?;
        let Some(manifest) = manifests.first() else {
            return Ok(entry);
        };
        entry.manifest_digest = Some(manifest.digest.clone());
        entry.media_type = Some(manifest.media_type.clone());
        entry.kind = Some(manifest.kind.as_str().to_string());
        let remote_records =
            nession_erofs::catalog::remote_source::list_remote_sources(conn, &manifest.digest)
                .await
                .unwrap_or_default();
        if let Some(first) = remote_records.first() {
            entry.origin_ref = Some(first.origin_ref.clone());
            entry.source_digest = Some(first.source_digest.clone());
        } else if let Some(prov) = self.pull_manager.provenance_for(&manifest.digest) {
            entry.origin_ref = Some(prov.origin_ref);
            entry.source_digest = Some(prov.source_digest);
        }
        let remote_sources_vec: Vec<
            nession_protocol::contracts::session::v1::ImageDistributionSource,
        > = remote_records
            .iter()
            .filter(|r| r.auth_mode == "anonymous")
            .map(|r| {
                nession_protocol::contracts::session::v1::ImageDistributionSource {
                    kind: nession_protocol::contracts::session::v1::ImageDistributionSourceKind::OciRegistry,
                    origin: Some(r.origin.clone()),
                    repository: r.repository.clone(),
                    auth_mode: nession_protocol::contracts::session::v1::ImageDistributionAuthMode::Anonymous,
                    redirect_hosts: r.redirect_hosts.clone(),
                }
            })
            .collect();
        entry.remote_sources = (!remote_sources_vec.is_empty()).then_some(remote_sources_vec);
        let tags = reference::tags_for_manifest(conn, &manifest.digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog tag read failed: {e:#}")))?;
        entry.repository = tags
            .first()
            .map(|(repository, _)| repository.clone())
            .unwrap_or_else(|| DEFAULT_CATALOG_REPOSITORY.to_string());
        entry.tags = tags.iter().map(|(_, tag)| tag.clone()).collect();
        if let Ok(edges) = reference::references_of(conn, &manifest.digest).await {
            let layer_cached = edges
                .iter()
                .find(|(_, role)| role == "layer")
                .is_some_and(|(obj, _)| self.blobs.contains(&obj.digest).unwrap_or(false));
            entry.storage_mode = Some(
                if !layer_cached && entry.remote_sources.as_ref().is_some_and(|s| !s.is_empty()) {
                    nession_protocol::contracts::image::v1::ImagePullStorageMode::ReferenceOnly
                } else {
                    nession_protocol::contracts::image::v1::ImagePullStorageMode::CacheOnServer
                },
            );
            entry.layers = edges
                .into_iter()
                .map(|(object, role)| ImageLibraryLayer {
                    digest: object.digest,
                    media_type: object.media_type,
                    size_bytes: object.size_bytes,
                    role,
                })
                .collect();
        }
        entry.closure = reference::reachable_erofs_digests(conn, &manifest.digest)
            .await
            .unwrap_or_default();
        entry.platform = self.manifest_platform(manifest).await.ok().flatten();
        if manifest.kind == ObjectKind::Manifest {
            // Advisory role and default target come from the Manifest's
            // `io.nession.*` annotations. They are projections, never
            // authorization: a missing or unreadable Manifest leaves both
            // unknown and the picker fails closed on its own rules (#3793).
            if let Ok(inspection) =
                nession_erofs::image::inspect_manifest(&self.blobs, &manifest.digest)
            {
                entry.image_kind = inspection.usage.kind.map(|kind| kind.as_str().to_string());
                entry.mount_default = inspection.usage.mount_default;
            }
        }
        entry.representation = library_representation(row, manifest);
        entry.impact = Some(match self.tag_impact_for_manifest(manifest, None).await {
            Ok(mut impact) => {
                // The Library row already lists every Tag; "other tags" is a
                // relative fact for one Tag operation, not a row fact.
                impact.other_tags.clear();
                impact
            }
            Err(_) => ImageReferenceImpact {
                manifest_digest: manifest.digest.clone(),
                unknown: true,
                ..ImageReferenceImpact::default()
            },
        });
        Ok(entry)
    }

    /// The manifest platform, read from the CAS Config blob it names.
    async fn manifest_platform(
        &self,
        manifest: &StoredObject,
    ) -> std::result::Result<Option<String>, ImageError> {
        if manifest.kind != ObjectKind::Manifest {
            return Ok(None);
        }
        let conn = self.db.connection();
        let edges = reference::references_of(conn, &manifest.digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog read failed: {e:#}")))?;
        let Some((config, _)) = edges.iter().find(|(_, role)| role == "config") else {
            return Ok(None);
        };
        let bytes = self
            .blobs
            .read(&config.digest)
            .map_err(|e| ImageError::Unavailable(format!("config blob read failed: {e:#}")))?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| ImageError::Unavailable(format!("config blob is not JSON: {e:#}")))?;
        let os = value.get("os").and_then(serde_json::Value::as_str);
        let architecture = value
            .get("architecture")
            .and_then(serde_json::Value::as_str);
        Ok(os
            .zip(architecture)
            .map(|(os, arch)| format!("{os}/{arch}")))
    }

    /// Known reference impact for one immutable revision.
    async fn tag_impact_for_manifest(
        &self,
        manifest: &StoredObject,
        exclude_tag: Option<(&str, &str)>,
    ) -> std::result::Result<ImageReferenceImpact, ImageError> {
        let conn = self.db.connection();
        let now = now_i64();
        let counts = reference::pin_counts(conn, &manifest.digest, now)
            .await
            .map_err(|e| ImageError::ImpactUnknown(format!("pin read failed: {e:#}")))?;
        let tags = reference::tags_for_manifest(conn, &manifest.digest)
            .await
            .map_err(|e| ImageError::ImpactUnknown(format!("tag read failed: {e:#}")))?;
        let other_tags = tags
            .iter()
            .filter(|(repository, tag)| {
                exclude_tag.is_none_or(|(excluded_repository, excluded_tag)| {
                    !(repository == excluded_repository && tag == excluded_tag)
                })
            })
            .map(|(_, tag)| tag.clone())
            .collect();
        let leases = self
            .db
            .active_image_lease_count(&manifest.digest, now)
            .await
            .map_err(|e| ImageError::ImpactUnknown(format!("lease read failed: {e:#}")))?;
        let parents = reference::parents_of(conn, &manifest.digest)
            .await
            .map_err(|e| ImageError::ImpactUnknown(format!("reference read failed: {e:#}")))?;
        let mut compose_references = 0u64;
        for parent in parents {
            if let Some(object) = reference::get_object(conn, &parent)
                .await
                .map_err(|e| ImageError::ImpactUnknown(format!("catalog read failed: {e:#}")))?
            {
                if matches!(object.kind, ObjectKind::Composite | ObjectKind::Index) {
                    compose_references += 1;
                }
            }
        }
        Ok(ImageReferenceImpact {
            manifest_digest: manifest.digest.clone(),
            project_pins: counts.project,
            session_pins: counts.session,
            other_tags,
            leases: counts.leases() + leases,
            compose_references,
            unknown: false,
        })
    }

    async fn repository_legacy_digests(
        &self,
        repository: &str,
    ) -> std::result::Result<HashSet<String>, ImageError> {
        catalog_repository::validate_repository_name(repository)
            .map_err(|e| ImageError::Invalid(format!("invalid repository: {e:#}")))?;
        let conn = self.db.connection();
        let manifests = reference::repository_manifest_digests(conn, repository)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog tag read failed: {e:#}")))?;
        let mut digests = HashSet::new();
        for manifest in manifests {
            for digest in reference::reachable_erofs_digests(conn, &manifest)
                .await
                .map_err(|e| {
                    ImageError::Unavailable(format!("catalog closure read failed: {e:#}"))
                })?
            {
                digests.insert(digest);
            }
        }
        Ok(digests)
    }

    /// Resolve one Project's referenced digest to its authorized blob route.
    ///
    /// The Project-reference rule still decides whether this Project may name
    /// the digest; authorization to read the bytes is the Server Token on the
    /// blob route (#3440).
    pub async fn grant_access(
        &self,
        project_id: &str,
        digest: &str,
    ) -> std::result::Result<ImageAccessGrant, ImageError> {
        self.resolve_access_grant(GrantConsumer::Project(project_id), digest, true, false)
            .await
    }

    /// Resolve a Server-resolved Managed Session artifact (#3062).
    ///
    /// Managed creation is orchestrated by the Server: the Project pins the
    /// source image and the request pins the Base Runtime/toolchain artifacts,
    /// so the Server resolves every one of them for the Session.
    pub async fn grant_managed_access(
        &self,
        project_id: &str,
        digest: &str,
    ) -> std::result::Result<ImageAccessGrant, ImageError> {
        self.resolve_access_grant(GrantConsumer::Project(project_id), digest, false, false)
            .await
    }

    /// Resolve a digest the Session's Managed context already named. Knowing a
    /// digest or another Session's identity is not scope.
    pub async fn grant_session_access(
        &self,
        session_id: &str,
        digest: &str,
    ) -> std::result::Result<ImageAccessGrant, ImageError> {
        self.resolve_access_grant(GrantConsumer::Session(session_id), digest, false, true)
            .await
    }

    /// Resolve an explicit Sandbox composition image for one Session.
    ///
    /// The caller has already resolved the authenticated Session and Agent;
    /// the scope is still `(session_id, digest)` so one consumer's route
    /// cannot be claimed by another.
    pub async fn grant_sandbox_access(
        &self,
        session_id: &str,
        digest: &str,
    ) -> std::result::Result<ImageAccessGrant, ImageError> {
        self.resolve_access_grant(GrantConsumer::Session(session_id), digest, false, false)
            .await
    }

    async fn resolve_access_grant(
        &self,
        consumer: GrantConsumer<'_>,
        digest: &str,
        require_project_reference: bool,
        require_session_membership: bool,
    ) -> std::result::Result<ImageAccessGrant, ImageError> {
        let (project_id, session_id) = match consumer {
            GrantConsumer::Project(project_id) => {
                if !is_valid_project_id(project_id) {
                    return Err(ImageError::Invalid(
                        "project_id is not a valid Project identity".to_string(),
                    ));
                }
                (Some(project_id.to_string()), None)
            }
            GrantConsumer::Session(session_id) => {
                if session_id.is_empty() {
                    return Err(ImageError::Invalid(
                        "session_id must not be empty".to_string(),
                    ));
                }
                (None, Some(session_id.to_string()))
            }
        };
        let digest = normalize_image_digest(digest)?;
        let row = self
            .db
            .get_image_by_digest(&digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("image read failed: {e:#}")))?
            .ok_or_else(|| ImageError::NotFound("image not found".to_string()))?;
        if row.status != ImageStatus::Ready.as_str() {
            return Err(ImageError::Forbidden(
                "image bytes are not ready".to_string(),
            ));
        }
        if require_project_reference {
            let Some(project_id) = project_id.as_deref() else {
                return Err(ImageError::Invalid(
                    "a Project reference requires project_id".to_string(),
                ));
            };
            let referenced = self
                .db
                .project_references_image(project_id, &digest)
                .await
                .map_err(|e| {
                    ImageError::Unavailable(format!("image authorization failed: {e:#}"))
                })?;
            if !referenced {
                return Err(ImageError::Forbidden(
                    "Project does not reference this image".to_string(),
                ));
            }
        }
        if require_session_membership {
            let Some(session_id) = session_id.as_deref() else {
                return Err(ImageError::Invalid(
                    "a Session reference requires session_id".to_string(),
                ));
            };
            let context = self
                .db
                .get_session_managed_context(session_id)
                .await
                .map_err(|e| ImageError::Unavailable(format!("image authorization failed: {e:#}")))?
                .filter(|context| context.status == "ready")
                .ok_or_else(|| {
                    ImageError::Forbidden("Session has no ready managed image context".to_string())
                })?;
            let allowed = std::iter::once(context.base_digest.as_str())
                .chain(std::iter::once(context.workspace_digest.as_str()))
                .chain(
                    context
                        .toolchains
                        .iter()
                        .map(|toolchain| toolchain.digest.as_str()),
                )
                .any(|allowed| allowed == digest);
            if !allowed {
                return Err(ImageError::Forbidden(
                    "Session does not reference this image".to_string(),
                ));
            }
        }
        Ok(ImageAccessGrant {
            path: format!("{IMAGE_BLOB_PATH_PREFIX}{digest}"),
        })
    }

    /// Resolve one Project's image reference to a pinned Manifest identity.
    ///
    /// The Project must reach the catalog root through the descriptor graph,
    /// so a caller cannot resolve an arbitrary Tag/digest it merely knows.
    /// A legacy digest with no catalog identity keeps the accepted
    /// digest-addressed route.
    pub async fn resolve_project_image(
        &self,
        project_id: &str,
        repository: Option<&str>,
        reference: &str,
        platform: Option<&Platform>,
    ) -> std::result::Result<ImageResolution, ImageError> {
        self.resolve_image_for(
            GrantConsumer::Project(project_id),
            None,
            repository,
            reference,
            platform,
            true,
            false,
        )
        .await
    }

    /// Resolve and authorize one Managed create's Base/Toolchain/workspace
    /// artifact, recording a Session pin on the resolved Manifest.
    ///
    /// Project authorization is the accepted Managed-create rule (the Project
    /// owns the artifact); the Session pin protects the resolved closure from
    /// catalog GC while the Session exists.
    pub async fn resolve_managed_image(
        &self,
        project_id: &str,
        session_id: &str,
        reference: &str,
        platform: Option<&Platform>,
    ) -> std::result::Result<ImageResolution, ImageError> {
        self.resolve_image_for(
            GrantConsumer::Project(project_id),
            Some(session_id),
            None,
            reference,
            platform,
            false,
            false,
        )
        .await
    }

    /// Resolve an image for a Session whose Managed context already names it.
    ///
    /// Knowing a digest or another Session's identity is not scope: the
    /// resolved closure must contain a digest this Session's context recorded.
    pub async fn resolve_session_image(
        &self,
        session_id: &str,
        repository: Option<&str>,
        reference: &str,
        platform: Option<&Platform>,
    ) -> std::result::Result<ImageResolution, ImageError> {
        self.resolve_image_for(
            GrantConsumer::Session(session_id),
            Some(session_id),
            repository,
            reference,
            platform,
            false,
            true,
        )
        .await
    }

    /// Resolve an explicit Sandbox composition image for one Session.
    ///
    /// The caller has already resolved the authenticated Session and Agent;
    /// the scope is still `(session_id, digest)` so one consumer's grant
    /// cannot be claimed by another.
    pub async fn resolve_sandbox_image(
        &self,
        session_id: &str,
        reference: &str,
        platform: Option<&Platform>,
    ) -> std::result::Result<ImageResolution, ImageError> {
        self.resolve_image_for(
            GrantConsumer::Session(session_id),
            Some(session_id),
            None,
            reference,
            platform,
            false,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_image_for(
        &self,
        consumer: GrantConsumer<'_>,
        pin_session: Option<&str>,
        repository: Option<&str>,
        reference: &str,
        platform: Option<&Platform>,
        require_project_reference: bool,
        require_session_membership: bool,
    ) -> std::result::Result<ImageResolution, ImageError> {
        match &consumer {
            GrantConsumer::Project(project_id) => {
                if !is_valid_project_id(project_id) {
                    return Err(ImageError::Invalid(
                        "project_id is not a valid Project identity".to_string(),
                    ));
                }
            }
            GrantConsumer::Session(session_id) => {
                if session_id.is_empty() {
                    return Err(ImageError::Invalid(
                        "session_id must not be empty".to_string(),
                    ));
                }
            }
        }
        let conn = self.db.connection();
        let root = match nession_erofs::image::resolve_root(conn, repository, reference).await {
            Ok(root) => root,
            Err(root_error) => {
                // A ready legacy image row has no catalog identity. Its
                // accepted digest-addressed path stays available.
                return match self
                    .legacy_image_resolution(
                        &consumer,
                        reference,
                        pin_session,
                        require_session_membership,
                    )
                    .await
                {
                    Ok(Some(resolution)) => Ok(resolution),
                    Ok(None) => Err(ImageError::Invalid(format!("{root_error:#}"))),
                    Err(error) => Err(error),
                };
            }
        };

        // Authorization is proven from catalog metadata before any blob read.
        let reachable =
            nession_erofs::catalog::reference::reachable(conn, std::slice::from_ref(&root.digest))
                .await
                .map_err(|error| {
                    ImageError::Unavailable(format!("image authorization failed: {error:#}"))
                })?;
        match &consumer {
            GrantConsumer::Project(project_id) => {
                if require_project_reference {
                    let project = self
                        .db
                        .get_project(project_id)
                        .await
                        .map_err(|error| {
                            ImageError::Unavailable(format!(
                                "image authorization failed: {error:#}"
                            ))
                        })?
                        .ok_or_else(|| ImageError::NotFound("Project not found".to_string()))?;
                    let referenced = project
                        .image_digest
                        .as_deref()
                        .is_some_and(|digest| reachable.contains(digest));
                    if !referenced {
                        return Err(ImageError::Forbidden(
                            "Project does not reference this image".to_string(),
                        ));
                    }
                }
            }
            GrantConsumer::Session(session_id) => {
                if require_session_membership {
                    let context = self
                        .db
                        .get_session_managed_context(session_id)
                        .await
                        .map_err(|error| {
                            ImageError::Unavailable(format!(
                                "image authorization failed: {error:#}"
                            ))
                        })?
                        .filter(|context| context.status == "ready")
                        .ok_or_else(|| {
                            ImageError::Forbidden(
                                "Session has no ready managed image context".to_string(),
                            )
                        })?;
                    let allowed = std::iter::once(context.base_digest.as_str())
                        .chain(std::iter::once(context.workspace_digest.as_str()))
                        .chain(
                            context
                                .toolchains
                                .iter()
                                .map(|toolchain| toolchain.digest.as_str()),
                        )
                        .any(|digest| reachable.contains(digest));
                    if !allowed {
                        return Err(ImageError::Forbidden(
                            "Session does not reference this image".to_string(),
                        ));
                    }
                }
            }
        }

        let Some(platform) = platform else {
            // An Agent without an advertised platform can still consume the
            // accepted digest-addressed EROFS row; it cannot prove a Manifest
            // platform match, so a catalog-only image fails closed.
            if let Some(resolution) = self
                .legacy_image_resolution(
                    &consumer,
                    reference,
                    pin_session,
                    require_session_membership,
                )
                .await?
            {
                return Ok(resolution);
            }
            return Err(ImageError::Invalid(
                "the Agent did not advertise os/architecture; a Manifest identity cannot be selected"
                    .to_string(),
            ));
        };
        let target = nession_erofs::image::resolve_root_for_platform(
            conn,
            self.blob_store(),
            &root,
            platform,
        )
        .await
        .map_err(|error| ImageError::Invalid(format!("{error:#}")))?;
        let manifest_object =
            nession_erofs::catalog::reference::get_object(conn, &target.manifest_digest)
                .await
                .map_err(|error| ImageError::Unavailable(format!("image read failed: {error:#}")))?
                .ok_or_else(|| {
                    ImageError::Unavailable(
                        "resolved Manifest disappeared from the catalog".to_string(),
                    )
                })?;
        // #4250 cutover: a Manifest reachable from a repository's Tags is served
        // through the standard OCI `/v2/` Registry; the grant and every object
        // route are repository-scoped. An untagged build or digest-only legacy row
        // has no such repository and keeps the bounded compatibility route. The
        // repository is derived from the same Tag roots/descriptor edges as the
        // Registry's reachability fence, so this grants no access `/v2/` denies.
        let v2_repository = nession_erofs::catalog::reference::v2_repository_for_manifest(
            conn,
            &target.manifest_digest,
        )
        .await
        .map_err(|error| {
            ImageError::Unavailable(format!("image repository resolution failed: {error:#}"))
        })?;
        // #5845: build ordered, credential-free distribution sources from
        // actual verified locations (never emit `server_registry` when the
        // EROFS layer is not cached on Server CAS).
        let mut sources = Vec::new();
        if target.layer_cached_locally {
            if let Some(ref repo) = v2_repository {
                sources.push(
                    nession_protocol::contracts::session::v1::ImageDistributionSource {
                        kind: nession_protocol::contracts::session::v1::ImageDistributionSourceKind::ServerRegistry,
                        origin: None,
                        repository: repo.clone(),
                        auth_mode: nession_protocol::contracts::session::v1::ImageDistributionAuthMode::ServerToken,
                        redirect_hosts: Vec::new(),
                    },
                );
            }
        }
        for remote in &target.remote_sources {
            if remote.auth_mode == "anonymous" {
                sources.push(
                    nession_protocol::contracts::session::v1::ImageDistributionSource {
                        kind: nession_protocol::contracts::session::v1::ImageDistributionSourceKind::OciRegistry,
                        origin: Some(remote.origin.clone()),
                        repository: remote.repository.clone(),
                        auth_mode: nession_protocol::contracts::session::v1::ImageDistributionAuthMode::Anonymous,
                        redirect_hosts: remote.redirect_hosts.clone(),
                    },
                );
            }
        }
        if !target.layer_cached_locally && sources.is_empty() {
            return Err(ImageError::Unavailable(format!(
                "image {} is neither cached on Server CAS nor backed by any verified allowed remote OCI registry source",
                target.manifest_digest
            )));
        }
        let primary_route_repo = if target.layer_cached_locally {
            v2_repository.as_deref()
        } else {
            sources.first().map(|s| s.repository.as_str())
        };
        let object_route = |digest: &str, media_type: &str| -> String {
            match primary_route_repo {
                Some(repository) if media_type == nession_erofs::oci::MEDIA_TYPE_MANIFEST => {
                    format!("/v2/{repository}/manifests/{digest}")
                }
                Some(repository) => format!("/v2/{repository}/blobs/{digest}"),
                None => format!("{IMAGE_BLOB_PATH_PREFIX}{digest}"),
            }
        };
        let manifest_path = object_route(&target.manifest_digest, &manifest_object.media_type);
        let mut objects = vec![
            ImageObjectAccess {
                digest: target.manifest_digest.clone(),
                media_type: manifest_object.media_type,
                size_bytes: manifest_object.size_bytes,
                path: manifest_path,
            },
            ImageObjectAccess {
                digest: target.config_digest.clone(),
                media_type: target.manifest.config.media_type.clone(),
                size_bytes: target.manifest.config.size,
                path: object_route(&target.config_digest, &target.manifest.config.media_type),
            },
        ];
        match &target.composite {
            Some(composite) => {
                let mut descriptors = vec![composite.descriptor_object.clone()];
                descriptors.push(composite.metadata.clone());
                descriptors.extend(composite.devices.iter().cloned());
                for descriptor in descriptors {
                    let object =
                        nession_erofs::catalog::reference::get_object(conn, &descriptor.digest)
                            .await
                            .map_err(|error| {
                                ImageError::Unavailable(format!("image read failed: {error:#}"))
                            })?
                            .ok_or_else(|| {
                                ImageError::Unavailable(format!(
                                    "resolved Composite object {} disappeared from the catalog",
                                    descriptor.digest
                                ))
                            })?;
                    let path = object_route(&descriptor.digest, &object.media_type);
                    objects.push(ImageObjectAccess {
                        digest: descriptor.digest.clone(),
                        media_type: object.media_type,
                        size_bytes: object.size_bytes,
                        path,
                    });
                }
            }
            None => objects.push(ImageObjectAccess {
                digest: target.layer.digest.clone(),
                media_type: target.layer.media_type.clone(),
                size_bytes: target.layer.size,
                path: object_route(&target.layer.digest, &target.layer.media_type),
            }),
        }
        if let Some(session_id) = pin_session {
            nession_erofs::catalog::pin::pin(
                conn,
                nession_erofs::catalog::pin::ConsumerKind::Session,
                session_id,
                &target.manifest_digest,
                now_i64(),
                None,
            )
            .await
            .map_err(|error| ImageError::Unavailable(format!("image pin failed: {error:#}")))?;
        }
        Ok(ImageResolution::Manifest(ResolvedManifestAccess {
            manifest_digest: target.manifest_digest,
            config_digest: target.config_digest,
            layer_digest: target.layer.digest,
            objects,
            sources,
        }))
    }

    /// The accepted legacy digest-addressed path for a ready image row.
    async fn legacy_image_resolution(
        &self,
        consumer: &GrantConsumer<'_>,
        reference: &str,
        pin_session: Option<&str>,
        require_session_membership: bool,
    ) -> std::result::Result<Option<ImageResolution>, ImageError> {
        if !is_valid_image_digest(reference) {
            return Ok(None);
        }
        // A catalog object that is not a raw EROFS blob is an image identity
        // (Manifest/Index/Composite), not a legacy digest-addressed payload.
        if let Some(object) =
            nession_erofs::catalog::reference::get_object(self.db.connection(), reference)
                .await
                .map_err(|error| ImageError::Unavailable(format!("image read failed: {error:#}")))?
        {
            if object.kind != nession_erofs::catalog::reference::ObjectKind::Erofs {
                return Ok(None);
            }
        }
        let Some(row) = self
            .db
            .get_image_by_digest(reference)
            .await
            .map_err(|error| ImageError::Unavailable(format!("image read failed: {error:#}")))?
        else {
            return Ok(None);
        };
        if row.status != ImageStatus::Ready.as_str() {
            return Err(ImageError::Invalid(format!(
                "image {reference} is not ready"
            )));
        }
        match consumer {
            GrantConsumer::Project(project_id) => {
                if !is_valid_project_id(project_id) {
                    return Err(ImageError::Invalid(
                        "project_id is not a valid Project identity".to_string(),
                    ));
                }
            }
            GrantConsumer::Session(session_id) => {
                if session_id.is_empty() {
                    return Err(ImageError::Invalid(
                        "session_id must not be empty".to_string(),
                    ));
                }
                if require_session_membership {
                    let context = self
                        .db
                        .get_session_managed_context(session_id)
                        .await
                        .map_err(|error| {
                            ImageError::Unavailable(format!(
                                "image authorization failed: {error:#}"
                            ))
                        })?
                        .ok_or_else(|| {
                            ImageError::Forbidden(
                                "Session has no managed image context".to_string(),
                            )
                        })?;
                    let allowed = std::iter::once(context.base_digest.as_str())
                        .chain(std::iter::once(context.workspace_digest.as_str()))
                        .chain(
                            context
                                .toolchains
                                .iter()
                                .map(|toolchain| toolchain.digest.as_str()),
                        )
                        .any(|digest| digest == reference);
                    if !allowed {
                        return Err(ImageError::Forbidden(
                            "Session does not reference this image".to_string(),
                        ));
                    }
                }
            }
        }
        if let Some(session_id) = pin_session {
            nession_erofs::catalog::pin::pin(
                self.db.connection(),
                nession_erofs::catalog::pin::ConsumerKind::Session,
                session_id,
                reference,
                now_i64(),
                None,
            )
            .await
            .map_err(|error| ImageError::Unavailable(format!("image pin failed: {error:#}")))?;
        }
        Ok(Some(ImageResolution::Legacy(ImageAccessGrant {
            path: format!("{IMAGE_BLOB_PATH_PREFIX}{reference}"),
        })))
    }

    /// Whether a digest is ready and its bytes verify.
    ///
    /// A ready legacy Image Manager row is the accepted #3022 shape. Catalog
    /// objects (Index/Manifest/Config/EROFS) are served from the same verified
    /// CAS once their catalog row's size and digest are proven (#3499); this is
    /// what lets the Agent fetch the resolved Manifest's reachable objects.
    pub async fn ready_blob(&self, digest: &str) -> std::result::Result<u64, ImageError> {
        let digest = normalize_image_digest(digest)?;
        let ready_image = self
            .db
            .get_image_by_digest(&digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("image read failed: {e:#}")))?
            .is_some_and(|row| row.status == ImageStatus::Ready.as_str());
        if ready_image {
            self.blobs.verify(&digest).map_err(|e| {
                ImageError::Unavailable(format!("image bytes are not readable: {e:#}"))
            })?;
            return self.blobs.size(&digest).map_err(|e| {
                ImageError::Unavailable(format!("image bytes are not readable: {e:#}"))
            });
        }
        let object = nession_erofs::catalog::reference::get_object(self.db.connection(), &digest)
            .await
            .map_err(|e| ImageError::Unavailable(format!("catalog read failed: {e:#}")))?;
        let Some(object) = object else {
            return Err(ImageError::NotFound("image not found".to_string()));
        };
        self.blobs
            .verify_named_size(&digest, object.size_bytes)
            .map_err(|e| ImageError::Unavailable(format!("image bytes are not readable: {e:#}")))?;
        Ok(object.size_bytes)
    }

    pub fn open_blob(&self, digest: &str) -> Result<std::fs::File> {
        self.blobs.open(digest)
    }

    /// Hold an in-process transfer guard. GC skips a digest with a live guard.
    pub fn begin_transfer(&self, digest: &str) -> TransferGuard {
        if let Ok(mut transfers) = self.transfers.lock() {
            *transfers.entry(digest.to_string()).or_insert(0) += 1;
        }
        TransferGuard {
            digest: digest.to_string(),
            transfers: Arc::clone(&self.transfers),
        }
    }

    /// Remove unreferenced artifacts with the default per-sweep bounds.
    ///
    /// A failed or stale build row is removed; a ready row is removed only with
    /// its blob and only when no Project, alias, active lease or in-process
    /// transfer protects it.
    pub async fn gc(&self) -> Result<GcReport> {
        self.gc_bounded(GcLimits::default()).await
    }

    /// Remove at most `limits.max_candidates` candidates and at most
    /// `limits.max_deleted_bytes` of blob bytes in one sweep.
    ///
    /// The sweep owns no in-memory cursor: `deferred_by_limit` rows remain in
    /// the database and a follow-up call (or the next scheduled tick) selects
    /// them again. An interrupted sweep therefore resumes by re-querying, and a
    /// failed unlink leaves the row for the next attempt.
    pub async fn gc_bounded(&self, limits: GcLimits) -> Result<GcReport> {
        let now = now_i64();
        // A migrated EROFS Blob is still physical data for a catalog Manifest.
        // The legacy registry GC must never reclaim it while a Tag or live pin
        // reaches it through descriptor edges (#3496).
        let catalog_protected =
            nession_erofs::catalog::protected_digests(self.db.connection(), now)
                .await
                .unwrap_or_default();
        let _ = self.db.delete_expired_image_access_grants(now).await;
        let _ = self.db.delete_expired_image_leases(now).await;
        let candidates = self
            .db
            .gc_image_candidates(now, now.saturating_sub(3600))
            .await?;
        let mut report = GcReport {
            candidates: candidates.len() as u64,
            ..GcReport::default()
        };
        for (index, row) in candidates.into_iter().enumerate() {
            if index >= limits.max_candidates.max(1) {
                report.deferred_by_limit += 1;
                continue;
            }
            report.examined_images += 1;
            // A `building` row protected by a live durable build directory is
            // active work, not stale metadata. The build directory is the
            // execution authority, so its liveness protects the row even when
            // the row's own timestamp is older than the stale threshold.
            if row.status == ImageStatus::Building.as_str()
                && self
                    .builds
                    .as_ref()
                    .and_then(|store| store.active_build_for_image(&row.image_id))
                    .is_some()
            {
                report.skipped_active_builds += 1;
                continue;
            }
            if let Some(digest) = &row.digest {
                if catalog_protected.contains(digest) {
                    report.skipped_catalog_references += 1;
                    continue;
                }
                let active = self
                    .transfers
                    .lock()
                    .map(|transfers| transfers.get(digest).copied().unwrap_or(0))
                    .unwrap_or(0);
                if active > 0 {
                    report.skipped_active_transfers += 1;
                    continue;
                }
                if self.blobs.contains(digest).unwrap_or(false) {
                    let size = self.blobs.size(digest).unwrap_or(0);
                    if report.reclaimed_bytes.saturating_add(size) > limits.max_deleted_bytes {
                        report.deferred_by_limit += 1;
                        continue;
                    }
                    if let Ok(path) = self.blobs.path_for(digest) {
                        if std::fs::remove_file(&path).is_ok() {
                            report.removed_blobs += 1;
                            report.reclaimed_bytes += size;
                        }
                    }
                }
            }
            if self.db.delete_image_row(&row.image_id).await? {
                report.removed_images += 1;
            }
        }
        Ok(report)
    }

    /// Measure persisted image metadata and blob usage (#3180 SC-05).
    pub async fn diagnostics(&self) -> Result<ImageStorageDiagnostics> {
        let counts = self.db.image_status_counts().await?;
        let usage = self.blobs.usage()?;
        Ok(ImageStorageDiagnostics {
            blob_dir: self.blobs.root().to_path_buf(),
            ready_images: counts.ready,
            failed_images: counts.failed,
            building_images: counts.building,
            blobs: usage.blobs,
            blob_bytes: usage.blob_bytes,
            temp_files: usage.temp_files,
            temp_bytes: usage.temp_bytes,
        })
    }

    pub fn blob_store(&self) -> &FsBlobStore {
        &self.blobs
    }

    /// The Server's own catalog connection (#4090).
    ///
    /// The mountable `/v2/` Registry service reads reachability and publishes
    /// pushed objects through this same connection; it never opens a second
    /// database. Cloned cheaply because `sea_orm::DatabaseConnection` is an
    /// `Arc`-backed pool handle.
    pub fn connection(&self) -> sea_orm::DatabaseConnection {
        self.db.connection().clone()
    }

    fn descriptor(
        &self,
        row: &ImageRow,
        alias: Option<String>,
        aliases: Vec<String>,
    ) -> std::result::Result<ImageDescriptor, ImageError> {
        let source: ImageSource = serde_json::from_str(&row.source_json).map_err(|e| {
            ImageError::Unavailable(format!("stored image source is unreadable: {e}"))
        })?;
        let packaging: ImagePackaging = serde_json::from_str(&row.packaging_json).map_err(|e| {
            ImageError::Unavailable(format!("stored image packaging is unreadable: {e}"))
        })?;
        let status = ImageStatus::parse(&row.status).ok_or_else(|| {
            ImageError::Unavailable(format!("stored image status is unknown: {}", row.status))
        })?;
        Ok(ImageDescriptor {
            image_id: row.image_id.clone(),
            digest: row.digest.clone(),
            size_bytes: row.size_bytes,
            source,
            source_sha: row.source_sha.clone(),
            packaging,
            status,
            error: row.error.clone(),
            alias,
            aliases,
            created_at: u64::try_from(row.created_at).unwrap_or(0),
            updated_at: u64::try_from(row.updated_at).unwrap_or(0),
        })
    }

    /// Resolve a descriptor and the aliases that currently name its digest.
    async fn descriptor_with_aliases(
        &self,
        row: &ImageRow,
        alias: Option<String>,
    ) -> std::result::Result<ImageDescriptor, ImageError> {
        let aliases = match row.digest.as_ref() {
            Some(digest) => self
                .db
                .aliases_for_digest(digest)
                .await
                .map_err(|e| ImageError::Unavailable(format!("image read failed: {e:#}")))?,
            None => Vec::new(),
        };
        self.descriptor(row, alias, aliases)
    }
}

/// The furthest trustworthy resume point for a durable build record.
fn resume_decision(
    store: &BuildStore,
    state: &BuildState,
) -> std::result::Result<(ResumePoint, Option<nession_erofs::SnapshotCheckpoint>), String> {
    let normalized = normalize_image_source(&state.source).map_err(|error| error.message())?;
    let identity = match &normalized {
        NormalizedImageSource::GitHub {
            repository_url,
            reference,
            requested_sha,
        } => SnapshotSource::GitHub {
            repository_url: repository_url.clone(),
            reference: reference.clone(),
            requested_sha: requested_sha.clone(),
        },
        NormalizedImageSource::LocalDirectory { path } => {
            SnapshotSource::LocalDirectory { path: path.clone() }
        }
        NormalizedImageSource::Compose { .. } => {
            let Some(compose) = &state.compose else {
                return Err("compose build has no pinned source identities".to_string());
            };
            SnapshotSource::Compose {
                sources: compose
                    .sources
                    .iter()
                    .map(|source| nession_erofs::ComposeSnapshotSource {
                        repository: source.repository.clone(),
                        reference: source.reference.clone(),
                        manifest_digest: source.manifest_digest.clone(),
                        layer_digest: source.layer_digest.clone(),
                        destination: source.destination.clone(),
                    })
                    .collect(),
            }
        }
    };
    let packaging = ErofsPackaging {
        compression: state.packaging.compression.clone(),
        block_size: state.packaging.block_size,
        fixed_timestamp: state.packaging.fixed_timestamp,
        fixed_uuid: state.packaging.fixed_uuid.clone(),
    };
    let build_dir = store.build_dir(&state.build_id);
    match verify_snapshot(&build_dir, &identity, &packaging) {
        Ok(Some(checkpoint)) => Ok((ResumePoint::Packaging, Some(checkpoint))),
        Ok(None) => match &normalized {
            // A Git source is content-addressed by the commit it resolves;
            // re-fetching is deterministic. A local directory has no immutable
            // identity, so it is never silently re-copied.
            NormalizedImageSource::GitHub { .. } => Ok((ResumePoint::Source, None)),
            NormalizedImageSource::LocalDirectory { .. } => {
                Err("local source has no validated snapshot; a new build is required".to_string())
            }
            // Compose sources are immutable and pinned; a missing or rejected
            // snapshot is safely re-extracted from those exact identities.
            NormalizedImageSource::Compose { .. } => Ok((ResumePoint::Source, None)),
        },
        Err(error) => match &normalized {
            // A rejected checkpoint is never reused. Git may fetch the pinned
            // commit again; a local source must be declared anew.
            NormalizedImageSource::GitHub { .. } => Ok((ResumePoint::Source, None)),
            NormalizedImageSource::LocalDirectory { .. } => {
                Err(format!("image build checkpoint is not usable: {error:#}"))
            }
            NormalizedImageSource::Compose { .. } => Ok((ResumePoint::Source, None)),
        },
    }
}

/// Record one terminal attempt in the bounded history.
fn push_attempt(state: &mut BuildState, status: ImageBuildStatus, error: Option<String>) {
    if state.attempts.len() >= 16 {
        state.attempts.remove(0);
    }
    let started = state.started_at.unwrap_or(state.updated_at);
    let finished = state.finished_at.unwrap_or(state.updated_at);
    state.attempts.push(builds::BuildAttempt {
        attempt: state.attempt,
        status: status.as_str().to_string(),
        stage: state.stage.map(|stage| stage.as_str().to_string()),
        diagnostic: state.diagnostic.clone(),
        error,
        started_at: started,
        finished_at: finished,
    });
}

/// Decrements the active transfer count when dropped.
pub struct TransferGuard {
    digest: String,
    transfers: Arc<Mutex<HashMap<String, usize>>>,
}

impl Drop for TransferGuard {
    fn drop(&mut self) {
        if let Ok(mut transfers) = self.transfers.lock() {
            if let Some(count) = transfers.get_mut(&self.digest) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    transfers.remove(&self.digest);
                }
            }
        }
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn now_i64() -> i64 {
    i64::try_from(now_secs()).unwrap_or(i64::MAX)
}

fn bounded_error(value: &str) -> String {
    value.chars().take(1024).collect()
}

fn bounded_diagnostic(value: &str) -> String {
    let trimmed = value.trim();
    let line = trimmed.lines().next().unwrap_or(trimmed);
    line.chars().take(IMAGE_DIAGNOSTIC_MAX_CHARS).collect()
}

fn now_sequence() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    )
    .unwrap_or(u64::MAX)
}

/// The default blob root below a Server component directory.
pub fn default_blob_root(base: &std::path::Path) -> std::path::PathBuf {
    base.join("images").join("blobs")
}

/// The default build workspace below a Server component directory.
pub fn default_build_root(base: &std::path::Path) -> std::path::PathBuf {
    base.join("images").join("build")
}

/// Record a lease for an active Session/transfer. The caller owns release.
pub fn lease_row(digest: &str, project_id: &str, lease_id: &str, expires_at: i64) -> ImageLeaseRow {
    ImageLeaseRow {
        lease_id: lease_id.to_string(),
        image_digest: digest.to_string(),
        project_id: project_id.to_string(),
        expires_at,
    }
}

/// Whether a string is a valid image digest. Re-exported for HTTP route parsing.
pub fn valid_digest(value: &str) -> bool {
    is_valid_image_digest(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use nession_erofs::catalog::reference::{
        record_object, record_reference, ObjectKind, StoredObject,
    };
    use nession_erofs::catalog::tag::{set_tag, TagExpectation};
    use nession_erofs::oci::MEDIA_TYPE_MANIFEST;
    use nession_protocol::contracts::image::v1::{
        ImageSource, NormalizedImageSource, IMAGE_BLOB_PATH_PREFIX,
    };

    struct FakeBackend {
        blobs: FsBlobStore,
        content: Mutex<HashMap<String, Vec<u8>>>,
        fail_next: Mutex<Option<String>>,
    }

    impl FakeBackend {
        fn new(blobs: FsBlobStore) -> Self {
            Self {
                blobs,
                content: Mutex::new(HashMap::new()),
                fail_next: Mutex::new(None),
            }
        }

        fn set(&self, key: &str, bytes: &[u8]) {
            self.content
                .lock()
                .unwrap()
                .insert(key.to_string(), bytes.to_vec());
        }

        fn fail_next(&self, message: &str) {
            *self.fail_next.lock().unwrap() = Some(message.to_string());
        }
    }

    fn key_for(source: &NormalizedImageSource) -> String {
        match source {
            NormalizedImageSource::GitHub {
                repository_url,
                reference,
                ..
            } => format!("{repository_url}#{reference}"),
            NormalizedImageSource::LocalDirectory { path } => path.clone(),
            NormalizedImageSource::Compose { sources, .. } => sources
                .iter()
                .map(|source| {
                    format!(
                        "{}:{}@{}",
                        source.repository, source.reference, source.destination
                    )
                })
                .collect::<Vec<_>>()
                .join(","),
        }
    }

    impl ImageBuildBackend for FakeBackend {
        fn execute(&self, execution: BuildExecution) -> Result<BuiltImage> {
            if let Some(message) = self.fail_next.lock().unwrap().take() {
                anyhow::bail!("{message}");
            }
            let key = key_for(&execution.source);
            let bytes = self
                .content
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .unwrap_or_else(|| key.into_bytes());
            execution.observer.stage(Stage::Packaging);
            std::fs::create_dir_all(&execution.build_dir)?;
            let image = execution.build_dir.join("image.erofs.part");
            std::fs::write(&image, &bytes)?;
            let blob = self.blobs.put_file(&image)?;
            Ok(BuiltImage {
                blob,
                source_sha: match &execution.source {
                    NormalizedImageSource::GitHub { requested_sha, .. } => requested_sha.clone(),
                    NormalizedImageSource::LocalDirectory { .. }
                    | NormalizedImageSource::Compose { .. } => None,
                },
                packaging: ErofsPackaging::default(),
                compose: None,
            })
        }
    }

    fn test_options(dir: &std::path::Path) -> ImageManagerOptions {
        // Most fixtures never touch the real filesystem; a permissive root
        // keeps them focused on build behavior. The authorization tests
        // construct their own narrower root.
        test_options_with_root(dir, Some(std::path::PathBuf::from("/")))
    }

    fn test_options_with_root(
        dir: &std::path::Path,
        source_root: Option<std::path::PathBuf>,
    ) -> ImageManagerOptions {
        ImageManagerOptions {
            max_concurrent_builds: 2,
            build_root: dir.join("builds"),
            source_root,
            build_stage_timeout: Some(Duration::from_secs(60)),
            build_log_max_bytes: DEFAULT_BUILD_LOG_MAX_BYTES,
            build_retention_secs: DEFAULT_BUILD_RETENTION_SECS,
            pull_policy: Default::default(),
        }
    }

    async fn manager(
        dir: &std::path::Path,
    ) -> (Arc<ImageManager>, Arc<FakeBackend>, Arc<Database>) {
        manager_with_root(dir, Some(std::path::PathBuf::from("/"))).await
    }

    async fn manager_with_root(
        dir: &std::path::Path,
        source_root: Option<std::path::PathBuf>,
    ) -> (Arc<ImageManager>, Arc<FakeBackend>, Arc<Database>) {
        let db = Arc::new(Database::new(":memory:").await.unwrap());
        let blobs = FsBlobStore::new(dir.join("blobs")).unwrap();
        let backend = Arc::new(FakeBackend::new(blobs.clone()));
        let manager = Arc::new(
            ImageManager::new(
                Arc::clone(&db),
                backend.clone(),
                blobs,
                test_options_with_root(dir, source_root),
            )
            .unwrap(),
        );
        (manager, backend, db)
    }

    fn local(path: &str) -> ImageSource {
        ImageSource::LocalDirectory {
            path: path.to_string(),
        }
    }

    fn project(_db: &Database, id: &str, digest: Option<&str>) -> crate::db::ProjectRow {
        crate::db::ProjectRow {
            project_id: id.to_string(),
            revision: 1,
            name: "Fixture".to_string(),
            description: None,
            source: None,
            locations: Vec::new(),
            session_defaults: None,
            image_digest: digest.map(str::to_string),
            created_at: 1,
            updated_at: 1,
        }
    }

    #[tokio::test]
    async fn a_local_source_outside_the_authorized_root_is_refused_before_a_record_exists() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, _db) =
            manager_with_root(dir.path(), Some(std::path::PathBuf::from("/source"))).await;
        backend.set("/elsewhere/image", b"not authorized");

        let error = manager
            .submit_build(&local("/elsewhere/image"), None, None)
            .await
            .expect_err("a path outside the authorized root must be refused");
        assert_eq!(error.kind(), "forbidden");
        assert!(error
            .message()
            .contains("Server-authorized image source root"));
        assert_eq!(manager.list_builds(0, 10).await.unwrap().total, 0);
        assert!(manager.list(0, 10, "").await.unwrap().images.is_empty());
    }

    #[tokio::test]
    async fn a_local_source_inside_the_authorized_root_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, _db) =
            manager_with_root(dir.path(), Some(std::path::PathBuf::from("/source"))).await;
        backend.set("/source/authorized", b"authorized bytes");

        let image = manager
            .build(&local("/source/authorized"), None)
            .await
            .expect("a path inside the authorized root is accepted");
        assert_eq!(image.status, ImageStatus::Ready);
    }

    #[tokio::test]
    async fn an_unconfigured_source_root_disables_local_directory_sources() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::new(":memory:").await.unwrap());
        let blobs = FsBlobStore::new(dir.path().join("blobs")).unwrap();
        let backend = Arc::new(FakeBackend::new(blobs.clone()));
        let options = test_options_with_root(dir.path(), None);
        let manager =
            Arc::new(ImageManager::new(Arc::clone(&db), backend.clone(), blobs, options).unwrap());
        backend.set("/source/a", b"bytes");

        let error = manager
            .submit_build(&local("/source/a"), None, None)
            .await
            .expect_err("an unconfigured source root authorizes nothing");
        assert_eq!(error.kind(), "forbidden");
        assert!(error.message().contains("not authorized"));
        assert_eq!(manager.list_builds(0, 10).await.unwrap().total, 0);
    }

    #[tokio::test]
    async fn identical_content_reuses_one_ready_image_and_one_blob() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, _db) = manager(dir.path()).await;
        backend.set("/source/a", b"same bytes");
        let first = manager
            .build(&local("/source/a"), Some("latest"))
            .await
            .unwrap();
        let second = manager
            .build(&local("/source/a"), Some("latest"))
            .await
            .unwrap();
        assert_eq!(first.digest, second.digest);
        assert_eq!(first.status, ImageStatus::Ready);
        let images = manager.list(0, 10, "").await.unwrap().images;
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].digest, first.digest);
        assert_eq!(images[0].alias, None);
        assert_eq!(
            std::fs::read_dir(dir.path().join("blobs/sha256"))
                .unwrap()
                .count(),
            3,
            "one EROFS payload plus its Config and Manifest identity"
        );
        let by_alias = manager.get(None, Some("latest")).await.unwrap();
        assert_eq!(by_alias.digest, first.digest);
    }

    #[tokio::test]
    async fn a_complete_inventory_pages_past_two_hundred_and_reports_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, _backend, db) = manager(dir.path()).await;
        let packaging = serde_json::to_string(&ImagePackaging::default()).unwrap();
        let source = serde_json::to_string(&local("/source/page")).unwrap();
        for index in 0..235_u64 {
            let digest = format!("sha256:{index:064x}");
            let image_id = format!("image-page-{index}");
            db.insert_image(&crate::db::ImageRow {
                image_id: image_id.clone(),
                digest: Some(digest.clone()),
                size_bytes: 1,
                source_json: source.clone(),
                source_sha: None,
                packaging_json: packaging.clone(),
                status: ImageStatus::Ready.as_str().to_string(),
                error: None,
                created_at: index as i64,
                updated_at: index as i64,
            })
            .await
            .unwrap();
            if index == 0 {
                db.upsert_image_alias("paged-latest", &digest, 1)
                    .await
                    .unwrap();
            }
        }

        let first = manager.list(0, 200, "").await.unwrap();
        assert_eq!(first.total, 235);
        assert_eq!(first.images.len(), 200);
        assert_eq!(first.next_offset, Some(200));
        assert_eq!(first.images[0].image_id, "image-page-234");
        assert_eq!(first.images[0].aliases, Vec::<String>::new());

        let second = manager.list(200, 200, "").await.unwrap();
        assert_eq!(second.total, 235);
        assert_eq!(second.images.len(), 35);
        assert_eq!(second.next_offset, None);
        let aliased = second
            .images
            .iter()
            .find(|image| image.image_id == "image-page-0")
            .expect("aliased image is on the second page");
        assert_eq!(aliased.aliases, vec!["paged-latest".to_string()]);

        let past_end = manager.list(400, 50, "").await.unwrap();
        assert_eq!(past_end.total, 235);
        assert!(past_end.images.is_empty());
        assert_eq!(past_end.next_offset, None);

        let by_alias = manager.list(0, 50, "paged-latest").await.unwrap();
        assert_eq!(by_alias.total, 1);
        assert_eq!(by_alias.images[0].image_id, "image-page-0");
        let by_source = manager.list(0, 50, "source/page").await.unwrap();
        assert_eq!(by_source.total, 235);
        let no_match = manager.list(0, 50, "does-not-exist").await.unwrap();
        assert_eq!(no_match.total, 0);
        assert!(no_match.images.is_empty());
    }

    #[tokio::test]
    async fn a_new_revision_changes_the_alias_without_overwriting_the_old_digest() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, _db) = manager(dir.path()).await;
        backend.set("/source/a", b"revision one");
        backend.set("/source/b", b"revision two");
        let first = manager
            .build(&local("/source/a"), Some("latest"))
            .await
            .unwrap();
        let second = manager
            .build(&local("/source/b"), Some("latest"))
            .await
            .unwrap();
        assert_ne!(first.digest, second.digest);
        let alias = manager.get(None, Some("latest")).await.unwrap();
        assert_eq!(alias.digest, second.digest);
        let old = manager.get(first.digest.as_deref(), None).await.unwrap();
        assert_eq!(old.digest, first.digest);
        assert_eq!(old.alias, None);
    }

    #[tokio::test]
    async fn a_failed_build_is_recoverable_and_never_offers_partial_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, _db) = manager(dir.path()).await;
        backend.fail_next("network unavailable");
        let error = manager
            .build(&local("/source/fail"), None)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), "build_failed");
        let images = manager.list(0, 10, "").await.unwrap().images;
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].status, ImageStatus::Failed);
        assert_eq!(images[0].digest, None);
        assert!(images[0]
            .error
            .as_deref()
            .unwrap()
            .contains("network unavailable"));
        assert!(!dir
            .path()
            .join("blobs/sha256")
            .read_dir()
            .map(|mut d| d.next().is_some())
            .unwrap_or(false));
    }

    #[tokio::test]
    async fn a_session_grant_is_bounded_by_its_managed_context_and_digest() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, db) = manager(dir.path()).await;
        backend.set("/source/base", b"base image");
        backend.set("/source/tool", b"tool image");
        backend.set("/source/other", b"other image");
        let base = manager.build(&local("/source/base"), None).await.unwrap();
        let tool = manager.build(&local("/source/tool"), None).await.unwrap();
        let other = manager.build(&local("/source/other"), None).await.unwrap();
        let base_digest = base.digest.clone().unwrap();
        let tool_digest = tool.digest.clone().unwrap();
        let other_digest = other.digest.clone().unwrap();
        db.begin_session_managed_context(&crate::db::SessionManagedContextRow {
            session_id: "a1:s1".to_string(),
            agent_id: "a1".to_string(),
            project_id: "project-00000000-0000-0000-0000-000000000001".to_string(),
            attempt_id: "attempt-1".to_string(),
            base_digest: base_digest.clone(),
            workspace_digest: base_digest.clone(),
            toolchains: vec![
                nession_protocol::contracts::session::v1::ManagedToolchainRequest {
                    digest: tool_digest.clone(),
                    target: Some("/opt/tool".to_string()),
                },
            ],
            source_sha: None,
            workspace: None,
            status: "ready".to_string(),
            error: None,
            updated_at: now_i64(),
            resolved_images: Vec::new(),
        })
        .await
        .unwrap();

        let base_grant = manager
            .grant_session_access("a1:s1", &base_digest)
            .await
            .unwrap();
        // The grant carries only the route: the bearer credential is the
        // Server Token, verified by the HTTP route itself (#3440).
        assert_eq!(
            base_grant.path,
            format!("{IMAGE_BLOB_PATH_PREFIX}{base_digest}")
        );
        assert!(manager
            .grant_session_access("a1:s1", &other_digest)
            .await
            .is_err());
        assert!(manager
            .grant_session_access("a1:other", &base_digest)
            .await
            .is_err());
        manager
            .grant_session_access("a1:s1", &tool_digest)
            .await
            .unwrap();

        // The internal Sandbox path authorizes an explicit selection for an
        // existing Session even before a Managed context references it.
        let sandbox_grant = manager
            .grant_sandbox_access("a1:s1", &other_digest)
            .await
            .unwrap();
        assert_eq!(
            sandbox_grant.path,
            format!("{IMAGE_BLOB_PATH_PREFIX}{other_digest}")
        );
    }

    #[tokio::test]
    async fn a_grant_is_bound_to_its_project_and_digest() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, db) = manager(dir.path()).await;
        backend.set("/source/a", b"project a image");
        backend.set("/source/b", b"project b image");
        let a = manager.build(&local("/source/a"), None).await.unwrap();
        let b = manager.build(&local("/source/b"), None).await.unwrap();
        db.insert_project(&project(
            &db,
            "project-00000000-0000-0000-0000-000000000001",
            a.digest.as_deref(),
        ))
        .await
        .unwrap();
        db.insert_project(&project(
            &db,
            "project-00000000-0000-0000-0000-000000000002",
            b.digest.as_deref(),
        ))
        .await
        .unwrap();
        let grant_a = manager
            .grant_access(
                "project-00000000-0000-0000-0000-000000000001",
                a.digest.as_deref().unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            grant_a.path,
            format!("{IMAGE_BLOB_PATH_PREFIX}{}", a.digest.as_deref().unwrap())
        );
        // A Project reference is still the one rule this resolution enforces;
        // the bearer credential it used to mint belongs to the HTTP route now.
        assert!(manager
            .grant_access(
                "project-00000000-0000-0000-0000-000000000002",
                a.digest.as_deref().unwrap()
            )
            .await
            .is_err());
        assert!(manager
            .grant_access(
                "project-00000000-0000-0000-0000-000000000001",
                &format!("sha256:{}", "e".repeat(64)),
            )
            .await
            .is_err());
    }

    #[tokio::test]
    async fn gc_keeps_referenced_leased_and_transferring_images() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, db) = manager(dir.path()).await;
        backend.set("/source/ref", b"referenced");
        backend.set("/source/lease", b"leased");
        backend.set("/source/free", b"free");
        backend.set("/source/transfer", b"transferring");
        let referenced = manager.build(&local("/source/ref"), None).await.unwrap();
        let leased = manager.build(&local("/source/lease"), None).await.unwrap();
        let free = manager.build(&local("/source/free"), None).await.unwrap();
        let transferring = manager
            .build(&local("/source/transfer"), None)
            .await
            .unwrap();
        db.insert_project(&project(
            &db,
            "project-00000000-0000-0000-0000-000000000011",
            referenced.digest.as_deref(),
        ))
        .await
        .unwrap();
        db.insert_image_lease(&lease_row(
            leased.digest.as_deref().unwrap(),
            "project-00000000-0000-0000-0000-000000000012",
            "lease-1",
            now_i64() + 600,
        ))
        .await
        .unwrap();
        let guard = manager.begin_transfer(transferring.digest.as_deref().unwrap());
        let report = manager.gc().await.unwrap();
        assert_eq!(report.removed_images, 1);
        assert_eq!(report.removed_blobs, 1);
        assert_eq!(report.skipped_active_transfers, 1);
        assert!(manager
            .get(referenced.digest.as_deref(), None)
            .await
            .is_ok());
        assert!(manager.get(leased.digest.as_deref(), None).await.is_ok());
        assert!(manager
            .get(transferring.digest.as_deref(), None)
            .await
            .is_ok());
        assert!(manager.get(free.digest.as_deref(), None).await.is_err());
        drop(guard);
        let report = manager.gc().await.unwrap();
        assert_eq!(report.removed_images, 1);
    }

    /// #3496: the legacy registry GC must not reclaim an EROFS Blob that a
    /// catalog Tag reaches through a Manifest descriptor edge.
    #[tokio::test]
    async fn gc_keeps_a_blob_referenced_from_the_catalog_graph() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, db) = manager(dir.path()).await;
        backend.set("/source/catalog", b"catalog-referenced");
        let built = manager
            .build(&local("/source/catalog"), None)
            .await
            .unwrap();
        let digest = built.digest.clone().unwrap();
        let now = now_i64();
        let manifest_digest = format!("sha256:{}", "b".repeat(64));
        record_object(
            db.connection(),
            &StoredObject {
                digest: manifest_digest.clone(),
                media_type: MEDIA_TYPE_MANIFEST.to_string(),
                size_bytes: 1,
                kind: ObjectKind::Manifest,
            },
            now,
        )
        .await
        .unwrap();
        record_reference(db.connection(), &manifest_digest, &digest, "layer", now)
            .await
            .unwrap();
        set_tag(
            db.connection(),
            "nession/catalog",
            "v1",
            &manifest_digest,
            &TagExpectation::Absent,
            now,
        )
        .await
        .unwrap();

        let report = manager.gc().await.unwrap();
        assert_eq!(report.skipped_catalog_references, 1);
        assert_eq!(report.removed_images, 0);
        assert!(manager.get(Some(&digest), None).await.is_ok());
        assert!(manager.blob_store().contains(&digest).unwrap());
    }

    /// #3497 SC-01: a successful existing Git/local build path publishes a
    /// standards-valid Manifest/Config whose layer is the built EROFS digest.
    #[tokio::test]
    async fn a_successful_build_publishes_a_standard_manifest_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, db) = manager(dir.path()).await;
        backend.set("/source/standard", b"standard image bytes");
        let descriptor = manager
            .build(&local("/source/standard"), None)
            .await
            .unwrap();
        let digest = descriptor.digest.clone().unwrap();
        let manifest_digest = nession_erofs::catalog::reference::parents_for_reference(
            db.connection(),
            &digest,
            "layer",
        )
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("the build must publish a catalog Manifest edge");
        let inspection =
            nession_erofs::image::inspect::inspect_manifest(manager.blob_store(), &manifest_digest)
                .unwrap();
        assert_eq!(inspection.layer_digest, digest);
        assert!(inspection.config.supports_erofs());
        assert_eq!(
            inspection.usage.kind,
            Some(nession_erofs::oci::ImageKind::Directory)
        );
    }

    /// #3180 SC-02: one sweep deletes at most the configured candidate count;
    /// the deferred candidates stay in the database and a follow-up sweep
    /// resumes them. The report is the observable result of the operation.
    #[tokio::test]
    async fn a_bounded_gc_defers_work_and_a_follow_up_sweep_resumes() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, _db) = manager(dir.path()).await;
        for name in ["a", "b", "c"] {
            backend.set(&format!("/source/{name}"), name.as_bytes());
            manager
                .build(&local(&format!("/source/{name}")), None)
                .await
                .unwrap();
        }
        let first = manager
            .gc_bounded(GcLimits {
                max_candidates: 1,
                max_deleted_bytes: u64::MAX,
            })
            .await
            .unwrap();
        assert_eq!(first.candidates, 3);
        assert_eq!(first.examined_images, 1);
        assert_eq!(first.removed_images, 1);
        assert_eq!(first.removed_blobs, 1);
        assert_eq!(first.reclaimed_bytes, 1);
        assert_eq!(first.deferred_by_limit, 2);
        assert_eq!(manager.list(0, 10, "").await.unwrap().images.len(), 2);

        // The next sweep re-selects the deferred rows from the database.
        let second = manager
            .gc_bounded(GcLimits {
                max_candidates: 10,
                max_deleted_bytes: u64::MAX,
            })
            .await
            .unwrap();
        assert_eq!(second.candidates, 2);
        assert_eq!(second.removed_images, 2);
        assert_eq!(second.deferred_by_limit, 0);
        assert!(manager.list(0, 10, "").await.unwrap().images.is_empty());
    }

    /// #3180 SC-02: a byte budget leaves a ready row and its bytes untouched
    /// for a later sweep instead of deleting the row while keeping the blob.
    #[tokio::test]
    async fn a_byte_budget_defers_a_ready_image_instead_of_leaking_its_blob() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, _db) = manager(dir.path()).await;
        backend.set("/source/bound", b"eightbyte");
        let image = manager.build(&local("/source/bound"), None).await.unwrap();
        let digest = image.digest.as_deref().unwrap();
        let report = manager
            .gc_bounded(GcLimits {
                max_candidates: 10,
                max_deleted_bytes: 0,
            })
            .await
            .unwrap();
        assert_eq!(report.removed_images, 0);
        assert_eq!(report.removed_blobs, 0);
        assert_eq!(report.deferred_by_limit, 1);
        assert!(manager.get(Some(digest), None).await.is_ok());
        assert!(manager.blob_store().contains(digest).unwrap());

        let resumed = manager
            .gc_bounded(GcLimits {
                max_candidates: 10,
                max_deleted_bytes: u64::MAX,
            })
            .await
            .unwrap();
        assert_eq!(resumed.removed_images, 1);
        assert_eq!(resumed.reclaimed_bytes, b"eightbyte".len() as u64);
        assert!(manager.get(Some(digest), None).await.is_err());
    }

    /// #3180 SC-05: diagnostics distinguish ready image bytes, failed rows and
    /// unpublished temporary files, and count them within the same manager
    /// that owns the registry.
    #[tokio::test]
    async fn diagnostics_separate_ready_bytes_failed_rows_and_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, _db) = manager(dir.path()).await;
        backend.set("/source/ready", b"ready-bytes");
        manager.build(&local("/source/ready"), None).await.unwrap();
        backend.fail_next("fixture failure");
        manager
            .build(&local("/source/failed"), None)
            .await
            .unwrap_err();
        std::fs::write(
            dir.path().join("blobs/.tmp/interrupted.part"),
            b"unpublished",
        )
        .unwrap();

        let diagnostics = manager.diagnostics().await.unwrap();
        assert_eq!(diagnostics.ready_images, 1);
        assert_eq!(diagnostics.failed_images, 1);
        assert_eq!(diagnostics.building_images, 0);
        assert_eq!(
            diagnostics.blobs, 3,
            "one EROFS payload plus its Config and Manifest identity"
        );
        assert!(
            diagnostics.blob_bytes > b"ready-bytes".len() as u64,
            "the Config and Manifest bytes are stored beside the payload"
        );
        assert_eq!(diagnostics.temp_files, 1);
        assert_eq!(diagnostics.temp_bytes, b"unpublished".len() as u64);
    }

    /// The Server Token the blob route verifies (#3440).
    const TEST_SERVER_TOKEN: &str = "image-route-server-token";

    fn server_bearer() -> String {
        format!("Bearer {TEST_SERVER_TOKEN}")
    }

    async fn http_request(
        manager: &Arc<ImageManager>,
        method: &str,
        target: &str,
        headers: Vec<(&str, &str)>,
    ) -> String {
        use axum::http::{HeaderMap, HeaderName, HeaderValue, Method};
        let method = Method::from_bytes(method.as_bytes()).expect("valid test method");
        let digest = target
            .strip_prefix(IMAGE_BLOB_PATH_PREFIX)
            .unwrap_or(target);
        let mut request_headers = HeaderMap::new();
        for (name, value) in headers {
            request_headers.insert(
                HeaderName::from_bytes(name.to_ascii_lowercase().as_bytes())
                    .expect("valid test header name"),
                HeaderValue::from_str(value).expect("valid test header value"),
            );
        }
        let service = crate::image::http::ImageHttpService::new(
            Arc::clone(manager),
            nession_protocol::TokenVerifier::new(TEST_SERVER_TOKEN),
        );
        let response = service.respond(&method, digest, &request_headers).await;
        let status = response.status();
        let response_headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("collect response body");
        let mut text = format!(
            "HTTP/1.1 {} {}\r\n",
            status.as_u16(),
            status.canonical_reason().unwrap_or("")
        );
        for (name, value) in &response_headers {
            // Axum's `HeaderName` is lower-case; these tests read the wire
            // spelling the old hand-written writer produced.
            let canonical = match name.as_str() {
                "etag" => "ETag".to_string(),
                other => other
                    .split('-')
                    .map(|part| {
                        let mut chars = part.chars();
                        match chars.next() {
                            Some(first) => {
                                format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                            }
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("-"),
            };
            text.push_str(&format!(
                "{}: {}\r\n",
                canonical,
                value.to_str().unwrap_or("")
            ));
        }
        text.push_str("\r\n");
        text.push_str(&String::from_utf8_lossy(&body));
        text
    }

    fn split_response(response: &str) -> (String, Vec<u8>) {
        let Some((head, body)) = response.split_once("\r\n\r\n") else {
            return (response.to_string(), Vec::new());
        };
        (head.to_string(), body.as_bytes().to_vec())
    }

    #[tokio::test]
    async fn http_range_etag_and_authorization_are_exact() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, db) = manager(dir.path()).await;
        let bytes = b"0123456789ab";
        backend.set("/source/http", bytes);
        let image = manager.build(&local("/source/http"), None).await.unwrap();
        let digest = image.digest.clone().unwrap();
        db.insert_project(&project(
            &db,
            "project-00000000-0000-0000-0000-000000000021",
            Some(&digest),
        ))
        .await
        .unwrap();
        let grant = manager
            .grant_access("project-00000000-0000-0000-0000-000000000021", &digest)
            .await
            .unwrap();
        let target = grant.path.clone();
        assert_eq!(
            target,
            format!("{IMAGE_BLOB_PATH_PREFIX}{digest}"),
            "the grant resolves the authorized route and nothing else"
        );
        let auth = server_bearer();
        let response = http_request(
            &manager,
            "GET",
            &target,
            vec![("Authorization", auth.as_str()), ("Range", "bytes=2-5")],
        )
        .await;
        let (head, body) = split_response(&response);
        assert!(head.starts_with("HTTP/1.1 206 Partial Content"), "{head}");
        assert!(head.contains("Content-Range: bytes 2-5/12"), "{head}");
        assert!(head.contains(&format!("ETag: \"{digest}\"")), "{head}");
        assert_eq!(body, b"2345");

        let response = http_request(
            &manager,
            "GET",
            &target,
            vec![("Authorization", auth.as_str())],
        )
        .await;
        let (head, body) = split_response(&response);
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(
            head.contains(&format!("X-Nession-Image-Digest: {digest}")),
            "{head}"
        );
        assert_eq!(body, bytes);

        let response = http_request(
            &manager,
            "HEAD",
            &target,
            vec![("Authorization", auth.as_str())],
        )
        .await;
        let (head, body) = split_response(&response);
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(body.is_empty());
    }

    /// The route's authority is the Server Token itself (#3440).
    ///
    /// There is no per-consumer grant to consult any more: a caller holding the
    /// Server Token may read any ready blob this Server has, and a caller
    /// without it gets nothing. The two refusals are asserted separately —
    /// absent and wrong — because they are different mistakes and the route
    /// checks them separately.
    #[tokio::test]
    async fn http_binds_reads_to_the_server_token_and_unknown_digests_are_404() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, _db) = manager(dir.path()).await;
        backend.set("/source/a", b"project a");
        backend.set("/source/b", b"project b");
        let a = manager.build(&local("/source/a"), None).await.unwrap();
        let b = manager.build(&local("/source/b"), None).await.unwrap();
        let digest_a = a.digest.clone().unwrap();
        let digest_b = b.digest.clone().unwrap();
        let target_a = format!("{IMAGE_BLOB_PATH_PREFIX}{digest_a}");
        let target_b = format!("{IMAGE_BLOB_PATH_PREFIX}{digest_b}");
        let auth = server_bearer();

        // Ready bytes are served to the Server Token whichever Project (if
        // any) happens to reference them.
        let response = http_request(
            &manager,
            "GET",
            &target_b,
            vec![("Authorization", auth.as_str())],
        )
        .await;
        let (head, body) = split_response(&response);
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert_eq!(body, b"project b");

        // Absent bearer: refused, and told what to present.
        let response = http_request(&manager, "GET", &target_a, vec![]).await;
        let (head, _) = split_response(&response);
        assert!(head.starts_with("HTTP/1.1 403 Forbidden"), "{head}");
        assert!(
            head.to_ascii_lowercase()
                .contains("www-authenticate: bearer"),
            "{head}"
        );

        // Wrong bearer: the same refusal.
        let response = http_request(
            &manager,
            "GET",
            &target_a,
            vec![("Authorization", "Bearer not-the-server-token")],
        )
        .await;
        assert!(split_response(&response)
            .0
            .starts_with("HTTP/1.1 403 Forbidden"));

        // A digest this Server does not have stays absent, even to the token.
        let unknown = format!("{IMAGE_BLOB_PATH_PREFIX}sha256:{}", "e".repeat(64));
        let response = http_request(
            &manager,
            "GET",
            &unknown,
            vec![("Authorization", auth.as_str())],
        )
        .await;
        assert!(split_response(&response)
            .0
            .starts_with("HTTP/1.1 404 Not Found"));
    }

    #[tokio::test]
    async fn http_invalid_range_is_416_with_the_entity_size() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, db) = manager(dir.path()).await;
        backend.set("/source/a", b"0123456789ab");
        let image = manager.build(&local("/source/a"), None).await.unwrap();
        let digest = image.digest.clone().unwrap();
        db.insert_project(&project(
            &db,
            "project-00000000-0000-0000-0000-000000000041",
            Some(&digest),
        ))
        .await
        .unwrap();
        let grant = manager
            .grant_access("project-00000000-0000-0000-0000-000000000041", &digest)
            .await
            .unwrap();
        let target = grant.path;
        let auth = server_bearer();
        let response = http_request(
            &manager,
            "GET",
            &target,
            vec![("Authorization", auth.as_str()), ("Range", "bytes=99-100")],
        )
        .await;
        let (head, _) = split_response(&response);
        assert!(
            head.starts_with("HTTP/1.1 416 Range Not Satisfiable"),
            "{head}"
        );
        assert!(head.contains("Content-Range: bytes */12"), "{head}");
    }

    #[tokio::test]
    async fn restart_preserves_image_metadata_and_project_references() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("server.db");
        let blobs = FsBlobStore::new(dir.path().join("blobs")).unwrap();
        let backend = Arc::new(FakeBackend::new(blobs.clone()));
        backend.set("/source/persist", b"persistent image");
        let digest = {
            let db = Arc::new(Database::new(db_path.to_str().unwrap()).await.unwrap());
            let manager = Arc::new(
                ImageManager::new(
                    Arc::clone(&db),
                    backend.clone(),
                    blobs.clone(),
                    test_options(dir.path()),
                )
                .unwrap(),
            );
            let image = manager
                .build(&local("/source/persist"), None)
                .await
                .unwrap();
            db.insert_project(&project(
                &db,
                "project-00000000-0000-0000-0000-000000000013",
                image.digest.as_deref(),
            ))
            .await
            .unwrap();
            image.digest.unwrap()
        };
        let db = Arc::new(Database::new(db_path.to_str().unwrap()).await.unwrap());
        let manager =
            ImageManager::new(Arc::clone(&db), backend, blobs, test_options(dir.path())).unwrap();
        let image = manager.get(Some(&digest), None).await.unwrap();
        assert_eq!(image.digest.as_deref(), Some(digest.as_str()));
        assert!(db
            .project_references_image("project-00000000-0000-0000-0000-000000000013", &digest)
            .await
            .unwrap());
    }

    fn linux_amd64() -> Platform {
        Platform::for_consumer("linux", "amd64", None)
    }

    async fn publish_shared_layer_manifests(
        manager: &ImageManager,
        db: &Database,
    ) -> (String, String, String) {
        use nession_erofs::build::publication::{publish_layer, LayerPublication};
        use nession_erofs::catalog::tag::TagExpectation;
        use nession_erofs::oci::annotation::MEDIA_TYPE_EROFS;
        use nession_erofs::oci::descriptor::Descriptor;

        let layer = manager
            .blob_store()
            .put_bytes(b"one shared physical erofs layer")
            .unwrap();
        let descriptor = Descriptor {
            media_type: MEDIA_TYPE_EROFS.to_string(),
            digest: layer.digest.clone(),
            size: layer.size_bytes,
            urls: None,
            annotations: None,
            platform: None,
            artifact_type: None,
            data: None,
            extra: serde_json::Map::new(),
        };
        let mut published = Vec::new();
        for (tag, env) in [("a", "A=1"), ("b", "A=2")] {
            let outcome = publish_layer(
                db.connection(),
                manager.blob_store(),
                &LayerPublication {
                    repository: "nession/tools".to_string(),
                    tag: Some(tag.to_string()),
                    expectation: TagExpectation::Absent,
                    layer: descriptor.clone(),
                    platform: linux_amd64(),
                    env: vec![env.to_string()],
                    runtime: nession_erofs::oci::config::RuntimeConfig::default(),
                    annotations: std::collections::BTreeMap::new(),
                },
            )
            .await
            .unwrap();
            published.push(outcome.manifest_digest);
        }
        (layer.digest, published[0].clone(), published[1].clone())
    }

    #[tokio::test]
    async fn manifest_resolution_shares_one_layer_but_not_authorization() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, _backend, db) = manager(dir.path()).await;
        let (layer_digest, manifest_a, manifest_b) =
            publish_shared_layer_manifests(&manager, &db).await;
        let project_a = "project-00000000-0000-0000-0000-000000000021";
        let project_b = "project-00000000-0000-0000-0000-000000000022";
        db.insert_project(&project(&db, project_a, Some(&manifest_a)))
            .await
            .unwrap();
        db.insert_project(&project(&db, project_b, Some(&manifest_b)))
            .await
            .unwrap();

        let resolved_a = manager
            .resolve_project_image(project_a, Some("nession/tools"), "a", Some(&linux_amd64()))
            .await
            .unwrap();
        let resolved_b = manager
            .resolve_project_image(project_b, Some("nession/tools"), "b", Some(&linux_amd64()))
            .await
            .unwrap();
        let (resolved_a, resolved_b) = match (resolved_a, resolved_b) {
            (ImageResolution::Manifest(a), ImageResolution::Manifest(b)) => (a, b),
            _ => panic!("catalog images must resolve to a Manifest"),
        };
        assert_ne!(resolved_a.manifest_digest, resolved_b.manifest_digest);
        assert_eq!(resolved_a.layer_digest, layer_digest);
        assert_eq!(resolved_b.layer_digest, layer_digest);
        assert_eq!(resolved_a.objects.len(), 3);
        // #4250: a Tag-reachable Manifest is granted through repository-scoped
        // standard OCI `/v2/` routes, not the proprietary compatibility prefix.
        for object in &resolved_a.objects {
            let expected = if object.media_type == nession_erofs::oci::MEDIA_TYPE_MANIFEST {
                format!("/v2/nession/tools/manifests/{}", object.digest)
            } else {
                format!("/v2/nession/tools/blobs/{}", object.digest)
            };
            assert_eq!(object.path, expected);
        }

        // Project B references its own Manifest; resolving Project A's tag or
        // digest is refused even though B knows the EROFS layer digest.
        assert!(matches!(
            manager
                .resolve_project_image(project_b, Some("nession/tools"), "a", Some(&linux_amd64()))
                .await,
            Err(ImageError::Forbidden(_))
        ));
        assert!(matches!(
            manager
                .resolve_project_image(project_b, None, &manifest_a, Some(&linux_amd64()))
                .await,
            Err(ImageError::Forbidden(_))
        ));
    }

    #[tokio::test]
    async fn a_session_binding_records_and_releases_the_resolved_manifest_pin() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, _backend, db) = manager(dir.path()).await;
        let (layer_digest, manifest_a, _manifest_b) =
            publish_shared_layer_manifests(&manager, &db).await;
        let project_id = "project-00000000-0000-0000-0000-000000000023";
        db.insert_project(&project(&db, project_id, Some(&manifest_a)))
            .await
            .unwrap();
        let session_id = "a1:manifest-session";
        let resolved = manager
            .resolve_managed_image(project_id, session_id, &manifest_a, Some(&linux_amd64()))
            .await
            .unwrap();
        let resolved = match resolved {
            ImageResolution::Manifest(access) => access,
            ImageResolution::Legacy(_) => panic!("a catalog digest must resolve to a Manifest"),
        };
        let pin_id = nession_erofs::catalog::pin::pin_id(
            nession_erofs::catalog::pin::ConsumerKind::Session,
            session_id,
            &resolved.manifest_digest,
        )
        .unwrap();
        assert!(
            nession_erofs::catalog::pin::get_pin(db.connection(), &pin_id)
                .await
                .unwrap()
                .is_some()
        );

        db.begin_session_managed_context(&crate::db::SessionManagedContextRow {
            session_id: session_id.to_string(),
            agent_id: "a1".to_string(),
            project_id: project_id.to_string(),
            attempt_id: "attempt-1".to_string(),
            base_digest: manifest_a.clone(),
            workspace_digest: manifest_a.clone(),
            toolchains: Vec::new(),
            source_sha: None,
            workspace: None,
            status: "ready".to_string(),
            error: None,
            updated_at: now_i64(),
            resolved_images: vec![crate::db::ResolvedImageBinding {
                role: "base".to_string(),
                requested_digest: manifest_a.clone(),
                manifest_digest: Some(resolved.manifest_digest.clone()),
                layer_digest: layer_digest.clone(),
            }],
        })
        .await
        .unwrap();
        assert_eq!(
            db.get_session_managed_context(session_id)
                .await
                .unwrap()
                .unwrap()
                .resolved_images
                .len(),
            1
        );
        db.delete_session_managed_context(session_id).await.unwrap();
        assert!(
            nession_erofs::catalog::pin::get_pin(db.connection(), &pin_id)
                .await
                .unwrap()
                .is_none(),
            "cleanup releases the resolved Manifest pin"
        );
    }

    #[tokio::test]
    async fn a_legacy_digest_keeps_its_route_and_a_manifest_needs_a_platform() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, db) = manager(dir.path()).await;
        backend.set("/source/legacy", b"legacy image");
        let legacy = manager.build(&local("/source/legacy"), None).await.unwrap();
        let legacy_digest = legacy.digest.clone().unwrap();
        let project_id = "project-00000000-0000-0000-0000-000000000024";
        db.insert_project(&project(&db, project_id, Some(&legacy_digest)))
            .await
            .unwrap();
        match manager
            .resolve_project_image(project_id, None, &legacy_digest, None)
            .await
            .unwrap()
        {
            ImageResolution::Legacy(grant) => assert_eq!(
                grant.path,
                format!("{IMAGE_BLOB_PATH_PREFIX}{legacy_digest}")
            ),
            ImageResolution::Manifest(_) => panic!("a legacy row must keep its digest route"),
        }

        let (_layer, manifest, _other) = publish_shared_layer_manifests(&manager, &db).await;
        let manifest_project = "project-00000000-0000-0000-0000-000000000026";
        db.insert_project(&project(&db, manifest_project, Some(&manifest)))
            .await
            .unwrap();
        let error = manager
            .resolve_project_image(manifest_project, None, &manifest, None)
            .await
            .unwrap_err();
        assert!(matches!(error, ImageError::Invalid(_)), "{error}");
    }

    #[tokio::test]
    async fn catalog_metadata_is_served_only_after_digest_and_size_verification() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, _backend, db) = manager(dir.path()).await;
        let (_layer, manifest, _other) = publish_shared_layer_manifests(&manager, &db).await;
        let access = match manager
            .resolve_managed_image(
                "project-00000000-0000-0000-0000-000000000025",
                "a1:served",
                &manifest,
                Some(&linux_amd64()),
            )
            .await
            .unwrap()
        {
            ImageResolution::Manifest(access) => access,
            ImageResolution::Legacy(_) => panic!("catalog objects must resolve to a Manifest"),
        };
        for object in &access.objects {
            assert_eq!(
                manager.ready_blob(&object.digest).await.unwrap(),
                object.size_bytes
            );
        }
        let path = manager
            .blob_store()
            .path_for(&access.manifest_digest)
            .unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(manager.ready_blob(&access.manifest_digest).await.is_err());
        assert!(matches!(
            manager
                .ready_blob(
                    "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
                )
                .await,
            Err(ImageError::NotFound(_))
        ));
    }

    /// #3799 SC-02/SC-03: Tag create/move/remove is CAS-guarded, and a logical
    /// unlink never deletes pinned/reachable objects or bypasses GC roots.
    #[tokio::test]
    async fn library_tags_use_compare_and_swap_and_unlink_never_deletes_pins() {
        use nession_erofs::catalog::gc::{sweep, GcPolicy};
        use nession_erofs::catalog::pin::{self, ConsumerKind};

        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, db) = manager(dir.path()).await;
        backend.set("/source/tag-a", b"tag lifecycle bytes A");
        backend.set("/source/tag-b", b"tag lifecycle bytes B");
        let first = manager.build(&local("/source/tag-a"), None).await.unwrap();
        let second = manager.build(&local("/source/tag-b"), None).await.unwrap();
        let first_digest = first.digest.clone().unwrap();
        let second_digest = second.digest.clone().unwrap();
        let conn = db.connection();
        let first_manifest = reference::manifest_ancestors(conn, &first_digest)
            .await
            .unwrap()
            .first()
            .expect("first catalog manifest")
            .digest
            .clone();
        let second_manifest = reference::manifest_ancestors(conn, &second_digest)
            .await
            .unwrap()
            .first()
            .expect("second catalog manifest")
            .digest
            .clone();

        let set = |digest: &str, expected: Option<&str>| ImageTagSetPayload {
            repository: "nession/fixture".to_string(),
            tag: "stable".to_string(),
            digest: digest.to_string(),
            expected_digest: expected.map(str::to_string),
        };
        let created = manager.tag_set(&set(&first_manifest, None)).await.unwrap();
        assert_eq!(created.previous, None);
        assert_eq!(
            manager
                .tag_current("nession/fixture", "stable")
                .await
                .as_deref(),
            Some(first_manifest.as_str())
        );

        // Re-creating an existing Tag without its expected digest is a
        // conflict, never a silent overwrite.
        assert!(matches!(
            manager.tag_set(&set(&first_manifest, None)).await,
            Err(ImageError::Conflict(_))
        ));
        // A stale expected digest refuses and leaves the Tag unchanged.
        assert!(matches!(
            manager
                .tag_set(&set(
                    &second_manifest,
                    Some("sha256:0000000000000000000000000000000000000000000000000000000000000000")
                ))
                .await,
            Err(ImageError::Conflict(_))
        ));
        assert_eq!(
            manager
                .tag_current("nession/fixture", "stable")
                .await
                .as_deref(),
            Some(first_manifest.as_str())
        );
        // The exact expected previous digest moves the Tag.
        let moved = manager
            .tag_set(&set(&second_manifest, Some(&first_manifest)))
            .await
            .unwrap();
        assert_eq!(moved.previous.as_deref(), Some(first_manifest.as_str()));
        assert_eq!(
            manager
                .tag_current("nession/fixture", "stable")
                .await
                .as_deref(),
            Some(second_manifest.as_str())
        );

        // A durable Project pin makes the unlink impact observable and
        // requires explicit confirmation.
        pin::pin(
            conn,
            ConsumerKind::Project,
            "project-fixture",
            &second_manifest,
            now_i64(),
            None,
        )
        .await
        .unwrap();
        let impact = manager
            .tag_impact("nession/fixture", "stable")
            .await
            .unwrap();
        assert_eq!(impact.project_pins, 1);
        assert!(!impact.unknown);
        assert!(impact.requires_confirmation());
        assert!(matches!(
            manager
                .tag_remove(&ImageTagRemovePayload {
                    repository: "nession/fixture".to_string(),
                    tag: "stable".to_string(),
                    expected_digest: second_manifest.clone(),
                    accept_reference_impact: false,
                })
                .await,
            Err(ImageError::ImpactRequired(_))
        ));
        // A stale expected digest is still a conflict even with confirmation.
        assert!(matches!(
            manager
                .tag_remove(&ImageTagRemovePayload {
                    repository: "nession/fixture".to_string(),
                    tag: "stable".to_string(),
                    expected_digest: first_manifest.clone(),
                    accept_reference_impact: true,
                })
                .await,
            Err(ImageError::Conflict(_))
        ));

        let removed_impact = manager
            .tag_remove(&ImageTagRemovePayload {
                repository: "nession/fixture".to_string(),
                tag: "stable".to_string(),
                expected_digest: second_manifest.clone(),
                accept_reference_impact: true,
            })
            .await
            .unwrap();
        assert_eq!(removed_impact.project_pins, 1);
        assert!(manager
            .tag_current("nession/fixture", "stable")
            .await
            .is_none());

        // The logical unlink deleted no CAS object and released no pin.
        assert!(reference::get_object(conn, &second_manifest)
            .await
            .unwrap()
            .is_some());
        assert!(reference::get_object(conn, &second_digest)
            .await
            .unwrap()
            .is_some());
        let pins = reference::pin_counts(conn, &second_manifest, now_i64())
            .await
            .unwrap();
        assert_eq!(pins.project, 1, "the Project pin survives the Tag unlink");

        // GC retains the pinned closure after the unlink.
        let report = sweep(conn, &backend.blobs, now_i64(), &GcPolicy::default(), &[])
            .await
            .unwrap();
        assert_eq!(report.deleted_objects, 0);
        assert!(report.reachable_objects >= 2);
        let protected = nession_erofs::catalog::gc::protected_digests(conn, now_i64())
            .await
            .unwrap();
        assert!(protected.contains(&second_manifest));
        assert!(protected.contains(&second_digest));
    }

    #[tokio::test]
    async fn library_get_resolves_catalog_only_and_legacy_images_consistently() {
        use nession_erofs::catalog::tag::TagExpectation;
        use nession_erofs::digest::digest_of_bytes;
        use nession_erofs::oci::{MEDIA_TYPE_CONFIG, MEDIA_TYPE_EROFS, MEDIA_TYPE_MANIFEST};

        let dir = tempfile::tempdir().unwrap();
        let (manager, backend, db) = manager(dir.path()).await;
        let conn = db.connection();

        // 1. Seed a legacy built image row and verify library_get matches library().
        backend.set("/source/legacy", b"legacy built erofs bytes");
        let built = manager
            .build(&local("/source/legacy"), Some("legacy-tool"))
            .await
            .unwrap();
        let built_layer_digest = built.digest.clone().unwrap();
        let built_manifest = reference::manifest_ancestors(conn, &built_layer_digest)
            .await
            .unwrap()
            .first()
            .expect("built manifest")
            .digest
            .clone();
        manager
            .tag_set(&ImageTagSetPayload {
                repository: "nession/built".to_string(),
                tag: "v1".to_string(),
                digest: built_manifest.clone(),
                expected_digest: None,
            })
            .await
            .unwrap();

        let page = manager.library(0, 50, "", "").await.unwrap();
        let from_list = page
            .entries
            .iter()
            .find(|e| e.manifest_digest.as_deref() == Some(built_manifest.as_str()))
            .expect("built image in library()");
        for lookup in [
            built_manifest.as_str(),
            built_layer_digest.as_str(),
            "nession/built:v1",
            "legacy-tool",
        ] {
            let entry = manager.library_get(lookup, None).await.unwrap();
            assert_eq!(entry, *from_list, "mismatch for built lookup `{lookup}`");
        }

        // 2. Seed a catalog-only OCI image (zero legacy `images` row).
        let oci_layer_bytes = b"catalog-only oci erofs layer bytes".to_vec();
        let oci_layer_digest = manager
            .blob_store()
            .put_bytes(&oci_layer_bytes)
            .unwrap()
            .digest;
        let oci_config_bytes = serde_json::json!({
            "architecture": "amd64",
            "os": "linux",
            "os.features": ["erofs"],
            "rootfs": {
                "type": "layers",
                "diff_ids": [oci_layer_digest]
            },
            "config": {}
        })
        .to_string()
        .into_bytes();
        let oci_config_digest = manager
            .blob_store()
            .put_bytes(&oci_config_bytes)
            .unwrap()
            .digest;
        let oci_manifest_bytes = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": MEDIA_TYPE_MANIFEST,
            "config": {
                "mediaType": MEDIA_TYPE_CONFIG,
                "digest": oci_config_digest,
                "size": oci_config_bytes.len()
            },
            "layers": [{
                "mediaType": MEDIA_TYPE_EROFS,
                "digest": oci_layer_digest,
                "size": oci_layer_bytes.len()
            }],
            "annotations": {
                "io.nession.kind": "tool"
            }
        })
        .to_string()
        .into_bytes();
        let oci_manifest_digest = manager
            .blob_store()
            .put_bytes(&oci_manifest_bytes)
            .unwrap()
            .digest;
        assert_eq!(oci_manifest_digest, digest_of_bytes(&oci_manifest_bytes));

        let created = 1_760_000_123i64;
        for (digest, media_type, size, kind) in [
            (
                &oci_manifest_digest,
                MEDIA_TYPE_MANIFEST,
                oci_manifest_bytes.len() as u64,
                ObjectKind::Manifest,
            ),
            (
                &oci_config_digest,
                MEDIA_TYPE_CONFIG,
                oci_config_bytes.len() as u64,
                ObjectKind::Config,
            ),
            (
                &oci_layer_digest,
                MEDIA_TYPE_EROFS,
                oci_layer_bytes.len() as u64,
                ObjectKind::Erofs,
            ),
        ] {
            reference::record_object(
                conn,
                &StoredObject {
                    digest: digest.clone(),
                    media_type: media_type.to_string(),
                    size_bytes: size,
                    kind,
                },
                created,
            )
            .await
            .unwrap();
        }
        reference::record_reference(
            conn,
            &oci_manifest_digest,
            &oci_config_digest,
            "config",
            created,
        )
        .await
        .unwrap();
        reference::record_reference(
            conn,
            &oci_manifest_digest,
            &oci_layer_digest,
            "layer",
            created,
        )
        .await
        .unwrap();
        tag::set_tag(
            conn,
            "bestnathan/nession-toolchain",
            "jq-1.8.1",
            &oci_manifest_digest,
            &TagExpectation::Absent,
            created,
        )
        .await
        .unwrap();

        // Confirm legacy `images` table has NO row for this OCI image.
        assert!(db
            .get_image_by_digest(&oci_manifest_digest)
            .await
            .unwrap()
            .is_none());
        assert!(db
            .get_image_by_digest(&oci_layer_digest)
            .await
            .unwrap()
            .is_none());

        // Repo-filtered library() must still find catalog-only repository!
        let repo_page = manager
            .library(0, 50, "", "bestnathan/nession-toolchain")
            .await
            .unwrap();
        assert_eq!(repo_page.entries.len(), 1);
        let oci_from_list = &repo_page.entries[0];
        assert_eq!(
            oci_from_list.manifest_digest.as_deref(),
            Some(oci_manifest_digest.as_str())
        );
        assert_eq!(oci_from_list.repository, "bestnathan/nession-toolchain");
        assert_eq!(oci_from_list.tags, vec!["jq-1.8.1"]);
        assert_eq!(oci_from_list.platform.as_deref(), Some("linux/amd64"));
        assert_eq!(oci_from_list.image_kind.as_deref(), Some("tool"));
        assert_eq!(
            oci_from_list.representation,
            ImageLibraryRepresentation::SingleLayer
        );
        assert_eq!(
            oci_from_list.image.created_at,
            u64::try_from(created).unwrap()
        );

        for (lookup, repo) in [
            (oci_manifest_digest.as_str(), None),
            (oci_layer_digest.as_str(), None),
            ("bestnathan/nession-toolchain:jq-1.8.1", None),
            ("jq-1.8.1", Some("bestnathan/nession-toolchain")),
            ("jq-1.8.1", None),
        ] {
            let entry = manager.library_get(lookup, repo).await.unwrap();
            assert_eq!(
                entry, *oci_from_list,
                "mismatch for OCI lookup `{lookup}` repo={repo:?}"
            );
        }

        // 3. Ambiguous bare tag across two repositories returns Invalid.
        tag::set_tag(
            conn,
            "other/repo",
            "shared",
            &oci_manifest_digest,
            &TagExpectation::Absent,
            created,
        )
        .await
        .unwrap();
        tag::set_tag(
            conn,
            "nession/built",
            "shared",
            &built_manifest,
            &TagExpectation::Absent,
            created,
        )
        .await
        .unwrap();
        assert!(matches!(
            manager.library_get("shared", None).await,
            Err(ImageError::Invalid(_))
        ));

        // 4. Unknown reference returns NotFound.
        assert!(matches!(
            manager
                .library_get(
                    "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                    None
                )
                .await,
            Err(ImageError::NotFound(_))
        ));
        assert!(matches!(
            manager.library_get("missing-alias", None).await,
            Err(ImageError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn sc03_multi_registry_grant_emission_and_fail_closed() {
        use nession_erofs::catalog::remote_source::{
            delete_remote_sources_for_manifest, upsert_remote_source, RemoteSourceRecord,
        };
        use nession_erofs::oci::{MEDIA_TYPE_CONFIG, MEDIA_TYPE_EROFS};
        use nession_protocol::contracts::session::v1::{
            ImageDistributionAuthMode, ImageDistributionSourceKind,
        };

        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            crate::db::Database::new(dir.path().join("server.db").to_str().unwrap())
                .await
                .unwrap(),
        );
        let manager = ImageManager::unavailable(db, dir.path().join("blobs")).unwrap();
        let conn = manager.catalog_connection();
        nession_erofs::catalog::sqlite::migrate(conn).await.unwrap();
        let platform = Platform {
            os: "linux".to_string(),
            architecture: "amd64".to_string(),
            os_features: Some(vec!["erofs".to_string()]),
            ..Platform::default()
        };
        let now = 1_760_000_500i64;

        let seed_manifest =
            |layer_bytes: &[u8], tag_repo: &str, tag_name: &str, cache_layer: bool| {
                let store = manager.blob_store().clone();
                let conn = conn.clone();
                let layer_bytes = layer_bytes.to_vec();
                let tag_repo = tag_repo.to_string();
                let tag_name = tag_name.to_string();
                async move {
                    let layer_digest = if cache_layer {
                        store.put_bytes(&layer_bytes).unwrap().digest
                    } else {
                        nession_erofs::blob::digest::digest_of_bytes(&layer_bytes)
                    };
                    let config_bytes = serde_json::json!({
                        "architecture": "amd64",
                        "os": "linux",
                        "os.features": ["erofs"],
                        "rootfs": { "type": "layers", "diff_ids": [layer_digest] },
                        "config": {}
                    })
                    .to_string()
                    .into_bytes();
                    let config_digest = store.put_bytes(&config_bytes).unwrap().digest;
                    let manifest_bytes = serde_json::json!({
                        "schemaVersion": 2,
                        "mediaType": MEDIA_TYPE_MANIFEST,
                        "config": {
                            "mediaType": MEDIA_TYPE_CONFIG,
                            "digest": config_digest,
                            "size": config_bytes.len()
                        },
                        "layers": [{
                            "mediaType": MEDIA_TYPE_EROFS,
                            "digest": layer_digest,
                            "size": layer_bytes.len()
                        }]
                    })
                    .to_string()
                    .into_bytes();
                    let manifest_digest = store.put_bytes(&manifest_bytes).unwrap().digest;
                    for (digest, media_type, size_bytes, kind) in [
                        (
                            manifest_digest.clone(),
                            MEDIA_TYPE_MANIFEST,
                            manifest_bytes.len() as u64,
                            ObjectKind::Manifest,
                        ),
                        (
                            config_digest.clone(),
                            MEDIA_TYPE_CONFIG,
                            config_bytes.len() as u64,
                            ObjectKind::Config,
                        ),
                        (
                            layer_digest.clone(),
                            MEDIA_TYPE_EROFS,
                            layer_bytes.len() as u64,
                            ObjectKind::Erofs,
                        ),
                    ] {
                        record_object(
                            &conn,
                            &StoredObject {
                                digest,
                                media_type: media_type.to_string(),
                                size_bytes,
                                kind,
                            },
                            now,
                        )
                        .await
                        .unwrap();
                    }
                    record_reference(&conn, &manifest_digest, &config_digest, "config", now)
                        .await
                        .unwrap();
                    record_reference(&conn, &manifest_digest, &layer_digest, "layer", now)
                        .await
                        .unwrap();
                    set_tag(
                        &conn,
                        &tag_repo,
                        &tag_name,
                        &manifest_digest,
                        &TagExpectation::Absent,
                        now,
                    )
                    .await
                    .unwrap();
                    (manifest_digest, layer_digest)
                }
            };

        // Case 1: Server-cached image emits ONLY [server_registry].
        let (cached_manifest, _) =
            seed_manifest(b"sc03 cached layer", "tools/cached", "v1", true).await;
        let cached_res = manager
            .resolve_sandbox_image("sess-sc03", &cached_manifest, Some(&platform))
            .await
            .unwrap();
        let ImageResolution::Manifest(cached_access) = cached_res else {
            panic!("expected manifest resolution");
        };
        assert_eq!(cached_access.sources.len(), 1);
        assert_eq!(
            cached_access.sources[0].kind,
            ImageDistributionSourceKind::ServerRegistry
        );
        assert_eq!(
            cached_access.sources[0].auth_mode,
            ImageDistributionAuthMode::ServerToken
        );
        assert_eq!(cached_access.sources[0].repository, "tools/cached");
        assert!(cached_access.objects[0]
            .path
            .starts_with("/v2/tools/cached/manifests/"));

        // Case 2: reference_only external image emits ONLY [oci_registry] (never server_registry).
        let ref_layer = b"sc03 remote-only layer";
        let (ref_manifest, ref_layer_digest) =
            seed_manifest(ref_layer, "tools/refonly", "v1", false).await;
        upsert_remote_source(
            conn,
            &RemoteSourceRecord {
                manifest_digest: ref_manifest.clone(),
                origin: "https://ghcr.io".to_string(),
                repository: "bestnathan/tool".to_string(),
                source_digest: ref_manifest.clone(),
                origin_ref: "ghcr.io/bestnathan/tool:v1".to_string(),
                auth_mode: "anonymous".to_string(),
                redirect_hosts: vec!["pkg-containers.githubusercontent.com".to_string()],
                created_at: now,
                updated_at: now,
            },
        )
        .await
        .unwrap();
        let ref_res = manager
            .resolve_sandbox_image("sess-sc03", &ref_manifest, Some(&platform))
            .await
            .unwrap();
        let ImageResolution::Manifest(ref_access) = ref_res else {
            panic!("expected manifest resolution");
        };
        assert_eq!(ref_access.sources.len(), 1);
        assert_eq!(
            ref_access.sources[0].kind,
            ImageDistributionSourceKind::OciRegistry
        );
        assert_eq!(
            ref_access.sources[0].auth_mode,
            ImageDistributionAuthMode::Anonymous
        );
        assert_eq!(
            ref_access.sources[0].origin.as_deref(),
            Some("https://ghcr.io")
        );
        assert_eq!(ref_access.sources[0].repository, "bestnathan/tool");
        assert!(ref_access
            .sources
            .iter()
            .all(|s| s.kind != ImageDistributionSourceKind::ServerRegistry));

        // Case 3: Dual-located image (cached + verified remote source) emits [server_registry, oci_registry].
        manager.blob_store().put_bytes(ref_layer).unwrap();
        assert!(manager.blob_store().contains(&ref_layer_digest).unwrap());
        let dual_res = manager
            .resolve_sandbox_image("sess-sc03", &ref_manifest, Some(&platform))
            .await
            .unwrap();
        let ImageResolution::Manifest(dual_access) = dual_res else {
            panic!("expected manifest resolution");
        };
        assert_eq!(dual_access.sources.len(), 2);
        assert_eq!(
            dual_access.sources[0].kind,
            ImageDistributionSourceKind::ServerRegistry
        );
        assert_eq!(
            dual_access.sources[1].kind,
            ImageDistributionSourceKind::OciRegistry
        );

        // Case 4: Uncached image with NO verified remote source fails closed.
        let (orphan_manifest, _) =
            seed_manifest(b"sc03 uncached orphan layer", "tools/orphan", "v1", false).await;
        delete_remote_sources_for_manifest(conn, &orphan_manifest)
            .await
            .unwrap();
        let orphan_err = manager
            .resolve_sandbox_image("sess-sc03", &orphan_manifest, Some(&platform))
            .await
            .expect_err("uncached image without remote source must fail closed");
        assert!(
            matches!(
                orphan_err,
                ImageError::Unavailable(_) | ImageError::Invalid(_)
            ),
            "unexpected error variant: {orphan_err:?}"
        );
    }
}
