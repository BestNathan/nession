//! Preparation, launch verification, owned-resource cleanup and restart
//! reconciliation.
//!
//! `prepare` is the only function that creates host resources, and it creates
//! only resources this execution owns: its cgroup child, its channel socket,
//! its profile file and its record. `PreparedSandbox::verify` releases the
//! launch barrier only after the reported facts agree with the host's own
//! observation. `SandboxExecutionHandle::cleanup` releases exactly those owned
//! resources; reconciliation does the same for records left by a previous
//! Agent process without touching unrelated processes, cgroups or the shared
//! tmux server.

use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use nession_protocol::contracts::sandbox::v1::{SandboxExecutionReport, SandboxPolicy};
use serde::{Deserialize, Serialize};

use crate::capabilities;
use crate::error::{Result, SandboxError};
use crate::policy::{compile, requested_mechanisms, CompiledSandboxPolicy};
use crate::settings::SandboxSettings;
use crate::util::write_atomic;

/// Everything the Agent knows at create time that the sandbox needs.
///
/// Owned so the Agent can move it onto a blocking task: probing spawns
/// bounded processes and must not run on an async worker.
#[derive(Debug, Clone)]
pub struct LaunchRequest {
    pub policy: SandboxPolicy,
    pub session_name: String,
    /// The Session's durable instance id (`@nession_instance_id`).
    pub instance_id: String,
    /// The Session's initial working directory. It must exist and be visible.
    pub working_dir: String,
    /// The shell/adapter argv to run inside the sandbox.
    pub inner_command: Vec<String>,
    /// The private tmux socket to hide from the sandbox.
    pub tmux_socket: Option<PathBuf>,
}

/// One durable consumer of a shared, content-addressed EROFS mount (#3449).
///
/// The manager owns the physical mount; the record owns the consumer identity
/// and the generation that fences stale mountpoint reuse after a restart.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SharedMountRecord {
    pub digest: String,
    pub mountpoint: String,
    pub generation: String,
    /// Logical role within the execution (`"rootfs"` | `"toolchain"`).
    /// Absent on legacy records predating #4887.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// In-Sandbox target path (e.g. `"/"`, `"/opt/tool"`).
    /// Absent on legacy records predating #4887.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Requested immutable catalog Manifest digest, if known at launch.
    /// Never guessed from catalog when absent on legacy records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_digest: Option<String>,
    /// Resolved platform-specific child Manifest digest, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_manifest_digest: Option<String>,
}

/// The manager-owned writable Overlay binding of one execution (#3582).
///
/// The field is optional: a record written before #3582 (when the writable
/// Overlay was execution-scoped) decodes unchanged and keeps its legacy
/// `mounts` path. No wire shape changes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayBindingRecord {
    /// The manager-authorized Workspace root.
    pub workspace_root: String,
    /// The validated relative identity below that root.
    pub workspace_relative: String,
    pub mountpoint: String,
    pub generation: String,
    /// The first lower, kept for records written before #3698.
    pub lower_digest: String,
    pub lower_mountpoint: String,
    pub lower_generation: String,
    /// The ordered lower set (#3698). Absent means the legacy one-lower set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lowers: Vec<OverlayLowerRecord>,
}

/// One ordered lower in a durable execution record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayLowerRecord {
    pub digest: String,
    pub mountpoint: String,
    pub generation: String,
    /// Requested immutable catalog Manifest digest, if known at launch.
    /// Never guessed from catalog when absent on legacy records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_digest: Option<String>,
    /// Resolved platform-specific child Manifest digest, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_manifest_digest: Option<String>,
}

/// The execution-owned transient writable RootFS of one record (#3698).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransientRootfsRecord {
    pub mountpoint: String,
    pub upper: String,
    pub work: String,
}

/// One live execution record, durable across Agent restarts.
///
/// `pane_id`/`window_id` bind the record to the tmux Pane it actually owns
/// (#3124). A record without them predates per-Pane tracking; reconciliation
/// falls back to Session liveness for those.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionRecord {
    pub execution_id: String,
    pub session_name: String,
    pub instance_id: String,
    pub backend: String,
    pub policy_digest: String,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    /// The Pane's initial working directory, for the observed context.
    #[serde(default)]
    pub working_dir: String,
    /// The Agent-observed normalized policy. A digest cannot reconstruct the
    /// settings after an Agent restart; the snapshot can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_policy: Option<SandboxPolicy>,
    /// The short, Agent-owned directory holding this execution's channel
    /// socket. It is outside `state_dir` because `SUN_LEN` bounds the socket
    /// path; cleanup removes only a direct child of `runtime_root`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_dir: Option<String>,
    /// Host mountpoints of execution-owned mounts (the writable overlay).
    /// Reconciliation unmounts only paths beneath `execution_dir`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<String>,
    /// Shared read-only EROFS consumers held by this execution (#3449). The
    /// physical mountpoints live under the Agent mount-manager root, not this
    /// execution directory; cleanup releases these consumer identities.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_mounts: Vec<SharedMountRecord>,
    /// The manager-owned shared writable Overlay this execution leases
    /// (#3582). Absent on a legacy record whose Overlay was execution-scoped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<OverlayBindingRecord>,
    /// The execution-owned transient writable RootFS (#3698). Its Merged View
    /// must be strictly unmounted before its disposable upper/work and
    /// read-only base consumer are released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transient_rootfs: Option<TransientRootfsRecord>,
    /// A durable rollback record written before a transient mount is exposed.
    /// It describes an **incomplete preparation**, never a Session-backed
    /// execution: reconciliation cleans it even when its Session name is
    /// still live.
    #[serde(default, skip_serializing_if = "is_false")]
    pub recovery_pending: bool,
    /// The verified-mechanism names the execution reported.
    #[serde(default)]
    pub mechanisms: Vec<String>,
    /// Non-fatal backend notes, kept for the inside view after a restart.
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_endpoint: Option<String>,
    /// The Native Pane this execution was entered from, if any. Present only
    /// for an existing-Session Enter; the create-time execution has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_window_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_pane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cgroup_path: Option<String>,
    pub execution_dir: String,
    pub restricted_network: bool,
    /// The Agent process that created the record; diagnostics only.
    pub agent_pid: u32,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if signature
fn is_false(value: &bool) -> bool {
    !*value
}

impl ExecutionRecord {
    fn record_path(&self, settings: &SandboxSettings) -> PathBuf {
        settings
            .state_dir
            .join(format!("{}.json", self.execution_id))
    }
}

/// Outcomes of startup reconciliation.
#[derive(Debug)]
pub enum ReconcileOutcome {
    /// The tmux Session still exists; the Agent should re-arm its reaper.
    Active(Box<ExecutionRecord>),
    /// Its Session is gone; the owned resources were removed.
    Cleaned(String),
    /// Cleanup of a record failed and the record was kept. The record is the
    /// retry owner: the Agent must keep tracking it until it is released.
    CleanupFailed(Box<ExecutionRecord>, String),
    /// An entry could not be read as an authoritative record. It is left in
    /// place for an operator; there is no safe cleanup owner.
    Failed(String, String),
}

/// What cleanup actually removed and observed.
#[derive(Debug, Default)]
pub struct CleanupReport {
    pub execution_id: String,
    pub evidence: Vec<(String, String)>,
    pub removed: bool,
}

impl CleanupReport {
    /// The evidence rows as `key=value` text, for an acceptance receipt.
    pub fn evidence_lines(&self) -> Vec<String> {
        self.evidence
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect()
    }
}

/// Kernel-visible controls the Agent observed at release time.
#[derive(Debug, Clone, Default)]
pub struct VerifiedControls {
    /// `/proc/self/ns/*` link targets reported from inside the sandbox.
    pub namespaces: BTreeMap<String, String>,
    /// The execution cgroup entry, when one was requested.
    pub cgroup: Option<String>,
    /// `Seccomp:` mode from `/proc/self/status`.
    pub seccomp: Option<String>,
    /// `NoNewPrivs:` from `/proc/self/status`.
    pub no_new_privs: Option<String>,
    /// How many filesystem probes the bridge confirmed.
    pub filesystem_probes: usize,
}

/// Bounded image runtime suggestions the prepared Sandbox resolved (#3500).
///
/// The Agent applies `defaults` below an explicit Session/Sandbox ENV and
/// composes `PATH` with [`compose_path_prepend`]. This is data, not a grant:
/// the mount and target were already validated by `prepare`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageRuntimeEnvironment {
    /// Standard Config Env defaults: Base Runtime first, then enabled
    /// toolchains sorted by target.
    pub defaults: Vec<(String, String)>,
    /// Absolute sandbox executable directories from `io.nession.path.prepend`,
    /// resolved against each actual mount target.
    pub path_prepend: Vec<String>,
}

