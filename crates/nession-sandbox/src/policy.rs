//! Policy compilation: schema validation and normalization without host side
//! effects.
//!
//! `compile` answers "is this a coherent, supported-by-the-schema request?".
//! Capability validation (does *this* kernel/backend support it?) is a
//! separate step in [`crate::prepare`], because that one has to inspect the
//! host and must not be inferred from a schema.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use nession_protocol::contracts::sandbox::v1::{
    SandboxCgroupV2Policy, SandboxEnforcement, SandboxFilesystemComposition,
    SandboxFilesystemPolicy, SandboxFilesystemRoot, SandboxFilesystemWorkspace,
    SandboxImageEnvDefault, SandboxImageRef, SandboxLinuxNamespaces, SandboxMountSource,
    SandboxNetworkMode, SandboxPolicy, SandboxToolchainImage, SandboxWorkspace,
    SandboxWorkspaceOwnership, SANDBOX_POLICY_VERSION,
};
use nession_protocol::contracts::workspace::v1::{is_valid_workspace_id, validate_workspace_name};
use sha2::{Digest, Sha256};

use crate::error::{Result, SandboxError};
use crate::network::EgressRules;

/// The one built-in seccomp profile this build understands.
pub const SECCOMP_PROFILE_INTERACTIVE_V1: &str = "nession-interactive-v1";

/// A validated policy plus its normalized form and digest.
#[derive(Debug, Clone)]
pub struct CompiledSandboxPolicy {
    /// The policy with paths and rules normalized (sorted, de-duplicated).
    /// This is what the reported digest describes.
    pub normalized: SandboxPolicy,
    /// SHA-256 over the canonical JSON of `normalized`.
    pub digest: String,
    pub filesystem: Option<CompiledFilesystem>,
    pub network: Option<CompiledNetwork>,
    pub namespaces: NamespaceRequest,
    pub cgroup: Option<CgroupWrites>,
    pub seccomp: Option<SeccompProfile>,
    pub enforcement: SandboxEnforcement,
}

/// Validated filesystem path sets.
#[derive(Debug, Clone, Default)]
pub struct CompiledFilesystem {
    /// Visible read-only paths, excluding writable paths.
    pub read: Vec<PathBuf>,
    /// Visible read-write paths.
    pub write: Vec<PathBuf>,
    /// A prepared EROFS root composition; mutually exclusive with `read`/`write`.
    pub composition: Option<CompiledComposition>,
}

/// One verified local EROFS image and its sandbox mount target.
///
/// `env` and `path_prepend` are the prepared image's standard Config
/// suggestions (#3500). They are validated here and applied by `prepare`;
/// they never authorize a mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledImage {
    pub digest: String,
    pub source: PathBuf,
    pub target: PathBuf,
    pub env: Vec<(String, String)>,
    /// Relative executable directory below `target`, already normalized.
    pub path_prepend: Option<PathBuf>,
}

/// The compiled `/workspace` view.
///
/// `lowers` is the ordered immutable lower set: the first entry has the
/// highest priority. An older single-lower composition is compiled into a
/// one-element list, so the runtime has exactly one compatibility key shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledWorkspace {
    pub lowers: Vec<CompiledImage>,
    pub write: PathBuf,
    pub ownership: SandboxWorkspaceOwnership,
}

impl CompiledWorkspace {
    pub fn has_lowers(&self) -> bool {
        !self.lowers.is_empty()
    }

    pub fn ordered_lower_digests(&self) -> Vec<String> {
        self.lowers
            .iter()
            .map(|image| image.digest.clone())
            .collect()
    }
}

/// The compiled minimal composable root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledComposition {
    /// The Base Runtime at `/`; `None` is a Host-root composition (#3792).
    pub base: Option<CompiledImage>,
    /// Whether the Base Runtime is merged with an execution-owned transient
    /// upper/work (#3698). Never true without a Base Runtime.
    pub base_writable: bool,
    pub workspace: Option<CompiledWorkspace>,
    /// Sorted by target, so the mount order is deterministic.
    pub toolchains: Vec<CompiledImage>,
}

/// The maximum ordered EROFS lower set one Workspace Overlay accepts.
pub const MAX_WORKSPACE_LOWERS: usize = 16;

impl CompiledFilesystem {
    /// Whether `path` is visible in the sandbox.
    pub fn is_visible(&self, path: &Path) -> bool {
        self.read
            .iter()
            .chain(self.write.iter())
            .any(|allowed| path == allowed || path.starts_with(allowed))
    }

    /// The absolute sandbox paths an EROFS composition must expose.
    pub fn composition_probes(&self) -> Vec<PathBuf> {
        let Some(composition) = &self.composition else {
            return Vec::new();
        };
        let mut probes = Vec::new();
        if composition.base.is_some() {
            probes.push(PathBuf::from("/bin/sh"));
        }
        if composition.workspace.is_some() {
            probes.push(composition.workspace_probe());
        }
        probes.extend(
            composition
                .toolchains
                .iter()
                .map(|image| image.target.clone()),
        );
        probes.sort();
        probes.dedup();
        probes
    }

    /// Whether `path` is writable in the sandbox.
    pub fn is_writable(&self, path: &Path) -> bool {
        self.write
            .iter()
            .any(|allowed| path == allowed || path.starts_with(allowed))
    }

    /// Every visible path, writable set included.
    pub fn visible(&self) -> impl Iterator<Item = &Path> {
        self.read
            .iter()
            .chain(self.write.iter())
            .map(PathBuf::as_path)
    }
}

impl CompiledComposition {
    /// The path the composition must make visible for a working workspace.
    pub fn workspace_probe(&self) -> PathBuf {
        PathBuf::from("/workspace")
    }

    /// The bounded standard Config `Env` defaults in deterministic precedence
    /// order: Base Runtime first, then enabled toolchains sorted by target.
    ///
    /// Base defaults sit below tool defaults; a tool key replaces a base key
    /// in place. Equal-precedence tool conflicts were already refused by
    /// `compile`, so the result here has one value per key.
    pub fn image_env_defaults(&self) -> Vec<(String, String)> {
        let mut merged: Vec<(String, String)> = Vec::new();
        let mut positions: BTreeMap<String, usize> = BTreeMap::new();
        for (name, value) in self
            .base
            .iter()
            .flat_map(|base| base.env.iter())
            .chain(self.toolchains.iter().flat_map(|image| image.env.iter()))
        {
            match positions.get(name) {
                Some(&position) => {
                    if let Some(slot) = merged.get_mut(position) {
                        slot.1 = value.clone();
                    }
                }
                None => {
                    positions.insert(name.clone(), merged.len());
                    merged.push((name.clone(), value.clone()));
                }
            }
        }
        merged
    }

    /// Absolute in-sandbox executable directories contributed by enabled
    /// toolchains, sorted by mount target.
    ///
    /// The advisory `path.prepend` is resolved against the *actual* mount
    /// target, never against the annotation's proposal.
    pub fn path_prepend_dirs(&self) -> Vec<PathBuf> {
        self.toolchains
            .iter()
            .filter_map(|image| {
                image
                    .path_prepend
                    .as_ref()
                    .map(|prepend| image.target.join(prepend))
            })
            .collect()
    }
}

impl CompiledFilesystem {
    /// The bounded image environment suggestions for this filesystem, when it
    /// carries a prepared composition.
    pub fn image_environment(&self) -> crate::exec::ImageRuntimeEnvironment {
        match &self.composition {
            Some(composition) => crate::exec::ImageRuntimeEnvironment {
                defaults: composition.image_env_defaults(),
                path_prepend: composition
                    .path_prepend_dirs()
                    .into_iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
            },
            None => crate::exec::ImageRuntimeEnvironment::default(),
        }
    }
}

/// A network mode with its parsed restricted-mode rules.
#[derive(Debug, Clone)]
pub struct CompiledNetwork {
    pub mode: SandboxNetworkMode,
    pub rules: EgressRules,
}

impl CompiledNetwork {
    /// `restricted` needs the trusted host-side proxy channel.
    pub fn requires_proxy(&self) -> bool {
        self.mode == SandboxNetworkMode::Restricted
    }

    /// `allow` inherits the host network; the other modes do not.
    pub fn blocks_host_network(&self) -> bool {
        self.mode != SandboxNetworkMode::Allow
    }
}

/// Explicit Linux namespace requests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NamespaceRequest {
    pub pid: bool,
    pub ipc: bool,
    pub user: bool,
    pub uts: bool,
    pub cgroup: bool,
}

impl NamespaceRequest {
    /// Whether the request names at least one Linux namespace.
    pub fn any(&self) -> bool {
        self.pid || self.ipc || self.user || self.uts || self.cgroup
    }

