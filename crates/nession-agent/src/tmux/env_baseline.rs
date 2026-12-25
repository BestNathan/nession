//! Agent-owned Environment Baseline, typed shell provenance, and single
//! Session environment assembler (#4800).
//!
//! One immutable [`AgentEnvironmentBaseline`] is built per Agent startup
//! generation — after Agent identity and durable state paths are resolved, and
//! before any Session is created. All Session create entrypoints and
//! Session-addressed capability consumers (`AgentSessionEnvironment`) read
//! from this owner instead of re-reading `std::env` or parent Session records
//! on each create.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::{SessionEnvConfig, ZshOriginMode};
use crate::tmux::env::{
    adapter_has_header, adapter_has_marker, path_is_under, sanitize_component,
    LEGACY_USER_ZDOTDIR_VAR, USER_ZDOTDIR_VAR,
};
use crate::tmux::manager::{
    CREATE_TOKEN_ENV, INSTANCE_ID_ENV, LEGACY_INSTANCE_ID_ENV, PARENT_SESSION_ID_ENV,
    PARENT_SESSION_INSTANCE_ID_ENV, SESSION_ID_ENV, SESSION_INSTANCE_ID_ENV,
};

/// Current schema version for `<agent>/env-baseline.json`.
pub(crate) const BASELINE_RECORD_SCHEMA_VERSION: u32 = 1;

const BINDING_STATE_FILE: &str = "binding.json";
const ENV_BINDINGS_DIR_NAME: &str = "env-bindings";
const ZSH_SHELL_DIR_NAME: &str = "shell";
const ZSH_DIR_NAME: &str = "zsh";
const BASH_DIR_NAME: &str = "bash";

/// Exact keys never forwarded from the Agent process into a Session.
///
/// Single canonical owner shared across baseline sanitization, create-time
/// assembly, and reserved-key policy (#4800).
pub(crate) const NEVER_FORWARDED_ENV: [&str; 15] = [
    "TERM",
    "LANG",
    "LC_ALL",
    "TMUX",
    "TMUX_PANE",
    "TMUX_TMPDIR",
    CREATE_TOKEN_ENV,
    INSTANCE_ID_ENV,
    LEGACY_INSTANCE_ID_ENV,
    SESSION_ID_ENV,
    SESSION_INSTANCE_ID_ENV,
    PARENT_SESSION_ID_ENV,
    PARENT_SESSION_INSTANCE_ID_ENV,
    "NESSION_AGY_BINDING_HISTORY",
    "NESSION_MCP_TOKEN",
];

/// Whether `key` is a Session-scoped `NESSION_RUNTIME_*` control (excluding
/// the Agent-scoped directory variable `NESSION_RUNTIME_DIR`).
fn is_session_runtime_control_prefix(key: &str) -> bool {
    key.starts_with("NESSION_RUNTIME_") && key != nession_common::paths::NESSION_RUNTIME_DIR_ENV
}

/// Whether `key` is never forwarded from the inherited Agent environment.
pub(crate) fn is_never_forwarded_inherited_key(key: &str) -> bool {
    NEVER_FORWARDED_ENV.contains(&key)
        || is_session_runtime_control_prefix(key)
        || key.starts_with("NESSION_SESSION_")
        || key.starts_with("NESSION_PARENT_SESSION_")
        || key.starts_with("NESSON_")
}

/// Whether `key` is a reserved runtime control that neither an image default
/// nor a Session Profile may override.
pub(crate) fn is_reserved_runtime_control(key: &str) -> bool {
    matches!(
        key,
        "TMUX"
            | "TMUX_PANE"
            | "TMUX_TMPDIR"
            | "TERM"
            | "LANG"
            | "ZDOTDIR"
            | CREATE_TOKEN_ENV
            | INSTANCE_ID_ENV
            | LEGACY_INSTANCE_ID_ENV
            | SESSION_ID_ENV
            | SESSION_INSTANCE_ID_ENV
            | PARENT_SESSION_ID_ENV
            | PARENT_SESSION_INSTANCE_ID_ENV
            | "NESSION_AGY_BINDING_HISTORY"
    ) || key.starts_with("LC_")
        || is_session_runtime_control_prefix(key)
        || key.starts_with("NESSION_SESSION_")
        || key.starts_with("NESSION_PARENT_SESSION_")
        || key.starts_with("NESSON_")
}

/// Typed zsh user-configuration origin (#4800).
///
/// Distinguishes a known symbolic `DefaultHome` from an explicit custom
/// directory and from a degraded `Unknown` state. `DefaultHome` resolves
/// against each Session's final effective target `HOME` and never pins a
/// previous Session's `HOME`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ZshOriginKind {
    DefaultHome,
    ExplicitDirectory { path: String },
    Unknown { reason: String },
}

/// Where the Agent's [`ZshOriginKind`] came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZshOriginSource {
    ExplicitAgentConfig,
    CleanHostLaunch,
    AgentRecord,
    LegacyRecovery,
    Unknown,
}

/// Availability of a target user zsh configuration directory in the checked scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetAvailability {
    Available,
    Missing,
    Inaccessible,
    Invalid,
    NotObserved,
}

/// Classification of the Agent's launch environment.
///
/// A managed/nested launch cannot prove that unclassified ordinary variables
/// came from a clean host rather than a parent Session Profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchClassification {
    CleanHost,
    ManagedNested,
    Unknown,
}

/// Resolved zsh provenance for one Agent startup generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZshProvenance {
    pub kind: ZshOriginKind,
    pub source: ZshOriginSource,
    pub availability: TargetAvailability,
    /// Bounded, value-free diagnostic when degraded or unavailable.
    pub diagnostic: Option<String>,
}

impl Default for ZshProvenance {
    fn default() -> Self {
        Self {
            kind: ZshOriginKind::DefaultHome,
            source: ZshOriginSource::CleanHostLaunch,
            availability: TargetAvailability::NotObserved,
            diagnostic: None,
        }
    }
}

/// Non-secret durable Agent provenance metadata written to
/// `<agent>/env-baseline.json` (mode `0600`).
///
/// Never stores raw ordinary environment variables or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AgentEnvBaselineRecord {
    pub schema_version: u32,
    pub agent_id: String,
    pub config_scope: String,
    pub origin: ZshOriginKind,
    pub source: ZshOriginSource,
    pub generation: u64,
    pub updated_at: u64,
}

/// Minimal subset of a legacy Session's `binding.json` read during one-time
/// bounded legacy recovery at Agent startup.
#[derive(Debug, Deserialize)]
struct LegacyBindingOrigin {
    session_name: String,
    #[serde(default)]
    zdotdir_origin: Option<String>,
    #[serde(default)]
    zdotdir_origin_kind: Option<ZshOriginKind>,
}

/// Inputs for building an [`AgentEnvironmentBaseline`].
#[derive(Debug, Clone)]
pub struct BaselineInputs {
    pub agent_id: String,
    pub config_scope: String,
    pub state_dir: PathBuf,
    pub record_path: Option<PathBuf>,
    pub config: SessionEnvConfig,
    pub raw_env: Vec<(String, String)>,
}

/// Immutable per-startup-generation Agent environment baseline (#4800).
#[derive(Debug, Clone)]
pub struct AgentEnvironmentBaseline {
    generation: u64,
    launch_classification: LaunchClassification,
    /// Filtered ordinary environment snapshot captured once at Agent startup.
    sanitized_env: BTreeMap<String, String>,
    /// Typed zsh user-configuration provenance settled once at Agent startup.
    zsh_provenance: ZshProvenance,
    /// Whether the Agent launch itself carried a managed `ZDOTDIR` that was
    /// stripped from `sanitized_env`.
    stripped_managed_zdotdir: bool,
    /// One bounded, value-free startup diagnostic for this generation, if any.
    startup_warning: Option<String>,
}