/// Compose `PATH` from resolved image prepend directories and the effective
/// base `PATH`.
///
/// This is the only Sandbox-sanctioned PATH contribution from an image: the
/// prepend directories are exactly the mounted executable directories below
/// validated mount targets. An explicit Session/Sandbox `PATH` supplied in the
/// same create wins by not calling this helper. `None` means "leave the base
/// environment's PATH unchanged".
pub fn compose_path_prepend(prepend: &[String], base: Option<&str>) -> Option<String> {
    if prepend.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = prepend
        .iter()
        .map(String::as_str)
        .filter(|part| part.starts_with('/'))
        .collect();
    if let Some(base) = base.filter(|base| !base.is_empty()) {
        parts.push(base);
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join(":"))
}

/// A prepared but not yet verified launch.
pub struct PreparedSandbox {
    pub compiled: CompiledSandboxPolicy,
    pub report: SandboxExecutionReport,
    command: Vec<String>,
    extra_env: Vec<(String, String)>,
    settings: SandboxSettings,
    record: ExecutionRecord,
    verified: Option<VerifiedControls>,
    armed: bool,
    #[cfg(target_os = "linux")]
    linux: Option<crate::linux::PreparedLinux>,
    #[cfg(target_os = "macos")]
    macos: Option<crate::macos::PreparedMacos>,
}

impl PreparedSandbox {
    #[cfg(target_os = "linux")]
    pub(crate) fn new(
        compiled: CompiledSandboxPolicy,
        report: SandboxExecutionReport,
        command: Vec<String>,
        extra_env: Vec<(String, String)>,
        settings: SandboxSettings,
        record: ExecutionRecord,
        linux: Option<crate::linux::PreparedLinux>,
    ) -> Self {
        Self {
            compiled,
            report,
            command,
            extra_env,
            settings,
            record,
            verified: None,
            armed: true,
            linux,
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn new(
        compiled: CompiledSandboxPolicy,
        report: SandboxExecutionReport,
        command: Vec<String>,
        extra_env: Vec<(String, String)>,
        settings: SandboxSettings,
        record: ExecutionRecord,
        macos: Option<crate::macos::PreparedMacos>,
    ) -> Self {
        Self {
            compiled,
            report,
            command,
            extra_env,
            settings,
            record,
            verified: None,
            armed: true,
            macos,
        }
    }

    /// The trusted launcher argv for `tmux new-session`.
    pub fn command(&self) -> &[String] {
        &self.command
    }

    /// Extra Session environment delivered by the create.
    ///
    /// These are the runtime-owned `NESSON_SANDBOX_*` facts only; they are
    /// appended after every caller value and cannot be overridden by an image.
    pub fn env(&self) -> &[(String, String)] {
        &self.extra_env
    }

    /// The bounded standard Config Env defaults and resolved PATH prepend
    /// directories of the prepared composition (#3500).
    ///
    /// Mounts were prepared before this value exists, so the Agent applies it
    /// while constructing the final process environment and before the Coding
    /// Agent starts.
    pub fn image_environment(&self) -> ImageRuntimeEnvironment {
        self.compiled
            .filesystem
            .as_ref()
            .map(crate::policy::CompiledFilesystem::image_environment)
            .unwrap_or_default()
    }

    /// The verified execution report carried by the create response.
    pub fn report(&self) -> &SandboxExecutionReport {
        &self.report
    }

    /// The record, for diagnostics.
    pub fn record(&self) -> &ExecutionRecord {
        &self.record
    }

    /// Bind the execution to the tmux Pane that runs its launcher (#3124).
    ///
    /// Called between `new-window`/`new-session` and [`Self::verify`], so the
    /// durable record written at verification names the Pane it owns.
    pub fn set_pane_identity(&mut self, pane_id: Option<&str>, window_id: Option<&str>) {
        self.record.pane_id = pane_id.map(str::to_string);
        self.record.window_id = window_id.map(str::to_string);
    }

    /// Record the Native Pane this execution was entered from.
    pub fn set_native_pane(&mut self, window_id: &str, pane_id: &str) {
        self.record.native_window_id = Some(window_id.to_string());
        self.record.native_pane_id = Some(pane_id.to_string());
    }

    /// What the launch barrier observed, once verification succeeded.
    pub fn verified_controls(&self) -> Option<&VerifiedControls> {
        self.verified.as_ref()
    }

    /// Verify the installed controls and release the launch barrier.
    ///
    /// On failure the caller must kill the Session and call
    /// [`Self::abort`]; user code has not run because the bridge is still
    /// waiting for `GO`.
    pub fn verify(&mut self, pane_pid: u32) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(linux) = self.linux.as_mut() {
            self.verified = Some(crate::linux::verify_launch(
                linux,
                pane_pid,
                &self.settings,
            )?);
        }
        #[cfg(target_os = "macos")]
        if let Some(macos) = self.macos.as_mut() {
            self.verified = Some(crate::macos::verify_launch(
                macos,
                pane_pid,
                &self.settings,
            )?);
        }
        self.record.pane_pid = Some(pane_pid);
        self.record.recovery_pending = false;
        write_record(&self.settings, &self.record)?;
        Ok(())
    }

    /// Remove every resource prepared for a launch that will not verify.
    pub fn abort(mut self) -> Result<CleanupReport> {
        self.armed = false;
        self.cleanup_in_place()
    }

    /// Convert a verified launch into its lifecycle handle.
    pub fn into_handle(mut self) -> SandboxExecutionHandle {
        self.armed = false;
        SandboxExecutionHandle {
            settings: self.settings.clone(),
            record: self.record.clone(),
            #[cfg(target_os = "linux")]
            linux: self.linux.take(),
            #[cfg(target_os = "macos")]
            macos: self.macos.take(),
        }
    }

    fn cleanup_in_place(&mut self) -> Result<CleanupReport> {
        let mut report = CleanupReport {
            execution_id: self.record.execution_id.clone(),
            ..CleanupReport::default()
        };
        #[cfg(target_os = "linux")]
        if let Some(linux) = self.linux.take() {
            crate::linux::cleanup_prepared(linux, &self.settings, &self.record, &mut report)?;
            return Ok(report);
        }
        #[cfg(target_os = "macos")]
        if let Some(macos) = self.macos.take() {
            crate::macos::cleanup_prepared(macos, &self.settings, &self.record, &mut report)?;
            return Ok(report);
        }
        remove_owned_paths(&self.settings, &self.record, &mut report)?;
        Ok(report)
    }
}

impl Drop for PreparedSandbox {
    /// A prepared launch that was dropped before it became a verified handle
    /// never got user code past the barrier. Releasing its owned resources here
    /// closes the create-deadline window in which the async future can be
    /// dropped after preparation succeeded.
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        if let Err(error) = self.cleanup_in_place() {
            tracing::warn!("could not release a prepared Sandbox that was never verified: {error}");
        }
    }
}

/// Lifecycle owner for one verified execution.
///
/// Dropping the handle does **not** clean resources: a Pane must survive
/// browser detach, WebSocket reconnect and an Agent restart. Cleanup happens
/// when the tmux Session disappears or reconciliation proves it is gone.
pub struct SandboxExecutionHandle {
    settings: SandboxSettings,
    record: ExecutionRecord,
    #[cfg(target_os = "linux")]
    linux: Option<crate::linux::PreparedLinux>,
    #[cfg(target_os = "macos")]
    macos: Option<crate::macos::PreparedMacos>,
}

impl SandboxExecutionHandle {
    pub fn execution_id(&self) -> &str {
        &self.record.execution_id
    }

    pub fn session_name(&self) -> &str {
        &self.record.session_name
    }

    pub fn record(&self) -> &ExecutionRecord {
        &self.record
    }

    /// Release the resources this execution owns.
    pub fn cleanup(mut self) -> Result<CleanupReport> {
        let mut report = CleanupReport {
            execution_id: self.record.execution_id.clone(),
            ..CleanupReport::default()
        };
        #[cfg(target_os = "linux")]
        if let Some(mut linux) = self.linux.take() {
            crate::linux::cleanup_verified(&mut linux, &self.settings, &self.record, &mut report)?;
            return Ok(report);
        }
        #[cfg(target_os = "macos")]
        if let Some(macos) = self.macos.take() {
            crate::macos::cleanup_verified(macos, &self.settings, &self.record, &mut report)?;
            return Ok(report);
        }
        remove_owned_paths(&self.settings, &self.record, &mut report)?;
        Ok(report)
    }
}