    /// The policy key names, for the execution report.
    pub fn mechanism_names(&self) -> Vec<&'static str> {
        let mut names = Vec::new();
        for (enabled, name) in [
            (self.pid, "pid"),
            (self.ipc, "ipc"),
            (self.user, "user"),
            (self.uts, "uts"),
            (self.cgroup, "cgroup"),
        ] {
            if enabled {
                names.push(name);
            }
        }
        names
    }
}

/// Validated native cgroup v2 control-file writes, not yet applied.
///
/// The map preserves the kernel's own file names and raw values; this type
/// performs no unit conversion or per-file interpretation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CgroupWrites {
    writes: BTreeMap<String, String>,
}

impl CgroupWrites {
    /// The controllers the requested files belong to.
    pub fn controllers(&self) -> BTreeSet<String> {
        self.writes
            .keys()
            .filter_map(|file| crate::cgroup_file::controller_of(file).map(str::to_string))
            .collect()
    }

    /// `true` when no control file was requested.
    pub fn is_empty(&self) -> bool {
        self.writes.is_empty()
    }

    /// The files and values to write, in stable basename order.
    pub fn files(&self) -> impl Iterator<Item = (&str, &str)> {
        self.writes
            .iter()
            .map(|(file, value)| (file.as_str(), value.as_str()))
    }

    /// One requested native value.
    pub fn get(&self, file: &str) -> Option<&str> {
        self.writes.get(file).map(String::as_str)
    }
}

/// The pinned built-in seccomp profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeccompProfile {
    pub name: &'static str,
}

/// Compile and validate a policy schema.
///
/// The function performs no host I/O. The native cgroup map is checked at the
/// generic basename boundary (no path traversal, lifecycle/status/command
/// interfaces, empty values); the kernel remains authoritative for each
/// value's format and range when the execution is created.
pub fn compile(policy: &SandboxPolicy) -> Result<CompiledSandboxPolicy> {
    if policy.version != SANDBOX_POLICY_VERSION {
        return Err(SandboxError::UnsupportedPolicy(format!(
            "policy schema version {} is not supported (expected {SANDBOX_POLICY_VERSION})",
            policy.version
        )));
    }

    if !policy.enabled {
        let requests_constraints = policy.filesystem.is_some()
            || policy.network.is_some()
            || policy.process.is_some()
            || policy.resource.is_some()
            || policy.syscall.is_some();
        if requests_constraints {
            return Err(SandboxError::InvalidPolicy(
                "a disabled sandbox policy must not carry constraints".to_string(),
            ));
        }
    }

    let mut normalized = policy.clone();
    normalized.version = SANDBOX_POLICY_VERSION;
    normalized.enforcement = SandboxEnforcement::Required;

    let filesystem = policy
        .filesystem
        .as_ref()
        .map(compile_filesystem)
        .transpose()?;
    if let (Some(filesystem), Some(normalized_filesystem)) =
        (&filesystem, normalized.filesystem.as_mut())
    {
        normalized_filesystem.access.read = filesystem
            .read
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        normalized_filesystem.access.write = filesystem
            .write
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        if let Some(composition) = &filesystem.composition {
            normalized_filesystem.composition = Some(normalize_composition(composition));
        }
        normalized_filesystem
            .mounts
            .sort_by(|left, right| left.target.cmp(&right.target));
    }

    let network = match &policy.network {
        Some(network) => {
            let egress = network.egress.as_ref();
            let (allow, deny) = match egress {
                Some(egress) => (egress.allow.clone(), egress.deny.clone()),
                None => (Vec::new(), Vec::new()),
            };
            if network.mode != SandboxNetworkMode::Restricted && egress.is_some() {
                return Err(SandboxError::InvalidPolicy(
                    "network.egress rules are only meaningful for mode `restricted`".to_string(),
                ));
            }
            let rules = EgressRules::parse(&allow, &deny)?;
            let mut normalized_allow = allow;
            let mut normalized_deny = deny;
            normalized_allow.sort();
            normalized_allow.dedup();
            normalized_deny.sort();
            normalized_deny.dedup();
            if let Some(normalized_egress) = normalized
                .network
                .as_mut()
                .and_then(|network| network.egress.as_mut())
            {
                normalized_egress.allow = normalized_allow;
                normalized_egress.deny = normalized_deny;
            }
            Some(CompiledNetwork {
                mode: network.mode,
                rules,
            })
        }
        None => None,
    };

    let namespaces = match policy
        .process
        .as_ref()
        .and_then(|p| p.linux_namespaces.as_ref())
    {
        Some(namespaces) => compile_namespaces(namespaces)?,
        None => NamespaceRequest::default(),
    };

    let cgroup = match policy.resource.as_ref() {
        Some(resource) => Some(compile_cgroup(&resource.cgroup_v2)?),
        None => None,
    };

    let seccomp = match policy.syscall.as_ref() {
        Some(syscall) => {
            if syscall.seccomp.profile != SECCOMP_PROFILE_INTERACTIVE_V1 {
                return Err(SandboxError::UnsupportedPolicy(format!(
                    "unknown seccomp profile `{}`; this build only pins `{SECCOMP_PROFILE_INTERACTIVE_V1}`",
                    syscall.seccomp.profile
                )));
            }
            Some(SeccompProfile {
                name: SECCOMP_PROFILE_INTERACTIVE_V1,
            })
        }
        None => None,
    };

    let digest = policy_digest(&normalized)?;
    Ok(CompiledSandboxPolicy {
        normalized,
        digest,
        filesystem,
        network,
        namespaces,
        cgroup,
        seccomp,
        enforcement: SandboxEnforcement::Required,
    })
}

/// The mechanisms this compiled policy requests, for evidence.
pub fn requested_mechanisms(policy: &CompiledSandboxPolicy) -> Vec<String> {
    let mut mechanisms = Vec::new();
    if let Some(filesystem) = &policy.filesystem {
        if filesystem.composition.is_some() {
            mechanisms.push("filesystem.erofs".to_string());
        } else {
            mechanisms.push("filesystem.access".to_string());
        }
    }
    if let Some(network) = &policy.network {
        let mode = match network.mode {
            SandboxNetworkMode::Allow => "allow",
            SandboxNetworkMode::Deny => "deny",
            SandboxNetworkMode::Restricted => "restricted",
        };
        mechanisms.push(format!("network.{mode}"));
    }
    let namespaces = policy.namespaces.mechanism_names();
    if !namespaces.is_empty() {
        mechanisms.push(format!("process.linux_namespaces.{}", namespaces.join(",")));
    }
    if policy.cgroup.is_some() {
        mechanisms.push("resource.cgroup_v2".to_string());
    }
    if policy.seccomp.is_some() {
        mechanisms.push("syscall.seccomp".to_string());
    }
    mechanisms
}

fn compile_filesystem(filesystem: &SandboxFilesystemPolicy) -> Result<CompiledFilesystem> {
    validate_filesystem_declaration(filesystem)?;
    let read = &filesystem.access.read;
    let write = &filesystem.access.write;
    let composition = filesystem.composition.as_ref();
    let mut read_paths: Vec<PathBuf> = read
        .iter()
        .map(|path| validate_path(path))
        .collect::<Result<Vec<_>>>()?;
    let mut write_paths: Vec<PathBuf> = write
        .iter()
        .map(|path| validate_path(path))
        .collect::<Result<Vec<_>>>()?;
    read_paths.sort();
    read_paths.dedup();
    write_paths.sort();
    write_paths.dedup();
    // A writable path is visible; keeping it only in `write` avoids a
    // contradictory read-only and read-write mount of the same path.
    read_paths.retain(|path| !write_paths.contains(path));
    // A nested read-only path under a writable parent (or vice versa) cannot
    // be honoured by both dimensions: one mount hides the other. Refusing is
    // the only truthful answer.
    for read in &read_paths {
        for write in &write_paths {
            if read.starts_with(write) || write.starts_with(read) {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem paths overlap: {} and {} request different access to the same tree",
                    read.display(),
                    write.display()
                )));
            }
        }
    }
    if composition.is_some() && (!read_paths.is_empty() || !write_paths.is_empty()) {
        return Err(SandboxError::InvalidPolicy(
            "filesystem.composition replaces filesystem.access; carrying both would \
             create two owners for the sandbox root"
                .to_string(),
        ));
    }
    Ok(CompiledFilesystem {
        read: read_paths,
        write: write_paths,
        composition: composition.map(compile_composition).transpose()?,
    })
}