impl AgentEnvironmentBaseline {
    /// Capture from the live Agent process environment without durable record
    /// persistence (used by default `SessionManager::new()` / unit tests).
    pub fn from_process_without_record(state_dir: PathBuf) -> Self {
        let raw_env: Vec<(String, String)> = std::env::vars().collect();
        Self::build(BaselineInputs {
            agent_id: String::new(),
            config_scope: state_dir.to_string_lossy().into_owned(),
            state_dir,
            record_path: None,
            config: SessionEnvConfig::default(),
            raw_env,
        })
    }

    /// Build one immutable baseline from explicit inputs (production runtime
    /// and deterministic tests use this exact owner).
    pub fn build(inputs: BaselineInputs) -> Self {
        let state_dir = &inputs.state_dir;
        let launch_classification = classify_launch(&inputs.raw_env, state_dir);

        let mut stripped_managed_zdotdir = false;
        let mut sanitized_env = BTreeMap::new();
        for (key, value) in &inputs.raw_env {
            if is_never_forwarded_inherited_key(key) {
                continue;
            }
            if key == "ZDOTDIR"
                && managed_zsh_adapter_session_dir(Path::new(value.trim()), state_dir).is_some()
            {
                stripped_managed_zdotdir = true;
                continue;
            }
            if (key == "BASH_ENV" || key == "ENV")
                && is_managed_shell_artifact(Path::new(value.trim()), state_dir)
            {
                continue;
            }
            if key == "PROMPT_COMMAND"
                && (value.contains("__nession_env_sync") || value.contains("NESSION_RUNTIME_PS1"))
            {
                continue;
            }
            sanitized_env.insert(key.clone(), value.clone());
        }

        // #4904 F01: when launched nested inside a Nession-managed Session,
        // strip keys injected by the parent Session's bound Profile(s) and
        // restore any recorded pre-binding clean baseline value (e.g. host
        // toolchain PATH) from the parent's durable binding metadata inside
        // `state_dir`. Never dump raw ENV on disk.
        if launch_classification == LaunchClassification::ManagedNested {
            reconcile_nested_parent_binding_env(&inputs.raw_env, state_dir, &mut sanitized_env);
        }

        let mut warnings: Vec<String> = Vec::new();
        let existing_record = match inputs.record_path.as_deref() {
            Some(path) => {
                match load_baseline_record(path, &inputs.agent_id, &inputs.config_scope, state_dir)
                {
                    Ok(record) => record,
                    Err(reason) => {
                        warnings.push(reason);
                        None
                    }
                }
            }
            None => None,
        };

        let existing_generation = existing_record.as_ref().map_or(0, |r| r.generation);
        let (zsh_provenance, should_persist) =
            resolve_zsh_provenance(&inputs, launch_classification, existing_record.as_ref());

        let generation = if should_persist {
            existing_generation.saturating_add(1)
        } else {
            existing_generation.max(1)
        };

        if should_persist {
            if let Some(record_path) = inputs.record_path.as_deref() {
                let record = AgentEnvBaselineRecord {
                    schema_version: BASELINE_RECORD_SCHEMA_VERSION,
                    agent_id: inputs.agent_id.clone(),
                    config_scope: inputs.config_scope.clone(),
                    origin: zsh_provenance.kind.clone(),
                    source: zsh_provenance.source,
                    generation,
                    updated_at: now_secs(),
                };
                if let Err(err) = save_baseline_record(record_path, &record) {
                    warnings.push(format!(
                        "could not persist Agent shell provenance metadata: {err:#}"
                    ));
                }
            }
        }

        if let Some(diag) = &zsh_provenance.diagnostic {
            warnings.push(diag.clone());
        }

        let startup_warning = if warnings.is_empty() {
            None
        } else {
            Some(warnings.join("; "))
        };

        Self {
            generation,
            launch_classification,
            sanitized_env,
            zsh_provenance,
            stripped_managed_zdotdir,
            startup_warning,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn launch_classification(&self) -> LaunchClassification {
        self.launch_classification
    }

    pub fn zsh_provenance(&self) -> &ZshProvenance {
        &self.zsh_provenance
    }

    pub fn stripped_managed_zdotdir(&self) -> bool {
        self.stripped_managed_zdotdir
    }

    pub fn startup_warning(&self) -> Option<&str> {
        self.startup_warning.as_deref()
    }

    /// Look up one variable from this Agent's immutable sanitized baseline
    /// (#4080, #4800). Never re-reads `std::env` and never exposes withheld
    /// Session runtime controls.
    pub fn agent_variable(&self, key: &str) -> Option<String> {
        if is_never_forwarded_inherited_key(key) {
            return None;
        }
        self.sanitized_env.get(key).cloned()
    }

    /// Borrow the immutable sanitized ordinary environment snapshot.
    pub fn sanitized_env(&self) -> &BTreeMap<String, String> {
        &self.sanitized_env
    }

    /// Emit the bounded startup warning once for this generation.
    pub fn log_startup_warning(&self) {
        if let Some(warning) = &self.startup_warning {
            tracing::warn!(
                generation = self.generation,
                launch = ?self.launch_classification,
                source = ?self.zsh_provenance.source,
                "Agent environment baseline diagnostic: {warning}"
            );
        }
    }
}

/// Classify whether the Agent process was launched from a clean host or nested
/// inside a Nession-managed Session.
pub(crate) fn classify_launch(
    raw_env: &[(String, String)],
    state_dir: &Path,
) -> LaunchClassification {
    for (key, value) in raw_env {
        if matches!(
            key.as_str(),
            CREATE_TOKEN_ENV
                | INSTANCE_ID_ENV
                | LEGACY_INSTANCE_ID_ENV
                | SESSION_ID_ENV
                | SESSION_INSTANCE_ID_ENV
                | PARENT_SESSION_ID_ENV
                | PARENT_SESSION_INSTANCE_ID_ENV
        ) || is_session_runtime_control_prefix(key)
            || key.starts_with("NESSION_SESSION_")
            || key.starts_with("NESSION_PARENT_SESSION_")
            || key.starts_with("NESSON_")
        {
            return LaunchClassification::ManagedNested;
        }
        if key == "ZDOTDIR"
            && managed_zsh_adapter_session_dir(Path::new(value.trim()), state_dir).is_some()
        {
            return LaunchClassification::ManagedNested;
        }
        if (key == "BASH_ENV" || key == "ENV")
            && is_managed_shell_artifact(Path::new(value.trim()), state_dir)
        {
            return LaunchClassification::ManagedNested;
        }
    }
    LaunchClassification::CleanHost
}

#[derive(Debug, Deserialize)]
struct ParentBindingKeys {
    #[serde(default)]
    baseline: BTreeMap<String, Option<String>>,
    #[serde(default)]
    provenance: BTreeMap<String, serde_json::Value>,
}

/// On a `ManagedNested` launch, reconcile any keys managed by the parent
/// Session's bound Profile(s) inside `state_dir`:
/// - Keys that were absent/masked before the parent Profile (`None`) are
///   stripped from `sanitized_env` so parent proxy/model/credential canaries
///   cannot contaminate the next Agent baseline.
/// - Keys that had a pre-binding clean value (`Some(clean_val)`, e.g. host
///   toolchain `PATH`) are restored to `clean_val`.
fn reconcile_nested_parent_binding_env(
    raw_env: &[(String, String)],
    state_dir: &Path,
    sanitized_env: &mut BTreeMap<String, String>,
) {
    let mut candidate_dir: Option<PathBuf> = None;
    for (key, value) in raw_env {
        if key == "ZDOTDIR" {
            if let Some(dir) = managed_zsh_adapter_session_dir(Path::new(value.trim()), state_dir) {
                candidate_dir = Some(dir);
                break;
            }
        }
    }
    if candidate_dir.is_none() {
        for (key, value) in raw_env {
            if key == SESSION_ID_ENV {
                let name = value.trim();
                if !name.is_empty()
                    && !name.contains('/')
                    && !name.contains('\\')
                    && name != "."
                    && name != ".."
                {
                    let dir = state_dir.join(name);
                    if dir.is_dir() {
                        candidate_dir = Some(dir);
                        break;
                    }
                }
            }
        }
    }
    let Some(session_dir) = candidate_dir else {
        return;
    };
    let binding_path = session_dir.join("binding.json");
    let Ok(meta) = std::fs::symlink_metadata(&binding_path) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return;
    }
    let Ok(bytes) = std::fs::read(&binding_path) else {
        return;
    };
    let Ok(parsed) = serde_json::from_slice::<ParentBindingKeys>(&bytes) else {
        return;
    };
    for (key, pre_binding) in &parsed.baseline {
        if is_never_forwarded_inherited_key(key) {
            sanitized_env.remove(key);
            continue;
        }
        match pre_binding {
            Some(clean_value) => {
                sanitized_env.insert(key.clone(), clean_value.clone());
            }
            None => {
                sanitized_env.remove(key);
            }
        }
    }
    for key in parsed.provenance.keys() {
        if !parsed.baseline.contains_key(key) {
            sanitized_env.remove(key);
        }
    }
}

fn resolve_zsh_provenance(
    inputs: &BaselineInputs,
    launch: LaunchClassification,
    existing_record: Option<&AgentEnvBaselineRecord>,
) -> (ZshProvenance, bool) {
    let state_dir = &inputs.state_dir;

    // 1. Explicit valid Agent configuration always has highest precedence.
    match inputs.config.zsh_origin {
        ZshOriginMode::DefaultHome => {
            return (
                ZshProvenance {
                    kind: ZshOriginKind::DefaultHome,
                    source: ZshOriginSource::ExplicitAgentConfig,
                    availability: TargetAvailability::NotObserved,
                    diagnostic: None,
                },
                true,
            );
        }
        ZshOriginMode::ExplicitDirectory => {
            let raw = inputs
                .config
                .zsh_zdotdir
                .as_deref()
                .map(str::trim)
                .unwrap_or("");
            match validate_user_zsh_directory(raw, state_dir) {
                Ok(availability) => {
                    let diagnostic = availability_diagnostic(availability);
                    return (
                        ZshProvenance {
                            kind: ZshOriginKind::ExplicitDirectory {
                                path: raw.to_string(),
                            },
                            source: ZshOriginSource::ExplicitAgentConfig,
                            availability,
                            diagnostic,
                        },
                        true,
                    );
                }
                Err(reason) => {
                    // Invalid explicit configuration is actionable and must
                    // never silently select another custom directory or
                    // overwrite the last known good record.
                    return (
                        ZshProvenance {
                            kind: ZshOriginKind::Unknown {
                                reason: reason.clone(),
                            },
                            source: ZshOriginSource::ExplicitAgentConfig,
                            availability: TargetAvailability::Invalid,
                            diagnostic: Some(reason),
                        },
                        false,
                    );
                }
            }
        }
        ZshOriginMode::Auto => {}
    }

    let inherited_zdotdir = env_last(&inputs.raw_env, "ZDOTDIR")
        .map(str::trim)
        .filter(|value| !value.is_empty());

    // 2. Positively clean host launch.
    if launch == LaunchClassification::CleanHost {
        match inherited_zdotdir {
            None => {
                return (
                    ZshProvenance {
                        kind: ZshOriginKind::DefaultHome,
                        source: ZshOriginSource::CleanHostLaunch,
                        availability: TargetAvailability::NotObserved,
                        diagnostic: None,
                    },
                    true,
                );
            }
            Some(dir) => match validate_user_zsh_directory(dir, state_dir) {
                Ok(availability) => {
                    let diagnostic = availability_diagnostic(availability);
                    return (
                        ZshProvenance {
                            kind: ZshOriginKind::ExplicitDirectory {
                                path: dir.to_string(),
                            },
                            source: ZshOriginSource::CleanHostLaunch,
                            availability,
                            diagnostic,
                        },
                        true,
                    );
                }
                Err(reason) => {
                    return (
                        ZshProvenance {
                            kind: ZshOriginKind::Unknown {
                                reason: reason.clone(),
                            },
                            source: ZshOriginSource::Unknown,
                            availability: TargetAvailability::Invalid,
                            diagnostic: Some(reason),
                        },
                        false,
                    );
                }
            },
        }
    }

    // 3. Owner-verified Agent-scoped durable provenance for managed/nested launches.
    if let Some(record) = existing_record {
        let (availability, diagnostic) = match &record.origin {
            ZshOriginKind::DefaultHome => (TargetAvailability::NotObserved, None),
            ZshOriginKind::ExplicitDirectory { path } => {
                let avail = probe_directory_availability(Path::new(path));
                (avail, availability_diagnostic(avail))
            }
            ZshOriginKind::Unknown { .. } => unreachable!("records never store Unknown"),
        };
        return (
            ZshProvenance {
                kind: record.origin.clone(),
                source: ZshOriginSource::AgentRecord,
                availability,
                diagnostic,
            },
            false,
        );
    }

    // 4. Bounded one-time legacy recovery when no Agent durable record exists.
    if let Some(dir) = inherited_zdotdir {
        if let Some(session_dir) = managed_zsh_adapter_session_dir(Path::new(dir), state_dir) {
            return recover_legacy_zsh_provenance(&session_dir, &inputs.raw_env, state_dir);
        }
        // Managed launch with a non-managed explicit ZDOTDIR (e.g. a non-zsh
        // parent Session that carried a legitimate host ZDOTDIR).
        if let Ok(availability) = validate_user_zsh_directory(dir, state_dir) {
            let diagnostic = availability_diagnostic(availability);
            return (
                ZshProvenance {
                    kind: ZshOriginKind::ExplicitDirectory {
                        path: dir.to_string(),
                    },
                    source: ZshOriginSource::LegacyRecovery,
                    availability,
                    diagnostic,
                },
                false,
            );
        }
    }

    // 5. Unknown with safe fallback. Never promoted to known DefaultHome.
    let reason = "the Agent started in a managed nested environment without an explicit \
                  config or durable shell provenance record; the Session HOME fallback applies"
        .to_string();
    (
        ZshProvenance {
            kind: ZshOriginKind::Unknown {
                reason: reason.clone(),
            },
            source: ZshOriginSource::Unknown,
            availability: TargetAvailability::NotObserved,
            diagnostic: Some(reason),
        },
        false,
    )
}

/// One-time bounded legacy recovery at Agent startup (#4605 compatibility).
///
/// Separates durable owner-instance evidence (`binding.json`) from marker
/// strings (`NESSION_RUNTIME_USER_ZDOTDIR`, `NESSON_USER_ZDOTDIR`). Conflicting
/// valid candidates become `Unknown` rather than guessing. Legacy `None` in
/// `binding.json` is never guessed as known `DefaultHome`.
fn recover_legacy_zsh_provenance(
    session_dir: &Path,
    raw_env: &[(String, String)],
    state_dir: &Path,
) -> (ZshProvenance, bool) {
    let record_candidate = read_legacy_binding_origin(session_dir, state_dir);

    // Evaluate current then legacy markers: select the first *valid*
    // non-managed absolute directory rather than stopping at an invalid current
    // marker (#4800 F03).
    let marker_candidate = [USER_ZDOTDIR_VAR, LEGACY_USER_ZDOTDIR_VAR]
        .iter()
        .find_map(|key| {
            let value = env_last(raw_env, key)?.trim();
            validate_user_zsh_directory(value, state_dir)
                .ok()
                .map(|availability| (value.to_string(), availability))
        });

    match (record_candidate, marker_candidate) {
        (Some(ZshOriginKind::DefaultHome), None) => (
            ZshProvenance {
                kind: ZshOriginKind::DefaultHome,
                source: ZshOriginSource::LegacyRecovery,
                availability: TargetAvailability::NotObserved,
                diagnostic: None,
            },
            false,
        ),
        (Some(ZshOriginKind::DefaultHome), Some((_marker_path, _))) => {
            let reason = "legacy zsh provenance candidates disagree between recorded DefaultHome \
                          and an inherited user-ZDOTDIR marker; the Session HOME fallback applies"
                .to_string();
            (
                ZshProvenance {
                    kind: ZshOriginKind::Unknown {
                        reason: reason.clone(),
                    },
                    source: ZshOriginSource::Unknown,
                    availability: TargetAvailability::Invalid,
                    diagnostic: Some(reason),
                },
                false,
            )
        }
        (Some(ZshOriginKind::ExplicitDirectory { path }), Some((marker_path, avail))) => {
            if same_path_identity(Path::new(&path), Path::new(&marker_path)) {
                (
                    ZshProvenance {
                        kind: ZshOriginKind::ExplicitDirectory { path },
                        source: ZshOriginSource::LegacyRecovery,
                        availability: avail,
                        diagnostic: availability_diagnostic(avail),
                    },
                    false,
                )
            } else {
                let reason = "legacy zsh provenance candidates disagree between the parent \
                              binding record and the inherited user-ZDOTDIR marker; the Session \
                              HOME fallback applies"
                    .to_string();
                (
                    ZshProvenance {
                        kind: ZshOriginKind::Unknown {
                            reason: reason.clone(),
                        },
                        source: ZshOriginSource::Unknown,
                        availability: TargetAvailability::Invalid,
                        diagnostic: Some(reason),
                    },
                    false,
                )
            }
        }
        (Some(ZshOriginKind::ExplicitDirectory { path }), None) => {
            let avail = probe_directory_availability(Path::new(&path));
            (
                ZshProvenance {
                    kind: ZshOriginKind::ExplicitDirectory { path },
                    source: ZshOriginSource::LegacyRecovery,
                    availability: avail,
                    diagnostic: availability_diagnostic(avail),
                },
                false,
            )
        }
        (None | Some(ZshOriginKind::Unknown { .. }), Some((marker_path, avail))) => (
            ZshProvenance {
                kind: ZshOriginKind::ExplicitDirectory { path: marker_path },
                source: ZshOriginSource::LegacyRecovery,
                availability: avail,
                diagnostic: availability_diagnostic(avail),
            },
            false,
        ),
        (None | Some(ZshOriginKind::Unknown { .. }), None) => {
            let reason = "the inherited ZDOTDIR is a Nession-managed zsh adapter and no validated \
                          original user directory was available; the Session HOME applies"
                .to_string();
            (
                ZshProvenance {
                    kind: ZshOriginKind::Unknown {
                        reason: reason.clone(),
                    },
                    source: ZshOriginSource::Unknown,
                    availability: TargetAvailability::NotObserved,
                    diagnostic: Some(reason),
                },
                false,
            )
        }
    }
}

fn read_legacy_binding_origin(session_dir: &Path, state_dir: &Path) -> Option<ZshOriginKind> {
    let binding_path = session_dir.join(BINDING_STATE_FILE);
    // Reject symlink escape on legacy binding file.
    if std::fs::symlink_metadata(&binding_path)
        .ok()?
        .file_type()
        .is_symlink()
    {
        return None;
    }
    let bytes = std::fs::read(&binding_path).ok()?;
    let state: LegacyBindingOrigin = serde_json::from_slice(&bytes).ok()?;
    let dir_name = session_dir.file_name()?.to_string_lossy();
    if sanitize_component(&state.session_name) != dir_name {
        return None;
    }
    // New-schema records explicitly record `zdotdir_origin_kind`.
    if let Some(kind) = state.zdotdir_origin_kind {
        return match kind {
            ZshOriginKind::DefaultHome => Some(ZshOriginKind::DefaultHome),
            ZshOriginKind::ExplicitDirectory { path } => {
                validate_user_zsh_directory(&path, state_dir)
                    .ok()
                    .map(|_| ZshOriginKind::ExplicitDirectory { path })
            }
            ZshOriginKind::Unknown { .. } => None,
        };
    }
    // Legacy records only had `Option<String>`: `None` is ambiguous and must
    // NEVER be guessed as known `DefaultHome`.
    let origin = state.zdotdir_origin?;
    validate_user_zsh_directory(&origin, state_dir)
        .ok()
        .map(|_| ZshOriginKind::ExplicitDirectory { path: origin })
}

/// Validate a candidate user zsh configuration directory.
///
/// Rejects empty, relative, traversal (`..`), control characters, any
/// Nession-managed adapter (lexical or symlink-resolved, including missing
/// paths under known managed roots), and directories carrying the adapter
/// marker or header.
pub(crate) fn validate_user_zsh_directory(
    raw: &str,
    state_dir: &Path,
) -> std::result::Result<TargetAvailability, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("the configured zsh user directory is empty".to_string());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("the configured zsh user directory contains control characters".to_string());
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(
            "the inherited ZDOTDIR is not an absolute path; the Session HOME applies".to_string(),
        );
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("the configured zsh user directory must not contain '..'".to_string());
    }
    if is_managed_zsh_path_or_alias(path, state_dir) {
        return Err(
            "the configured zsh user directory points to a Nession-managed adapter".to_string(),
        );
    }
    Ok(probe_directory_availability(path))
}