/// Compile the policy and prepare platform-owned resources.
///
/// A disabled policy is refused here: the Agent treats an absent or disabled
/// policy as Native and never calls `prepare` for it, so receiving one here is
/// a caller error rather than a silent fallback.
pub fn prepare(request: &LaunchRequest, settings: &SandboxSettings) -> Result<PreparedSandbox> {
    let compiled = compile(&request.policy)?;
    if !request.policy.enabled {
        return Err(SandboxError::InvalidPolicy(
            "a disabled Sandbox policy must not be prepared for a Session".to_string(),
        ));
    }
    if !settings.enabled {
        return Err(SandboxError::BackendUnavailable(
            "the Sandbox backend is disabled by the Agent configuration".to_string(),
        ));
    }
    if !settings.state_dir.is_absolute() {
        return Err(SandboxError::Prepare(
            "the sandbox state directory must be absolute".to_string(),
        ));
    }

    let working_dir = validate_working_dir(&request.working_dir, compiled.filesystem.as_ref())?;

    #[cfg(target_os = "linux")]
    {
        crate::linux::prepare(request, &compiled, settings, &working_dir)
    }
    #[cfg(target_os = "macos")]
    {
        crate::macos::prepare(request, &compiled, settings, &working_dir)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (request, &compiled, settings, &working_dir);
        Err(SandboxError::UnsupportedPolicy(
            "no Sandbox backend exists for this platform".to_string(),
        ))
    }
}

/// What a no-side-effect preflight measured.
#[derive(Debug, Clone)]
pub struct PreflightReport {
    pub compiled: CompiledSandboxPolicy,
    pub capabilities: capabilities::Capabilities,
    pub warnings: Vec<String>,
}

/// Validate a would-be launch without creating any host resource (#3124).
///
/// This is `prepare`'s validation prefix — compile, working-directory and
/// host-path checks, host capability validation — with every resource-creating
/// step removed. Preflight is a hint to the caller, not a reservation: Enter
/// re-runs the whole `prepare` path and fails closed on its own.
pub fn preflight(request: &LaunchRequest, settings: &SandboxSettings) -> Result<PreflightReport> {
    preflight_inner(request, settings, false)
}

/// Preflight an image composition whose local files have not been prepared yet.
///
/// The Agent uses this before Enter: it validates the canonical composition
/// shape, the host's EROFS support and the working directory, but deliberately
/// skips the host existence/hash checks. Enter remains authoritative and
/// re-validates the prepared paths before any mount.
pub fn preflight_unprepared_composition(
    request: &LaunchRequest,
    settings: &SandboxSettings,
) -> Result<PreflightReport> {
    preflight_inner(request, settings, true)
}

fn preflight_inner(
    request: &LaunchRequest,
    settings: &SandboxSettings,
    allow_unprepared_composition: bool,
) -> Result<PreflightReport> {
    let compiled = compile(&request.policy)?;
    if !request.policy.enabled {
        return Err(SandboxError::InvalidPolicy(
            "a disabled Sandbox policy must not be preflighted for an Enter".to_string(),
        ));
    }
    if !settings.state_dir.is_absolute() {
        return Err(SandboxError::Prepare(
            "the sandbox state directory must be absolute".to_string(),
        ));
    }
    let working_dir = validate_working_dir(&request.working_dir, compiled.filesystem.as_ref())?;
    let capabilities = probe(settings);
    let field_errors = crate::capabilities::unsupported_requests(&request.policy, &capabilities);
    if !field_errors.is_empty() {
        return Err(SandboxError::UnsupportedRequests(field_errors));
    }
    crate::capabilities::validate(&compiled, &capabilities)?;
    let mut warnings = capabilities.detail.clone();
    if let Some(filesystem) = &compiled.filesystem {
        if allow_unprepared_composition && filesystem.composition.is_some() {
            warnings.push(
                "image composition paths are prepared by Enter; this preflight checked shape and host support only"
                    .to_string(),
            );
        } else {
            warnings.extend(validate_host_paths(filesystem, settings)?);
        }
    }
    let _ = working_dir;
    Ok(PreflightReport {
        compiled,
        capabilities,
        warnings,
    })
}

/// Resolve and validate the initial cwd. It must exist, be a directory and be
/// visible under an explicit filesystem policy.
pub(crate) fn validate_working_dir(
    working_dir: &str,
    filesystem: Option<&crate::policy::CompiledFilesystem>,
) -> Result<PathBuf> {
    let path = Path::new(working_dir);
    if !path.is_absolute() {
        return Err(SandboxError::InvalidPolicy(
            "the Session working directory must be absolute".to_string(),
        ));
    }
    if let Some(composition) = filesystem.and_then(|filesystem| filesystem.composition.as_ref()) {
        let workspace = Path::new("/workspace");
        let inside_workspace = path == workspace || path.starts_with(workspace);
        if composition.base.is_some() {
            // The composed root does not exist on the host; `/workspace` is
            // the only writable working tree and Bubblewrap creates/chdirs
            // into it.
            if !inside_workspace {
                return Err(SandboxError::InvalidPolicy(format!(
                    "the composition working directory {} must be /workspace or below",
                    path.display()
                )));
            }
            return Ok(path.to_path_buf());
        }
        // A Host-root composition keeps every host path visible. A
        // `/workspace` working directory needs the prepared Workspace view;
        // any other path is validated as a real host directory below.
        if inside_workspace {
            if composition.workspace.is_none() {
                return Err(SandboxError::InvalidPolicy(
                    "a /workspace working directory requires a prepared Workspace view".to_string(),
                ));
            }
            return Ok(path.to_path_buf());
        }
    }
    let metadata = std::fs::metadata(path).map_err(|error| {
        SandboxError::InvalidPolicy(format!(
            "the Session working directory {} does not exist: {error}",
            path.display()
        ))
    })?;
    if !metadata.is_dir() {
        return Err(SandboxError::InvalidPolicy(format!(
            "the Session working directory {} is not a directory",
            path.display()
        )));
    }
    let canonical = std::fs::canonicalize(path).map_err(|error| {
        SandboxError::InvalidPolicy(format!(
            "the Session working directory {} cannot be resolved: {error}",
            path.display()
        ))
    })?;
    if let Some(filesystem) = filesystem {
        // A Host-root composition exposes the host root read-only; its
        // declared access lists are empty by construction, so a canonical
        // host directory remains visible.
        let host_root_composition = filesystem
            .composition
            .as_ref()
            .is_some_and(|composition| composition.base.is_none());
        if !host_root_composition && !filesystem.is_visible(&canonical) {
            return Err(SandboxError::InvalidPolicy(format!(
                "working directory {} is not visible under filesystem.access",
                canonical.display()
            )));
        }
    }
    Ok(canonical)
}

/// Validate an explicit filesystem policy against the host.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn validate_host_paths(
    filesystem: &crate::policy::CompiledFilesystem,
    settings: &SandboxSettings,
) -> Result<Vec<String>> {
    if let Some(composition) = &filesystem.composition {
        return validate_composition_paths(composition, settings);
    }
    let mut warnings = Vec::new();
    for path in filesystem.visible() {
        let metadata = std::fs::symlink_metadata(path).map_err(|error| {
            SandboxError::InvalidPolicy(format!(
                "filesystem path {} does not exist: {error}",
                path.display()
            ))
        })?;
        if metadata.file_type().is_symlink() {
            let canonical = std::fs::canonicalize(path).map_err(|error| {
                SandboxError::InvalidPolicy(format!(
                    "filesystem path {} cannot be resolved: {error}",
                    path.display()
                ))
            })?;
            if canonical != path {
                return Err(SandboxError::InvalidPolicy(format!(
                    "filesystem path {} is a symlink to {}; name the canonical path",
                    path.display(),
                    canonical.display()
                )));
            }
            warnings.push(format!(
                "{} is a symlink to itself after resolution",
                path.display()
            ));
        }
    }
    Ok(warnings)
}