/// Validate the client-safe declaration against the prepared composition.
///
/// The declaration is authoritative for what the client requested; the
/// composition is the Agent's trusted, verified materialization. A declaration
/// that has not been materialized is refused rather than silently ignored, and
/// a materialization that disagrees with the declaration is refused rather than
/// guessing which side is right.
fn validate_filesystem_declaration(filesystem: &SandboxFilesystemPolicy) -> Result<()> {
    let composition = filesystem.composition.as_ref();
    let has_declaration = filesystem.rootfs.is_some()
        || !filesystem.mounts.is_empty()
        || filesystem.workspace.is_some();
    if !has_declaration {
        return Ok(());
    }
    match &filesystem.rootfs {
        Some(SandboxFilesystemRoot::Local) => {
            if let Some(composition) = composition {
                if composition.base.is_some() {
                    return Err(SandboxError::InvalidPolicy(
                        "filesystem.rootfs Local cannot carry a prepared Base Runtime image"
                            .to_string(),
                    ));
                }
                if composition.base_writable {
                    return Err(SandboxError::InvalidPolicy(
                        "a Local RootFS cannot be writable".to_string(),
                    ));
                }
            } else if !filesystem.mounts.is_empty() || filesystem.workspace.is_some() {
                return Err(SandboxError::InvalidPolicy(
                    "filesystem mounts/workspace require a prepared Host-root composition"
                        .to_string(),
                ));
            }
        }
        Some(SandboxFilesystemRoot::Image { digest, writable }) => {
            validate_image_digest(digest)?;
            let Some(composition) = composition else {
                return Err(SandboxError::InvalidPolicy(
                    "filesystem.rootfs image was not prepared; the Agent must materialize the declaration"
                        .to_string(),
                ));
            };
            let Some(base) = composition.base.as_ref() else {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem.rootfs digest `{digest}` was not prepared as a Base Runtime"
                )));
            };
            if base.digest != *digest {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem.rootfs digest `{digest}` does not match the prepared Base Runtime `{}`",
                    base.digest
                )));
            }
            let writable = writable.unwrap_or(false);
            if composition.base_writable != writable {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem.rootfs writable={writable} does not match the prepared Base Runtime writable={}",
                    composition.base_writable
                )));
            }
        }
        None => {
            if composition.is_none()
                && (!filesystem.mounts.is_empty() || filesystem.workspace.is_some())
            {
                return Err(SandboxError::InvalidPolicy(
                    "filesystem mounts/workspace require an image RootFS or a prepared Host-root composition"
                        .to_string(),
                ));
            }
            if composition.is_some_and(|composition| composition.base_writable) {
                return Err(SandboxError::InvalidPolicy(
                    "a writable RootFS requires an explicit filesystem.rootfs image selection"
                        .to_string(),
                ));
            }
        }
    }

    if !filesystem.mounts.is_empty() {
        let Some(composition) = composition else {
            return Err(SandboxError::InvalidPolicy(
                "filesystem.mounts was not prepared; the Agent must materialize the declaration"
                    .to_string(),
            ));
        };
        let mut targets = BTreeSet::new();
        for mount in &filesystem.mounts {
            if !mount.read_only {
                return Err(SandboxError::InvalidPolicy(
                    "filesystem.mounts is read-only in the first implementation".to_string(),
                ));
            }
            let target = validate_toolchain_target(&mount.target)?;
            if !targets.insert(target) {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem.mounts target `{}` is duplicated",
                    mount.target
                )));
            }
            let SandboxMountSource::Image { digest } = &mount.source;
            validate_image_digest(digest)?;
            let Some(toolchain) = composition
                .toolchains
                .iter()
                .find(|toolchain| toolchain.target == mount.target)
            else {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem.mounts target `{}` was not prepared",
                    mount.target
                )));
            };
            if toolchain.digest != *digest {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem.mounts digest for `{}` does not match the prepared image",
                    mount.target
                )));
            }
        }
        if composition.toolchains.len() != filesystem.mounts.len() {
            return Err(SandboxError::InvalidPolicy(
                "filesystem.mounts does not match the prepared toolchain set".to_string(),
            ));
        }
    }

    if let Some(workspace) = &filesystem.workspace {
        let Some(composition) = composition else {
            return Err(SandboxError::InvalidPolicy(
                "filesystem.workspace was not prepared; the Agent must resolve the selected resource"
                    .to_string(),
            ));
        };
        if composition.workspace.is_none() {
            return Err(SandboxError::InvalidPolicy(
                "filesystem.workspace requires a prepared writable workspace".to_string(),
            ));
        }
        match workspace {
            SandboxFilesystemWorkspace::Auto | SandboxFilesystemWorkspace::ProjectLocation => {}
            SandboxFilesystemWorkspace::Managed { workspace_id, name } => {
                if workspace_id.is_some() == name.is_some() {
                    return Err(SandboxError::InvalidPolicy(
                        "filesystem.workspace managed requires exactly one of workspace_id or name"
                            .to_string(),
                    ));
                }
                if let Some(workspace_id) = workspace_id {
                    if !is_valid_workspace_id(workspace_id) {
                        return Err(SandboxError::InvalidPolicy(format!(
                            "filesystem.workspace workspace_id `{workspace_id}` is not a valid ws_<uuid> identity"
                        )));
                    }
                }
                if let Some(name) = name {
                    validate_workspace_name(name).map_err(SandboxError::InvalidPolicy)?;
                }
            }
        }
    }
    Ok(())
}

fn compile_composition(composition: &SandboxFilesystemComposition) -> Result<CompiledComposition> {
    let base_env = validate_image_env(&composition.base_env, "filesystem.composition.base_env")?;
    if composition.base.is_none() && !base_env.is_empty() {
        return Err(SandboxError::InvalidPolicy(
            "filesystem.composition.base_env requires a Base Runtime image".to_string(),
        ));
    }
    if composition.base.is_none() && composition.base_writable {
        return Err(SandboxError::InvalidPolicy(
            "filesystem.composition.base_writable requires a Base Runtime image".to_string(),
        ));
    }
    let base = composition
        .base
        .as_ref()
        .map(|base| compile_image(base, Path::new("/"), base_env))
        .transpose()?;

    let workspace = match composition.workspace.as_ref() {
        Some(workspace_config) => {
            if workspace_config.image.is_some() && !workspace_config.lowers.is_empty() {
                return Err(SandboxError::InvalidPolicy(
                    "filesystem.composition.workspace carries both a legacy image and an ordered lower \
                     set; use exactly one representation"
                        .to_string(),
                ));
            }
            let requested_lowers = workspace_config.effective_lowers();
            if requested_lowers.len() > MAX_WORKSPACE_LOWERS {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem.composition.workspace accepts at most {MAX_WORKSPACE_LOWERS} ordered lowers"
                )));
            }
            let mut lowers = requested_lowers
                .into_iter()
                .map(|image| compile_image(image, Path::new("/workspace"), Vec::new()))
                .collect::<Result<Vec<_>>>()?;
            let mut seen = std::collections::BTreeSet::new();
            for lower in &lowers {
                if !seen.insert(lower.digest.clone()) {
                    return Err(SandboxError::InvalidPolicy(format!(
                        "filesystem.composition.workspace repeats the lower digest {}",
                        lower.digest
                    )));
                }
            }
            lowers.shrink_to_fit();
            let write = validate_path(&workspace_config.write)?;
            if write == Path::new("/") {
                return Err(SandboxError::InvalidPolicy(
                    "filesystem.composition.workspace.write must name a bounded \
                     Agent-owned directory, not the host root"
                        .to_string(),
                ));
            }
            if workspace_config.ownership == SandboxWorkspaceOwnership::ProjectLocation
                && !lowers.is_empty()
            {
                return Err(SandboxError::InvalidPolicy(
                    "filesystem.composition.workspace cannot combine a Project Location with a \
                     Project EROFS lower; the writable upper of a Project Location is user-owned"
                        .to_string(),
                ));
            }
            Some(CompiledWorkspace {
                lowers,
                write,
                ownership: workspace_config.ownership,
            })
        }
        None => {
            if base.is_some() {
                return Err(SandboxError::InvalidPolicy(
                    "filesystem.composition requires workspace.write so the user has a writable tree"
                        .to_string(),
                ));
            }
            None
        }
    };

    let mut toolchains = compile_toolchains(composition)?;
    if base.is_none() && workspace.is_none() && toolchains.is_empty() {
        return Err(SandboxError::InvalidPolicy(
            "filesystem.composition requires a Base Runtime, a Workspace or a Toolchain"
                .to_string(),
        ));
    }
    toolchains.shrink_to_fit();
    Ok(CompiledComposition {
        base,
        base_writable: composition.base_writable,
        workspace,
        toolchains,
    })
}

fn compile_toolchains(composition: &SandboxFilesystemComposition) -> Result<Vec<CompiledImage>> {
    let mut toolchains = composition
        .toolchains
        .iter()
        .enumerate()
        .map(|(index, toolchain)| {
            let target = validate_toolchain_target(&toolchain.target)?;
            let env = validate_image_env(
                &toolchain.env,
                &format!("filesystem.composition.toolchains[{index}].env"),
            )?;
            let path_prepend = toolchain
                .path_prepend
                .as_deref()
                .map(validate_path_prepend)
                .transpose()?;
            compile_image(
                &SandboxImageRef {
                    digest: toolchain.digest.clone(),
                    source: toolchain.source.clone(),
                },
                &target,
                env,
            )
            .map(|mut image| {
                image.path_prepend = path_prepend;
                image
            })
        })
        .collect::<Result<Vec<_>>>()?;
    toolchains.sort_by(|left, right| left.target.cmp(&right.target));
    for pair in toolchains.windows(2) {
        if let [left, right] = pair {
            if left.target == right.target {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem.composition toolchain target {} is duplicated",
                    left.target.display()
                )));
            }
        }
    }
    validate_tool_env_precedence(&toolchains)?;
    Ok(toolchains)
}