fn probe_directory_availability(path: &Path) -> TargetAvailability {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => match std::fs::read_dir(path) {
            Ok(_) => TargetAvailability::Available,
            Err(_) => TargetAvailability::Inaccessible,
        },
        Ok(_) => TargetAvailability::Inaccessible,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => TargetAvailability::Missing,
        Err(_) => TargetAvailability::Inaccessible,
    }
}

fn availability_diagnostic(availability: TargetAvailability) -> Option<String> {
    match availability {
        TargetAvailability::Available | TargetAvailability::NotObserved => None,
        TargetAvailability::Missing => Some(
            "the configured zsh user directory does not currently exist; the Session HOME fallback applies when missing"
                .to_string(),
        ),
        TargetAvailability::Inaccessible => Some(
            "the configured zsh user directory is not an accessible directory; the Session HOME fallback applies"
                .to_string(),
        ),
        TargetAvailability::Invalid => Some(
            "the configured zsh user directory is invalid; the Session HOME fallback applies"
                .to_string(),
        ),
    }
}

/// Whether `path` (or its canonical symlink target, or an existing ancestor
/// inside a managed root) is a Nession-managed zsh adapter.
pub(crate) fn is_managed_zsh_path_or_alias(path: &Path, state_dir: &Path) -> bool {
    if managed_zsh_adapter_session_dir(path, state_dir).is_some() {
        return true;
    }
    // Reject any path under the Agent's env-bindings state root, even if the
    // leaf directory is missing or renamed (stale/alias targets inside managed
    // roots).
    if path_or_ancestor_is_under(path, state_dir) {
        return true;
    }
    // Check marker/header directly on the directory and its canonical target.
    if adapter_has_marker(path) || adapter_has_header(path) {
        return true;
    }
    if let Ok(canonical) = path.canonicalize() {
        if canonical != path
            && (path_or_ancestor_is_under(&canonical, state_dir)
                || adapter_has_marker(&canonical)
                || adapter_has_header(&canonical))
        {
            return true;
        }
    }
    false
}