/// Validate composition host paths without mounting or hashing the images.
fn validate_composition_paths(
    composition: &crate::policy::CompiledComposition,
    settings: &SandboxSettings,
) -> Result<Vec<String>> {
    let root = settings.erofs_image_root.as_ref().ok_or_else(|| {
        SandboxError::UnsupportedPolicy(
            "filesystem.composition requires an Agent-authorized EROFS image root".to_string(),
        )
    })?;
    if !root.is_absolute() || !root.is_dir() {
        return Err(SandboxError::InvalidPolicy(format!(
            "EROFS image root {} is not an absolute directory",
            root.display()
        )));
    }
    let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut images: Vec<&crate::policy::CompiledImage> = Vec::new();
    if let Some(base) = &composition.base {
        images.push(base);
    }
    if let Some(workspace) = &composition.workspace {
        images.extend(workspace.lowers.iter());
    }
    images.extend(composition.toolchains.iter());
    for image in images {
        let metadata = std::fs::symlink_metadata(&image.source).map_err(|error| {
            SandboxError::InvalidPolicy(format!(
                "EROFS image {} does not exist: {error}",
                image.source.display()
            ))
        })?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(SandboxError::InvalidPolicy(format!(
                "EROFS image {} must be a regular file, not a symlink",
                image.source.display()
            )));
        }
        let canonical =
            std::fs::canonicalize(&image.source).unwrap_or_else(|_| image.source.clone());
        if !canonical.starts_with(&canonical_root) {
            return Err(SandboxError::InvalidPolicy(format!(
                "EROFS image {} is outside the Agent-authorized image root {}",
                canonical.display(),
                canonical_root.display()
            )));
        }
    }
    if let Some(workspace) = &composition.workspace {
        validate_composition_workspace(workspace, settings)?;
    }
    Ok(Vec::new())
}