fn compile_image(
    image: &SandboxImageRef,
    target: &Path,
    env: Vec<(String, String)>,
) -> Result<CompiledImage> {
    validate_image_digest(&image.digest)?;
    let source = validate_path(&image.source)?;
    Ok(CompiledImage {
        digest: image.digest.clone(),
        source,
        target: target.to_path_buf(),
        env,
        path_prepend: None,
    })
}

/// Bound on the number of Config Env defaults accepted from one image.
///
/// This mirrors `nession_erofs::oci::usage`'s bounded input: the Agent
/// parses the Config, and the Sandbox independently re-validates the prepared
/// policy as a trust boundary.
const MAX_IMAGE_ENV_ENTRIES: usize = 128;
const MAX_IMAGE_ENV_KEY_BYTES: usize = 255;
const MAX_IMAGE_ENV_VALUE_BYTES: usize = 16 * 1024;
const MAX_IMAGE_ENV_TOTAL_BYTES: usize = 64 * 1024;

/// Validate one image's standard Config `Env` defaults.
///
/// Invalid names, NUL/control characters, over-budget input and a dangerous
/// reserved variable fail closed. Variables the execution itself owns
/// (`TERM`, locale, `HOME`, `PWD`, `TMPDIR`) are dropped deterministically:
/// the Sandbox value wins and the image never supplies it. Duplicate names
/// within one image are last-wins (standard container semantics).
fn validate_image_env(
    defaults: &[SandboxImageEnvDefault],
    field: &str,
) -> Result<Vec<(String, String)>> {
    if defaults.len() > MAX_IMAGE_ENV_ENTRIES {
        return Err(SandboxError::InvalidPolicy(format!(
            "{field} has {} entries, above the bounded maximum {MAX_IMAGE_ENV_ENTRIES}",
            defaults.len()
        )));
    }
    let mut merged: Vec<(String, String)> = Vec::new();
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_bytes = 0usize;
    for (index, entry) in defaults.iter().enumerate() {
        validate_env_name(&entry.name).map_err(|reason| {
            SandboxError::InvalidPolicy(format!("{field}[{index}].name: {reason}"))
        })?;
        if entry.value.contains('\0') || entry.value.chars().any(char::is_control) {
            return Err(SandboxError::InvalidPolicy(format!(
                "{field}[{index}].value for {} must not contain NUL or control characters",
                entry.name
            )));
        }
        if entry.name.len() > MAX_IMAGE_ENV_KEY_BYTES {
            return Err(SandboxError::InvalidPolicy(format!(
                "{field}[{index}].name is longer than {MAX_IMAGE_ENV_KEY_BYTES} bytes"
            )));
        }
        if entry.value.len() > MAX_IMAGE_ENV_VALUE_BYTES {
            return Err(SandboxError::InvalidPolicy(format!(
                "{field}[{index}].value for {} is longer than {MAX_IMAGE_ENV_VALUE_BYTES} bytes",
                entry.name
            )));
        }
        total_bytes = total_bytes
            .saturating_add(entry.name.len())
            .saturating_add(entry.value.len());
        if total_bytes > MAX_IMAGE_ENV_TOTAL_BYTES {
            return Err(SandboxError::InvalidPolicy(format!(
                "{field} exceeds the bounded total of {MAX_IMAGE_ENV_TOTAL_BYTES} bytes"
            )));
        }
        if let Some(reason) = forbidden_image_env_reason(&entry.name) {
            return Err(SandboxError::InvalidPolicy(format!(
                "{field}[{index}].name: {} is reserved by the Sandbox ({reason}); \
                 an image Config cannot set it",
                entry.name
            )));
        }
        if execution_owned_image_env(&entry.name) {
            // The execution owns this variable; the image value is ignored,
            // never applied as a default.
            continue;
        }
        match positions.get(&entry.name) {
            Some(&position) => {
                if let Some(slot) = merged.get_mut(position) {
                    slot.1 = entry.value.clone();
                }
            }
            None => {
                positions.insert(entry.name.clone(), merged.len());
                merged.push((entry.name.clone(), entry.value.clone()));
            }
        }
    }
    Ok(merged)
}

/// A dangerous variable that an image Config Env may never set.
///
/// The image is untrusted input for environment purposes: it is never an
/// authorization capability. `PATH` is deliberately included because this
/// phase's only PATH contribution is a toolchain's `path.prepend` relative to
/// a validated mount target; a Config `PATH` would search outside the mounts.
fn forbidden_image_env_reason(key: &str) -> Option<&'static str> {
    match key {
        "PATH" => Some("PATH is composed from mounted executable directories"),
        "LD_PRELOAD" | "LD_LIBRARY_PATH" | "LD_AUDIT" | "LD_DEBUG" => {
            Some("the dynamic loader is owned by the native root")
        }
        "BASH_ENV" | "ENV" | "ZDOTDIR" | "SHELL" | "IFS" => {
            Some("shell startup and parsing are owned by the Session")
        }
        "PROMPT_COMMAND" | "PS1" => Some("the Session shell adapter owns the prompt"),
        "TMUX" | "TMUX_PANE" | "TMUX_TMPDIR" => {
            Some("the terminal and tmux control surface are owned by Nession")
        }
        "SSH_AUTH_SOCK"
        | "SSH_AGENT_PID"
        | "GPG_AGENT_INFO"
        | "DBUS_SESSION_BUS_ADDRESS"
        | "XDG_RUNTIME_DIR" => Some("host control sockets are masked by the Sandbox"),
        "HTTP_PROXY" | "HTTPS_PROXY" | "ALL_PROXY" | "NO_PROXY" | "http_proxy" | "https_proxy"
        | "all_proxy" | "no_proxy" => Some("network egress policy is owned by the Sandbox"),
        "HOSTALIASES" | "RESOLV_HOST_CONF" => Some("resolver policy is owned by the Sandbox"),
        _ if key.starts_with("NESSON_") || key.starts_with("NESSION_") => {
            Some("Nession runtime variables are owned by Nession")
        }
        _ if key.starts_with("LD_") => Some("the dynamic loader is owned by the native root"),
        _ if key.ends_with("_PROXY") || key.ends_with("_proxy") => {
            Some("network egress policy is owned by the Sandbox")
        }
        _ => None,
    }
}

/// A runtime variable the execution itself owns.
///
/// These are not dangerous, but an image must not decide them: the private
/// runtime directories, terminal and locale are execution facts. The image
/// value is dropped so the Sandbox/backend value is the only one.
fn execution_owned_image_env(key: &str) -> bool {
    matches!(
        key,
        "HOME" | "PWD" | "OLDPWD" | "TMPDIR" | "TERM" | "LANG" | "LC_ALL" | "LC_CTYPE"
    ) || key.starts_with("LC_")
}

fn validate_env_name(name: &str) -> std::result::Result<(), String> {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return Err("the variable name must not be empty".to_string());
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return Err(format!(
            "environment variable name {name:?} must start with a letter or `_`"
        ));
    }
    if !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        return Err(format!(
            "environment variable name {name:?} may contain only ASCII letters, digits and `_`"
        ));
    }
    Ok(())
}

/// Resolve an advisory relative executable directory, refusing every escape.
fn validate_path_prepend(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() {
        return Err(SandboxError::InvalidPolicy(
            "filesystem.composition toolchain path_prepend must not be empty".to_string(),
        ));
    }
    if raw.starts_with('/') || raw.ends_with('/') {
        return Err(SandboxError::InvalidPolicy(format!(
            "filesystem.composition toolchain path_prepend `{raw}` must be relative without a trailing '/'"
        )));
    }
    if raw.contains('\0') || raw.chars().any(char::is_control) {
        return Err(SandboxError::InvalidPolicy(
            "filesystem.composition toolchain path_prepend must not contain NUL or control characters"
                .to_string(),
        ));
    }
    if raw
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(SandboxError::InvalidPolicy(format!(
            "filesystem.composition toolchain path_prepend `{raw}` must be a normalized relative path"
        )));
    }
    Ok(PathBuf::from(raw))
}