/// Whether `path` points inside a Nession-managed shell artifact directory
/// (either zsh or bash adapter under `state_dir` or legacy `env-bindings`).
pub(crate) fn is_managed_shell_artifact(path: &Path, state_dir: &Path) -> bool {
    if path_or_ancestor_is_under(path, state_dir) {
        return true;
    }
    if let Ok(canonical) = path.canonicalize() {
        if path_or_ancestor_is_under(&canonical, state_dir) {
            return true;
        }
    }
    // Legacy shape: `.../env-bindings/<session>/shell/{zsh,bash}[/<file>]`
    let components: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    for window in components.windows(4) {
        if let [root, _, shell_dir, kind] = window {
            if root == ENV_BINDINGS_DIR_NAME
                && shell_dir == ZSH_SHELL_DIR_NAME
                && (kind == ZSH_DIR_NAME || kind == BASH_DIR_NAME)
            {
                return true;
            }
        }
    }
    false
}

/// The Session state directory behind a managed zsh adapter path, when the
/// path is one. Both literal and symlink-resolved identities are checked.
pub(crate) fn managed_zsh_adapter_session_dir(path: &Path, state_dir: &Path) -> Option<PathBuf> {
    let mut candidates = vec![path.to_path_buf()];
    if let Ok(canonical) = path.canonicalize() {
        if canonical != path {
            candidates.push(canonical);
        }
    }
    candidates
        .into_iter()
        .find_map(|candidate| adapter_session_dir_of(&candidate, state_dir))
}