/// Validate the prepared `/workspace` writable directory.
///
/// This is the one owner of the host-side workspace rules, shared by
/// preflight/Enter (`validate_composition_paths`) and the Linux mount
/// (`linux::erofs`). An Agent-owned directory must stay under an authorized
/// Agent root; a Project Location is external and is never treated as owned.
pub(crate) fn validate_composition_workspace(
    workspace: &crate::policy::CompiledWorkspace,
    settings: &SandboxSettings,
) -> Result<PathBuf> {
    use nession_protocol::contracts::sandbox::v1::SandboxWorkspaceOwnership;

    let write = workspace.write.as_path();
    if write == std::path::Path::new("/") {
        return Err(SandboxError::InvalidPolicy(
            "the composition workspace must not be the host root".to_string(),
        ));
    }
    let metadata = std::fs::symlink_metadata(write).map_err(|error| {
        SandboxError::InvalidPolicy(format!(
            "workspace write directory {} does not exist: {error}",
            write.display()
        ))
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(SandboxError::InvalidPolicy(format!(
            "workspace write directory {} must be a real directory",
            write.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o200 == 0 {
            return Err(SandboxError::InvalidPolicy(format!(
                "workspace write directory {} is not writable",
                write.display()
            )));
        }
    }
    let canonical_write = std::fs::canonicalize(write).map_err(|error| {
        SandboxError::InvalidPolicy(format!(
            "workspace write directory {} cannot be resolved: {error}",
            write.display()
        ))
    })?;
    match workspace.ownership {
        SandboxWorkspaceOwnership::Agent => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let euid = unsafe { libc::geteuid() };
                if euid != 0 && metadata.uid() != euid {
                    return Err(SandboxError::InvalidPolicy(format!(
                        "workspace write directory {} is not owned by the Agent user",
                        write.display()
                    )));
                }
            }
            let canonical_state = std::fs::canonicalize(&settings.state_dir)
                .unwrap_or_else(|_| settings.state_dir.clone());
            let durable_root = settings
                .agent_workspaces_root
                .as_ref()
                .map(|root| std::fs::canonicalize(root).unwrap_or_else(|_| root.clone()));
            let under_state = canonical_write.starts_with(&canonical_state);
            let under_durable = durable_root
                .as_ref()
                .is_some_and(|root| canonical_write.starts_with(root));
            if !under_state && !under_durable {
                return Err(SandboxError::InvalidPolicy(format!(
                    "workspace write directory {} is outside the Agent sandbox state \
                     directory and the Agent Workspace root",
                    canonical_write.display()
                )));
            }
        }
        SandboxWorkspaceOwnership::ProjectLocation => {
            if workspace.has_lowers() {
                return Err(SandboxError::InvalidPolicy(
                    "a Project Location workspace cannot carry a Project EROFS lower".to_string(),
                ));
            }
            if canonical_write != write {
                return Err(SandboxError::InvalidPolicy(format!(
                    "Project Location workspace {} resolves to {}; name the canonical path",
                    write.display(),
                    canonical_write.display()
                )));
            }
            // A Project Location is external. It must never overlap a root the
            // Agent owns: execution cleanup removes owned scratch directories,
            // and a declared location inside one could otherwise be deleted.
            let canonical_state = std::fs::canonicalize(&settings.state_dir)
                .unwrap_or_else(|_| settings.state_dir.clone());
            let durable_root = settings
                .agent_workspaces_root
                .as_ref()
                .map(|root| std::fs::canonicalize(root).unwrap_or_else(|_| root.clone()));
            if canonical_write.starts_with(&canonical_state)
                || durable_root
                    .as_ref()
                    .is_some_and(|root| canonical_write.starts_with(root))
            {
                return Err(SandboxError::InvalidPolicy(format!(
                    "Project Location workspace {} is inside an Agent-owned root; declare an external directory",
                    canonical_write.display()
                )));
            }
        }
    }
    Ok(canonical_write)
}

/// Build the report shared by both backends.
pub(crate) fn build_report(
    compiled: &CompiledSandboxPolicy,
    execution_id: &str,
    backend: &str,
    cgroup_path: Option<&Path>,
    proxy_endpoint: Option<String>,
    warnings: Vec<String>,
) -> SandboxExecutionReport {
    let mut mechanisms = requested_mechanisms(compiled);
    if backend == "linux-bwrap" {
        // The Linux backend always creates the baseline namespaces; macOS
        // Seatbelt does not, so the report must not claim them there.
        mechanisms.push("backend.baseline_namespaces".to_string());
    }
    SandboxExecutionReport {
        execution_id: execution_id.to_string(),
        backend: backend.to_string(),
        policy_digest: compiled.digest.clone(),
        mechanisms,
        cgroup_path: cgroup_path.map(|path| path.display().to_string()),
        proxy_endpoint,
        warnings,
    }
}

/// Build the extra environment the Session create delivers.
pub(crate) fn sandbox_environment(
    record: &ExecutionRecord,
    backend: &str,
    digest: &str,
) -> Vec<(String, String)> {
    vec![
        (
            "NESSON_SANDBOX_EXECUTION_ID".to_string(),
            record.execution_id.clone(),
        ),
        ("NESSON_SANDBOX_BACKEND".to_string(), backend.to_string()),
        (
            "NESSON_SANDBOX_POLICY_DIGEST".to_string(),
            digest.to_string(),
        ),
    ]
}

/// Create the execution directory with owner-only permissions.
pub(crate) fn create_execution_dir(
    settings: &SandboxSettings,
    execution_id: &str,
) -> Result<PathBuf> {
    let dir = settings.state_dir.join(execution_id);
    std::fs::create_dir_all(&dir)
        .map_err(|error| SandboxError::Prepare(format!("create {}: {error}", dir.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

/// Persist a record atomically with owner-only permissions.
pub(crate) fn write_record(settings: &SandboxSettings, record: &ExecutionRecord) -> Result<()> {
    std::fs::create_dir_all(&settings.state_dir).map_err(|error| {
        SandboxError::Prepare(format!(
            "create sandbox state directory {}: {error}",
            settings.state_dir.display()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ =
            std::fs::set_permissions(&settings.state_dir, std::fs::Permissions::from_mode(0o700));
    }
    let bytes = serde_json::to_vec_pretty(record)
        .map_err(|error| SandboxError::Prepare(format!("serialize execution record: {error}")))?;
    write_atomic(&record.record_path(settings), &bytes).map_err(|error| {
        SandboxError::Prepare(format!(
            "write execution record {}: {error}",
            record.record_path(settings).display()
        ))
    })
}

/// Read the durable record for one execution id, if it exists.
#[cfg(target_os = "linux")]
pub(crate) fn read_record(
    settings: &SandboxSettings,
    execution_id: &str,
) -> Result<Option<ExecutionRecord>> {
    let path = settings.state_dir.join(format!("{execution_id}.json"));
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(SandboxError::Prepare(format!(
                "read execution record {}: {error}",
                path.display()
            )))
        }
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|error| {
        SandboxError::Prepare(format!(
            "decode execution record {}: {error}",
            path.display()
        ))
    })
}

/// Write the durable rollback identity of an incomplete transient mount.
///
/// The record is written **before** the physical mount is exposed, so a failed
/// preparation (or a failed rollback) stays retryable after a restart. A
/// completed preparation overwrites it with the final execution record.
#[cfg(target_os = "linux")]
pub(crate) fn write_recovery_pending(
    settings: &SandboxSettings,
    execution_id: &str,
    execution_dir: &Path,
    transient_rootfs: TransientRootfsRecord,
    shared_mounts: Vec<SharedMountRecord>,
) -> Result<()> {
    let record = ExecutionRecord {
        execution_id: execution_id.to_string(),
        session_name: String::new(),
        instance_id: String::new(),
        backend: "linux-bwrap".to_string(),
        policy_digest: String::new(),
        created_at: now_seconds(),
        pane_pid: None,
        pane_id: None,
        window_id: None,
        working_dir: String::new(),
        effective_policy: None,
        mounts: Vec::new(),
        shared_mounts,
        overlay: None,
        transient_rootfs: Some(transient_rootfs),
        recovery_pending: true,
        channel_dir: None,
        mechanisms: Vec::new(),
        warnings: Vec::new(),
        proxy_endpoint: None,
        native_window_id: None,
        native_pane_id: None,
        cgroup_path: None,
        execution_dir: execution_dir.display().to_string(),
        restricted_network: false,
        agent_pid: std::process::id(),
    };
    write_record(settings, &record)
}

/// Remove a recovery-pending record after every owned part was released.
#[cfg(target_os = "linux")]
pub(crate) fn remove_recovery_record(settings: &SandboxSettings, execution_id: &str) {
    let path = settings.state_dir.join(format!("{execution_id}.json"));
    let _ = std::fs::remove_file(path);
}

/// Remove the Agent-created writable workspace of an image composition.
///
/// The workspace is created below `state_dir/sandbox-workspaces` and named
/// `workspace-<uuid>` by the Agent. Cleanup removes only a direct child of that
/// root with that exact shape; an arbitrary path in a recovered record is left
/// untouched.
fn remove_owned_composition_workspace(settings: &SandboxSettings, record: &ExecutionRecord) {
    let Some(workspace) = record
        .effective_policy
        .as_ref()
        .and_then(|policy| policy.filesystem.as_ref())
        .and_then(|filesystem| filesystem.composition.as_ref())
        .and_then(|composition| composition.workspace.as_ref())
        .map(|workspace| Path::new(&workspace.write))
    else {
        return;
    };
    let root = settings.state_dir.join("sandbox-workspaces");
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let canonical = std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let owned_name = workspace
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("workspace-"))
        .is_some_and(|suffix| uuid::Uuid::parse_str(suffix).is_ok());
    if canonical.starts_with(&root) && canonical.parent() == Some(root.as_path()) && owned_name {
        let _ = std::fs::remove_dir_all(canonical);
    }
}

/// Build the manager-authorized workspace identity of a recorded Overlay.
#[cfg(target_os = "linux")]
fn overlay_workspace(
    overlay: &OverlayBindingRecord,
) -> Result<crate::mount::overlay::OverlayWorkspaceKey> {
    crate::mount::overlay::OverlayWorkspaceKey::new(
        PathBuf::from(&overlay.workspace_root),
        PathBuf::from(&overlay.workspace_relative),
    )
    .map_err(|error| {
        SandboxError::Cleanup(format!(
            "the recorded Workspace Overlay identity is invalid: {error:#}"
        ))
    })
}

/// Strictly unmount one execution-owned transient RootFS and remove its
/// disposable upper/work (#3698).
///
/// The base lower is only released by the subsequent shared-consumer release,
/// so a failed unmount keeps it pinned and the record retryable.
#[cfg(target_os = "linux")]
fn release_transient_rootfs(
    settings: &SandboxSettings,
    record: &ExecutionRecord,
    report: &mut CleanupReport,
) -> Result<()> {
    let Some(rootfs) = &record.transient_rootfs else {
        return Ok(());
    };
    let execution_root = std::fs::canonicalize(&record.execution_dir)
        .unwrap_or_else(|_| PathBuf::from(&record.execution_dir));
    let mountpoint = Path::new(&rootfs.mountpoint);
    let canonical_mount =
        std::fs::canonicalize(mountpoint).unwrap_or_else(|_| mountpoint.to_path_buf());
    if !canonical_mount.starts_with(&execution_root) {
        return Err(SandboxError::Cleanup(format!(
            "the recorded transient RootFS mountpoint {} is outside the execution directory",
            mountpoint.display()
        )));
    }
    if crate::mount::overlay::mount::is_overlay_mount(mountpoint) {
        let overlay_settings = crate::mount::overlay::OverlaySettings::new(
            settings.fuse_overlayfs_path.clone(),
            settings.fusermount_path.clone(),
        );
        crate::mount::overlay::mount::unmount_overlay(&overlay_settings, mountpoint).map_err(
            |error| {
                SandboxError::Cleanup(format!(
                    "could not strictly unmount the transient RootFS at {}: {error:#}",
                    mountpoint.display()
                ))
            },
        )?;
    } else if nession_erofs::mount::is_mounted(mountpoint) {
        return Err(SandboxError::Cleanup(format!(
            "the recorded transient RootFS path {} is a foreign mount; refusing to unmount it",
            mountpoint.display()
        )));
    }
    for path in [&rootfs.upper, &rootfs.work] {
        let path = Path::new(path);
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !canonical.starts_with(&execution_root) {
            return Err(SandboxError::Cleanup(format!(
                "the recorded transient RootFS directory {} is outside the execution directory",
                path.display()
            )));
        }
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(SandboxError::Cleanup(format!(
                    "refusing to remove symlinked transient RootFS path {}",
                    path.display()
                )))
            }
            Ok(metadata) if metadata.is_dir() => {
                std::fs::remove_dir_all(path).map_err(|error| {
                    SandboxError::Cleanup(format!(
                        "could not remove the transient RootFS directory {}: {error}",
                        path.display()
                    ))
                })?
            }
            Ok(_) => {
                return Err(SandboxError::Cleanup(format!(
                    "the transient RootFS path {} is not a directory",
                    path.display()
                )))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(SandboxError::Cleanup(format!(
                    "could not inspect the transient RootFS path {}: {error}",
                    path.display()
                )))
            }
        }
    }
    report.evidence.push((
        "unmounted-transient-rootfs".to_string(),
        rootfs.mountpoint.clone(),
    ));
    Ok(())
}

/// Release the shared writable Overlay consumer this record owns (#3582).
///
/// The Overlay manager unmounts the physical Merged View only after the last
/// identified consumer is gone, never deletes the durable upper/work, and
/// retains the lower cache pin when an unmount fails. A missing manager is an
/// error: the Agent must not forget recorded state it cannot release.
#[cfg(target_os = "linux")]
fn release_overlay_mount(
    settings: &SandboxSettings,
    record: &ExecutionRecord,
    report: &mut CleanupReport,
) -> Result<()> {
    let Some(overlay) = &record.overlay else {
        return Ok(());
    };
    let Some(manager) = &settings.overlay_manager else {
        return Err(SandboxError::Cleanup(
            "the shared Workspace Overlay manager is not configured; refusing to forget recorded \
             Overlay state"
                .to_string(),
        ));
    };
    let workspace = overlay_workspace(overlay)?;
    manager
        .release_consumers(&workspace, &record.execution_id, Some(&overlay.generation))
        .map_err(|error| {
            SandboxError::Cleanup(format!(
                "could not release the shared Workspace Overlay at {}: {error:#}",
                overlay.mountpoint
            ))
        })?;
    report.evidence.push((
        "released-overlay".to_string(),
        format!("{} {}", overlay.mountpoint, overlay.generation),
    ));
    Ok(())
}

/// Adopt the durable Overlay consumer of a live record after an Agent restart.
///
/// Adoption never reports a mount ready unless the manager proved the durable
/// identity, owner lock and mountinfo agree.
#[cfg(target_os = "linux")]
fn adopt_overlay_mount(settings: &SandboxSettings, record: &ExecutionRecord) -> Vec<String> {
    let Some(overlay) = &record.overlay else {
        return Vec::new();
    };
    let Some(manager) = &settings.overlay_manager else {
        return vec!["the shared Workspace Overlay manager is not configured".to_string()];
    };
    let workspace = match overlay_workspace(overlay) {
        Ok(workspace) => workspace,
        Err(error) => return vec![format!("{error:#}")],
    };
    let report = manager.adopt_consumers(&[crate::mount::overlay::OverlayConsumerRef {
        workspace,
        execution_id: record.execution_id.clone(),
        generation: overlay.generation.clone(),
        lower_digest: overlay.lower_digest.clone(),
        lower_generation: overlay.lower_generation.clone(),
        lowers: if overlay.lowers.is_empty() {
            vec![crate::mount::overlay::OverlayLowerRef {
                digest: overlay.lower_digest.clone(),
                generation: overlay.lower_generation.clone(),
            }]
        } else {
            overlay
                .lowers
                .iter()
                .map(|lower| crate::mount::overlay::OverlayLowerRef {
                    digest: lower.digest.clone(),
                    generation: lower.generation.clone(),
                })
                .collect()
        },
    }]);
    report
        .unavailable
        .into_iter()
        .map(|(_, reason)| reason)
        .collect()
}

/// Release the shared EROFS consumers this record still owns (#3449).
///
/// A failed release keeps the record: the manager retains the physical mount
/// and its durable identity so a later reconciliation can retry.
#[cfg(target_os = "linux")]
fn release_shared_mounts(
    settings: &SandboxSettings,
    record: &ExecutionRecord,
    report: &mut CleanupReport,
) -> Result<()> {
    let Some(manager) = &settings.mount_manager else {
        if record.shared_mounts.is_empty() {
            return Ok(());
        }
        return Err(SandboxError::Cleanup(
            "the shared EROFS mount manager is not configured; refusing to forget recorded consumers"
                .to_string(),
        ));
    };
    for shared in &record.shared_mounts {
        match manager.release_consumers(
            &shared.digest,
            &record.execution_id,
            Some(&shared.generation),
        ) {
            Ok(()) => report.evidence.push((
                "released-shared-mount".to_string(),
                format!("{} {}", shared.digest, shared.mountpoint),
            )),
            Err(error) => {
                report.evidence.push((
                    "shared-mount-release-failed".to_string(),
                    format!("{}: {error:#}", shared.digest),
                ));
                return Err(SandboxError::Cleanup(format!(
                    "could not release the shared EROFS mount of {}: {error:#}",
                    shared.digest
                )));
            }
        }
    }
    Ok(())
}

/// Adopt the durable consumers of a live record after an Agent restart.
#[cfg(target_os = "linux")]
fn adopt_shared_mounts(settings: &SandboxSettings, record: &ExecutionRecord) -> Vec<String> {
    let Some(manager) = &settings.mount_manager else {
        return Vec::new();
    };
    let consumers: Vec<nession_erofs::mount_manager::ConsumerRef> = record
        .shared_mounts
        .iter()
        .map(|shared| nession_erofs::mount_manager::ConsumerRef {
            digest: shared.digest.clone(),
            execution_id: record.execution_id.clone(),
            generation: shared.generation.clone(),
        })
        .collect();
    if consumers.is_empty() {
        return Vec::new();
    }
    manager
        .adopt_consumers(&consumers)
        .unavailable
        .into_iter()
        .map(|(digest, reason)| format!("{digest}: {reason}"))
        .collect()
}

/// Remove the record and the execution directory.
pub(crate) fn remove_owned_paths(
    settings: &SandboxSettings,
    record: &ExecutionRecord,
    report: &mut CleanupReport,
) -> Result<()> {
    // Dependency-safe reverse cleanup: the execution-owned RootFS Overlay is
    // strictly unmounted before its lower consumer, then the shared Workspace
    // Overlay (and its lower lease), any legacy execution-scoped mount, and
    // finally the independent shared image consumers.
    #[cfg(target_os = "linux")]
    release_transient_rootfs(settings, record, report)?;
    #[cfg(target_os = "linux")]
    release_overlay_mount(settings, record, report)?;
    #[cfg(target_os = "linux")]
    crate::linux::erofs::unmount_recorded(
        &record.mounts,
        Path::new(&record.execution_dir),
        &settings.fusermount_path,
        report,
    )?;
    #[cfg(target_os = "linux")]
    release_shared_mounts(settings, record, report)?;
    let execution_dir = Path::new(&record.execution_dir);
    let state_dir =
        std::fs::canonicalize(&settings.state_dir).unwrap_or_else(|_| settings.state_dir.clone());
    let safe_dir = std::fs::canonicalize(execution_dir)
        .map(|dir| dir.starts_with(&state_dir))
        .unwrap_or_else(|_| execution_dir.starts_with(&settings.state_dir));
    if safe_dir {
        let _ = std::fs::remove_dir_all(execution_dir);
    }
    remove_owned_composition_workspace(settings, record);
    // The channel directory lives under the short runtime root, not the state
    // dir. Remove only the directory whose name is this execution's id and
    // whose parent is the configured root; an unknown path is left untouched.
    if let Some(channel_dir) = record.channel_dir.as_deref() {
        let channel_dir = Path::new(channel_dir);
        let root = std::fs::canonicalize(&settings.runtime_root)
            .unwrap_or_else(|_| settings.runtime_root.clone());
        let canonical =
            std::fs::canonicalize(channel_dir).unwrap_or_else(|_| channel_dir.to_path_buf());
        let owned_name = channel_dir
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name == record.execution_id)
            .unwrap_or(false);
        if owned_name && canonical.parent() == Some(root.as_path()) {
            let _ = std::fs::remove_dir_all(channel_dir);
        }
    }
    let record_path = record.record_path(settings);
    let _ = std::fs::remove_file(&record_path);
    report.removed = true;
    Ok(())
}

/// The current wall-clock second, for the record.
pub(crate) fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// One live Pane, as a successful tmux listing reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePane {
    pub session_name: String,
    pub pane_id: String,
}

/// Read records and reconcile them against the live tmux Pane set.
///
/// The caller must pass a **successfully listed** Pane set. Treating a failed
/// tmux query as "no Panes" would clean live executions, so the caller owns
/// that proof; this function never queries tmux.
///
/// A record with a Pane identity is alive only while *that Pane* exists: a
/// removed Window with the same Session name is not a live execution (#3124).
/// A legacy record (no Pane identity) falls back to Session liveness.
pub fn reconcile(
    settings: &SandboxSettings,
    live_panes: &[LivePane],
) -> Result<Vec<ReconcileOutcome>> {
    let entries = match std::fs::read_dir(&settings.state_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(SandboxError::Prepare(format!(
                "read sandbox state directory {}: {error}",
                settings.state_dir.display()
            )));
        }
    };

    let mut outcomes = Vec::new();
    #[cfg(target_os = "linux")]
    let mut protected_digests = HashSet::new();
    #[cfg(target_os = "linux")]
    let mut protected_overlays = crate::mount::overlay::ProtectedWorkspaces::new();
    #[cfg(target_os = "linux")]
    let mut unreadable_record = false;
    #[cfg(target_os = "linux")]
    let mut unreadable_overlay_record = false;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                outcomes.push(ReconcileOutcome::Failed(
                    "<unreadable-entry>".to_string(),
                    error.to_string(),
                ));
                continue;
            }
        };
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let record: ExecutionRecord = match std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        {
            Some(record) => record,
            None => {
                // An unreadable record is left in place: deleting it would
                // discard the only pointer to resources we may own, and
                // orphan reclamation is skipped because consumers cannot be
                // proven absent.
                #[cfg(target_os = "linux")]
                {
                    unreadable_record = true;
                }
                outcomes.push(ReconcileOutcome::Failed(
                    path.file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or("<unknown>")
                        .to_string(),
                    format!("unreadable execution record {}", path.display()),
                ));
                continue;
            }
        };
        // A pending recovery record is an incomplete preparation whose only
        // role is to make rollback retryable. It is never adopted as a live
        // Session-backed execution, even when its Session name still exists.
        let alive = !record.recovery_pending
            && match &record.pane_id {
                Some(pane_id) => live_panes.iter().any(|pane| {
                    pane.session_name == record.session_name && &pane.pane_id == pane_id
                }),
                None => live_panes
                    .iter()
                    .any(|pane| pane.session_name == record.session_name),
            };
        if alive {
            #[cfg(target_os = "linux")]
            {
                for shared in &record.shared_mounts {
                    protected_digests.insert(shared.digest.clone());
                }
                if let Some(overlay) = &record.overlay {
                    // A live record protects the physical Overlay and every
                    // ordered read-only lower from orphan reclamation (#4247).
                    protected_digests.insert(overlay.lower_digest.clone());
                    for lower in &overlay.lowers {
                        protected_digests.insert(lower.digest.clone());
                    }
                    match overlay_workspace(overlay) {
                        Ok(workspace) => {
                            protected_overlays.insert(workspace);
                        }
                        Err(error) => {
                            // No consumer absence can be proven for this live
                            // record, so overlay reclamation is skipped.
                            unreadable_overlay_record = true;
                            tracing::warn!(
                                execution = %record.execution_id,
                                "could not protect a recorded Workspace Overlay: {error:#}"
                            );
                        }
                    }
                    for unavailable in adopt_overlay_mount(settings, &record) {
                        tracing::warn!(
                            execution = %record.execution_id,
                            "could not adopt a shared Workspace Overlay consumer: {unavailable}"
                        );
                    }
                }
                for unavailable in adopt_shared_mounts(settings, &record) {
                    tracing::warn!(
                        execution = %record.execution_id,
                        "could not adopt a shared EROFS consumer: {unavailable}"
                    );
                }
            }
            outcomes.push(ReconcileOutcome::Active(Box::new(record)));
            continue;
        }
        let mut report = CleanupReport {
            execution_id: record.execution_id.clone(),
            ..CleanupReport::default()
        };
        match cleanup_record(settings, &record, &mut report) {
            Ok(()) => outcomes.push(ReconcileOutcome::Cleaned(record.execution_id)),
            Err(error) => outcomes.push(ReconcileOutcome::CleanupFailed(
                Box::new(record),
                error.to_string(),
            )),
        }
    }
    // A mount whose creation preceded its durable record, or whose record was
    // already gone, is reclaimed only after a verified identity check. Live
    // records protect their digests, and an unreadable record blocks the scan
    // because no consumer absence can be proven.
    #[cfg(target_os = "linux")]
    if !unreadable_record {
        if !unreadable_overlay_record {
            if let Some(manager) = &settings.overlay_manager {
                let report = manager.reclaim_orphans(&protected_overlays);
                for workspace in &report.reclaimed {
                    tracing::info!(%workspace, "reclaimed an unrecorded shared Workspace Overlay");
                }
                for (workspace, reason) in &report.reclaim_failed {
                    tracing::warn!(
                        %workspace,
                        "could not reclaim an unrecorded shared Workspace Overlay: {reason}"
                    );
                }
            }
        }
        if let Some(manager) = &settings.mount_manager {
            let report = manager.reclaim_orphans(&protected_digests);
            for digest in &report.reclaimed {
                tracing::info!(%digest, "reclaimed an unrecorded shared EROFS mount");
            }
            for (digest, reason) in &report.reclaim_failed {
                tracing::warn!(
                    %digest,
                    "could not reclaim an unrecorded shared EROFS mount: {reason}"
                );
            }
        }
    }
    Ok(outcomes)
}