/// Refuse conflicting equal-precedence tool defaults.
///
/// Base defaults sit below tool defaults. Two tool images are equal
/// precedence, so a shared key with the same value is deduplicated and a
/// shared key with different values is refused with both mount targets named;
/// the outcome must never depend on mount order.
fn validate_tool_env_precedence(toolchains: &[CompiledImage]) -> Result<()> {
    let mut seen: BTreeMap<&str, (&str, &Path)> = BTreeMap::new();
    for image in toolchains {
        for (name, value) in &image.env {
            match seen.get(name.as_str()) {
                Some((existing_value, target)) if *existing_value != value => {
                    return Err(SandboxError::InvalidPolicy(format!(
                        "toolchain images {} and {} both set {name} to different values; \
                         equal-precedence tool defaults must agree",
                        target.display(),
                        image.target.display()
                    )));
                }
                Some(_) => {}
                None => {
                    seen.insert(name.as_str(), (value.as_str(), image.target.as_path()));
                }
            }
        }
    }
    Ok(())
}

fn validate_image_digest(digest: &str) -> Result<()> {
    let hex = digest.strip_prefix("sha256:").ok_or_else(|| {
        SandboxError::InvalidPolicy(format!(
            "filesystem.composition image digest `{digest}` must be sha256:<64 lowercase hex>"
        ))
    })?;
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(SandboxError::InvalidPolicy(format!(
            "filesystem.composition image digest `{digest}` must be sha256:<64 lowercase hex>"
        )));
    }
    Ok(())
}

/// V1 toolchains are exactly `/opt/<name>`: no arbitrary overlapping root
/// composition or ordering language.
fn validate_toolchain_target(raw: &str) -> Result<PathBuf> {
    let path = validate_path(raw)?;
    let components: Vec<_> = path.components().collect();
    let (Some(opt), Some(name)) = (components.get(1), components.get(2)) else {
        return Err(invalid_toolchain_target(raw));
    };
    let valid = components.len() == 3
        && matches!(components.first(), Some(Component::RootDir))
        && matches!(opt, Component::Normal(opt) if opt.to_str() == Some("opt"))
        && matches!(name, Component::Normal(name) if name.to_str().is_some_and(|name| {
            !name.is_empty()
                && name.len() <= 63
                && name.bytes().enumerate().all(|(index, byte)| {
                    matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-')
                        && !(index == 0 && matches!(byte, b'.' | b'_' | b'-'))
                })
        }));
    if !valid {
        return Err(invalid_toolchain_target(raw));
    }
    Ok(path)
}

fn invalid_toolchain_target(raw: &str) -> SandboxError {
    SandboxError::InvalidPolicy(format!(
        "filesystem.composition toolchain target `{raw}` must be /opt/<lowercase name>"
    ))
}

fn normalize_composition(composition: &CompiledComposition) -> SandboxFilesystemComposition {
    SandboxFilesystemComposition {
        base: composition.base.as_ref().map(normalized_image),
        base_writable: composition.base_writable,
        workspace: composition
            .workspace
            .as_ref()
            .map(|workspace| SandboxWorkspace {
                image: None,
                lowers: workspace.lowers.iter().map(normalized_image).collect(),
                write: workspace.write.to_string_lossy().into_owned(),
                ownership: workspace.ownership,
            }),
        toolchains: composition
            .toolchains
            .iter()
            .map(|image| SandboxToolchainImage {
                digest: image.digest.clone(),
                source: image.source.to_string_lossy().into_owned(),
                target: image.target.to_string_lossy().into_owned(),
                env: normalized_env(&image.env),
                path_prepend: image
                    .path_prepend
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned()),
            })
            .collect(),
        base_env: composition
            .base
            .as_ref()
            .map(|base| normalized_env(&base.env))
            .unwrap_or_default(),
    }
}

fn normalized_env(env: &[(String, String)]) -> Vec<SandboxImageEnvDefault> {
    env.iter()
        .map(|(name, value)| SandboxImageEnvDefault {
            name: name.clone(),
            value: value.clone(),
        })
        .collect()
}

fn normalized_image(image: &CompiledImage) -> SandboxImageRef {
    SandboxImageRef {
        digest: image.digest.clone(),
        source: image.source.to_string_lossy().into_owned(),
    }
}

fn validate_path(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() {
        return Err(SandboxError::InvalidPolicy(
            "filesystem paths must not be empty".to_string(),
        ));
    }
    if raw.contains('\0') {
        return Err(SandboxError::InvalidPolicy(
            "filesystem paths must not contain NUL".to_string(),
        ));
    }
    if raw
        .split('/')
        .any(|segment| segment == "." || segment == "..")
    {
        return Err(SandboxError::InvalidPolicy(format!(
            "filesystem path `{raw}` must be normalized (no `.` or `..`)"
        )));
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(SandboxError::InvalidPolicy(format!(
            "filesystem path `{raw}` must be absolute"
        )));
    }
    for component in path.components() {
        match component {
            Component::RootDir | Component::Normal(_) => {}
            Component::CurDir | Component::ParentDir | Component::Prefix(_) => {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem path `{raw}` must be normalized (no `.` or `..`)"
                )));
            }
        }
    }
    Ok(path.to_path_buf())
}

fn compile_namespaces(namespaces: &SandboxLinuxNamespaces) -> Result<NamespaceRequest> {
    if namespaces.cgroup && !namespaces.user {
        // bwrap can create a cgroup namespace only in a user namespace it
        // controls. The backend may add a user namespace internally, but the
        // policy must not claim a guarantee combination it did not request.
        return Err(SandboxError::InvalidPolicy(
            "process.linux_namespaces.cgroup requires process.linux_namespaces.user".to_string(),
        ));
    }
    Ok(NamespaceRequest {
        pid: namespaces.pid,
        ipc: namespaces.ipc,
        user: namespaces.user,
        uts: namespaces.uts,
        cgroup: namespaces.cgroup,
    })
}

fn compile_cgroup(cgroup: &SandboxCgroupV2Policy) -> Result<CgroupWrites> {
    if cgroup.0.is_empty() {
        return Err(SandboxError::InvalidPolicy(
            "resource.cgroup_v2 requests no limit".to_string(),
        ));
    }
    let mut writes = BTreeMap::new();
    for (file, value) in &cgroup.0 {
        crate::cgroup_file::validate_key(file).map_err(SandboxError::InvalidPolicy)?;
        crate::cgroup_file::validate_value(value).map_err(SandboxError::InvalidPolicy)?;
        writes.insert(file.clone(), value.clone());
    }
    Ok(CgroupWrites { writes })
}

fn policy_digest(policy: &SandboxPolicy) -> Result<String> {
    let canonical = serde_json::to_vec(policy).map_err(|error| {
        SandboxError::InvalidPolicy(format!(
            "policy cannot be serialized for its digest: {error}"
        ))
    })?;
    Ok(hex_sha256(&canonical))
}