fn adapter_session_dir_of(dir: &Path, state_dir: &Path) -> Option<PathBuf> {
    if dir.file_name()? != ZSH_DIR_NAME {
        return None;
    }
    let shell_dir = dir.parent()?;
    if shell_dir.file_name()? != ZSH_SHELL_DIR_NAME {
        return None;
    }
    let session_dir = shell_dir.parent()?;
    let root = session_dir.parent()?;
    let under_state = path_or_ancestor_is_under(dir, state_dir);
    let legacy_root = root
        .file_name()
        .is_some_and(|name| name == ENV_BINDINGS_DIR_NAME);
    if !under_state && !legacy_root {
        return None;
    }
    if under_state || adapter_has_marker(dir) || adapter_has_header(dir) {
        Some(session_dir.to_path_buf())
    } else {
        None
    }
}

fn path_or_ancestor_is_under(path: &Path, root: &Path) -> bool {
    if path_is_under(path, root) {
        return true;
    }
    // Handle missing leaf under an existing symlinked ancestor (e.g.
    // `/var/...` vs `/private/var/...` on macOS).
    if let Ok(canonical_root) = root.canonicalize() {
        let mut cursor = path;
        while let Some(parent) = cursor.parent() {
            if let Ok(canonical_parent) = parent.canonicalize() {
                return canonical_parent.starts_with(&canonical_root);
            }
            cursor = parent;
        }
    }
    false
}

fn same_path_identity(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn env_last<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// Load and validate the durable Agent provenance record.
///
/// Fails closed on symlink escape, corrupt JSON, unsupported schema version,
/// foreign `agent_id` or `config_scope`, or invalid/managed origin.
fn load_baseline_record(
    path: &Path,
    expected_agent_id: &str,
    expected_config_scope: &str,
    state_dir: &Path,
) -> std::result::Result<Option<AgentEnvBaselineRecord>, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Agent shell provenance record could not be inspected: {error}"
            ));
        }
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(
            "Agent shell provenance record is a symlink or non-regular file; refusing to trust it"
                .to_string(),
        );
    }
    let bytes = std::fs::read(path)
        .map_err(|error| format!("Agent shell provenance record could not be read: {error}"))?;
    let record: AgentEnvBaselineRecord = serde_json::from_slice(&bytes).map_err(|error| {
        format!("Agent shell provenance record is corrupt and ignored: {error}")
    })?;
    if record.schema_version != BASELINE_RECORD_SCHEMA_VERSION {
        return Err(format!(
            "Agent shell provenance record has unsupported schema version {}; ignoring",
            record.schema_version
        ));
    }
    if record.agent_id != expected_agent_id {
        return Err(
            "Agent shell provenance record belongs to a different Agent identity; ignoring"
                .to_string(),
        );
    }
    if record.config_scope != expected_config_scope {
        return Err(
            "Agent shell provenance record belongs to a different config scope; ignoring"
                .to_string(),
        );
    }
    match &record.origin {
        ZshOriginKind::DefaultHome => Ok(Some(record)),
        ZshOriginKind::ExplicitDirectory { path: origin_path } => {
            if validate_user_zsh_directory(origin_path, state_dir).is_err() {
                return Err(
                    "Agent shell provenance record names an invalid or managed zsh directory; ignoring"
                        .to_string(),
                );
            }
            Ok(Some(record))
        }
        ZshOriginKind::Unknown { .. } => {
            Err("Agent shell provenance record contains an unknown origin; ignoring".to_string())
        }
    }
}

/// Atomically write the durable Agent provenance record with `0600`
/// permissions inside a `0700` parent directory, refusing symlinks.
fn save_baseline_record(path: &Path, record: &AgentEnvBaselineRecord) -> Result<()> {
    let parent = path
        .parent()
        .context("Agent shell provenance record path has no parent directory")?;
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("securing {}", parent.display()))?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            anyhow::bail!("refusing to overwrite symlink at {}", path.display());
        }
    }
    let json = serde_json::to_vec_pretty(record).context("serializing Agent provenance record")?;
    let tmp = path.with_extension(format!("tmp-{}-{}", std::process::id(), now_secs()));
    std::fs::write(&tmp, json).with_context(|| format!("writing {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("securing {}", tmp.display()))?;
    }
    std::fs::rename(&tmp, path)
        .with_context(|| format!("renaming {} to {}", tmp.display(), path.display()))?;
    Ok(())
}