/// Remove the owned resources described by a durable record.
pub fn cleanup_record(
    settings: &SandboxSettings,
    record: &ExecutionRecord,
    report: &mut CleanupReport,
) -> Result<()> {
    #[cfg(target_os = "linux")]
    if let Some(cgroup_path) = &record.cgroup_path {
        let root = settings
            .resolved_cgroup_root()
            .ok_or_else(|| SandboxError::Cleanup("no cgroup root on this host".to_string()))?;
        crate::linux::cgroup::remove_execution(&root, Path::new(cgroup_path))?;
    }
    remove_owned_paths(settings, record, report)
}

/// Probe the host without preparing an execution.
pub fn probe(settings: &SandboxSettings) -> capabilities::Capabilities {
    capabilities::probe(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(dir: &Path) -> SandboxSettings {
        let mut settings = SandboxSettings::new(
            dir.join("state"),
            dir.join("bridge"),
            PathBuf::from("bwrap"),
            PathBuf::from("/usr/bin/sandbox-exec"),
        );
        settings.runtime_root = dir.join("runtime");
        settings
    }

    fn record(dir: &Path, id: &str, session: &str) -> ExecutionRecord {
        ExecutionRecord {
            execution_id: id.to_string(),
            session_name: session.to_string(),
            instance_id: "instance".to_string(),
            backend: "test".to_string(),
            policy_digest: "digest".to_string(),
            created_at: 0,
            pane_pid: None,
            pane_id: None,
            window_id: None,
            working_dir: String::new(),
            effective_policy: None,
            mounts: Vec::new(),
            shared_mounts: Vec::new(),
            overlay: None,
            transient_rootfs: None,
            recovery_pending: false,
            channel_dir: None,
            mechanisms: Vec::new(),
            warnings: Vec::new(),
            proxy_endpoint: None,
            native_window_id: None,
            native_pane_id: None,
            cgroup_path: None,
            execution_dir: dir.join("state").join(id).display().to_string(),
            restricted_network: false,
            agent_pid: std::process::id(),
        }
    }

    #[test]
    fn an_agent_workspace_must_live_under_an_authorized_root() {
        use nession_protocol::contracts::sandbox::v1::SandboxWorkspaceOwnership;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut settings = settings(dir.path());
        let outside = tempfile::tempdir().expect("outside");
        let outside_workspace = outside.path().join("workspace");
        std::fs::create_dir_all(&outside_workspace).expect("outside workspace");
        let compiled = crate::policy::CompiledWorkspace {
            lowers: Vec::new(),
            write: outside_workspace,
            ownership: SandboxWorkspaceOwnership::Agent,
        };
        let error = validate_composition_workspace(&compiled, &settings).unwrap_err();
        assert!(error
            .to_string()
            .contains("outside the Agent sandbox state"));

        settings.agent_workspaces_root = Some(dir.path().join("agent-workspaces"));
        let managed = dir.path().join("agent-workspaces").join("ws_acceptance");
        std::fs::create_dir_all(&managed).expect("managed workspace");
        let compiled = crate::policy::CompiledWorkspace {
            lowers: Vec::new(),
            write: managed.clone(),
            ownership: SandboxWorkspaceOwnership::Agent,
        };
        assert_eq!(
            validate_composition_workspace(&compiled, &settings).unwrap(),
            std::fs::canonicalize(&managed).unwrap()
        );
    }

    #[test]
    fn a_project_location_is_external_but_must_be_a_canonical_directory() {
        use nession_protocol::contracts::sandbox::v1::SandboxWorkspaceOwnership;
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = settings(dir.path());
        let location = tempfile::tempdir().expect("location");
        let canonical = std::fs::canonicalize(location.path()).unwrap();
        let compiled = crate::policy::CompiledWorkspace {
            lowers: Vec::new(),
            write: canonical.clone(),
            ownership: SandboxWorkspaceOwnership::ProjectLocation,
        };
        assert_eq!(
            validate_composition_workspace(&compiled, &settings).unwrap(),
            canonical
        );

        let missing = crate::policy::CompiledWorkspace {
            lowers: Vec::new(),
            write: location.path().join("missing"),
            ownership: SandboxWorkspaceOwnership::ProjectLocation,
        };
        assert!(validate_composition_workspace(&missing, &settings)
            .unwrap_err()
            .to_string()
            .contains("does not exist"));

        // A declared location inside an Agent-owned root would be eligible for
        // execution cleanup; it is refused as non-external.
        let owned = settings
            .state_dir
            .join("sandbox-workspaces")
            .join("workspace-00000000-0000-4000-8000-000000000000");
        std::fs::create_dir_all(&owned).expect("owned workspace");
        let inside = crate::policy::CompiledWorkspace {
            lowers: Vec::new(),
            write: std::fs::canonicalize(&owned).unwrap(),
            ownership: SandboxWorkspaceOwnership::ProjectLocation,
        };
        assert!(validate_composition_workspace(&inside, &settings)
            .unwrap_err()
            .to_string()
            .contains("inside an Agent-owned root"));

        #[cfg(unix)]
        {
            let link = location.path().join("link");
            std::os::unix::fs::symlink(&canonical, &link).unwrap();
            let linked = crate::policy::CompiledWorkspace {
                lowers: Vec::new(),
                write: link,
                ownership: SandboxWorkspaceOwnership::ProjectLocation,
            };
            assert!(validate_composition_workspace(&linked, &settings)
                .unwrap_err()
                .to_string()
                .contains("real directory"));
        }
    }

    /// #3582 SC-05: a record written before the shared Overlay binding keeps
    /// its legacy execution-scoped mounts and decodes unchanged.
    #[test]
    fn a_legacy_execution_record_without_an_overlay_binding_decodes() {
        let record: ExecutionRecord = serde_json::from_value(serde_json::json!({
            "execution_id": "legacy",
            "session_name": "session",
            "instance_id": "instance",
            "backend": "linux-bwrap",
            "policy_digest": "digest",
            "created_at": 1,
            "mounts": ["/state/legacy/mounts/workspace-merged"],
            "execution_dir": "/state/legacy",
            "restricted_network": false,
            "agent_pid": 1
        }))
        .expect("a pre-#3582 record decodes");
        assert!(record.overlay.is_none());
        assert_eq!(record.mounts.len(), 1);
        assert!(record.shared_mounts.is_empty());
    }

    #[test]
    fn an_overlay_binding_is_serialized_and_decoded_backward_compatibly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let binding = OverlayBindingRecord {
            workspace_root: "/data/workspaces".to_string(),
            workspace_relative: "ws_00000000-0000-4000-8000-000000000000".to_string(),
            mountpoint: "/state/erofs-overlays/mounts/abc".to_string(),
            generation: "generation-1".to_string(),
            lower_digest: format!("sha256:{}", "a".repeat(64)),
            lower_mountpoint: "/state/erofs-mounts/mounts/def".to_string(),
            lower_generation: "lower-1".to_string(),
            lowers: Vec::new(),
        };
        let mut record = record(dir.path(), "overlay", "session");
        record.overlay = Some(binding.clone());
        let bytes = serde_json::to_vec(&record).expect("serialize");
        let decoded: ExecutionRecord = serde_json::from_slice(&bytes).expect("decode");
        assert_eq!(decoded.overlay, Some(binding));
        // An absent field stays absent on the wire, so an older reader sees a
        // record it already understands.
        let mut legacy = record;
        legacy.overlay = None;
        let bytes = serde_json::to_vec(&legacy).expect("serialize");
        assert!(!String::from_utf8_lossy(&bytes).contains("\"overlay\":"));
    }

    #[test]
    fn reconciliation_keeps_live_sessions_and_cleans_dead_ones() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = settings(dir.path());
        let live = record(dir.path(), "live", "session-live");
        let dead = record(dir.path(), "dead", "session-dead");
        for record in [&live, &dead] {
            std::fs::create_dir_all(&record.execution_dir).expect("execution dir");
            write_record(&settings, record).expect("record");
        }
        let outcomes = reconcile(
            &settings,
            &[LivePane {
                session_name: "session-live".to_string(),
                pane_id: "%1".to_string(),
            }],
        )
        .expect("reconcile");
        assert!(outcomes.iter().any(|outcome| matches!(outcome, ReconcileOutcome::Active(record) if record.execution_id == "live")));
        assert!(outcomes
            .iter()
            .any(|outcome| matches!(outcome, ReconcileOutcome::Cleaned(id) if id == "dead")));
        assert!(std::path::Path::new(&live.execution_dir).exists());
        assert!(!std::path::Path::new(&dead.execution_dir).exists());
        assert!(!dead.record_path(&settings).exists());
    }

    /// A recovery-pending record owns rollback state, not a Session. It must
    /// be cleaned even when a Pane with its Session name is still live.
    #[test]
    fn a_recovery_pending_record_is_cleaned_even_when_its_session_lives() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = settings(dir.path());
        let mut record = record(dir.path(), "pending", "session");
        record.recovery_pending = true;
        std::fs::create_dir_all(&record.execution_dir).expect("execution dir");
        write_record(&settings, &record).expect("record");
        let outcomes = reconcile(
            &settings,
            &[LivePane {
                session_name: "session".to_string(),
                pane_id: "%1".to_string(),
            }],
        )
        .expect("reconcile");
        assert!(
            outcomes
                .iter()
                .any(|outcome| matches!(outcome, ReconcileOutcome::Cleaned(id) if id == "pending")),
            "a pending recovery record is cleaned, never adopted: {outcomes:?}"
        );
        assert!(!record.record_path(&settings).exists());
        assert!(!std::path::Path::new(&record.execution_dir).exists());
    }

    #[test]
    fn a_record_whose_pane_is_gone_is_cleaned_even_when_the_session_lives() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = settings(dir.path());
        let mut record = record(dir.path(), "pane-gone", "session");
        record.pane_id = Some("%9".to_string());
        record.window_id = Some("@9".to_string());
        std::fs::create_dir_all(&record.execution_dir).expect("execution dir");
        write_record(&settings, &record).expect("record");
        let outcomes = reconcile(
            &settings,
            &[LivePane {
                session_name: "session".to_string(),
                // Same Session name, different Pane: the removed Window's
                // execution must not be claimed as live.
                pane_id: "%1".to_string(),
            }],
        )
        .expect("reconcile");
        assert!(outcomes
            .iter()
            .any(|outcome| matches!(outcome, ReconcileOutcome::Cleaned(id) if id == "pane-gone")));
        assert!(!record.record_path(&settings).exists());
    }

    #[test]
    fn a_channel_directory_under_the_runtime_root_is_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = settings(dir.path());
        let mut record = record(dir.path(), "channel", "session");
        let channel_dir = settings.runtime_root.join("channel");
        std::fs::create_dir_all(&channel_dir).expect("channel dir");
        std::fs::write(channel_dir.join("channel.sock"), b"").expect("socket file");
        record.channel_dir = Some(channel_dir.display().to_string());
        std::fs::create_dir_all(&record.execution_dir).expect("execution dir");
        write_record(&settings, &record).expect("record");
        let mut report = CleanupReport::default();
        cleanup_record(&settings, &record, &mut report).expect("cleanup");
        assert!(
            !channel_dir.exists(),
            "the owned channel directory is removed"
        );
        assert!(!record.record_path(&settings).exists());
    }

    #[test]
    fn a_channel_directory_outside_the_runtime_root_is_not_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = settings(dir.path());
        let mut record = record(dir.path(), "channel", "session");
        let foreign = dir.path().join("foreign");
        std::fs::create_dir_all(&foreign).expect("foreign dir");
        record.channel_dir = Some(foreign.display().to_string());
        std::fs::create_dir_all(&record.execution_dir).expect("execution dir");
        write_record(&settings, &record).expect("record");
        let mut report = CleanupReport::default();
        cleanup_record(&settings, &record, &mut report).expect("cleanup");
        assert!(
            foreign.exists(),
            "a path outside the runtime root is untouched"
        );
        assert!(!record.record_path(&settings).exists());
    }

    #[test]
    fn a_record_outside_the_state_directory_is_not_followed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = settings(dir.path());
        let mut evil = record(dir.path(), "evil", "gone");
        evil.execution_dir = "/tmp/not-owned".to_string();
        std::fs::create_dir_all(settings.state_dir.clone()).expect("state dir");
        write_record(&settings, &evil).expect("record");
        let mut report = CleanupReport::default();
        cleanup_record(&settings, &evil, &mut report).expect("cleanup");
        // The record is removed, but the unowned directory is not.
        assert!(!evil.record_path(&settings).exists());
    }

    #[test]
    fn image_path_prepend_is_composed_before_the_effective_base_path() {
        assert_eq!(
            compose_path_prepend(&["/opt/go/bin".to_string()], Some("/usr/bin:/bin")),
            Some("/opt/go/bin:/usr/bin:/bin".to_string())
        );
        assert_eq!(
            compose_path_prepend(
                &["/opt/go/bin".to_string(), "/opt/rust/bin".to_string()],
                None
            ),
            Some("/opt/go/bin:/opt/rust/bin".to_string())
        );
        assert_eq!(compose_path_prepend(&[], Some("/usr/bin")), None);
        // A non-absolute entry can never enter PATH.
        assert_eq!(
            compose_path_prepend(&["relative/bin".to_string()], Some("/bin")),
            Some("/bin".to_string())
        );
    }

    #[test]
    fn prepare_refuses_when_sandbox_is_disabled_in_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut settings = settings(dir.path());
        settings.enabled = false;
        let policy: nession_protocol::contracts::sandbox::v1::SandboxPolicy =
            serde_json::from_value(serde_json::json!({
                "version": 1,
                "enabled": true,
                "network": { "mode": "deny" }
            }))
            .expect("policy");
        let request = LaunchRequest {
            policy,
            session_name: "disabled-session".to_string(),
            instance_id: "inst-disabled".to_string(),
            working_dir: dir.path().display().to_string(),
            inner_command: vec!["/bin/sh".to_string()],
            tmux_socket: None,
        };
        let err = match prepare(&request, &settings) {
            Ok(_) => panic!("disabled SandboxSettings must refuse prepare"),
            Err(err) => err,
        };
        assert!(
            matches!(err, SandboxError::BackendUnavailable(_)),
            "expected BackendUnavailable, got {err:?}"
        );
        assert!(
            !settings.state_dir.exists(),
            "refused prepare must not create execution state"
        );
    }
}