/// Lower-case hex SHA-256.
pub fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(value: serde_json::Value) -> SandboxPolicy {
        serde_json::from_value(value).expect("fixture parses")
    }

    #[test]
    fn native_cgroup_values_pass_through_without_application_parsers() {
        let compiled = compile(&policy(serde_json::json!({
            "enabled": true,
            "resource": { "cgroup_v2": {
                "cpu.weight": "100",
                "memory.high": "max",
                "io.max": "8:16 rbps=2097152",
                "cpuset.cpus": "0-3"
            } }
        })))
        .expect("native controller files are not restricted to a four-key allowlist");
        let cgroup = compiled.cgroup.expect("compiled cgroup writes");
        assert_eq!(cgroup.get("cpu.weight"), Some("100"));
        assert_eq!(cgroup.get("io.max"), Some("8:16 rbps=2097152"));
        assert_eq!(
            cgroup.controllers(),
            ["cpu", "cpuset", "io", "memory"]
                .into_iter()
                .map(str::to_string)
                .collect()
        );

        for bad in [
            "cgroup.procs",
            "cgroup.threads",
            "memory.stat",
            "memory.reclaim",
            "../memory.max",
            "/sys/fs/cgroup/memory.max",
            "a/b",
        ] {
            let error = compile(&policy(serde_json::json!({
                "enabled": true,
                "resource": { "cgroup_v2": { bad: "1" } }
            })))
            .expect_err("malformed/lifecycle keys must fail closed");
            assert!(
                matches!(error, SandboxError::InvalidPolicy(_)),
                "{bad}: {error}"
            );
        }

        let error = compile(&policy(serde_json::json!({
            "enabled": true,
            "resource": { "cgroup_v2": { "memory.max": "" } }
        })))
        .expect_err("an empty native value must fail closed");
        assert!(matches!(error, SandboxError::InvalidPolicy(_)));
    }

    #[test]
    fn cgroup_namespace_requires_a_user_namespace_request() {
        let error = compile(&policy(serde_json::json!({
            "enabled": true,
            "process": { "linux_namespaces": { "cgroup": true } }
        })))
        .expect_err("cgroup namespace without a user namespace is not a valid request");
        assert!(matches!(error, SandboxError::InvalidPolicy(_)));
    }

    #[test]
    fn a_disabled_policy_may_not_carry_constraints() {
        let error = compile(&policy(serde_json::json!({
            "enabled": false,
            "network": { "mode": "deny" }
        })))
        .expect_err("disabled with constraints is contradictory");
        assert!(matches!(error, SandboxError::InvalidPolicy(_)));
    }

    #[test]
    fn unknown_versions_are_unsupported_not_interpreted() {
        let error = compile(&policy(serde_json::json!({
            "version": 2,
            "enabled": true
        })))
        .expect_err("unknown schema version");
        assert!(matches!(error, SandboxError::UnsupportedPolicy(_)));
    }

    #[test]
    fn egress_rules_are_rejected_outside_restricted_mode() {
        let error = compile(&policy(serde_json::json!({
            "enabled": true,
            "network": { "mode": "deny", "egress": { "allow": ["example.com"] } }
        })))
        .expect_err("egress rules in deny mode are a contradiction");
        assert!(matches!(error, SandboxError::InvalidPolicy(_)));
    }

    #[test]
    fn unknown_seccomp_profiles_are_unsupported() {
        let error = compile(&policy(serde_json::json!({
            "enabled": true,
            "syscall": { "seccomp": { "profile": "mine" } }
        })))
        .expect_err("only the pinned profile exists");
        assert!(matches!(error, SandboxError::UnsupportedPolicy(_)));
    }

    #[test]
    fn relative_or_unnormalized_paths_are_rejected() {
        for bad in ["workspace", "/workspace/../etc", "/tmp/./x"] {
            let error = compile(&policy(serde_json::json!({
                "enabled": true,
                "filesystem": { "access": { "read": [bad] } }
            })))
            .expect_err("path must be absolute and normalized");
            assert!(matches!(error, SandboxError::InvalidPolicy(_)));
        }
    }

    #[test]
    fn overlapping_read_and_write_paths_are_refused() {
        for (read, write) in [
            ("/workspace/vendor", "/workspace"),
            ("/workspace", "/workspace/tmp"),
        ] {
            let error = compile(&policy(serde_json::json!({
                "enabled": true,
                "filesystem": { "access": { "read": [read], "write": [write] } }
            })))
            .expect_err("two access modes for one tree is contradictory");
            assert!(matches!(error, SandboxError::InvalidPolicy(_)));
        }
    }

    #[test]
    fn write_paths_are_visible_and_not_duplicated_as_read_only() {
        let compiled = compile(&policy(serde_json::json!({
            "enabled": true,
            "filesystem": { "access": { "read": ["/usr", "/workspace"], "write": ["/workspace"] } }
        })))
        .expect("valid policy");
        let filesystem = compiled.filesystem.expect("filesystem compiled");
        assert!(filesystem.is_writable(Path::new("/workspace/src")));
        assert!(filesystem.is_visible(Path::new("/usr/bin")));
        assert!(!filesystem.is_visible(Path::new("/etc")));
        assert_eq!(filesystem.read, vec![PathBuf::from("/usr")]);
    }

    fn composition_policy() -> serde_json::Value {
        serde_json::json!({
            "enabled": true,
            "filesystem": {
                "access": { "read": [], "write": [] },
                "composition": {
                    "base": {
                        "digest": format!("sha256:{}", "a".repeat(64)),
                        "source": "/data/erofs/sha256/base"
                    },
                    "workspace": {
                        "image": {
                            "digest": format!("sha256:{}", "b".repeat(64)),
                            "source": "/data/erofs/sha256/source"
                        },
                        "write": "/data/sandbox/executions/e1/workspace"
                    },
                    "toolchains": [
                        {
                            "digest": format!("sha256:{}", "d".repeat(64)),
                            "source": "/data/erofs/sha256/rust",
                            "target": "/opt/rust"
                        },
                        {
                            "digest": format!("sha256:{}", "c".repeat(64)),
                            "source": "/data/erofs/sha256/node",
                            "target": "/opt/node"
                        }
                    ]
                }
            }
        })
    }

    #[test]
    fn a_host_root_composition_compiles_a_toolchain_without_a_base() {
        let tool = format!("sha256:{}", "c".repeat(64));
        let compiled = compile(&policy(serde_json::json!({
            "enabled": true,
            "filesystem": {
                "access": { "read": [], "write": [] },
                "rootfs": { "kind": "local" },
                "mounts": [{
                    "source": { "kind": "image", "digest": tool },
                    "target": "/opt/tool",
                    "read_only": true,
                }],
                "composition": {
                    "toolchains": [{
                        "digest": tool,
                        "source": "/data/erofs/sha256/tool",
                        "target": "/opt/tool",
                    }],
                },
            },
        })))
        .expect("a Local RootFS may carry a toolchain without a Base Runtime");
        let composition = compiled
            .filesystem
            .expect("filesystem")
            .composition
            .expect("composition");
        assert!(composition.base.is_none());
        assert!(composition.workspace.is_none());
        assert!(!composition.base_writable);
        assert_eq!(composition.toolchains.len(), 1);
        assert_eq!(composition.toolchains[0].target, PathBuf::from("/opt/tool"));
        assert!(composition.image_env_defaults().is_empty());
    }

    #[test]
    fn a_host_root_composition_with_a_workspace_keeps_the_workspace_view() {
        let tool = format!("sha256:{}", "c".repeat(64));
        let compiled = compile(&policy(serde_json::json!({
            "enabled": true,
            "filesystem": {
                "access": { "read": [], "write": [] },
                "rootfs": { "kind": "local" },
                "workspace": { "kind": "auto" },
                "mounts": [{
                    "source": { "kind": "image", "digest": tool },
                    "target": "/opt/tool",
                    "read_only": true,
                }],
                "composition": {
                    "workspace": {
                        "write": "/data/sandbox/executions/e1/workspace"
                    },
                    "toolchains": [{
                        "digest": tool,
                        "source": "/data/erofs/sha256/tool",
                        "target": "/opt/tool",
                    }],
                },
            },
        })))
        .expect("a Host-root composition compiles with a Workspace and toolchain");
        let filesystem = compiled.filesystem.expect("filesystem");
        let probes = filesystem.composition_probes();
        let composition = filesystem.composition.expect("composition");
        assert!(composition.base.is_none());
        assert_eq!(
            composition
                .workspace
                .as_ref()
                .map(|workspace| workspace.write.clone()),
            Some(PathBuf::from("/data/sandbox/executions/e1/workspace"))
        );
        assert_eq!(probes.len(), 2);
    }

    #[test]
    fn a_local_root_cannot_carry_a_prepared_base_and_a_host_root_never_writes_its_root() {
        let base = format!("sha256:{}", "a".repeat(64));
        let error = compile(&policy(serde_json::json!({
            "enabled": true,
            "filesystem": {
                "access": { "read": [], "write": [] },
                "rootfs": { "kind": "local" },
                "composition": {
                    "base": { "digest": base, "source": "/data/erofs/sha256/base" },
                    "workspace": { "write": "/data/sandbox/executions/e1/workspace" },
                },
            },
        })))
        .unwrap_err();
        assert!(
            format!("{error}").contains("Local cannot carry a prepared Base Runtime"),
            "{error}"
        );

        let tool = format!("sha256:{}", "c".repeat(64));
        let error = compile(&policy(serde_json::json!({
            "enabled": true,
            "filesystem": {
                "access": { "read": [], "write": [] },
                "composition": {
                    "base_writable": true,
                    "toolchains": [{
                        "digest": tool,
                        "source": "/data/erofs/sha256/tool",
                        "target": "/opt/tool",
                    }],
                },
            },
        })))
        .unwrap_err();
        assert!(
            format!("{error}").contains("base_writable requires a Base Runtime"),
            "{error}"
        );

        let error = compile(&policy(serde_json::json!({
            "enabled": true,
            "filesystem": {
                "access": { "read": [], "write": [] },
                "rootfs": { "kind": "local" },
                "composition": {},
            },
        })))
        .unwrap_err();
        assert!(
            format!("{error}").contains("requires a Base Runtime, a Workspace or a Toolchain"),
            "{error}"
        );
    }

    #[test]
    fn a_prepared_composition_compiles_and_sorts_its_toolchains() {
        let compiled = compile(&policy(composition_policy())).expect("valid composition");
        let filesystem = compiled.filesystem.expect("filesystem");
        let composition = filesystem.composition.expect("composition");
        assert_eq!(
            composition.base.as_ref().map(|base| base.target.clone()),
            Some(PathBuf::from("/"))
        );
        assert!(composition.workspace.as_ref().unwrap().has_lowers());
        assert_eq!(
            composition
                .toolchains
                .iter()
                .map(|image| image.target.display().to_string())
                .collect::<Vec<_>>(),
            vec!["/opt/node", "/opt/rust"]
        );
        assert!(
            compiled
                .normalized
                .filesystem
                .as_ref()
                .unwrap()
                .composition
                .as_ref()
                .unwrap()
                .toolchains[0]
                .target
                == "/opt/node"
        );
    }

    #[test]
    fn an_ordered_multi_lower_workspace_keeps_its_declared_order() {
        let mut value = composition_policy();
        value["filesystem"]["composition"]["workspace"]["image"] = serde_json::Value::Null;
        value["filesystem"]["composition"]["workspace"]["lowers"] = serde_json::json!([
            {
                "digest": format!("sha256:{}", "e".repeat(64)),
                "source": "/data/erofs/sha256/top"
            },
            {
                "digest": format!("sha256:{}", "f".repeat(64)),
                "source": "/data/erofs/sha256/bottom"
            }
        ]);
        let compiled = compile(&policy(value)).expect("valid multi-lower composition");
        let composition = compiled
            .filesystem
            .expect("filesystem")
            .composition
            .expect("composition");
        let workspace = composition.workspace.expect("workspace");
        assert_eq!(
            workspace.ordered_lower_digests(),
            vec![
                format!("sha256:{}", "e".repeat(64)),
                format!("sha256:{}", "f".repeat(64))
            ]
        );
    }

    #[test]
    fn a_legacy_image_and_an_ordered_lower_set_cannot_both_define_the_workspace() {
        let mut value = composition_policy();
        value["filesystem"]["composition"]["workspace"]["lowers"] = serde_json::json!([
            {
                "digest": format!("sha256:{}", "e".repeat(64)),
                "source": "/data/erofs/sha256/top"
            }
        ]);
        let error = compile(&policy(value)).unwrap_err();
        assert!(error.to_string().contains("both a legacy image"), "{error}");
    }

    #[test]
    fn a_writable_rootfs_requires_an_explicit_matching_selection() {
        let mut value = declaration_policy();
        value["filesystem"]["rootfs"]["writable"] = serde_json::json!(true);
        let error = compile(&policy(value)).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("prepared Base Runtime writable=false"),
            "{error}"
        );

        let mut value = declaration_policy();
        value["filesystem"]["rootfs"]["writable"] = serde_json::json!(true);
        value["filesystem"]["composition"]["base_writable"] = serde_json::json!(true);
        let compiled = compile(&policy(value)).expect("writable RootFS compiles");
        let composition = compiled
            .filesystem
            .expect("filesystem")
            .composition
            .expect("composition");
        assert!(composition.base_writable);
        assert!(compiled
            .normalized
            .filesystem
            .as_ref()
            .and_then(|filesystem| filesystem.composition.as_ref())
            .is_some_and(|composition| composition.base_writable));
    }

    #[test]
    fn composition_and_access_cannot_both_own_the_root() {
        let mut value = composition_policy();
        value["filesystem"]["access"]["read"] = serde_json::json!(["/usr"]);
        let error = compile(&policy(value)).expect_err("two filesystem owners");
        assert!(matches!(error, SandboxError::InvalidPolicy(_)));
    }

    #[test]
    fn a_project_location_workspace_cannot_carry_a_project_lower() {
        let mut value = composition_policy();
        value["filesystem"]["composition"]["workspace"]["ownership"] =
            serde_json::json!("project_location");
        let error = compile(&policy(value)).expect_err("external location with a lower");
        assert!(
            error.to_string().contains("Project Location"),
            "the refusal must name the incompatible Project Location: {error}"
        );

        let mut value = composition_policy();
        value["filesystem"]["composition"]["workspace"]["ownership"] =
            serde_json::json!("project_location");
        value["filesystem"]["composition"]["workspace"]
            .as_object_mut()
            .unwrap()
            .remove("image");
        let compiled = compile(&policy(value)).expect("an external location without a lower");
        let workspace = compiled
            .filesystem
            .expect("filesystem")
            .composition
            .expect("composition")
            .workspace
            .expect("workspace");
        assert_eq!(
            workspace.ownership,
            SandboxWorkspaceOwnership::ProjectLocation
        );
        assert!(!workspace.has_lowers());
    }

    fn declaration_policy() -> serde_json::Value {
        let mut value = composition_policy();
        value["filesystem"]["rootfs"] = serde_json::json!({
            "kind": "image",
            "digest": format!("sha256:{}", "a".repeat(64)),
        });
        value["filesystem"]["mounts"] = serde_json::json!([
            {
                "source": { "kind": "image", "digest": format!("sha256:{}", "d".repeat(64)) },
                "target": "/opt/rust",
                "read_only": true,
            },
            {
                "source": { "kind": "image", "digest": format!("sha256:{}", "c".repeat(64)) },
                "target": "/opt/node",
                "read_only": true,
            },
        ]);
        value["filesystem"]["workspace"] = serde_json::json!({
            "kind": "managed",
            "workspace_id": "ws_123e4567-e89b-42d3-a456-426614174000",
        });
        value
    }

    #[test]
    fn a_materialized_declaration_matches_its_prepared_composition() {
        let compiled = compile(&policy(declaration_policy())).expect("valid declaration");
        let normalized = compiled.normalized.filesystem.expect("filesystem");
        let mounts = normalized.mounts;
        assert_eq!(
            mounts
                .iter()
                .map(|mount| mount.target.as_str())
                .collect::<Vec<_>>(),
            vec!["/opt/node", "/opt/rust"]
        );
        assert!(normalized.workspace.is_some());
    }

    #[test]
    fn a_declaration_without_a_prepared_composition_is_refused() {
        let mut value = declaration_policy();
        value["filesystem"]
            .as_object_mut()
            .unwrap()
            .remove("composition");
        let error = compile(&policy(value)).expect_err("the Agent must materialize first");
        assert!(
            format!("{error}").contains("prepared"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn declaration_mounts_must_be_read_only_opt_targets_with_matching_digests() {
        let mut wrong_target = declaration_policy();
        wrong_target["filesystem"]["mounts"][0]["target"] = serde_json::json!("/workspace");
        assert!(compile(&policy(wrong_target)).is_err());

        let mut writable = declaration_policy();
        writable["filesystem"]["mounts"][0]["read_only"] = serde_json::json!(false);
        assert!(compile(&policy(writable)).is_err());

        let mut mismatched = declaration_policy();
        mismatched["filesystem"]["mounts"][0]["source"]["digest"] =
            serde_json::json!(format!("sha256:{}", "e".repeat(64)));
        assert!(compile(&policy(mismatched)).is_err());

        let mut extra = declaration_policy();
        extra["filesystem"]["mounts"].as_array_mut().unwrap().pop();
        assert!(compile(&policy(extra)).is_err());
    }

    #[test]
    fn declaration_rootfs_must_match_the_prepared_base() {
        let mut value = declaration_policy();
        value["filesystem"]["rootfs"]["digest"] =
            serde_json::json!(format!("sha256:{}", "e".repeat(64)));
        let error = compile(&policy(value)).expect_err("root digest mismatch");
        assert!(format!("{error}").contains("does not match"));
    }

    #[test]
    fn local_root_cannot_carry_a_composition_or_a_mount() {
        let mut with_composition = declaration_policy();
        with_composition["filesystem"]["rootfs"] = serde_json::json!({ "kind": "local" });
        assert!(compile(&policy(with_composition)).is_err());

        let mut local_only = serde_json::json!({
            "enabled": true,
            "filesystem": {
                "access": { "read": ["/usr"], "write": [] },
                "rootfs": { "kind": "local" },
            }
        });
        assert!(compile(&policy(local_only.clone())).is_ok());
        local_only["filesystem"]["mounts"] = serde_json::json!([{
            "source": { "kind": "image", "digest": format!("sha256:{}", "a".repeat(64)) },
            "target": "/opt/rust",
            "read_only": true,
        }]);
        assert!(compile(&policy(local_only)).is_err());
    }

    #[test]
    fn managed_workspace_requires_exactly_one_valid_reference() {
        let mut none = declaration_policy();
        none["filesystem"]["workspace"] = serde_json::json!({ "kind": "managed" });
        assert!(compile(&policy(none)).is_err());

        let mut both = declaration_policy();
        both["filesystem"]["workspace"]["name"] = serde_json::json!("fix-terminal");
        assert!(compile(&policy(both)).is_err());

        let mut invalid = declaration_policy();
        invalid["filesystem"]["workspace"]["workspace_id"] = serde_json::json!("ws_not-a-uuid");
        assert!(compile(&policy(invalid)).is_err());

        for kind in ["auto", "project_location"] {
            let mut value = declaration_policy();
            value["filesystem"]["workspace"] = serde_json::json!({ "kind": kind });
            assert!(compile(&policy(value)).is_ok(), "{kind}");
        }
    }

    #[test]
    fn malformed_composition_images_fail_closed() {
        let mut cases = Vec::new();
        for (pointer, bad) in [
            (
                "/filesystem/composition/base/digest",
                serde_json::json!("sha256:ABC"),
            ),
            (
                "/filesystem/composition/base/source",
                serde_json::json!("erofs/base"),
            ),
            (
                "/filesystem/composition/base/source",
                serde_json::json!("/data/../etc/shadow"),
            ),
            (
                "/filesystem/composition/toolchains/0/target",
                serde_json::json!("/usr"),
            ),
            (
                "/filesystem/composition/toolchains/0/target",
                serde_json::json!("/opt/../etc"),
            ),
            (
                "/filesystem/composition/workspace/write",
                serde_json::json!("relative"),
            ),
            ("/filesystem/composition/workspace", serde_json::Value::Null),
        ] {
            let mut value = composition_policy();
            *value.pointer_mut(pointer).expect("fixture path") = bad;
            cases.push(value);
        }
        for value in cases {
            let error = compile(&policy(value)).expect_err("must fail closed");
            assert!(matches!(error, SandboxError::InvalidPolicy(_)));
        }
    }

    #[test]
    fn duplicate_toolchain_targets_are_refused() {
        let mut value = composition_policy();
        value["filesystem"]["composition"]["toolchains"][1]["target"] =
            serde_json::json!("/opt/rust");
        let error = compile(&policy(value)).expect_err("ambiguous mount target");
        assert!(matches!(error, SandboxError::InvalidPolicy(_)));
    }

    #[test]
    fn base_defaults_sit_below_tool_defaults_and_prepend_is_relative_to_the_target() {
        let mut value = composition_policy();
        value["filesystem"]["composition"]["base_env"] = serde_json::json!([
            { "name": "SHARED", "value": "base" },
            { "name": "LANGUAGE", "value": "base" }
        ]);
        value["filesystem"]["composition"]["toolchains"][0]["env"] = serde_json::json!([
            { "name": "SHARED", "value": "tool" },
            { "name": "GOFLAGS", "value": "-mod=readonly" }
        ]);
        value["filesystem"]["composition"]["toolchains"][0]["path_prepend"] =
            serde_json::json!("bin");
        let compiled = compile(&policy(value)).expect("valid composition");
        let composition = compiled
            .filesystem
            .expect("filesystem")
            .composition
            .expect("composition");
        // Tool targets are sorted, so the tool environment order is
        // deterministic and independent of mount order: /opt/node first.
        assert_eq!(
            composition.image_env_defaults(),
            vec![
                ("SHARED".to_string(), "tool".to_string()),
                ("LANGUAGE".to_string(), "base".to_string()),
                ("GOFLAGS".to_string(), "-mod=readonly".to_string()),
            ]
        );
        assert_eq!(
            composition.path_prepend_dirs(),
            vec![PathBuf::from("/opt/rust/bin")]
        );
    }

    #[test]
    fn equal_precedence_tool_defaults_must_agree_and_resolve_deterministically() {
        let mut value = composition_policy();
        value["filesystem"]["composition"]["toolchains"][0]["env"] = serde_json::json!([
            { "name": "TOOLCHAIN", "value": "node" }
        ]);
        value["filesystem"]["composition"]["toolchains"][1]["env"] = serde_json::json!([
            { "name": "TOOLCHAIN", "value": "node" }
        ]);
        let compiled = compile(&policy(value)).expect("identical tool defaults are compatible");
        let composition = compiled
            .filesystem
            .expect("filesystem")
            .composition
            .expect("composition");
        assert_eq!(
            composition.image_env_defaults(),
            vec![("TOOLCHAIN".to_string(), "node".to_string())]
        );

        let mut conflict = composition_policy();
        conflict["filesystem"]["composition"]["toolchains"][0]["env"] = serde_json::json!([
            { "name": "TOOLCHAIN", "value": "node" }
        ]);
        conflict["filesystem"]["composition"]["toolchains"][1]["env"] = serde_json::json!([
            { "name": "TOOLCHAIN", "value": "rust" }
        ]);
        let error = compile(&policy(conflict)).expect_err("conflicting tool defaults");
        let text = error.to_string();
        assert!(
            text.contains("/opt/node") && text.contains("/opt/rust") && text.contains("TOOLCHAIN"),
            "the refusal must name the key and both equal-precedence targets: {text}"
        );
    }

    #[test]
    fn dangerous_image_environment_variables_fail_closed() {
        for (name, value) in [
            ("PATH", "/tools/bin"),
            ("LD_PRELOAD", "/opt/x/lib.so"),
            ("LD_LIBRARY_PATH", "/opt/x"),
            ("BASH_ENV", "/opt/x/env"),
            ("SHELL", "/opt/x/sh"),
            ("NESSON_SANDBOX_POLICY_DIGEST", "forged"),
            ("NESSION_SESSION_ID", "forged"),
            ("HTTPS_PROXY", "http://127.0.0.1:1"),
            ("SSH_AUTH_SOCK", "/run/agent.sock"),
        ] {
            let mut policy_value = composition_policy();
            policy_value["filesystem"]["composition"]["base_env"] =
                serde_json::json!([{ "name": name, "value": value }]);
            let error = compile(&policy(policy_value))
                .expect_err("a dangerous image variable must fail closed");
            assert!(
                error.to_string().contains(name),
                "{name} must be named in the refusal: {error}"
            );
        }
    }

    #[test]
    fn execution_owned_image_variables_are_dropped_not_applied() {
        let mut value = composition_policy();
        value["filesystem"]["composition"]["base_env"] = serde_json::json!([
            { "name": "TERM", "value": "screen" },
            { "name": "LANG", "value": "fr_FR.UTF-8" },
            { "name": "LC_ALL", "value": "fr_FR.UTF-8" },
            { "name": "HOME", "value": "/opt/home" },
            { "name": "PWD", "value": "/opt" },
            { "name": "TMPDIR", "value": "/opt/tmp" },
            { "name": "KEPT", "value": "yes" }
        ]);
        let compiled = compile(&policy(value)).expect("execution-owned values are dropped");
        let composition = compiled
            .filesystem
            .expect("filesystem")
            .composition
            .expect("composition");
        assert_eq!(
            composition.image_env_defaults(),
            vec![("KEPT".to_string(), "yes".to_string())],
            "the image cannot decide terminal, locale or runtime directories"
        );
    }

    #[test]
    fn malformed_image_environment_defaults_fail_closed() {
        for (pointer, bad) in [
            (
                "/filesystem/composition/base_env/0/name",
                serde_json::json!("1BAD"),
            ),
            (
                "/filesystem/composition/base_env/0/value",
                serde_json::json!("line\nbreak"),
            ),
            (
                "/filesystem/composition/toolchains/0/env/0/name",
                serde_json::json!("BAD-NAME"),
            ),
        ] {
            let mut value = composition_policy();
            value["filesystem"]["composition"]["base_env"] =
                serde_json::json!([{ "name": "OK", "value": "v" }]);
            value["filesystem"]["composition"]["toolchains"][0]["env"] =
                serde_json::json!([{ "name": "OK", "value": "v" }]);
            *value.pointer_mut(pointer).expect("fixture path") = bad;
            let error = compile(&policy(value)).expect_err("must fail closed");
            assert!(matches!(error, SandboxError::InvalidPolicy(_)), "{error}");
        }
    }

    #[test]
    fn unsafe_path_prepends_and_untrusted_targets_fail_closed() {
        for prepend in ["/bin", "../bin", "bin/", "bin//x", "./bin", "bin/../.."] {
            let mut value = composition_policy();
            value["filesystem"]["composition"]["toolchains"][0]["path_prepend"] =
                serde_json::json!(prepend);
            let error = compile(&policy(value)).expect_err("unsafe prepend");
            assert!(matches!(error, SandboxError::InvalidPolicy(_)), "{error}");
        }
        for target in ["/tools/go", "/opt/../etc", "/opt/go/bin", "/", "opt/go"] {
            let mut value = composition_policy();
            value["filesystem"]["composition"]["toolchains"][0]["target"] =
                serde_json::json!(target);
            let error = compile(&policy(value)).expect_err("untrusted target");
            assert!(matches!(error, SandboxError::InvalidPolicy(_)), "{error}");
        }
    }

    #[test]
    fn the_digest_is_stable_under_equivalent_spelling() {
        let a = compile(&policy(serde_json::json!({
            "enabled": true,
            "network": { "mode": "restricted", "egress": { "allow": ["b.example", "a.example"] } },
            "filesystem": { "access": { "read": ["/usr", "/usr"] } }
        })))
        .expect("valid");
        let b = compile(&policy(serde_json::json!({
            "enabled": true,
            "network": { "mode": "restricted", "egress": { "allow": ["a.example", "b.example"] } },
            "filesystem": { "access": { "read": ["/usr"] } }
        })))
        .expect("valid");
        assert_eq!(a.digest, b.digest, "normalization is part of the digest");
        assert_eq!(a.digest.len(), 64);
    }
}