/// Build the canonical config scope string for an Agent startup generation.
pub(crate) fn agent_config_scope(config_path: &Path, state_dir: &Path) -> String {
    let cfg = config_path
        .canonicalize()
        .unwrap_or_else(|_| config_path.to_path_buf());
    let state = state_dir
        .canonicalize()
        .unwrap_or_else(|_| state_dir.to_path_buf());
    #[cfg(unix)]
    let uid = unsafe { libc::geteuid() };
    #[cfg(not(unix))]
    let uid = 0u32;
    format!("uid={uid}|cfg={}|state={}", cfg.display(), state.display())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ============================================================================
// Single Session Environment Assembler (#4800 Slice B)
// ============================================================================

/// Result of composing one Session's pre-binding and final launch environment.
#[derive(Debug, Clone)]
pub struct AssembledSessionEnvironment {
    /// Pre-binding values (sanitized Agent baseline + image defaults +
    /// composed `PATH`) for every key in the Session Binding overlay.
    /// Used directly as `StoredBinding.baseline` — no second `std::env` read.
    pub pre_binding_baseline: BTreeMap<String, Option<String>>,
    /// Final effective target `HOME` resolved AFTER image defaults and
    /// Session Binding overlay.
    pub effective_home: Option<String>,
    /// Deduplicated environment entries to deliver via `tmux new-session -e`.
    pub env: Vec<(String, String)>,
    /// Keys to mask against tmux's global environment (`set-environment -r`
    /// and pre-start `env -u`).
    pub env_remove: Vec<String>,
}

/// Compose the pre-binding environment and final Session environment in one
/// deterministic pass (#4800, #5238).
///
/// Precedence (lowest to highest):
/// 1. Forced terminal/locale defaults (`TERM`, `LANG`)
/// 2. Immutable sanitized [`AgentEnvironmentBaseline`]
/// 3. Prepared image bounded Config Env defaults (excluding reserved controls)
/// 4. Image `path.prepend` composed before the base `PATH` (unless overlay sets `PATH`)
/// 5. Extension declarative native tool defaults (excluding reserved controls)
///    --- `pre_binding_baseline` is captured at this exact boundary ---
/// 6. Explicit Session Binding overlay (can override ordinary plugin defaults)
/// 7. Typed pre-start extension derived ENV (validated against final selection)
/// 8. Reserved RuntimeControls (adapter, tmux/Session identity, creation fence,
///    Claude binding, Sandbox prepared env) — always last, never overridable.
pub fn assemble_session_environment(
    baseline: &AgentEnvironmentBaseline,
    image: &nession_sandbox::ImageRuntimeEnvironment,
    plugin_defaults: &[(String, String)],
    overlay: &[(String, String)],
    plugin_derived: &[(String, String)],
    runtime_controls: &[(String, String)],
    extra_masks: &[String],
) -> AssembledSessionEnvironment {
    // 1. Pre-binding view: sanitized Agent baseline + forced defaults + image
    //    defaults + composed PATH + extension native defaults.
    let mut pre_binding: BTreeMap<String, String> = baseline.sanitized_env().clone();
    pre_binding.insert("TERM".to_string(), "xterm-256color".to_string());
    pre_binding.insert("LANG".to_string(), "C.UTF-8".to_string());

    for (key, value) in &image.defaults {
        if is_reserved_runtime_control(key) {
            continue;
        }
        pre_binding.insert(key.clone(), value.clone());
    }

    let base_path = pre_binding.get("PATH").cloned();
    if let Some(composed_path) =
        nession_sandbox::compose_path_prepend(&image.path_prepend, base_path.as_deref())
    {
        pre_binding.insert("PATH".to_string(), composed_path);
    }

    for (key, value) in plugin_defaults {
        if is_reserved_runtime_control(key) {
            continue;
        }
        pre_binding.insert(key.clone(), value.clone());
    }

    // 2. Capture exact restoration baseline for every overlay key from the
    //    pre-binding view (never a second `std::env` read), so unbinding
    //    restores the actual creation-time plugin/image/baseline default.
    let pre_binding_baseline: BTreeMap<String, Option<String>> = overlay
        .iter()
        .map(|(key, _)| (key.clone(), pre_binding.get(key).cloned()))
        .collect();

    // 3. Apply explicit Session Binding overlay on top of pre-binding view.
    let mut effective = pre_binding;
    for (key, value) in overlay {
        effective.insert(key.clone(), value.clone());
    }

    // 3b. Apply typed pre-start extension derived ENV (excluding protected
    //     runtime controls; caller already verified no silent override of
    //     unrelated user overlay keys).
    for (key, value) in plugin_derived {
        if is_reserved_runtime_control(key) {
            continue;
        }
        effective.insert(key.clone(), value.clone());
    }

    // 4. Resolve final effective target HOME after image defaults and overlay.
    let effective_home = effective.get("HOME").cloned();

    // 5. Apply RuntimeControls last (deduplicated; image/overlay cannot override).
    for (key, value) in runtime_controls {
        effective.insert(key.clone(), value.clone());
    }

    // 6. Compute explicit mask list for tmux global environment suppression.
    //    Any key explicitly set in `effective` is NOT masked.
    let mut mask_set: BTreeSet<String> = BTreeSet::new();
    for key in [
        "NESSION_MCP_TOKEN",
        USER_ZDOTDIR_VAR,
        LEGACY_USER_ZDOTDIR_VAR,
        LEGACY_INSTANCE_ID_ENV,
        PARENT_SESSION_ID_ENV,
        PARENT_SESSION_INSTANCE_ID_ENV,
    ] {
        if !effective.contains_key(key) {
            mask_set.insert(key.to_string());
        }
    }
    for key in extra_masks {
        if !effective.contains_key(key) {
            mask_set.insert(key.clone());
        }
    }

    // Place TERM and LANG first so terminal/locale policy is deterministic and
    // consistent across all delivery paths, followed by the remaining sorted
    // deduplicated entries.
    let mut env: Vec<(String, String)> = Vec::with_capacity(effective.len());
    for priority_key in ["TERM", "LANG"] {
        if let Some(value) = effective.remove(priority_key) {
            env.push((priority_key.to_string(), value));
        }
    }
    env.extend(effective);
    let env_remove: Vec<String> = mask_set.into_iter().collect();

    AssembledSessionEnvironment {
        pre_binding_baseline,
        effective_home,
        env,
        env_remove,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_inputs(
        tmp: &TempDir,
        agent_id: &str,
        config: SessionEnvConfig,
        raw_env: Vec<(&str, &str)>,
    ) -> BaselineInputs {
        let state_dir = tmp.path().join("env-bindings");
        std::fs::create_dir_all(&state_dir).unwrap();
        let record_path = tmp.path().join("env-baseline.json");
        BaselineInputs {
            agent_id: agent_id.to_string(),
            config_scope: "uid=501|cfg=/etc/nession/agent.toml|state=/tmp/state".to_string(),
            state_dir,
            record_path: Some(record_path),
            config,
            raw_env: raw_env
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn sc01_clean_host_default_home_persists_and_survives_nested_restart() {
        let tmp = TempDir::new().unwrap();
        let baseline1 = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![
                ("HOME", "/Users/alice"),
                ("PATH", "/usr/bin:/bin"),
                ("SUPER_SECRET_CANARY", "must-not-be-persisted"),
            ],
        ));
        assert_eq!(
            baseline1.launch_classification(),
            LaunchClassification::CleanHost
        );
        assert_eq!(baseline1.zsh_provenance().kind, ZshOriginKind::DefaultHome);
        assert_eq!(
            baseline1.zsh_provenance().source,
            ZshOriginSource::CleanHostLaunch
        );
        assert!(baseline1.startup_warning().is_none());

        // Verify durable record contains NO raw ordinary ENV or secret canary.
        let record_text = std::fs::read_to_string(tmp.path().join("env-baseline.json")).unwrap();
        assert!(!record_text.contains("SUPER_SECRET_CANARY"));
        assert!(!record_text.contains("must-not-be-persisted"));
        assert!(!record_text.contains("/Users/alice"));

        // Now simulate a nested managed restart from a deleted parent Session.
        let deleted_adapter = tmp
            .path()
            .join("env-bindings/deleted-parent/shell/zsh")
            .to_string_lossy()
            .into_owned();
        let baseline2 = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![
                ("HOME", "/Users/alice"),
                ("ZDOTDIR", &deleted_adapter),
                ("NESSION_SESSION_ID", "agent-1:deleted-parent"),
                ("NESSION_RUNTIME_SESSION_INSTANCE_ID", "stale-inst"),
                ("TMUX_PANE", "%99"),
            ],
        ));
        assert_eq!(
            baseline2.launch_classification(),
            LaunchClassification::ManagedNested
        );
        assert_eq!(baseline2.zsh_provenance().kind, ZshOriginKind::DefaultHome);
        assert_eq!(
            baseline2.zsh_provenance().source,
            ZshOriginSource::AgentRecord
        );
        assert!(baseline2.startup_warning().is_none());
        assert_eq!(baseline2.agent_variable("TMUX_PANE"), None);
        assert_eq!(baseline2.agent_variable("NESSION_SESSION_ID"), None);
    }

    #[test]
    fn sc01_custom_directory_and_missing_directory_and_unknown_never_overwrites_record() {
        let tmp = TempDir::new().unwrap();
        let custom_dir = tmp.path().join("custom-zsh");
        std::fs::create_dir_all(&custom_dir).unwrap();
        let custom_str = custom_dir.to_string_lossy().into_owned();

        // Clean launch with custom ZDOTDIR persists ExplicitDirectory.
        let baseline1 = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![("HOME", "/Users/alice"), ("ZDOTDIR", &custom_str)],
        ));
        assert_eq!(
            baseline1.zsh_provenance().kind,
            ZshOriginKind::ExplicitDirectory {
                path: custom_str.clone()
            }
        );
        assert_eq!(
            baseline1.zsh_provenance().availability,
            TargetAvailability::Available
        );
        assert_eq!(baseline1.generation(), 1);

        // Clean launch with invalid relative ZDOTDIR produces Unknown and does NOT overwrite record.
        let baseline_invalid = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![("HOME", "/Users/alice"), ("ZDOTDIR", "relative/zsh")],
        ));
        assert!(matches!(
            baseline_invalid.zsh_provenance().kind,
            ZshOriginKind::Unknown { .. }
        ));
        assert_eq!(
            baseline_invalid.zsh_provenance().availability,
            TargetAvailability::Invalid
        );

        // Verify the durable record still holds the last known good custom_dir!
        let saved: AgentEnvBaselineRecord =
            serde_json::from_slice(&std::fs::read(tmp.path().join("env-baseline.json")).unwrap())
                .unwrap();
        assert_eq!(
            saved.origin,
            ZshOriginKind::ExplicitDirectory { path: custom_str }
        );
        assert_eq!(saved.generation, 1);

        // Missing directory on explicit config reports TargetAvailability::Missing.
        let missing_dir = tmp
            .path()
            .join("does-not-exist")
            .to_string_lossy()
            .into_owned();
        let baseline_missing = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig {
                value_allowlist: Vec::new(),
                zsh_origin: ZshOriginMode::ExplicitDirectory,
                zsh_zdotdir: Some(missing_dir.clone()),
            },
            vec![("HOME", "/Users/alice")],
        ));
        assert_eq!(
            baseline_missing.zsh_provenance().kind,
            ZshOriginKind::ExplicitDirectory { path: missing_dir }
        );
        assert_eq!(
            baseline_missing.zsh_provenance().availability,
            TargetAvailability::Missing
        );
        assert!(baseline_missing.startup_warning().is_some());
    }

    #[test]
    fn sc01_corrupt_foreign_schema_and_symlink_records_fail_closed() {
        let tmp = TempDir::new().unwrap();
        let record_path = tmp.path().join("env-baseline.json");
        let managed_adapter = tmp
            .path()
            .join("env-bindings/parent/shell/zsh")
            .to_string_lossy()
            .into_owned();

        // 1. Corrupt JSON fails closed -> Unknown.
        std::fs::write(&record_path, b"{not valid json").unwrap();
        let b_corrupt = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![("ZDOTDIR", &managed_adapter)],
        ));
        assert!(matches!(
            b_corrupt.zsh_provenance().kind,
            ZshOriginKind::Unknown { .. }
        ));
        assert!(b_corrupt.startup_warning().unwrap().contains("corrupt"));

        // 2. Foreign agent_id fails closed -> Unknown.
        let foreign = AgentEnvBaselineRecord {
            schema_version: BASELINE_RECORD_SCHEMA_VERSION,
            agent_id: "other-agent".to_string(),
            config_scope: "uid=501|cfg=/etc/nession/agent.toml|state=/tmp/state".to_string(),
            origin: ZshOriginKind::DefaultHome,
            source: ZshOriginSource::CleanHostLaunch,
            generation: 1,
            updated_at: 100,
        };
        std::fs::write(&record_path, serde_json::to_vec(&foreign).unwrap()).unwrap();
        let b_foreign = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![("ZDOTDIR", &managed_adapter)],
        ));
        assert!(matches!(
            b_foreign.zsh_provenance().kind,
            ZshOriginKind::Unknown { .. }
        ));
        assert!(b_foreign
            .startup_warning()
            .unwrap()
            .contains("different Agent identity"));

        // 3. Unsupported future schema fails closed -> Unknown.
        let future = AgentEnvBaselineRecord {
            schema_version: 99,
            agent_id: "agent-1".to_string(),
            config_scope: "uid=501|cfg=/etc/nession/agent.toml|state=/tmp/state".to_string(),
            origin: ZshOriginKind::DefaultHome,
            source: ZshOriginSource::CleanHostLaunch,
            generation: 1,
            updated_at: 100,
        };
        std::fs::write(&record_path, serde_json::to_vec(&future).unwrap()).unwrap();
        let b_future = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![("ZDOTDIR", &managed_adapter)],
        ));
        assert!(matches!(
            b_future.zsh_provenance().kind,
            ZshOriginKind::Unknown { .. }
        ));
        assert!(b_future
            .startup_warning()
            .unwrap()
            .contains("unsupported schema version"));

        // 4. Symlink record fails closed -> Unknown.
        #[cfg(unix)]
        {
            let target = tmp.path().join("real-record.json");
            let valid = AgentEnvBaselineRecord {
                schema_version: BASELINE_RECORD_SCHEMA_VERSION,
                agent_id: "agent-1".to_string(),
                config_scope: "uid=501|cfg=/etc/nession/agent.toml|state=/tmp/state".to_string(),
                origin: ZshOriginKind::DefaultHome,
                source: ZshOriginSource::CleanHostLaunch,
                generation: 1,
                updated_at: 100,
            };
            std::fs::write(&target, serde_json::to_vec(&valid).unwrap()).unwrap();
            std::fs::remove_file(&record_path).unwrap();
            std::os::unix::fs::symlink(&target, &record_path).unwrap();
            let b_sym = AgentEnvironmentBaseline::build(make_inputs(
                &tmp,
                "agent-1",
                SessionEnvConfig::default(),
                vec![("ZDOTDIR", &managed_adapter)],
            ));
            assert!(matches!(
                b_sym.zsh_provenance().kind,
                ZshOriginKind::Unknown { .. }
            ));
            assert!(b_sym.startup_warning().unwrap().contains("symlink"));
        }
    }

    #[test]
    fn sc01_legacy_marker_precedence_and_legacy_none_never_guessed_as_default_home() {
        let tmp = TempDir::new().unwrap();
        let state_dir = tmp.path().join("env-bindings");
        let parent_session = state_dir.join("parent");
        let parent_zsh = parent_session.join("shell/zsh");
        std::fs::create_dir_all(&parent_zsh).unwrap();
        let valid_legacy_dir = tmp.path().join("legacy-custom-zsh");
        std::fs::create_dir_all(&valid_legacy_dir).unwrap();

        // Legacy binding.json with `zdotdir_origin: null` and NO `zdotdir_origin_kind`.
        std::fs::write(
            parent_session.join("binding.json"),
            r#"{"session_name":"parent","zdotdir_origin":null}"#,
        )
        .unwrap();

        // No markers -> legacy None must NOT be guessed as known DefaultHome.
        let b_none = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![("ZDOTDIR", &parent_zsh.to_string_lossy())],
        ));
        assert!(matches!(
            b_none.zsh_provenance().kind,
            ZshOriginKind::Unknown { .. }
        ));

        // Invalid (managed) current marker + valid legacy marker -> selects valid legacy marker!
        let b_legacy = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![
                ("ZDOTDIR", &parent_zsh.to_string_lossy()),
                (USER_ZDOTDIR_VAR, &parent_zsh.to_string_lossy()),
                (LEGACY_USER_ZDOTDIR_VAR, &valid_legacy_dir.to_string_lossy()),
            ],
        ));
        assert_eq!(
            b_legacy.zsh_provenance().kind,
            ZshOriginKind::ExplicitDirectory {
                path: valid_legacy_dir.to_string_lossy().into_owned()
            }
        );
        assert_eq!(
            b_legacy.zsh_provenance().source,
            ZshOriginSource::LegacyRecovery
        );

        // Conflicting parent record vs marker -> Unknown.
        let other_dir = tmp.path().join("other-zsh");
        std::fs::create_dir_all(&other_dir).unwrap();
        std::fs::write(
            parent_session.join("binding.json"),
            format!(
                r#"{{"session_name":"parent","zdotdir_origin":"{}"}}"#,
                other_dir.display()
            ),
        )
        .unwrap();
        let b_conflict = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![
                ("ZDOTDIR", &parent_zsh.to_string_lossy()),
                (USER_ZDOTDIR_VAR, &valid_legacy_dir.to_string_lossy()),
            ],
        ));
        assert!(matches!(
            b_conflict.zsh_provenance().kind,
            ZshOriginKind::Unknown { .. }
        ));
    }

    #[test]
    fn sc02_assembler_captures_pre_binding_image_defaults_and_path_and_rejects_control_overrides() {
        let tmp = TempDir::new().unwrap();
        let baseline = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![
                ("HOME", "/Users/alice"),
                ("PATH", "/usr/bin:/bin"),
                ("EXISTING", "host-val"),
                ("EMPTY_HOST", ""),
                ("TMUX_PANE", "%5"),
                ("NESSION_MCP_TOKEN", "ambient-leaked-token"),
            ],
        ));

        let image = nession_sandbox::ImageRuntimeEnvironment {
            defaults: vec![
                ("IMAGE_KEY".to_string(), "image-default".to_string()),
                ("HOME".to_string(), "/home/sandbox".to_string()),
                // Image must NOT override reserved runtime controls:
                (
                    "NESSION_SESSION_ID".to_string(),
                    "forged-by-image".to_string(),
                ),
            ],
            path_prepend: vec!["/opt/tool/bin".to_string()],
        };

        let overlay = vec![
            ("IMAGE_KEY".to_string(), "profile-override".to_string()),
            ("PATH".to_string(), "/custom/bin".to_string()),
            ("EXISTING".to_string(), "profile-existing".to_string()),
            ("EMPTY_HOST".to_string(), "non-empty".to_string()),
            ("NEW_ONLY".to_string(), "added".to_string()),
        ];

        let runtime_controls = vec![
            ("NESSION_SESSION_ID".to_string(), "agent-1:s1".to_string()),
            (
                "NESSION_RUNTIME_SESSION_INSTANCE_ID".to_string(),
                "inst-1".to_string(),
            ),
        ];

        let assembled = assemble_session_environment(
            &baseline,
            &image,
            &[],
            &overlay,
            &[],
            &runtime_controls,
            &[],
        );

        // Restoration baseline reflects exact pre-binding view (including image default & composed PATH!).
        assert_eq!(
            assembled.pre_binding_baseline.get("IMAGE_KEY"),
            Some(&Some("image-default".to_string()))
        );
        assert_eq!(
            assembled.pre_binding_baseline.get("PATH"),
            Some(&Some("/opt/tool/bin:/usr/bin:/bin".to_string()))
        );
        assert_eq!(
            assembled.pre_binding_baseline.get("EXISTING"),
            Some(&Some("host-val".to_string()))
        );
        assert_eq!(
            assembled.pre_binding_baseline.get("EMPTY_HOST"),
            Some(&Some(String::new()))
        );
        assert_eq!(assembled.pre_binding_baseline.get("NEW_ONLY"), Some(&None));

        // Final effective HOME reflects image default since overlay didn't override HOME.
        assert_eq!(assembled.effective_home.as_deref(), Some("/home/sandbox"));

        // Runtime controls win and ambient leaked tokens/TMUX_PANE are withheld & masked.
        let env_map: BTreeMap<String, String> = assembled.env.into_iter().collect();
        assert_eq!(
            env_map.get("NESSION_SESSION_ID").map(String::as_str),
            Some("agent-1:s1")
        );
        assert_eq!(env_map.get("TMUX_PANE"), None);
        assert_eq!(env_map.get("NESSION_MCP_TOKEN"), None);
        assert!(assembled
            .env_remove
            .contains(&"NESSION_MCP_TOKEN".to_string()));
    }

    #[test]
    fn sc01_config_validation_rejects_invalid_zsh_origin_combinations() {
        let missing_dir = SessionEnvConfig {
            value_allowlist: Vec::new(),
            zsh_origin: ZshOriginMode::ExplicitDirectory,
            zsh_zdotdir: None,
        };
        assert!(missing_dir.validate().is_err());

        let relative_dir = SessionEnvConfig {
            value_allowlist: Vec::new(),
            zsh_origin: ZshOriginMode::ExplicitDirectory,
            zsh_zdotdir: Some("relative/dir".to_string()),
        };
        assert!(relative_dir.validate().is_err());

        let traversal_dir = SessionEnvConfig {
            value_allowlist: Vec::new(),
            zsh_origin: ZshOriginMode::ExplicitDirectory,
            zsh_zdotdir: Some("/Users/alice/../bob".to_string()),
        };
        assert!(traversal_dir.validate().is_err());

        let stray_dir_on_default = SessionEnvConfig {
            value_allowlist: Vec::new(),
            zsh_origin: ZshOriginMode::DefaultHome,
            zsh_zdotdir: Some("/Users/alice/.zsh".to_string()),
        };
        assert!(stray_dir_on_default.validate().is_err());

        let valid_explicit = SessionEnvConfig {
            value_allowlist: Vec::new(),
            zsh_origin: ZshOriginMode::ExplicitDirectory,
            zsh_zdotdir: Some("/Users/alice/.zsh".to_string()),
        };
        assert!(valid_explicit.validate().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn sc01_symlink_alias_and_missing_leaf_under_state_dir_are_rejected() {
        let tmp = TempDir::new().unwrap();
        let state_dir = tmp.path().join("env-bindings");
        let managed = state_dir.join("s1/shell/zsh");
        std::fs::create_dir_all(&managed).unwrap();
        let alias = tmp.path().join("zsh-alias");
        std::os::unix::fs::symlink(&managed, &alias).unwrap();

        assert!(validate_user_zsh_directory(&alias.to_string_lossy(), &state_dir).is_err());

        let missing_under_state = state_dir.join("deleted/shell/zsh");
        assert!(
            validate_user_zsh_directory(&missing_under_state.to_string_lossy(), &state_dir)
                .is_err()
        );
    }

    #[test]
    fn sc02_explicit_mcp_token_overlay_is_allowed_while_ambient_is_withheld() {
        let tmp = TempDir::new().unwrap();
        let baseline = AgentEnvironmentBaseline::build(make_inputs(
            &tmp,
            "agent-1",
            SessionEnvConfig::default(),
            vec![
                ("HOME", "/Users/alice"),
                ("NESSION_MCP_TOKEN", "ambient-agent-secret"),
                ("ORDINARY_TOOL", "present"),
            ],
        ));
        assert_eq!(baseline.agent_variable("NESSION_MCP_TOKEN"), None);
        assert_eq!(
            baseline.agent_variable("ORDINARY_TOOL").as_deref(),
            Some("present")
        );

        let assembled = assemble_session_environment(
            &baseline,
            &nession_sandbox::ImageRuntimeEnvironment::default(),
            &[],
            &[("NESSION_MCP_TOKEN".to_string(), "bound-token".to_string())],
            &[],
            &[],
            &[],
        );
        let env_map: BTreeMap<String, String> = assembled.env.into_iter().collect();
        assert_eq!(
            env_map.get("NESSION_MCP_TOKEN").map(String::as_str),
            Some("bound-token")
        );
        // Since explicitly bound, NESSION_MCP_TOKEN must NOT be in env_remove.
        assert!(!assembled
            .env_remove
            .contains(&"NESSION_MCP_TOKEN".to_string()));
    }
}
