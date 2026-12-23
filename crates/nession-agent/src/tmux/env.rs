//! Session Environment Binding materialization and shell convergence (#170).
//!
//! A Session owns exactly one Environment Binding. The binding has three
//! runtime layers, and this module keeps them apart:
//!
//! * **Layer A — creation.** `SessionManager::create_session_with_binding`
//!   resolves the ordered profile snapshots and passes the effective
//!   environment to `tmux new-session -e`, so the initial process starts with
//!   it.
//! * **Layer B — future panes/windows.** [`EnvManager::apply_binding`] writes
//!   the binding into tmux's Session environment with `set-environment`, and
//!   restores the captured base value (or unsets) for keys the binding stops
//!   managing.
//! * **Layer C — the already-running interactive shell.** A Session-local shell
//!   adapter sources a generated overlay at the next prompt. It never uses
//!   `send-keys`, never evals the whole tmux environment, and never edits the
//!   user's global rc files.
//!
//! ## Durable state and secrets
//!
//! The Agent must know, after its own restart, which keys a binding manages and
//! what each key's base value was; otherwise it would either lose the ability
//! to restore a value or blindly unset a key the shell already had. That state
//! lives beside the Session's overlay under `<agent>/env-bindings/<session>/`,
//! in files mode `0600` inside a directory mode `0700`.
//!
//! **This is a plaintext copy of the base values the binding overrides, and it
//! can contain secrets.** The generated `env-runtime.sh` is likewise a
//! plaintext copy of the managed overlay (the shell has to source it). Both are
//! scoped to the Agent's own state directory, are never sent on the wire, and
//! exist so removal can restore `MODE=default` rather than silently unsetting
//! it. The alternative — not persisting a baseline — trades a secret copy for
//! incorrect restoration after an Agent restart. This consequence is stated in
//! `docs/architecture/session-env-binding.md`; do not add another durable copy
//! without updating that owner.

use anyhow::{Context, Result};
use nession_protocol::contracts::env::v1::{
    EnvFileRef, EnvSnapshot, SessionEnvEffectiveKey, SessionEnvEffectiveKeyAvailability,
    SessionEnvEffectiveKeyProvenance, SessionEnvEffectiveObservation, SessionEnvObservedState,
    SessionEnvProfile,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::fs;

#[cfg(test)]
use super::env_baseline::BaselineInputs;
use super::env_baseline::{AgentEnvironmentBaseline, ZshOriginKind, ZshOriginSource};
use super::ops::TmuxDep;

/// The overlay script the interactive shell sources. It contains only the
/// operations needed to converge the keys this binding manages.
const ENV_RUNTIME_FILE: &str = "env-runtime.sh";
/// The revision the overlay represents. The adapter reads it before sourcing.
const ENV_REVISION_FILE: &str = "revision";
/// The revision the shell last reported converging to, written by the adapter.
const SHELL_REVISION_FILE: &str = "shell-revision";
/// The Agent's durable record for one Session's materialization.
const BINDING_STATE_FILE: &str = "binding.json";

const ENV_RUNTIME_VAR: &str = "NESSION_RUNTIME_ENV_RUNTIME";
const ENV_REVISION_VAR: &str = "NESSION_RUNTIME_ENV_REVISION";
const SHELL_REVISION_VAR: &str = "NESSION_RUNTIME_ENV_SHELL_REVISION";
/// The validated original user `ZDOTDIR` a Session's zsh adapter forwards.
pub(crate) const USER_ZDOTDIR_VAR: &str = "NESSION_RUNTIME_USER_ZDOTDIR";
/// Pre-#3757 name of [`USER_ZDOTDIR_VAR`], read as compatibility input only.
pub(crate) const LEGACY_USER_ZDOTDIR_VAR: &str = "NESSON_USER_ZDOTDIR";

/// Marker file identifying a directory as a Nession-generated zsh adapter.
///
/// Generated wrappers use it to refuse a managed directory as user
/// configuration even when the environment marker naming it was injected or
/// corrupted. It is written beside the wrappers, so it is absent from legacy
/// adapters; those are recognized by [`ZSH_ADAPTER_HEADER`] instead.
const ZSH_ADAPTER_MARKER_FILE: &str = ".nession-adapter";
const ZSH_ADAPTER_MARKER_CONTENT: &str = "nession-zsh-adapter-v1\n";
/// Stable first line of every generated adapter `.zshenv`, including legacy
/// files written before the marker existed. Used only to recognize generated
/// artifacts, never to trust them with user configuration.
const ZSH_ADAPTER_HEADER: &str = "Nession Session-local zsh adapter";

/// The durable binding layout's root component (`<agent>/env-bindings`). A
/// legacy adapter root is recognized by this name plus the adapter shape.
const ENV_BINDINGS_DIR_NAME: &str = "env-bindings";
const ZSH_SHELL_DIR_NAME: &str = "shell";
const ZSH_DIR_NAME: &str = "zsh";

const STATUS_IN_SYNC: &str = "in_sync";
const STATUS_PENDING_SHELL: &str = "pending_shell";
const STATUS_UNSUPPORTED_SHELL: &str = "unsupported_shell";
const STATUS_ERROR: &str = "error";

/// Clear a session's scrollback, hiding a line the caller just printed.
///
/// **BestEffort**: a failure does not change the primary operation's result,
/// but it is logged because an unobservable failure is a policy nobody chose.
/// The only remaining caller is `SessionManager`'s create fallback, which
/// hides the typed environment line.
pub(crate) async fn clear_history(tmux: &TmuxDep, session_name: &str) {
    tmux.ops().clear_history(session_name).await;
}

/// Build profile refs from snapshots for a legacy caller that only knows
/// snapshots (`env_snapshots` on attach/create).
///
/// The snapshot carries the same `(name, source, agent_id)` identity as
/// [`EnvFileRef`], so no profile is invented — the ref is read from the content
/// the caller already resolved.
pub(crate) fn profiles_from_snapshots(
    snapshots: &[EnvSnapshot],
    phase: &str,
) -> Vec<SessionEnvProfile> {
    snapshots
        .iter()
        .map(|snapshot| SessionEnvProfile {
            profile: EnvFileRef {
                name: snapshot.name.clone(),
                source: snapshot.source,
                agent_id: snapshot.agent_id.clone(),
            },
            phase: phase.to_string(),
            content_hash: None,
        })
        .collect()
}

/// The merged effective overlay of an ordered profile selection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct EffectiveOverlay {
    /// Ordered key/value pairs; a later profile wins.
    pub vars: Vec<(String, String)>,
    /// Non-fatal reasons a profile entry was ignored.
    pub warnings: Vec<String>,
    /// The profile that last set each applied key. Recorded beside the
    /// materialization so a later observation can name provenance instead of
    /// guessing it from current Profile content.
    pub origins: BTreeMap<String, EnvFileRef>,
}

/// The Session-local shell adapter this Agent installed, if any.
#[derive(Debug, Clone)]
pub(crate) struct ShellAdapter {
    /// The shell the adapter targets (`bash`, `zsh`), when one was recognized.
    pub shell: Option<String>,
    /// Environment entries the adapter needs in the Session.
    pub env: Vec<(String, String)>,
    /// Process argv to run instead of tmux's default command. Empty for zsh,
    /// whose adapter is selected by `ZDOTDIR` alone.
    pub command: Vec<String>,
    /// Whether the adapter can converge the current interactive shell.
    pub supported: bool,
    /// Why it cannot, when it cannot.
    pub reason: Option<String>,
    /// The validated original user configuration directory this adapter
    /// forwards (zsh), if one was available. Never a Nession-managed adapter.
    pub user_zdotdir: Option<String>,
    /// Typed zsh provenance kind recorded beside `user_zdotdir` (#4800).
    pub zdotdir_origin_kind: Option<ZshOriginKind>,
    /// Typed zsh provenance source recorded beside `user_zdotdir` (#4800).
    pub zdotdir_origin_source: Option<ZshOriginSource>,
    /// A bounded, value-free explanation when an inherited runtime control was
    /// rejected and the adapter fell back to the Session HOME.
    pub warning: Option<String>,
}

impl ShellAdapter {
    pub(crate) fn unsupported(shell: Option<String>, reason: impl Into<String>) -> Self {
        Self {
            shell,
            env: Vec::new(),
            command: Vec::new(),
            supported: false,
            reason: Some(reason.into()),
            user_zdotdir: None,
            zdotdir_origin_kind: None,
            zdotdir_origin_source: None,
            warning: None,
        }
    }
}

/// The Agent process values that select a Session's original zsh
/// configuration.
///
/// Settled once at the canonical producer. Production reads them from the
/// Agent environment; a caller (or test) that composes the Agent differently
/// can state them explicitly instead of mutating the process environment.
#[cfg(test)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct InheritedShellEnvironment {
    /// The Agent's inherited `ZDOTDIR`, if any.
    pub zdotdir: Option<String>,
    /// The inherited Nession user-ZDOTDIR marker, if any.
    pub user_zdotdir: Option<String>,
}

#[cfg(test)]
impl InheritedShellEnvironment {
    /// Read the values from this Agent process's environment.
    pub(crate) fn from_process() -> Self {
        Self {
            zdotdir: std::env::var_os("ZDOTDIR").and_then(|value| value.into_string().ok()),
            user_zdotdir: [USER_ZDOTDIR_VAR, LEGACY_USER_ZDOTDIR_VAR]
                .iter()
                .find_map(|key| std::env::var_os(key).and_then(|value| value.into_string().ok())),
        }
    }
}

/// How a Session's zsh adapter should find the user's original startup files.
#[cfg(test)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ZshUserConfiguration {
    /// A validated absolute directory that is not a Nession managed adapter.
    /// `None` means the generated wrapper's runtime `$HOME` fallback applies.
    pub directory: Option<String>,
    /// Bounded, value-free explanation when an inherited managed path could
    /// not be traced to an original directory.
    pub degraded_reason: Option<&'static str>,
}

/// Typed per-key pre-binding restoration state (#4904 F03).
///
/// Distinguishes an explicitly set value (`Set`, including `""`), a session
/// removal marker (`Masked`, written via `set-environment -r`), and true
/// absence (`Absent`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
enum BaselineEntry {
    Set(String),
    Masked,
    Absent,
}

/// The durable half of a Session's binding, written after every materialization.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredBinding {
    session_name: String,
    applied_revision: u64,
    profiles: Vec<StoredProfile>,
    /// For every key the binding manages, what tmux held before Nession began
    /// managing it. `None` means it was absent or masked (see `typed_baseline`).
    baseline: BTreeMap<String, Option<String>>,
    /// Typed per-key restoration state distinguishing `Set(value)`, `Masked`
    /// (`-r`), and `Absent` (#4904 F03). Additive and backward-compatible with
    /// legacy `baseline` records.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    typed_baseline: BTreeMap<String, BaselineEntry>,
    /// The profile that last set each key at `applied_revision`. Absent from
    /// records written before this field existed; an observation reports those
    /// keys as `unknown` provenance rather than inferring one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    provenance: BTreeMap<String, EnvFileRef>,
    shell: Option<String>,
    adapter: bool,
    /// Why no Session-local shell adapter was installed. Informational: an
    /// unsupported shell is a real state, not a failed tmux mutation, so this
    /// must not be read as an error.
    #[serde(default)]
    adapter_reason: Option<String>,
    /// The validated original user zsh configuration this Session's adapter
    /// was created with. Durable so a later repair, and a Session launched
    /// from this one, recover the same directory instead of a managed adapter
    /// path. Absent (or `None`) means the wrapper's `$HOME` fallback applies.
    #[serde(default)]
    zdotdir_origin: Option<String>,
    /// Typed zsh origin kind distinguishing known `DefaultHome` from legacy
    /// absence or degraded `Unknown` (#4800). Additive and backward-compatible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zdotdir_origin_kind: Option<ZshOriginKind>,
    /// Typed zsh origin source (#4800). Additive and backward-compatible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zdotdir_origin_source: Option<ZshOriginSource>,
    status: String,
    /// The last tmux mutation failure. Never the adapter's explanation.
    last_error: Option<String>,
    updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredProfile {
    profile: EnvFileRef,
    phase: String,
}

/// What one binding materialization produced, for the caller's reply.
#[derive(Debug, Clone)]
pub struct BindingApplyOutcome {
    pub warnings: Vec<String>,
    pub observed: SessionEnvObservedState,
}

/// Manages Session Environment Bindings and their tmux/process materialization.
pub struct EnvManager {
    /// Root of the durable per-Session state. `0700` in production.
    state_dir: PathBuf,
    /// The tmux everything this manager runs is addressed to.
    tmux: TmuxDep,
    /// Immutable per-startup-generation Agent environment baseline (#4800).
    baseline: Arc<AgentEnvironmentBaseline>,
    /// Legacy test override retained for existing unit tests that construct
    /// `InheritedShellEnvironment` directly.
    #[cfg(test)]
    inherited_shell: InheritedShellEnvironment,
    /// Exact key names whose observed values the Agent may show in an
    /// effective-environment observation. Empty by default: a key is redacted
    /// unless the operator explicitly allowed that key here. This is an
    /// allowlist of names, never a prefix or a value-shape heuristic.
    value_allowlist: Vec<String>,
}

impl EnvManager {
    /// Create an `EnvManager` whose per-Session state lives under `state_dir`.
    pub fn new(state_dir: PathBuf) -> Self {
        let baseline = Arc::new(AgentEnvironmentBaseline::from_process_without_record(
            state_dir.clone(),
        ));
        Self {
            state_dir,
            tmux: TmuxDep::global(),
            baseline,
            #[cfg(test)]
            inherited_shell: InheritedShellEnvironment::from_process(),
            value_allowlist: Vec::new(),
        }
    }

    /// Replace the Agent's immutable environment baseline (#4800).
    pub fn with_baseline(mut self, baseline: Arc<AgentEnvironmentBaseline>) -> Self {
        self.baseline = baseline;
        self
    }

    /// The Agent's immutable environment baseline for this startup generation.
    pub fn baseline(&self) -> &Arc<AgentEnvironmentBaseline> {
        &self.baseline
    }

    /// Set the exact keys whose observed values may be shown.
    ///
    /// The allowlist is the Agent's own security boundary: a caller asking for
    /// values cannot widen it, and a key-name heuristic is deliberately not
    /// used in its place.
    pub fn with_value_allowlist(mut self, allowlist: Vec<String>) -> Self {
        self.value_allowlist = allowlist;
        self
    }

    /// State the inherited zsh selection explicitly.
    ///
    /// This is the canonical producer's input; production leaves it at the
    /// Agent process environment. Tests use it instead of mutating the
    /// process environment, which is process-global and raced by parallel
    /// tests.
    #[cfg(test)]
    pub(crate) fn with_inherited_shell_environment(
        mut self,
        inherited_shell: InheritedShellEnvironment,
    ) -> Self {
        let mut raw_env: Vec<(String, String)> = std::env::vars()
            .filter(|(k, _)| {
                k != "ZDOTDIR"
                    && k != USER_ZDOTDIR_VAR
                    && k != LEGACY_USER_ZDOTDIR_VAR
                    && !super::env_baseline::is_never_forwarded_inherited_key(k)
            })
            .collect();
        if let Some(zdotdir) = &inherited_shell.zdotdir {
            raw_env.push(("ZDOTDIR".to_string(), zdotdir.clone()));
        }
        if let Some(user_zdotdir) = &inherited_shell.user_zdotdir {
            raw_env.push((USER_ZDOTDIR_VAR.to_string(), user_zdotdir.clone()));
        }
        self.baseline = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
            agent_id: String::new(),
            config_scope: self.state_dir.to_string_lossy().into_owned(),
            state_dir: self.state_dir.clone(),
            record_path: None,
            config: crate::config::SessionEnvConfig::default(),
            raw_env,
        }));
        self.inherited_shell = inherited_shell;
        self
    }

    /// Bind this manager to a specific tmux dependency — **the substitution
    /// seam**. See `SessionManager::with_tmux_cmd`.
    pub fn with_tmux(&mut self, tmux: TmuxDep) -> &mut Self {
        self.tmux = tmux;
        self
    }

    /// Move the durable per-Session state to `state_dir`. Production uses the
    /// Agent's own directory; tests use a temporary one.
    pub fn with_state_dir(mut self, state_dir: PathBuf) -> Self {
        self.baseline = Arc::new(AgentEnvironmentBaseline::from_process_without_record(
            state_dir.clone(),
        ));
        self.state_dir = state_dir;
        self
    }

    /// The tmux dependency this manager runs on.
    pub fn tmux(&self) -> &TmuxDep {
        &self.tmux
    }

    /// The durable state root, for the caller that has to create it.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Set tmux-level environment variables on a running session.
    ///
    /// One [`TmuxOps::set_environment`] per variable. Every variable is
    /// attempted (one bad name must not hide the rest), and any failure is an
    /// error carrying tmux's own stderr.
    pub async fn set_environment(
        &self,
        session_name: &str,
        vars: &[(String, String)],
    ) -> Result<()> {
        let ops = self.tmux.ops();
        let mut failures: Vec<String> = Vec::new();
        for (key, value) in vars {
            if let Err(e) = ops.set_environment(session_name, key, value).await {
                failures.push(format!("{e:#}"));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(anyhow::anyhow!("{}", failures.join("; ")))
        }
    }

    /// Merge ordered snapshots into the effective overlay. A later profile
    /// wins; keys Nession reserves are refused with a warning, never silently
    /// applied. A key that is not a valid shell variable name is an error:
    /// it cannot be exported, and answering success would claim a mutation the
    /// shell can never observe.
    pub(crate) fn merge_snapshots(snapshots: &[EnvSnapshot]) -> Result<EffectiveOverlay> {
        let mut vars: Vec<(String, String)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut warnings: Vec<String> = Vec::new();
        let mut refused: HashSet<String> = HashSet::new();
        let mut origins: BTreeMap<String, EnvFileRef> = BTreeMap::new();

        for snapshot in snapshots {
            for (key, value) in &snapshot.vars {
                if let Some(reason) = reserved_key_reason(key) {
                    if refused.insert(key.clone()) {
                        warnings.push(format!(
                            "{}: {key} is reserved by Nession ({reason}); it was not applied",
                            snapshot.name
                        ));
                    }
                    continue;
                }
                if !is_valid_env_key(key) {
                    anyhow::bail!(
                        "{}: invalid environment variable name {key:?}",
                        snapshot.name
                    );
                }
                if let Some(&existing) = index.get(key) {
                    if let Some(slot) = vars.get_mut(existing) {
                        slot.1 = value.clone();
                    }
                } else {
                    index.insert(key.clone(), vars.len());
                    vars.push((key.clone(), value.clone()));
                }
                // The snapshot's identity is the profile ref, so the last
                // write to a key is the profile that won it.
                origins.insert(
                    key.clone(),
                    EnvFileRef {
                        name: snapshot.name.clone(),
                        source: snapshot.source,
                        agent_id: snapshot.agent_id.clone(),
                    },
                );
            }
        }

        Ok(EffectiveOverlay {
            vars,
            warnings,
            origins,
        })
    }

    /// Apply one binding revision to a running Session.
    ///
    /// This is a **whole-binding replacement**: every key in `snapshots` is
    /// managed, every previously managed key that is no longer present is
    /// restored to its captured base value or unset, and the shell overlay is
    /// rewritten. There are no per-file apply/unset calls to compose.
    pub async fn apply_binding(
        &self,
        session_name: &str,
        revision: u64,
        profiles: &[SessionEnvProfile],
        snapshots: &[EnvSnapshot],
    ) -> Result<BindingApplyOutcome> {
        let overlay = Self::merge_snapshots(snapshots)?;
        let mut warnings = overlay.warnings.clone();
        let dir = self.session_dir(session_name);
        // An existing record that cannot be read or parsed is not "no binding":
        // treating it as first use would capture the currently overlaid tmux
        // values as the original baseline and persist them. Fail here, before
        // the first tmux read or mutation and before any state file is
        // rewritten; the untrusted record stays exactly as it was found.
        let mut state = match self.load_state(session_name).await? {
            Some(state) => state,
            None => StoredBinding {
                session_name: session_name.to_string(),
                applied_revision: 0,
                profiles: Vec::new(),
                baseline: BTreeMap::new(),
                typed_baseline: BTreeMap::new(),
                provenance: BTreeMap::new(),
                shell: None,
                adapter: false,
                adapter_reason: None,
                zdotdir_origin: None,
                zdotdir_origin_kind: None,
                zdotdir_origin_source: None,
                status: STATUS_IN_SYNC.to_string(),
                last_error: None,
                updated_at: now_secs(),
            },
        };

        // Repair a legacy or contaminated generated adapter before the new
        // revision is materialized. A failure is a real preparation failure:
        // the apply stops rather than reporting convergence for a Session
        // whose shell bootstrap is still wrong (#4605).
        if self.repair_zsh_adapter(session_name, &state).await? {
            warnings.push(format!(
                "{session_name}: repaired the Session's zsh adapter; already-running shells need a new shell or pane to use the corrected startup environment"
            ));
        }

        // Capture the base value of every newly managed key before changing
        // anything. A read failure aborts the whole apply: proceeding would
        // record a baseline we did not observe, and removal would then restore
        // a value nobody measured.
        let mut baseline = state.baseline.clone();
        let mut typed_baseline = state.typed_baseline.clone();
        for (key, _) in &overlay.vars {
            if baseline.contains_key(key) {
                continue;
            }
            let entry = self
                .tmux
                .ops()
                .show_environment_entry(session_name, key)
                .await
                .with_context(|| {
                    format!("capturing the base value of {key} for session {session_name}")
                })?;
            match entry {
                nession_tmux::ops::SessionEnvEntry::Set(value) => {
                    baseline.insert(key.clone(), Some(value.clone()));
                    typed_baseline.insert(key.clone(), BaselineEntry::Set(value));
                }
                nession_tmux::ops::SessionEnvEntry::Removed => {
                    baseline.insert(key.clone(), None);
                    typed_baseline.insert(key.clone(), BaselineEntry::Masked);
                }
                nession_tmux::ops::SessionEnvEntry::Absent => {
                    baseline.insert(key.clone(), None);
                    let typed = if super::env_baseline::is_never_forwarded_inherited_key(key) {
                        BaselineEntry::Masked
                    } else {
                        BaselineEntry::Absent
                    };
                    typed_baseline.insert(key.clone(), typed);
                }
            }
        }

        let new_keys: HashSet<&str> = overlay.vars.iter().map(|(k, _)| k.as_str()).collect();
        let mut failures: Vec<String> = Vec::new();

        for (key, value) in &overlay.vars {
            if let Err(e) = self
                .tmux
                .ops()
                .set_environment(session_name, key, value)
                .await
            {
                failures.push(format!("{e:#}"));
            }
        }

        // Keys this binding no longer manages. Restore what was there before
        // Nession took the key over; do not blindly unset.
        let removed: Vec<String> = baseline
            .keys()
            .filter(|key| !new_keys.contains(key.as_str()))
            .cloned()
            .collect();
        let mut runtime_ops: Vec<(String, Option<String>)> = Vec::new();
        let mut restored_ok: HashSet<String> = HashSet::new();
        for key in &removed {
            let typed_entry = typed_baseline.get(key).cloned().unwrap_or_else(|| {
                match baseline.get(key).cloned().flatten() {
                    Some(value) => BaselineEntry::Set(value),
                    None if super::env_baseline::is_never_forwarded_inherited_key(key) => {
                        BaselineEntry::Masked
                    }
                    None => BaselineEntry::Absent,
                }
            });
            // The shell overlay gets the operation even when the tmux
            // restoration failed: the failure is about future processes, and
            // the current shell can still converge at its next prompt.
            let shell_restore = match &typed_entry {
                BaselineEntry::Set(value) => Some(value.clone()),
                BaselineEntry::Masked | BaselineEntry::Absent => None,
            };
            runtime_ops.push((key.clone(), shell_restore));
            let result = match &typed_entry {
                BaselineEntry::Set(value) => {
                    self.tmux
                        .ops()
                        .set_environment(session_name, key, value)
                        .await
                }
                BaselineEntry::Masked => {
                    self.tmux.ops().remove_environment(session_name, key).await
                }
                BaselineEntry::Absent => self.tmux.ops().unset_environment(session_name, key).await,
            };
            match result {
                Ok(()) => {
                    restored_ok.insert(key.clone());
                }
                Err(e) => failures.push(format!("{e:#}")),
            }
        }

        // A key whose restoration failed keeps its baseline so a later binding
        // can still restore it; a key that was restored releases it. A key the
        // binding still manages keeps its baseline too: it is still the value
        // to restore whenever the key is eventually released. The exact base
        // value — including `None` for an originally absent/masked key — is
        // durable, so a later apply retries it even when the desired binding no
        // longer names the key.
        baseline.retain(|key, _| new_keys.contains(key.as_str()) || !restored_ok.contains(key));
        typed_baseline
            .retain(|key, _| new_keys.contains(key.as_str()) || !restored_ok.contains(key));

        // The shell overlay contains only this binding's own operations, plus
        // restoration for keys the previous revision managed. The adapter
        // compares revisions before sourcing it, so an unchanged binding is
        // free.
        self.write_runtime_files(&dir, revision, &overlay, &runtime_ops)
            .await?;

        let shell_revision = read_revision(&dir.join(SHELL_REVISION_FILE)).await;
        let last_error = if failures.is_empty() {
            None
        } else {
            Some(failures.join("; "))
        };
        let status = self.status_for(
            state.adapter,
            revision,
            shell_revision,
            last_error.as_deref(),
        );
        state.applied_revision = revision;
        state.profiles = profiles
            .iter()
            .map(|profile| StoredProfile {
                profile: profile.profile.clone(),
                phase: profile.phase.clone(),
            })
            .collect();
        state.baseline = baseline;
        state.typed_baseline = typed_baseline;
        state.provenance = overlay.origins.clone();
        state.status = status;
        state.last_error = last_error.clone();
        state.updated_at = now_secs();
        self.save_state(session_name, &state).await?;

        // A required tmux mutation that failed is never reported as success.
        // The state above records the failure so a later observe can show it;
        // this is what makes the caller fail too.
        if let Some(error) = last_error {
            return Err(anyhow::anyhow!(error));
        }

        let observed = observed_from(&state, shell_revision);
        Ok(BindingApplyOutcome { warnings, observed })
    }

    /// Synchronize Session-scoped mounted toolchain `PATH` entries through the
    /// canonical Session ENV owner (#4930 §6).
    ///
    /// - Never mutates `/usr/local/bin`, user shell rc files, or other Sessions.
    /// - Captures the pre-mount `PATH` baseline once in `StoredBinding.baseline`
    ///   so unmounting restores only this binding's contribution.
    /// - Applies future-pane `PATH` via `tmux set-environment` (Layer B) and
    ///   updates the Session-local `env-runtime.sh` + `revision` (Layer C) for
    ///   already-running interactive shells with the Nession adapter.
    /// - Honestly separates `future_pane_applied` from `current_shell_state`.
    pub async fn sync_session_mount_path(
        &self,
        session_name: &str,
        prepend_bin_paths: &[String],
    ) -> Result<nession_protocol::contracts::session::v1::MountEnvActivationResult> {
        use nession_protocol::contracts::session::v1::{
            MountEnvActivationResult, MountEnvApplyState,
        };

        let dir = self.session_dir(session_name);
        let mut state = match self.load_state(session_name).await? {
            Some(state) => state,
            None => StoredBinding {
                session_name: session_name.to_string(),
                applied_revision: 0,
                profiles: Vec::new(),
                baseline: BTreeMap::new(),
                typed_baseline: BTreeMap::new(),
                provenance: BTreeMap::new(),
                shell: None,
                adapter: false,
                adapter_reason: None,
                zdotdir_origin: None,
                zdotdir_origin_kind: None,
                zdotdir_origin_source: None,
                status: STATUS_IN_SYNC.to_string(),
                last_error: None,
                updated_at: now_secs(),
            },
        };

        if !state.baseline.contains_key("PATH") {
            let current_tmux_path = self
                .tmux
                .ops()
                .show_environment(session_name, "PATH")
                .await
                .with_context(|| format!("capturing base PATH for session {session_name}"))?;
            state.baseline.insert("PATH".to_string(), current_tmux_path);
        }

        let agent_base_path = self.baseline.agent_variable("PATH");
        let base_path = state
            .baseline
            .get("PATH")
            .and_then(|v| v.as_deref())
            .or(agent_base_path.as_deref());

        let (composed_path, conflicts) = compose_mount_tool_path(base_path, prepend_bin_paths);

        let restore_ops: Vec<(String, Option<String>)> = if prepend_bin_paths.is_empty() {
            match state.baseline.get("PATH").and_then(|v| v.as_ref()) {
                Some(orig) => {
                    self.tmux
                        .ops()
                        .set_environment(session_name, "PATH", orig)
                        .await?;
                    vec![("PATH".to_string(), Some(orig.clone()))]
                }
                None => {
                    let _ = self
                        .tmux
                        .ops()
                        .unset_environment(session_name, "PATH")
                        .await;
                    if let Some(agent_path) = agent_base_path {
                        vec![("PATH".to_string(), Some(agent_path))]
                    } else {
                        vec![]
                    }
                }
            }
        } else {
            self.tmux
                .ops()
                .set_environment(session_name, "PATH", &composed_path)
                .await?;
            vec![("PATH".to_string(), Some(composed_path))]
        };

        let next_revision = state.applied_revision.saturating_add(1);
        let empty_overlay = EffectiveOverlay {
            vars: Vec::new(),
            warnings: Vec::new(),
            origins: BTreeMap::new(),
        };
        self.write_runtime_files(&dir, next_revision, &empty_overlay, &restore_ops)
            .await?;

        let shell_revision = read_revision(&dir.join(SHELL_REVISION_FILE)).await;
        state.applied_revision = next_revision;
        state.status = self.status_for(state.adapter, next_revision, shell_revision, None);
        state.last_error = None;
        state.updated_at = now_secs();
        self.save_state(session_name, &state).await?;

        let (current_shell_state, guidance) = if !state.adapter {
            let example = prepend_bin_paths
                .first()
                .map(|p| format!("Already-running shells have no Nession ENV adapter; invoke executables via '{p}/<tool>' or open a new pane/window."))
                .unwrap_or_else(|| "Already-running shells have no Nession ENV adapter; open a new pane/window to pick up the restored PATH.".to_string());
            (MountEnvApplyState::UnsupportedShell, Some(example))
        } else if shell_revision == Some(next_revision) {
            (MountEnvApplyState::InSync, None)
        } else {
            (
                MountEnvApplyState::PendingShell,
                Some("Already-running interactive shells will apply the updated PATH at the next prompt; new panes/windows inherit it immediately.".to_string()),
            )
        };

        Ok(MountEnvActivationResult {
            requested: true,
            future_pane_applied: true,
            current_shell_state,
            bin_paths: prepend_bin_paths.to_vec(),
            conflicts,
            guidance,
        })
    }

    /// Record the binding a just-created Session was born with.
    ///
    /// The initial process already has the effective environment (Layer A), so
    /// the shell revision starts at `revision`: there is nothing to converge.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn record_created_binding(
        &self,
        session_name: &str,
        revision: u64,
        profiles: &[SessionEnvProfile],
        overlay: &EffectiveOverlay,
        baseline: BTreeMap<String, Option<String>>,
        adapter: &ShellAdapter,
    ) -> Result<()> {
        let dir = self.session_dir(session_name);
        self.write_runtime_files(&dir, revision, overlay, &[])
            .await?;
        write_atomic(&dir.join(SHELL_REVISION_FILE), format!("{revision}\n")).await?;

        let typed_baseline: BTreeMap<String, BaselineEntry> = baseline
            .iter()
            .map(|(key, val)| {
                let entry = match val {
                    Some(v) => BaselineEntry::Set(v.clone()),
                    None if super::env_baseline::is_never_forwarded_inherited_key(key) => {
                        BaselineEntry::Masked
                    }
                    None => BaselineEntry::Absent,
                };
                (key.clone(), entry)
            })
            .collect();

        let state = StoredBinding {
            session_name: session_name.to_string(),
            applied_revision: revision,
            profiles: profiles
                .iter()
                .map(|profile| StoredProfile {
                    profile: profile.profile.clone(),
                    phase: profile.phase.clone(),
                })
                .collect(),
            baseline,
            typed_baseline,
            provenance: overlay.origins.clone(),
            shell: adapter.shell.clone(),
            adapter: adapter.supported,
            adapter_reason: adapter.reason.clone(),
            zdotdir_origin: adapter.user_zdotdir.clone(),
            zdotdir_origin_kind: adapter.zdotdir_origin_kind.clone(),
            zdotdir_origin_source: adapter.zdotdir_origin_source,
            status: if adapter.supported {
                STATUS_IN_SYNC.to_string()
            } else {
                STATUS_UNSUPPORTED_SHELL.to_string()
            },
            last_error: None,
            updated_at: now_secs(),
        };
        self.save_state(session_name, &state).await
    }

    /// The observed binding state for one Session, or `None` when no binding
    /// was ever recorded (a Session that predates the binding model).
    pub(crate) async fn observe(&self, session_name: &str) -> Option<SessionEnvObservedState> {
        let mut state = match self.load_state(session_name).await {
            Ok(Some(state)) => state,
            Ok(None) => return None,
            // A record exists but cannot be trusted. Reporting `None` would say
            // "this Session never had a binding", which is just as false as any
            // synthesized convergence; the honest answer is an error status
            // with no claimed baseline.
            Err(error) => {
                tracing::warn!(
                    "cannot report the observed environment binding for session \
                     {session_name}: {error:#}"
                );
                return Some(untrusted_state_observed(&error));
            }
        };
        let shell_revision =
            read_revision(&self.session_dir(session_name).join(SHELL_REVISION_FILE)).await;
        state.status = self.status_for(
            state.adapter,
            state.applied_revision,
            shell_revision,
            state.last_error.as_deref(),
        );
        Some(observed_from(&state, shell_revision))
    }

    /// A revision-consistent observation of what this Session actually holds
    /// (#4711).
    ///
    /// Scope is the binding-managed keys only: the Agent's inherited and
    /// global environment is never enumerated, and a key the Session merely
    /// inherited is not reported as an override. The durable record supplies
    /// the applied revision, managed-key set and (when recorded) provenance;
    /// tmux supplies the observed values.
    ///
    /// Values are denied by default. `include_values` only *asks*; a non-empty
    /// observed value is included solely for an exact key in this manager's
    /// operator-configured allowlist, and every other present key is reported
    /// as `Redacted`. Redaction happens here, before the Server relay, so a
    /// caller cannot widen exposure by asking.
    ///
    /// An unreadable record is a bounded error, not `unbound`: the difference
    /// between "never gave this Session a binding" and "cannot verify the one
    /// it has" is the whole point of the answer.
    pub(crate) async fn observe_effective(
        &self,
        session_name: &str,
        include_values: bool,
    ) -> SessionEnvEffectiveObservation {
        let observed_at = now_secs();
        let state = match self.load_state(session_name).await {
            Ok(Some(state)) => state,
            Ok(None) => {
                return SessionEnvEffectiveObservation {
                    bound: false,
                    applied_revision: 0,
                    observed_at,
                    status: "unbound".to_string(),
                    shell: None,
                    shell_revision: None,
                    keys: Vec::new(),
                    error: None,
                }
            }
            Err(error) => {
                return SessionEnvEffectiveObservation {
                    bound: false,
                    applied_revision: 0,
                    observed_at,
                    status: STATUS_ERROR.to_string(),
                    shell: None,
                    shell_revision: None,
                    keys: Vec::new(),
                    error: Some(format!(
                        "the durable Session environment binding record could not be read: \
                         {error:#}"
                    )),
                }
            }
        };

        let shell_revision =
            read_revision(&self.session_dir(session_name).join(SHELL_REVISION_FILE)).await;
        let status = self.status_for(
            state.adapter,
            state.applied_revision,
            shell_revision,
            state.last_error.as_deref(),
        );
        if state.baseline.is_empty() {
            return SessionEnvEffectiveObservation {
                bound: true,
                applied_revision: state.applied_revision,
                observed_at,
                status,
                shell: state.shell.clone(),
                shell_revision,
                keys: Vec::new(),
                error: None,
            };
        }

        // One bounded read for the whole environment; a failure is reported as
        // a per-key `Error`, never mistaken for an absent key.
        let (environment, read_error) = match self.tmux.ops().environment(session_name).await {
            Ok(entries) => (
                Some(entries.into_iter().collect::<HashMap<String, String>>()),
                None,
            ),
            Err(error) => (
                None,
                Some(format!(
                    "the materialized environment for session {session_name} could not be read: \
                     {error:#}"
                )),
            ),
        };

        let keys = state
            .baseline
            .keys()
            .map(|key| {
                let profile = state.provenance.get(key).cloned();
                let provenance = if profile.is_some() {
                    SessionEnvEffectiveKeyProvenance::Profile
                } else {
                    SessionEnvEffectiveKeyProvenance::Unknown
                };
                let (availability, display_value) = if read_error.is_some() {
                    (SessionEnvEffectiveKeyAvailability::Error, None)
                } else {
                    match environment.as_ref().and_then(|env| env.get(key)) {
                        None => (SessionEnvEffectiveKeyAvailability::Absent, None),
                        Some(value) if value.is_empty() => {
                            (SessionEnvEffectiveKeyAvailability::Empty, None)
                        }
                        Some(value) => {
                            if include_values
                                && self.value_allowlist.iter().any(|allowed| allowed == key)
                            {
                                (
                                    SessionEnvEffectiveKeyAvailability::Available,
                                    Some(value.clone()),
                                )
                            } else {
                                (SessionEnvEffectiveKeyAvailability::Redacted, None)
                            }
                        }
                    }
                };
                SessionEnvEffectiveKey {
                    key: key.clone(),
                    availability,
                    provenance,
                    profile,
                    display_value,
                }
            })
            .collect();

        SessionEnvEffectiveObservation {
            bound: true,
            applied_revision: state.applied_revision,
            observed_at,
            status,
            shell: state.shell.clone(),
            shell_revision,
            keys,
            error: read_error,
        }
    }

    /// The **explicit** Session overrides currently materialized for one
    /// Session (#4080).
    ///
    /// This is the read side providers use through
    /// [`SessionEnvironment`](nession_common::session_env::SessionEnvironment).
    /// A key is returned only when this Session's binding manages it *and*
    /// tmux currently holds a materialized value for it; a key the Session
    /// merely inherited from the Agent is deliberately absent, because it is
    /// not a Session override.
    ///
    /// `keys` restricts the queried names (`None` asks for every managed
    /// key), so a caller that only needs a credential does not pay for — or
    /// fail on — unrelated keys.
    ///
    /// `Ok(empty)` is a **verified** answer: no record means this Session has
    /// never been given a binding, and an empty managed set means nothing is
    /// overridden. An unreadable record or a refused tmux read is an error:
    /// treating it as "no overrides" would silently fall back to Agent values
    /// the Session explicitly replaced.
    pub(crate) async fn session_overrides(
        &self,
        session_name: &str,
        keys: Option<&[&str]>,
    ) -> Result<BTreeMap<String, String>> {
        let Some(state) = self.load_state(session_name).await? else {
            return Ok(BTreeMap::new());
        };
        if state.baseline.is_empty() {
            return Ok(BTreeMap::new());
        }
        // One tmux round trip for the whole environment, then select the
        // managed keys. Asking per key would spawn one process per managed
        // variable on every Session-addressed request.
        let environment: HashMap<String, String> = self
            .tmux
            .ops()
            .environment(session_name)
            .await
            .with_context(|| {
                format!("reading the materialized environment for session {session_name}")
            })?
            .into_iter()
            .collect();
        let mut overrides = BTreeMap::new();
        for key in state.baseline.keys() {
            if let Some(keys) = keys {
                if !keys.contains(&key.as_str()) {
                    continue;
                }
            }
            // A managed key tmux no longer holds has no explicit value to
            // honor; the Session falls back to the Agent like any other
            // non-overridden key.
            if let Some(value) = environment.get(key) {
                overrides.insert(key.clone(), value.clone());
            }
        }
        Ok(overrides)
    }

    /// The observed state of every Session that has a recorded binding.
    ///
    /// Used after registration so a Server restart does not erase the observed
    /// half of a binding that tmux still holds. States are reported from the
    /// durable record without asking tmux to list Sessions: the Server already
    /// knows its registry, and a stale name is dropped there rather than paying
    /// for a tmux round trip on every reconnect.
    pub(crate) async fn live_binding_states(&self) -> Vec<(String, SessionEnvObservedState)> {
        self.stored_states().await
    }

    /// Every durable binding state on disk, live or stale.
    async fn stored_states(&self) -> Vec<(String, SessionEnvObservedState)> {
        let mut out = Vec::new();
        let mut dir = match fs::read_dir(&self.state_dir).await {
            Ok(dir) => dir,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(
                        "cannot read env binding state dir {}: {e}",
                        self.state_dir.display()
                    );
                }
                return out;
            }
        };
        while let Ok(Some(entry)) = dir.next_entry().await {
            let Ok(file_type) = entry.file_type().await else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let Some(session_name) =
                read_state_session_name(&entry.path().join(BINDING_STATE_FILE)).await
            else {
                continue;
            };
            if let Some(observed) = self.observe(&session_name).await {
                out.push((session_name, observed));
            }
        }
        out
    }

    /// The revision a locally-created binding should use next.
    ///
    /// An untrusted existing record is an error, not revision 1: the caller
    /// must not proceed to `apply_binding` as though nothing had been applied.
    pub(crate) async fn next_local_revision(&self, session_name: &str) -> Result<u64> {
        Ok(self
            .load_state(session_name)
            .await?
            .map_or(1, |state| state.applied_revision.saturating_add(1)))
    }

    /// Remove a Session's durable binding state. Called when the Session is
    /// killed; a state file left behind would describe a Session that no
    /// longer exists.
    pub(crate) async fn clear_session_binding(&self, session_name: &str) {
        let dir = self.session_dir(session_name);
        if let Err(e) = fs::remove_dir_all(&dir).await {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("failed to remove env binding state {}: {e}", dir.display());
            }
        }
    }

    /// An existing Session state directory whose name differs from `name` only
    /// by ASCII case (#4614).
    ///
    /// The state root is name-keyed and macOS APFS folds case, so `Test` and
    /// `test` would be one directory. This is a create-time guard; an exact
    /// name is the same Session and keeps its existing behavior.
    pub(crate) async fn case_variant_state_dir(&self, name: &str) -> Result<Option<String>> {
        let mut entries = match fs::read_dir(&self.state_dir).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", self.state_dir.display()));
            }
        };
        while let Some(entry) = entries
            .next_entry()
            .await
            .with_context(|| format!("reading {}", self.state_dir.display()))?
        {
            let is_dir = entry
                .file_type()
                .await
                .with_context(|| format!("reading {}", entry.path().display()))?
                .is_dir();
            if !is_dir {
                continue;
            }
            let existing = entry.file_name().to_string_lossy().into_owned();
            if existing != name && existing.eq_ignore_ascii_case(name) {
                return Ok(Some(existing));
            }
        }
        Ok(None)
    }

    /// Install the Session-local shell adapter for `shell_path`.
    ///
    /// `bash` and `zsh` are the only shells with a proven adapter. Everything
    /// else degrades explicitly: the binding still materializes into tmux and
    /// future processes, and the observed status says the current shell is not
    /// supported rather than pretending it converged.
    #[cfg(test)]
    pub(crate) async fn install_shell_adapter(
        &self,
        session_name: &str,
        shell_path: Option<&str>,
    ) -> ShellAdapter {
        self.install_shell_adapter_for_target(session_name, shell_path, false)
            .await
    }

    /// Install the Session-local shell adapter for `shell_path` in the
    /// Session's execution target (`sandbox_image_root = true` means host
    /// directories outside `/workspace`, `/home`, `/tmp`, `/opt` are not
    /// mounted in the Sandbox rootfs).
    pub(crate) async fn install_shell_adapter_for_target(
        &self,
        session_name: &str,
        shell_path: Option<&str>,
        sandbox_image_root: bool,
    ) -> ShellAdapter {
        let Some(shell_path) = shell_path.filter(|path| !path.is_empty()) else {
            return ShellAdapter::unsupported(None, "tmux reported no default shell");
        };
        let kind = shell_kind(shell_path);
        match kind.as_deref() {
            Some("bash") => match self.install_bash_adapter(session_name, shell_path).await {
                Ok(adapter) => adapter,
                Err(e) => ShellAdapter::unsupported(Some("bash".to_string()), format!("{e:#}")),
            },
            Some("zsh") => match self
                .install_zsh_adapter(session_name, sandbox_image_root)
                .await
            {
                Ok(adapter) => adapter,
                Err(e) => ShellAdapter::unsupported(Some("zsh".to_string()), format!("{e:#}")),
            },
            _ => ShellAdapter::unsupported(
                Some(shell_basename(shell_path)),
                format!("no Session-local adapter for shell {shell_path}"),
            ),
        }
    }

    async fn install_bash_adapter(
        &self,
        session_name: &str,
        shell_path: &str,
    ) -> Result<ShellAdapter> {
        let dir = self.session_dir(session_name).join("shell").join("bash");
        secure_dir(&dir).await?;
        let rcfile = dir.join("bashrc");
        write_atomic(&rcfile, BASH_ADAPTER).await?;
        Ok(ShellAdapter {
            shell: Some("bash".to_string()),
            env: self.adapter_env(session_name),
            command: vec![
                shell_path.to_string(),
                "--rcfile".to_string(),
                rcfile.to_string_lossy().into_owned(),
                "-i".to_string(),
            ],
            supported: true,
            reason: None,
            user_zdotdir: None,
            zdotdir_origin_kind: None,
            zdotdir_origin_source: None,
            warning: None,
        })
    }

    async fn install_zsh_adapter(
        &self,
        session_name: &str,
        sandbox_image_root: bool,
    ) -> Result<ShellAdapter> {
        let dir = self.session_dir(session_name).join("shell").join("zsh");
        write_zsh_adapter_files(&dir).await?;
        let mut env = self.adapter_env(session_name);
        // Consume the Agent's immutable startup baseline provenance (#4800)
        // instead of re-reading parent binding.json on every create.
        let provenance = self.baseline.zsh_provenance();
        let (directory, origin_kind, warning) = match &provenance.kind {
            ZshOriginKind::DefaultHome => (None, ZshOriginKind::DefaultHome, None),
            ZshOriginKind::ExplicitDirectory { path } => {
                if sandbox_image_root && !is_sandbox_image_target_path(Path::new(path)) {
                    let reason = "the Agent's host zsh user directory is not mapped into this \
                                  Sandbox image root; the Session target HOME applies"
                        .to_string();
                    (
                        None,
                        ZshOriginKind::Unknown {
                            reason: reason.clone(),
                        },
                        Some(format!(
                            "the zsh adapter degraded its user configuration: {reason}"
                        )),
                    )
                } else {
                    (
                        Some(path.clone()),
                        ZshOriginKind::ExplicitDirectory { path: path.clone() },
                        None,
                    )
                }
            }
            ZshOriginKind::Unknown { reason } => (
                None,
                ZshOriginKind::Unknown {
                    reason: reason.clone(),
                },
                Some(format!(
                    "the zsh adapter degraded its user configuration: {reason}"
                )),
            ),
        };
        if let Some(directory) = &directory {
            env.push((USER_ZDOTDIR_VAR.to_string(), directory.clone()));
        }
        env.push(("ZDOTDIR".to_string(), dir.to_string_lossy().into_owned()));
        Ok(ShellAdapter {
            shell: Some("zsh".to_string()),
            env,
            command: Vec::new(),
            supported: true,
            reason: None,
            user_zdotdir: directory,
            zdotdir_origin_kind: Some(origin_kind),
            zdotdir_origin_source: Some(provenance.source),
            warning,
        })
    }

    /// Resolve the user configuration directory this Session's zsh adapter may
    /// source.
    ///
    /// This is the one place the inherited `ZDOTDIR` is interpreted. A path
    /// that names a Nession-generated adapter is never a user baseline: the
    /// producer either recovers a validated original directory (the parent
    /// Session's durable record, then the inherited marker) or degrades to the
    /// Session `$HOME` fallback and reports it (#4605).
    #[cfg(test)]
    pub(crate) async fn resolve_zsh_user_configuration(&self) -> ZshUserConfiguration {
        let Some(inherited) = self
            .inherited_shell
            .zdotdir
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return ZshUserConfiguration::default();
        };
        if let Some(session_dir) = self.managed_adapter_session_dir(Path::new(inherited)) {
            if let Some(origin) = self.recover_zsh_origin(&session_dir).await {
                return ZshUserConfiguration {
                    directory: Some(origin),
                    degraded_reason: None,
                };
            }
            if let Some(origin) = self
                .inherited_shell
                .user_zdotdir
                .as_deref()
                .and_then(|value| self.validated_origin(value))
            {
                return ZshUserConfiguration {
                    directory: Some(origin),
                    degraded_reason: None,
                };
            }
            return ZshUserConfiguration {
                directory: None,
                degraded_reason: Some(
                    "the inherited ZDOTDIR is a Nession-managed zsh adapter and no validated \
                     original user directory was available; the Session HOME applies",
                ),
            };
        }
        if !Path::new(inherited).is_absolute() {
            return ZshUserConfiguration {
                directory: None,
                degraded_reason: Some(
                    "the inherited ZDOTDIR is not an absolute path; the Session HOME applies",
                ),
            };
        }
        ZshUserConfiguration {
            directory: Some(inherited.to_string()),
            degraded_reason: None,
        }
    }

    /// Drop inherited shell runtime controls that belong to another Session.
    ///
    /// Only the shell-owned controls are removed here: a managed `ZDOTDIR` and
    /// the per-Session user markers. Ordinary user variables, `NESSION_MCP_TOKEN`
    /// and unrelated Agent-scoped settings are preserved by this boundary; the
    /// prefix policy in the create path owns the rest.
    ///
    /// Returns whether a managed `ZDOTDIR` was removed, so the create path can
    /// replace it with the Session's own home instead of letting tmux's global
    /// environment supply the stale adapter path.
    #[cfg(test)]
    pub(crate) fn sanitize_inherited_environment(&self, vars: &mut Vec<(String, String)>) -> bool {
        let stripped_managed_zdotdir = vars
            .iter()
            .any(|(key, value)| key == "ZDOTDIR" && self.inherited_zdotdir_is_managed(value));
        vars.retain(|(key, value)| {
            if key == "ZDOTDIR" {
                return !self.inherited_zdotdir_is_managed(value);
            }
            key != USER_ZDOTDIR_VAR && key != LEGACY_USER_ZDOTDIR_VAR
        });
        stripped_managed_zdotdir
    }

    /// Whether `value` names a Nession-generated adapter directory.
    fn inherited_zdotdir_is_managed(&self, value: &str) -> bool {
        self.managed_adapter_session_dir(Path::new(value.trim()))
            .is_some()
    }

    /// The Session state directory behind a managed adapter path, when the
    /// path is one. Both the literal path and its symlink-resolved identity
    /// are checked, so an alias cannot launder a managed directory.
    fn managed_adapter_session_dir(&self, path: &Path) -> Option<PathBuf> {
        let mut candidates = vec![path.to_path_buf()];
        if let Ok(canonical) = path.canonicalize() {
            if canonical != path {
                candidates.push(canonical);
            }
        }
        candidates
            .into_iter()
            .find_map(|candidate| self.adapter_session_dir_of(&candidate))
    }

    fn adapter_session_dir_of(&self, dir: &Path) -> Option<PathBuf> {
        if dir.file_name()? != ZSH_DIR_NAME {
            return None;
        }
        let shell_dir = dir.parent()?;
        if shell_dir.file_name()? != ZSH_SHELL_DIR_NAME {
            return None;
        }
        let session_dir = shell_dir.parent()?;
        let root = session_dir.parent()?;
        let under_state = path_is_under(dir, &self.state_dir);
        let legacy_root = root
            .file_name()
            .is_some_and(|name| name == ENV_BINDINGS_DIR_NAME);
        if !under_state && !legacy_root {
            return None;
        }
        // A configured state-dir path is Agent-owned even when its marker was
        // lost. A legacy root additionally needs the generated identity.
        if under_state || adapter_has_marker(dir) || adapter_has_header(dir) {
            Some(session_dir.to_path_buf())
        } else {
            None
        }
    }

    /// The durable origin recorded by the Session that owns a managed adapter
    /// path, when it is still a validated non-managed directory.
    #[cfg(test)]
    async fn recover_zsh_origin(&self, session_dir: &Path) -> Option<String> {
        let bytes = fs::read(session_dir.join(BINDING_STATE_FILE)).await.ok()?;
        let state: StoredBinding = serde_json::from_slice(&bytes).ok()?;
        let dir_name = session_dir.file_name()?.to_string_lossy();
        if sanitize_component(&state.session_name) != dir_name {
            return None;
        }
        self.validated_origin(state.zdotdir_origin.as_deref()?)
    }

    /// Accept an original user directory only when it is absolute, nonempty
    /// and not itself a managed adapter (lexically or by file identity).
    fn validated_origin(&self, value: &str) -> Option<String> {
        let trimmed = value.trim();
        if trimmed.is_empty() || !Path::new(trimmed).is_absolute() {
            return None;
        }
        if self.inherited_zdotdir_is_managed(trimmed) {
            return None;
        }
        Some(trimmed.to_string())
    }

    fn adapter_env(&self, session_name: &str) -> Vec<(String, String)> {
        let dir = self.session_dir(session_name);
        vec![
            (
                ENV_RUNTIME_VAR.to_string(),
                dir.join(ENV_RUNTIME_FILE).to_string_lossy().into_owned(),
            ),
            (
                ENV_REVISION_VAR.to_string(),
                dir.join(ENV_REVISION_FILE).to_string_lossy().into_owned(),
            ),
            (
                SHELL_REVISION_VAR.to_string(),
                dir.join(SHELL_REVISION_FILE).to_string_lossy().into_owned(),
            ),
        ]
    }

    fn session_dir(&self, session_name: &str) -> PathBuf {
        self.state_dir.join(sanitize_component(session_name))
    }

    /// Rewrite a recorded Session's generated zsh adapter and owned tmux
    /// shell controls when they are legacy or contaminated.
    ///
    /// This is the repair half of #4605: an Agent update must converge
    /// generated artifacts from the pre-fix template without recreating the
    /// Session. Only Session-owned shell controls are touched; profiles,
    /// revisions and baselines are handled by the binding path itself.
    /// Returns whether anything changed, so a repeated recovery is silent.
    async fn repair_zsh_adapter(&self, session_name: &str, state: &StoredBinding) -> Result<bool> {
        if !state.adapter || state.shell.as_deref() != Some("zsh") {
            return Ok(false);
        }
        let dir = self.session_dir(session_name).join("shell").join("zsh");
        let mut changed = write_zsh_adapter_files_if_changed(&dir).await?;

        for (key, value) in self.adapter_env(session_name) {
            let current = self.tmux.ops().show_environment(session_name, &key).await?;
            if current.as_deref() != Some(value.as_str()) {
                self.tmux
                    .ops()
                    .set_environment(session_name, &key, &value)
                    .await?;
                changed = true;
            }
        }

        let adapter_dir = dir.to_string_lossy().into_owned();
        let zdotdir = self
            .tmux
            .ops()
            .show_environment(session_name, "ZDOTDIR")
            .await?;
        if zdotdir.as_deref() != Some(adapter_dir.as_str()) {
            self.tmux
                .ops()
                .set_environment(session_name, "ZDOTDIR", &adapter_dir)
                .await?;
            changed = true;
        }

        // The user marker: force the recorded validated origin, or remove a
        // value that names a managed adapter (a legacy contamination). A
        // valid legacy custom value is left alone.
        let recorded = state
            .zdotdir_origin
            .as_deref()
            .and_then(|value| self.validated_origin(value));
        let current = self
            .tmux
            .ops()
            .show_environment(session_name, USER_ZDOTDIR_VAR)
            .await?;
        match (recorded, current) {
            (Some(origin), Some(value)) if value == origin => {}
            (Some(origin), _) => {
                self.tmux
                    .ops()
                    .set_environment(session_name, USER_ZDOTDIR_VAR, &origin)
                    .await?;
                changed = true;
            }
            (None, Some(value)) if self.inherited_zdotdir_is_managed(&value) => {
                self.tmux
                    .ops()
                    .unset_environment(session_name, USER_ZDOTDIR_VAR)
                    .await?;
                changed = true;
            }
            _ => {}
        }
        let legacy = self
            .tmux
            .ops()
            .show_environment(session_name, LEGACY_USER_ZDOTDIR_VAR)
            .await?;
        if legacy
            .as_deref()
            .is_some_and(|value| self.inherited_zdotdir_is_managed(value))
        {
            self.tmux
                .ops()
                .unset_environment(session_name, LEGACY_USER_ZDOTDIR_VAR)
                .await?;
            changed = true;
        }
        Ok(changed)
    }

    /// Repair every recorded Session's generated zsh adapter at Agent startup.
    ///
    /// Idempotent and best effort: only Sessions that still exist are touched,
    /// a converged adapter writes nothing, and a tmux that cannot answer skips
    /// the pass rather than guessing which Sessions are live.
    pub(crate) async fn repair_recorded_zsh_adapters(&self) -> usize {
        let records = self.stored_binding_records().await;
        if records.is_empty() {
            return 0;
        }
        let sessions = match self.tmux.ops().list_sessions().await {
            Ok(sessions) => sessions,
            Err(error) => {
                tracing::warn!(
                    "skipping the zsh adapter repair pass because tmux did not answer: {error:#}"
                );
                return 0;
            }
        };
        let live: HashSet<&str> = sessions
            .iter()
            .map(|session| session.name.as_str())
            .collect();
        let mut repaired = 0;
        for state in records {
            if !live.contains(state.session_name.as_str()) {
                continue;
            }
            match self.repair_zsh_adapter(&state.session_name, &state).await {
                Ok(true) => {
                    repaired += 1;
                    tracing::info!(
                        "repaired the generated zsh adapter for session {}; already-running \
                         shells need a new shell or pane to use the corrected startup environment",
                        state.session_name
                    );
                }
                Ok(false) => {}
                Err(error) => tracing::warn!(
                    "could not repair the generated zsh adapter for session {}: {error:#}",
                    state.session_name
                ),
            }
        }
        repaired
    }

    /// Every parseable durable binding record on this Agent.
    async fn stored_binding_records(&self) -> Vec<StoredBinding> {
        let mut out = Vec::new();
        let mut dir = match fs::read_dir(&self.state_dir).await {
            Ok(dir) => dir,
            Err(_) => return out,
        };
        while let Ok(Some(entry)) = dir.next_entry().await {
            let Ok(file_type) = entry.file_type().await else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let Ok(bytes) = fs::read(entry.path().join(BINDING_STATE_FILE)).await else {
                continue;
            };
            let Ok(state) = serde_json::from_slice::<StoredBinding>(&bytes) else {
                continue;
            };
            out.push(state);
        }
        out
    }

    /// Load the durable binding record for one Session.
    ///
    /// `Ok(None)` is **verified first use**: neither `binding.json` nor any
    /// other durable materialization artifact exists, so this Session has never
    /// had a binding applied. Every other outcome of a read — and any parse
    /// failure — is an error, never `None`: the record exists but cannot be
    /// trusted, and a caller that treated it as first use would capture the
    /// currently overlaid tmux values as the original baseline. A missing
    /// record beside surviving materialization files is the same damaged
    /// state, not a first use.
    async fn load_state(&self, session_name: &str) -> Result<Option<StoredBinding>> {
        let dir = self.session_dir(session_name);
        let path = dir.join(BINDING_STATE_FILE);
        let bytes = match fs::read(&path).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if has_materialization_artifacts(&dir).await {
                    anyhow::bail!(
                        "the durable Session environment binding state for session \
                         {session_name} is missing while prior materialization files \
                         exist; refusing to treat it as first use"
                    );
                }
                return Ok(None);
            }
            Err(error) => {
                return Err(anyhow::Error::new(error).context(format!(
                    "cannot read the durable Session environment binding state for session \
                     {session_name}"
                )))
            }
        };
        let state = serde_json::from_slice::<StoredBinding>(&bytes).with_context(|| {
            format!(
                "cannot parse the durable Session environment binding state for session \
                 {session_name}"
            )
        })?;
        Ok(Some(state))
    }

    async fn save_state(&self, session_name: &str, state: &StoredBinding) -> Result<()> {
        let dir = self.session_dir(session_name);
        secure_dir(&dir).await?;
        let json = serde_json::to_vec_pretty(state).context("serialising env binding state")?;
        write_atomic(&dir.join(BINDING_STATE_FILE), json).await
    }

    async fn write_runtime_files(
        &self,
        dir: &Path,
        revision: u64,
        overlay: &EffectiveOverlay,
        restore: &[(String, Option<String>)],
    ) -> Result<()> {
        secure_dir(dir).await?;
        let mut script = String::new();
        script.push_str(&format!(
            "# Nession Session Environment Binding, revision {revision}.\n"
        ));
        script.push_str(
            "# This file is sourced by the Session-local shell adapter. It is not\n\
             # a general environment dump: only keys this binding manages appear.\n",
        );
        for (key, value) in &overlay.vars {
            script.push_str(&format!("export {key}={}\n", shell_quote(value)));
        }
        for (key, value) in restore {
            match value {
                Some(value) => {
                    script.push_str(&format!("export {key}={}\n", shell_quote(value)));
                }
                None => script.push_str(&format!("unset {key}\n")),
            }
        }
        write_atomic(&dir.join(ENV_RUNTIME_FILE), script).await?;
        write_atomic(&dir.join(ENV_REVISION_FILE), format!("{revision}\n")).await
    }

    fn status_for(
        &self,
        adapter: bool,
        revision: u64,
        shell_revision: Option<u64>,
        last_error: Option<&str>,
    ) -> String {
        if last_error.is_some() {
            return STATUS_ERROR.to_string();
        }
        if !adapter {
            // A Session with no recognized shell has Layer B but not Layer C.
            return STATUS_UNSUPPORTED_SHELL.to_string();
        }
        if shell_revision == Some(revision) {
            STATUS_IN_SYNC.to_string()
        } else {
            STATUS_PENDING_SHELL.to_string()
        }
    }
}

fn observed_from(state: &StoredBinding, shell_revision: Option<u64>) -> SessionEnvObservedState {
    SessionEnvObservedState {
        applied_revision: state.applied_revision,
        status: state.status.clone(),
        profiles: state
            .profiles
            .iter()
            .map(|profile| profile.profile.clone())
            .collect(),
        managed_keys: state.baseline.keys().cloned().collect(),
        shell: state.shell.clone(),
        shell_revision,
        // The reason an unsupported shell could not converge is useful to
        // reporting, but it is not a tmux failure. Expose it only when there
        // is no real error to show.
        last_error: state
            .last_error
            .clone()
            .or_else(|| state.adapter_reason.clone()),
    }
}

/// Whether a Session's state directory holds a durable artifact other than
/// `binding.json`.
///
/// Such a directory proves this Agent materialized a binding before, so a
/// missing `binding.json` is damaged state that must fail closed, never a
/// first use whose baseline may be recaptured. The adapter directory counts
/// because it is written before the Session starts: a crash after the initial
/// process inherits the Layer A overlay but before `binding.json` is recorded
/// leaves an overlaid environment with no recoverable baseline. An inspection
/// failure cannot verify absence either and therefore counts as an artifact.
async fn has_materialization_artifacts(dir: &Path) -> bool {
    for name in [
        ENV_RUNTIME_FILE,
        ENV_REVISION_FILE,
        SHELL_REVISION_FILE,
        "shell",
    ] {
        match fs::try_exists(dir.join(name)).await {
            Ok(true) => return true,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(
                    "cannot inspect the Session environment state path {}: {error}",
                    dir.join(name).display()
                );
                return true;
            }
        }
    }
    false
}

/// The observed state to report when the durable record exists but cannot be
/// trusted. It claims no revision, profile, managed key, shell or convergence:
/// the Agent genuinely does not know what this Session's binding holds.
fn untrusted_state_observed(error: &anyhow::Error) -> SessionEnvObservedState {
    SessionEnvObservedState {
        applied_revision: 0,
        status: STATUS_ERROR.to_string(),
        profiles: Vec::new(),
        managed_keys: Vec::new(),
        shell: None,
        shell_revision: None,
        last_error: Some(format!(
            "the durable Session environment binding state cannot be trusted: {error:#}"
        )),
    }
}

/// Why Nession refuses to let an Environment profile control `key`.
///
/// The policy is one place so the same key cannot be reserved on one path and
/// accepted on another. A profile that collides is warned about and skipped;
/// the base value wins.
pub(crate) fn reserved_key_reason(key: &str) -> Option<&'static str> {
    match key {
        "TMUX" | "TMUX_PANE" => Some("tmux would stop addressing Nession's own server"),
        "TMUX_TMPDIR" => Some("tmux isolation is the explicit socket, never this variable"),
        "TERM" => Some("the Session's terminal policy is owned by Nession"),
        "LANG" => Some("locale policy is owned by Nession"),
        "ZDOTDIR" => Some("the zsh Session-local adapter owns this directory"),
        _ if key.starts_with("LC_") => Some("locale policy is owned by Nession"),
        _ if key == crate::tmux::manager::SESSION_ID_ENV
            || key == crate::tmux::manager::SESSION_INSTANCE_ID_ENV
            || key == crate::tmux::manager::PARENT_SESSION_ID_ENV
            || key == crate::tmux::manager::PARENT_SESSION_INSTANCE_ID_ENV =>
        {
            Some("Session identity and parent context are owned by the Agent")
        }
        _ if key.starts_with("NESSION_RUNTIME_") => {
            Some("Nession runtime and integration variables are owned by Nession")
        }
        _ if key.starts_with("NESSON_") => {
            Some("legacy Nession runtime variables cannot be profile-managed")
        }
        _ => None,
    }
}

/// Whether `key` is a portable shell variable name.
///
/// `export`/`unset` cannot express a name containing `=`, whitespace, or an
/// empty string; accepting one would make the binding claim a key every shell
/// silently mishandles. This is deliberately narrower than tmux's own
/// `show-environment` grammar, because the shell overlay is the layer that
/// consumes these names.
fn is_valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn shell_basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn shell_kind(path: &str) -> Option<String> {
    match shell_basename(path).as_str() {
        "bash" => Some("bash".to_string()),
        "zsh" => Some("zsh".to_string()),
        _ => None,
    }
}

pub(crate) fn sanitize_component(session_name: &str) -> String {
    session_name.replace(['/', '\\'], "_")
}

/// Whether `path` lies inside one of the standard mounted target directories
/// of an image-root Sandbox (`/workspace`, `/home`, `/tmp`, `/opt`).
fn is_sandbox_image_target_path(path: &Path) -> bool {
    ["/workspace", "/home", "/tmp", "/opt"]
        .iter()
        .any(|prefix| path.starts_with(prefix))
}

/// Compose a deterministic, deduplicated `PATH` by prepending active Session
/// mounted toolchain `bin` directories ahead of `base_path` (#4930 §6).
///
/// Also reports explicit command-name conflicts when two different mounted
/// `bin` directories expose an executable with the same basename.
pub(crate) fn compose_mount_tool_path(
    base_path: Option<&str>,
    prepend_bin_paths: &[String],
) -> (String, Vec<String>) {
    let mut segments: Vec<String> = Vec::new();
    for p in prepend_bin_paths {
        let trimmed = p.trim();
        if !trimmed.is_empty() && !segments.iter().any(|existing| existing == trimmed) {
            segments.push(trimmed.to_string());
        }
    }

    // Detect duplicate executable basenames across distinct mounted bin dirs.
    let mut seen_cmds: HashMap<String, String> = HashMap::new();
    let mut conflicts: Vec<String> = Vec::new();
    for dir in &segments {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut names: Vec<String> = entries
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            names.sort();
            for name in names {
                if let Some(prev_dir) = seen_cmds.get(&name) {
                    if prev_dir != dir {
                        conflicts.push(format!(
                            "command '{name}' provided by both '{prev_dir}' and '{dir}' (precedence: '{prev_dir}')"
                        ));
                    }
                } else {
                    seen_cmds.insert(name, dir.clone());
                }
            }
        }
    }

    if let Some(base) = base_path {
        for seg in base.split(':') {
            if !seg.is_empty() && !segments.iter().any(|existing| existing == seg) {
                segments.push(seg.to_string());
            }
        }
    }
    (segments.join(":"), conflicts)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

async fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, contents)
        .await
        .with_context(|| format!("writing {}", tmp.display()))?;
    secure_file(&tmp).await?;
    fs::rename(&tmp, path)
        .await
        .with_context(|| format!("renaming {} to {}", tmp.display(), path.display()))?;
    Ok(())
}

/// Write the complete generated zsh adapter (wrappers plus the managed marker).
async fn write_zsh_adapter_files(dir: &Path) -> Result<()> {
    secure_dir(dir).await?;
    for (name, content) in zsh_adapter_files() {
        write_atomic(&dir.join(name), content).await?;
    }
    write_atomic(
        &dir.join(ZSH_ADAPTER_MARKER_FILE),
        ZSH_ADAPTER_MARKER_CONTENT,
    )
    .await?;
    Ok(())
}

/// Rewrite only the generated zsh adapter files that differ, atomically.
///
/// Returns whether anything changed. Every replacement is prepared before any
/// file is published: a failed preparation leaves the surviving adapter
/// exactly as found, and a repeated call on a converged directory writes
/// nothing.
async fn write_zsh_adapter_files_if_changed(dir: &Path) -> Result<bool> {
    let mut pending: Vec<(PathBuf, String)> = Vec::new();
    for (name, content) in zsh_adapter_files() {
        let path = dir.join(name);
        if fs::read_to_string(&path).await.ok().as_deref() != Some(content.as_str()) {
            pending.push((path, content));
        }
    }
    let marker = dir.join(ZSH_ADAPTER_MARKER_FILE);
    if fs::read_to_string(&marker).await.ok().as_deref() != Some(ZSH_ADAPTER_MARKER_CONTENT) {
        pending.push((marker, ZSH_ADAPTER_MARKER_CONTENT.to_string()));
    }
    if pending.is_empty() {
        return Ok(false);
    }

    secure_dir(dir).await?;
    let mut prepared: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (path, content) in &pending {
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        let write = async {
            fs::write(&tmp, content).await?;
            secure_file(&tmp).await
        }
        .await;
        if let Err(error) = write {
            for (_, tmp) in &prepared {
                let _ = fs::remove_file(tmp).await;
            }
            return Err(error).with_context(|| format!("preparing {}", tmp.display()));
        }
        prepared.push((path.clone(), tmp));
    }
    for (path, tmp) in &prepared {
        fs::rename(tmp, path)
            .await
            .with_context(|| format!("renaming {} to {}", tmp.display(), path.display()))?;
    }
    Ok(true)
}

pub(crate) fn adapter_has_marker(dir: &Path) -> bool {
    dir.join(ZSH_ADAPTER_MARKER_FILE).is_file()
}

pub(crate) fn adapter_has_header(dir: &Path) -> bool {
    let Some(prefix) = read_bounded_prefix(&dir.join(".zshenv"), 256) else {
        return false;
    };
    String::from_utf8_lossy(&prefix).contains(ZSH_ADAPTER_HEADER)
}

fn read_bounded_prefix(path: &Path, limit: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buffer = vec![0; limit];
    let read = file.read(&mut buffer).ok()?;
    buffer.truncate(read);
    Some(buffer)
}

/// Whether `path` is inside `root`, comparing symlink-resolved identities when
/// both exist.
pub(crate) fn path_is_under(path: &Path, root: &Path) -> bool {
    match (path.canonicalize(), root.canonicalize()) {
        (Ok(path), Ok(root)) => path.starts_with(&root),
        _ => path.starts_with(root),
    }
}

async fn secure_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)
        .await
        .with_context(|| format!("creating {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .await
            .with_context(|| format!("securing {}", path.display()))?;
    }
    Ok(())
}

async fn secure_file(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .await
            .with_context(|| format!("securing {}", path.display()))?;
    }
    Ok(())
}

async fn read_revision(path: &Path) -> Option<u64> {
    let text = fs::read_to_string(path).await.ok()?;
    text.trim().parse().ok()
}

async fn read_state_session_name(path: &Path) -> Option<String> {
    let bytes = fs::read(path).await.ok()?;
    serde_json::from_slice::<StoredBinding>(&bytes)
        .ok()
        .map(|state| state.session_name)
}

/// The bash adapter.
///
/// tmux normally starts a login shell. `bash --rcfile` replaces the interactive
/// startup file, so this wrapper first sources the login profile chain bash
/// would have read, then installs the prompt hook after the user's own
/// configuration has run. It never writes to `~/.bashrc`.
const BASH_ADAPTER: &str = r#"# Nession Session-local bash adapter (#170 Phase B).
# This file is generated per Session. It sources the user's normal startup
# configuration; it never replaces or edits it.
if [ -n "${__nession_bashrc_active:-}" ]; then
  return 0
fi
__nession_bashrc_active=1
if [ -r /etc/profile ]; then
  . /etc/profile
fi
if [ -r "$HOME/.bash_profile" ]; then
  . "$HOME/.bash_profile"
elif [ -r "$HOME/.bash_login" ]; then
  . "$HOME/.bash_login"
elif [ -r "$HOME/.profile" ]; then
  . "$HOME/.profile"
fi

__nession_env_sync() {
  [ -n "${NESSION_RUNTIME_ENV_RUNTIME:-}" ] || return 0
  [ -r "${NESSION_RUNTIME_ENV_RUNTIME}" ] || return 0
  local __nession_rev
  __nession_rev=$(cat "${NESSION_RUNTIME_ENV_REVISION}" 2>/dev/null) || return 0
  [ "$__nession_rev" = "${NESSION_RUNTIME_ENV_APPLIED_REVISION:-}" ] && return 0
  . "${NESSION_RUNTIME_ENV_RUNTIME}"
  export NESSION_RUNTIME_ENV_APPLIED_REVISION="$__nession_rev"
  if [ -n "${NESSION_RUNTIME_ENV_SHELL_REVISION:-}" ]; then
    ( umask 077; printf '%s\n' "$__nession_rev" > "${NESSION_RUNTIME_ENV_SHELL_REVISION}" ) 2>/dev/null
  fi
}

case "${PROMPT_COMMAND:-}" in
  *__nession_env_sync*) ;;
  "") PROMPT_COMMAND="__nession_env_sync" ;;
  *) PROMPT_COMMAND="__nession_env_sync;$PROMPT_COMMAND" ;;
esac
unset __nession_bashrc_active
"#;

/// The zsh adapter files. `.zshenv` is read by every zsh invocation, so it only
/// forwards the user's own file; the hook belongs in `.zshrc`, after the user's
/// configuration has had its say.
///
/// Every file is generated from one preamble (#4605):
///
/// * a **non-exported per-phase reentrancy guard** — a legitimate nested zsh
///   process starts with a fresh guard and initializes once; a source loop in
///   one process stops;
/// * a **managed-target check** — a target carrying [`ZSH_ADAPTER_MARKER_FILE`]
///   or [`ZSH_ADAPTER_HEADER`] is another generated adapter, never user
///   configuration, so it is refused (and the Session `$HOME` is used instead);
/// * a bounded, value-free diagnostic when a managed target was refused.
fn zsh_adapter_file(guard: &str, body: &str, extra: &str) -> String {
    const TEMPLATE: &str = r#"# Nession Session-local zsh adapter (#170 Phase B).
# Generated per Session by Nession; do not edit.
if [ -n "${__GUARD__:-}" ]; then
  return 0
fi
__GUARD__=1
__nession_session_zdotdir="${ZDOTDIR:-$HOME}"

__nession_is_managed_zdotdir() {
  local __nession_target="$1"
  [ -n "$__nession_target" ] || return 1
  [ -d "$__nession_target" ] || return 1
  [ -f "$__nession_target/.nession-adapter" ] && return 0
  local __nession_first=""
  { IFS= read -r __nession_first < "$__nession_target/.zshenv"; } 2>/dev/null || return 1
  case "$__nession_first" in
    *"Nession Session-local zsh adapter"*) return 0 ;;
  esac
  return 1
}

__nession_note_managed_target() {
  [ -z "${__nession_managed_notice:-}" ] || return 0
  __nession_managed_notice=1
  if [[ -o interactive ]]; then
    printf '%s\n' 'nession: refusing a Nession-managed zsh adapter as user configuration' >&2
  fi
}

__nession_note_missing_target() {
  [ -z "${__nession_managed_notice:-}" ] || return 0
  __nession_managed_notice=1
  if [[ -o interactive ]]; then
    printf '%s\n' 'nession: the configured zsh user directory is missing; using the Session HOME' >&2
  fi
}

__nession_user_zdotdir="${__nession_dynamic_user_zdotdir:-${NESSION_RUNTIME_USER_ZDOTDIR:-$HOME}}"
if [ -n "$__nession_user_zdotdir" ]; then
  __nession_user_target=1
  if [ "$__nession_user_zdotdir" = "$__nession_session_zdotdir" ]; then
    __nession_note_managed_target
    __nession_user_target=0
  elif __nession_is_managed_zdotdir "$__nession_user_zdotdir"; then
    __nession_note_managed_target
    __nession_user_target=0
  elif [ ! -d "$__nession_user_zdotdir" ]; then
    __nession_note_missing_target
    __nession_user_target=0
  fi
  if [ "$__nession_user_target" = 0 ]; then
    __nession_user_zdotdir="$HOME"
  fi
  if [ "$__nession_user_zdotdir" != "$__nession_session_zdotdir" ] && ! __nession_is_managed_zdotdir "$__nession_user_zdotdir"; then
__BODY__
  fi
fi
__EXTRA__
unset __GUARD__
"#;
    TEMPLATE
        .replace("__GUARD__", guard)
        .replace("__BODY__", body)
        .replace("__EXTRA__", extra)
}

const ZSH_ZSHENV_BODY: &str = r#"    if [ -r "$__nession_user_zdotdir/.zshenv" ]; then
      . "$__nession_user_zdotdir/.zshenv"
    fi"#;

const ZSH_ZSHENV_EXTRA: &str = r#"# A user .zshenv may dynamically change ZDOTDIR (#4800). Track that change in
# a non-exported variable so later startup phases (.zprofile/.zshrc/.zlogin/
# .zlogout) consult the user's dynamic directory while keeping ZDOTDIR on the
# Session-local adapter so our prompt hook still loads.
if [ "${ZDOTDIR:-}" != "$__nession_session_zdotdir" ] && [ -n "${ZDOTDIR:-}" ]; then
  if ! __nession_is_managed_zdotdir "$ZDOTDIR"; then
    __nession_dynamic_user_zdotdir="$ZDOTDIR"
  else
    __nession_note_managed_target
  fi
fi
ZDOTDIR="$__nession_session_zdotdir"
export ZDOTDIR"#;

const ZSH_ZPROFILE_BODY: &str = r#"    if [ -r "$__nession_user_zdotdir/.zprofile" ]; then
      . "$__nession_user_zdotdir/.zprofile"
    fi"#;

const ZSH_ZSHRC_BODY: &str = r#"    if [ -r "$__nession_user_zdotdir/.zshrc" ]; then
      . "$__nession_user_zdotdir/.zshrc"
    fi"#;

const ZSH_ZSHRC_EXTRA: &str = r#"__nession_env_sync() {
  [ -n "${NESSION_RUNTIME_ENV_RUNTIME:-}" ] || return 0
  [ -r "${NESSION_RUNTIME_ENV_RUNTIME}" ] || return 0
  local __nession_rev
  __nession_rev=$(cat "${NESSION_RUNTIME_ENV_REVISION}" 2>/dev/null) || return 0
  [ "$__nession_rev" = "${NESSION_RUNTIME_ENV_APPLIED_REVISION:-}" ] && return 0
  . "${NESSION_RUNTIME_ENV_RUNTIME}"
  export NESSION_RUNTIME_ENV_APPLIED_REVISION="$__nession_rev"
  if [ -n "${NESSION_RUNTIME_ENV_SHELL_REVISION:-}" ]; then
    ( umask 077; printf '%s\n' "$__nession_rev" > "${NESSION_RUNTIME_ENV_SHELL_REVISION}" ) 2>/dev/null
  fi
}

autoload -Uz add-zsh-hook
if [ -n "${precmd_functions[(r)__nession_env_sync]:-}" ]; then
  :
else
  add-zsh-hook precmd __nession_env_sync
fi"#;

const ZSH_ZLOGIN_BODY: &str = r#"    if [ -r "$__nession_user_zdotdir/.zlogin" ]; then
      . "$__nession_user_zdotdir/.zlogin"
    fi"#;

const ZSH_ZLOGOUT_BODY: &str = r#"    if [ -r "$__nession_user_zdotdir/.zlogout" ]; then
      . "$__nession_user_zdotdir/.zlogout"
    fi"#;

fn zsh_adapter_files() -> [(&'static str, String); 5] {
    [
        (
            ".zshenv",
            zsh_adapter_file("__nession_zshenv_active", ZSH_ZSHENV_BODY, ZSH_ZSHENV_EXTRA),
        ),
        (
            ".zprofile",
            zsh_adapter_file("__nession_zprofile_active", ZSH_ZPROFILE_BODY, ""),
        ),
        (
            ".zshrc",
            zsh_adapter_file("__nession_zshrc_active", ZSH_ZSHRC_BODY, ZSH_ZSHRC_EXTRA),
        ),
        (
            ".zlogin",
            zsh_adapter_file("__nession_zlogin_active", ZSH_ZLOGIN_BODY, ""),
        ),
        (
            ".zlogout",
            zsh_adapter_file("__nession_zlogout_active", ZSH_ZLOGOUT_BODY, ""),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestSession;
    use nession_protocol::contracts::env::v1::EnvSource;

    fn snapshot(name: &str, vars: &[(&str, &str)]) -> EnvSnapshot {
        EnvSnapshot {
            name: name.to_string(),
            source: EnvSource::Server,
            agent_id: None,
            vars: vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn later_profile_wins_and_reserved_keys_are_refused() {
        let overlay = EnvManager::merge_snapshots(&[
            snapshot("base.env", &[("MODE", "base"), ("TERM", "dumb")]),
            snapshot("staging.env", &[("MODE", "staging"), ("TMUX", "/tmp/x")]),
        ])
        .expect("reserved keys are warnings, not errors");
        assert_eq!(
            overlay.vars,
            vec![("MODE".to_string(), "staging".to_string())]
        );
        assert_eq!(overlay.warnings.len(), 2);
        assert!(overlay.warnings.iter().any(|w| w.contains("TERM")));
        assert!(overlay.warnings.iter().any(|w| w.contains("TMUX")));
    }

    #[test]
    fn mcp_token_is_bindable_while_internal_identity_is_protected() {
        use crate::tmux::manager::{
            PARENT_SESSION_ID_ENV, PARENT_SESSION_INSTANCE_ID_ENV, SESSION_ID_ENV,
            SESSION_INSTANCE_ID_ENV,
        };
        let overlay = EnvManager::merge_snapshots(&[snapshot(
            "mcp.env",
            &[
                ("NESSION_MCP_TOKEN", "fixture-token"),
                ("NESSION_RUNTIME_SESSION_INSTANCE_ID", "forged"),
                ("NESSON_SESSION_INSTANCE_ID", "legacy-forged"),
                (SESSION_ID_ENV, "other:session"),
                (SESSION_INSTANCE_ID_ENV, "forged"),
                (PARENT_SESSION_ID_ENV, "other:parent"),
                (PARENT_SESSION_INSTANCE_ID_ENV, "forged"),
            ],
        )])
        .expect("credential may be bound from an explicit Profile");
        assert_eq!(
            overlay.vars,
            vec![("NESSION_MCP_TOKEN".to_string(), "fixture-token".to_string())]
        );
        assert_eq!(overlay.warnings.len(), 6);
        for key in [
            SESSION_ID_ENV,
            SESSION_INSTANCE_ID_ENV,
            PARENT_SESSION_ID_ENV,
            PARENT_SESSION_INSTANCE_ID_ENV,
        ] {
            assert!(
                overlay.warnings.iter().any(|warning| warning.contains(key)),
                "{key} must be refused from a profile: {:?}",
                overlay.warnings
            );
        }
    }

    #[test]
    fn an_invalid_variable_name_is_an_error_not_a_warning() {
        let err = EnvManager::merge_snapshots(&[snapshot("bad.env", &[("BAD=NAME", "value")])])
            .expect_err("a name no shell can export must fail");
        let message = format!("{err:#}");
        assert!(message.contains("BAD=NAME"), "{message}");
        assert!(
            message.contains("invalid environment variable name"),
            "{message}"
        );
    }

    #[test]
    fn a_key_stays_in_its_first_position_when_a_later_profile_overrides_it() {
        // Order is the product's: [A, B] where both define X means X is in A's
        // position and B's value. Reordering the profiles changes the value
        // deterministically, not the key's position.
        let overlay = EnvManager::merge_snapshots(&[
            snapshot("a.env", &[("X", "1"), ("Y", "2")]),
            snapshot("b.env", &[("X", "3")]),
        ])
        .expect("valid names merge");
        assert_eq!(
            overlay.vars,
            vec![
                ("X".to_string(), "3".to_string()),
                ("Y".to_string(), "2".to_string())
            ]
        );
    }

    #[test]
    fn reordering_profiles_changes_the_effective_value() {
        let forward = EnvManager::merge_snapshots(&[
            snapshot("a.env", &[("MODE", "a")]),
            snapshot("b.env", &[("MODE", "b")]),
        ])
        .expect("valid names merge");
        let reverse = EnvManager::merge_snapshots(&[
            snapshot("b.env", &[("MODE", "b")]),
            snapshot("a.env", &[("MODE", "a")]),
        ])
        .expect("valid names merge");

        assert_eq!(
            forward.vars,
            vec![("MODE".to_string(), "b".to_string())],
            "the later profile must win"
        );
        assert_eq!(
            reverse.vars,
            vec![("MODE".to_string(), "a".to_string())],
            "the same profiles in the opposite order must produce the other value"
        );
        assert_ne!(
            forward.vars, reverse.vars,
            "reordering the selection must change the materialized value"
        );
    }

    #[test]
    fn shell_quote_escapes_single_quotes() {
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn session_components_do_not_escape_the_state_dir() {
        assert_eq!(sanitize_component("a/b\\c"), "a_b_c");
        assert!(!sanitize_component("../x").contains('/'));
    }

    #[test]
    fn zsh_adapter_keeps_the_users_files_in_the_chain() {
        let files = zsh_adapter_files();
        let names = files.iter().map(|(name, _)| *name).collect::<Vec<_>>();
        assert_eq!(
            names,
            vec![".zshenv", ".zprofile", ".zshrc", ".zlogin", ".zlogout"]
        );
        let zshrc = files
            .iter()
            .find(|(name, _)| *name == ".zshrc")
            .expect("the hook belongs in .zshrc")
            .1
            .as_str();
        assert!(zshrc.contains("NESSION_RUNTIME_USER_ZDOTDIR"));
        assert!(zshrc.contains("add-zsh-hook precmd"));
        assert!(zshrc.contains("NESSION_RUNTIME_ENV_RUNTIME"));
        assert!(!zshrc.contains("tmux show-environment"));
        for (name, content) in &files {
            assert!(
                content.contains("__nession_is_managed_zdotdir"),
                "{name} must refuse a managed adapter as user configuration"
            );
            assert!(
                content.contains(ZSH_ADAPTER_HEADER),
                "{name} must carry the legacy-recognizable adapter header"
            );
        }
    }

    #[test]
    fn bash_adapter_never_mentions_global_rc_files_or_send_keys() {
        assert!(!BASH_ADAPTER.contains(".bashrc"));
        assert!(!BASH_ADAPTER.contains("send-keys"));
        assert!(!BASH_ADAPTER.contains("show-environment"));
        assert!(BASH_ADAPTER.contains("PROMPT_COMMAND"));
        assert!(BASH_ADAPTER.contains("NESSION_RUNTIME_ENV_RUNTIME"));
    }

    #[test]
    fn unsupported_shell_degrades_explicitly() {
        let adapter = ShellAdapter::unsupported(Some("fish".to_string()), "no adapter");
        assert!(!adapter.supported);
        assert_eq!(adapter.shell.as_deref(), Some("fish"));
        assert!(adapter.reason.is_some());
    }

    #[test]
    fn reserved_policy_covers_runtime_keys_but_allows_path() {
        use crate::tmux::manager::{
            PARENT_SESSION_ID_ENV, PARENT_SESSION_INSTANCE_ID_ENV, SESSION_ID_ENV,
            SESSION_INSTANCE_ID_ENV,
        };
        for key in [
            "TMUX",
            "TMUX_TMPDIR",
            "TERM",
            "LANG",
            "LC_ALL",
            "ZDOTDIR",
            "NESSION_RUNTIME_PS1",
            SESSION_ID_ENV,
            SESSION_INSTANCE_ID_ENV,
            PARENT_SESSION_ID_ENV,
            PARENT_SESSION_INSTANCE_ID_ENV,
        ] {
            assert!(reserved_key_reason(key).is_some(), "{key} must be reserved");
        }
        assert!(reserved_key_reason("PATH").is_none());
        assert!(reserved_key_reason("ANTHROPIC_API_KEY").is_none());
        // Integration credentials are user-provisioned, not internal runtime state.
        assert!(reserved_key_reason("NESSION_MCP_TOKEN").is_none());
        assert!(reserved_key_reason("NESSION_TEST").is_none());
        assert!(reserved_key_reason("NESSION_RUNTIME_ENV_REVISION").is_some());
        assert!(reserved_key_reason("NESSON_ENV_REVISION").is_some());
    }

    // ── the binding engine, against a fake tmux ──────────────────────────────

    /// A fake that answers `show-environment` for `BASE_KEPT` and reports the
    /// rest as unset, and accepts every mutation.
    #[cfg(unix)]
    fn fake_with_a_base_value(dir: &std::path::Path) -> crate::test_support::FakeTmux {
        crate::test_support::FakeTmux::new(
            dir,
            "case \"$1\" in \
             show-environment) case \"$4\" in \
               BASE_KEPT) printf 'BASE_KEPT=base\\n'; exit 0;; \
               *) echo \"unknown variable: $4\" >&2; exit 1;; \
             esac;; \
             *) exit 0;; esac",
        )
    }

    fn profile_ref(name: &str) -> SessionEnvProfile {
        SessionEnvProfile {
            profile: EnvFileRef {
                name: name.to_string(),
                source: EnvSource::Server,
                agent_id: None,
            },
            phase: "attach".to_string(),
            content_hash: None,
        }
    }

    /// A fake tmux with a *stateful* session environment: `show-environment`
    /// reads it, `set-environment` writes it (or removes a key with `-u`), and
    /// every mutation is refused while `fail_marker` exists.
    ///
    /// The restoration path under test needs to know what tmux still holds
    /// after a failed command; an "accept everything" fake cannot show that.
    /// The failure is controlled by a file rather than a sleep so the failure
    /// and its removal are deterministic.
    #[cfg(unix)]
    fn fake_with_a_durable_environment(
        dir: &std::path::Path,
    ) -> (crate::test_support::FakeTmux, PathBuf, PathBuf) {
        let env_dir = dir.join("fake-tmux-environment");
        std::fs::create_dir_all(&env_dir).unwrap();
        let fail_marker = dir.join("fail-tmux-restore");
        let script = format!(
            r#"case "$1" in
show-environment)
  if [ -n "$4" ]; then
    __key="$4"
    if [ -f "{env_dir}/$__key" ]; then
      printf '%s=%s\n' "$__key" "$(cat "{env_dir}/$__key")"
      exit 0
    fi
    printf 'unknown variable: %s\n' "$__key" >&2
    exit 1
  fi
  # The whole-environment form (`show-environment -t SESSION`), which the
  # Session-override reader uses to avoid one process per managed key.
  for __file in "{env_dir}"/*; do
    [ -f "$__file" ] || continue
    printf '%s=%s\n' "$(basename "$__file")" "$(cat "$__file")"
  done
  exit 0
  ;;
set-environment)
  if [ -f "{fail_marker}" ]; then
    printf 'transient restore failure\n' >&2
    exit 1
  fi
  if [ "$2" = "-u" ]; then
    rm -f "{env_dir}/$5"
  else
    printf '%s' "$5" > "{env_dir}/$4"
  fi
  exit 0
  ;;
*) exit 0 ;;
esac"#,
            env_dir = env_dir.display(),
            fail_marker = fail_marker.display(),
        );
        (
            crate::test_support::FakeTmux::new(dir, &script),
            env_dir,
            fail_marker,
        )
    }

    #[cfg(unix)]
    fn fake_environment_value(env_dir: &Path, key: &str) -> Option<String> {
        std::fs::read_to_string(env_dir.join(key)).ok()
    }

    fn matching_calls<'a>(calls: &'a [Vec<String>], expected: &[&str]) -> Vec<&'a Vec<String>> {
        calls
            .iter()
            .filter(|call| {
                call.len() == expected.len()
                    && call
                        .iter()
                        .zip(expected)
                        .all(|(actual, expected)| actual == expected)
            })
            .collect()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn replacing_a_binding_restores_the_captured_base_value_and_unsets_absent_keys() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake_with_a_base_value(dir.path());
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());

        let first = mgr
            .apply_binding(
                "nession-binding-sess",
                1,
                &[profile_ref("a.env")],
                &[snapshot(
                    "a.env",
                    &[("BASE_KEPT", "profile"), ("ABSENT", "x")],
                )],
            )
            .await
            .expect("the fake accepts the overlay");
        assert!(first.warnings.is_empty());
        assert_eq!(
            first.observed.managed_keys,
            vec!["ABSENT".to_string(), "BASE_KEPT".to_string()],
            "the baseline is the record of what the binding manages"
        );
        let overlay_path = mgr
            .session_dir("nession-binding-sess")
            .join(ENV_RUNTIME_FILE);
        let first_overlay = tokio::fs::read_to_string(&overlay_path).await.unwrap();
        assert!(first_overlay.contains("export BASE_KEPT='profile'"));
        assert!(first_overlay.contains("export ABSENT='x'"));

        let second = mgr
            .apply_binding("nession-binding-sess", 2, &[], &[])
            .await
            .expect("clearing the binding restores the base");
        assert!(second.observed.managed_keys.is_empty());

        let calls = fake.calls();
        assert!(
            calls.iter().any(|call| call
                == &vec![
                    "set-environment".to_string(),
                    "-t".to_string(),
                    "=nession-binding-sess".to_string(),
                    "BASE_KEPT".to_string(),
                    "base".to_string()
                ]),
            "the base value must be restored, not unset: {calls:#?}"
        );
        assert!(
            calls.iter().any(|call| call
                == &vec![
                    "set-environment".to_string(),
                    "-u".to_string(),
                    "-t".to_string(),
                    "=nession-binding-sess".to_string(),
                    "ABSENT".to_string()
                ]),
            "a key with no base value must be unset: {calls:#?}"
        );
        let second_overlay = tokio::fs::read_to_string(&overlay_path).await.unwrap();
        assert!(second_overlay.contains("export BASE_KEPT='base'"));
        assert!(second_overlay.contains("unset ABSENT"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_reserved_key_is_warned_about_and_never_sent_to_tmux() {
        let dir = tempfile::tempdir().unwrap();
        let fake = crate::test_support::FakeTmux::new(dir.path(), "exit 0");
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());

        let outcome = mgr
            .apply_binding(
                "nession-reserved-sess",
                1,
                &[profile_ref("a.env")],
                &[snapshot(
                    "a.env",
                    &[("TMUX", "/tmp/other"), ("TERM", "dumb")],
                )],
            )
            .await
            .expect("reserved keys are skipped, not fatal");
        assert_eq!(outcome.warnings.len(), 2);
        assert!(outcome.observed.managed_keys.is_empty());
        assert!(
            fake.calls()
                .iter()
                .all(|call| call.first().map(String::as_str) != Some("set-environment")),
            "a reserved key must never reach the tmux environment: {:#?}",
            fake.calls()
        );
    }

    /// #4080: only keys the binding explicitly manages are Session overrides.
    /// A key tmux merely holds because the Session inherited it is not one,
    /// and releasing the key restores the inherited baseline.
    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_session_overrides_are_only_the_keys_the_binding_manages() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, _fail) = fake_with_a_durable_environment(dir.path());
        // A value the Session inherited from the Agent, present in tmux but
        // never part of the binding.
        std::fs::write(env_dir.join("INHERITED"), "agent-value").unwrap();
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());
        let session = "nession-override-sess";
        mgr.apply_binding(
            session,
            1,
            &[profile_ref("a.env")],
            &[snapshot("a.env", &[("GITHUB_TOKEN", "session-token")])],
        )
        .await
        .expect("the overlay applies");

        let requested = mgr
            .session_overrides(session, Some(&["GITHUB_TOKEN", "GH_TOKEN"]))
            .await
            .expect("the managed key is readable");
        assert_eq!(
            requested.get("GITHUB_TOKEN").map(String::as_str),
            Some("session-token")
        );
        assert!(
            !requested.contains_key("GH_TOKEN"),
            "an unmanaged key is not an override: {requested:?}"
        );

        let all = mgr
            .session_overrides(session, None)
            .await
            .expect("the binding is readable");
        assert_eq!(
            all.keys().cloned().collect::<Vec<_>>(),
            vec!["GITHUB_TOKEN".to_string()],
            "an inherited value must never be reported as a Session override: {all:?}"
        );

        // Removing the key from the binding restores the baseline and releases
        // the override, so the Agent value applies again.
        mgr.apply_binding(session, 2, &[], &[])
            .await
            .expect("clearing the binding succeeds");
        assert!(mgr
            .session_overrides(session, None)
            .await
            .expect("the cleared binding is readable")
            .is_empty());
    }

    /// #4080: a managed key tmux no longer holds has no explicit value; the
    /// Session falls back to the Agent like any non-overridden key.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_managed_key_without_a_materialized_value_is_not_an_override() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, _fail) = fake_with_a_durable_environment(dir.path());
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());
        let session = "nession-lost-value-sess";
        mgr.apply_binding(
            session,
            1,
            &[profile_ref("a.env")],
            &[snapshot("a.env", &[("GITHUB_TOKEN", "session-token")])],
        )
        .await
        .expect("the overlay applies");
        std::fs::remove_file(env_dir.join("GITHUB_TOKEN")).unwrap();

        assert!(
            mgr.session_overrides(session, None)
                .await
                .expect("the binding record is still readable")
                .is_empty(),
            "a managed key with no materialized value is not an explicit override"
        );
    }

    /// #4080: an unreadable record is reported, never collapsed into "this
    /// Session overrides nothing" — which would silently select Agent values.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unreadable_binding_record_is_an_error_not_an_empty_override_map() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, _env_dir, _fail) = fake_with_a_durable_environment(dir.path());
        let state_dir = dir.path().join("state");
        let session = "nession-damaged-override-sess";
        let session_dir = state_dir.join(session);
        std::fs::create_dir_all(&session_dir).unwrap();
        std::fs::write(session_dir.join(BINDING_STATE_FILE), b"{ not json").unwrap();
        std::fs::write(session_dir.join(ENV_RUNTIME_FILE), b"export X=1\n").unwrap();
        let mut mgr = EnvManager::new(state_dir);
        mgr.with_tmux(fake.dep());

        let error = mgr
            .session_overrides(session, None)
            .await
            .expect_err("an unreadable record must not answer an empty map");
        let message = format!("{error:#}");
        assert!(message.contains("cannot parse"), "{message}");
        assert!(
            !message.contains("export X"),
            "the diagnostic must not expose overlay content: {message}"
        );
    }

    /// #4080: a Session that never had a binding overrides nothing, and the
    /// answer costs no tmux round trip.
    #[tokio::test]
    async fn a_session_with_no_record_overrides_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let fake = crate::test_support::FakeTmux::new(dir.path(), "exit 1");
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());
        assert!(mgr
            .session_overrides("nession-never-bound", None)
            .await
            .expect("no record is a verified answer")
            .is_empty());
        assert!(
            fake.calls().is_empty(),
            "no record means nothing to ask tmux: {:#?}",
            fake.calls()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_required_tmux_refusal_is_returned_as_an_error_and_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let fake = crate::test_support::FakeTmux::new(
            dir.path(),
            "case \"$1\" in \
             show-environment) echo \"unknown variable: $4\" >&2; exit 1;; \
             set-environment) echo 'refused by fake' >&2; exit 1;; \
             *) exit 0;; esac",
        );
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());

        let err = mgr
            .apply_binding(
                "nession-refused-sess",
                1,
                &[profile_ref("a.env")],
                &[snapshot("a.env", &[("REFUSED", "v")])],
            )
            .await
            .expect_err("a refused required mutation is not success");
        assert!(format!("{err:#}").contains("refused by fake"));

        let observed = mgr
            .observe("nession-refused-sess")
            .await
            .expect("the failed apply is recorded");
        assert_eq!(observed.status, STATUS_ERROR);
        assert!(observed
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("refused by fake")));
    }

    /// #2781: a failed restore-to-base keeps the exact base value durably and
    /// retries it on the next apply, including from a reconstructed manager.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_restore_keeps_the_base_value_and_a_later_apply_retries_it() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, fail_marker) = fake_with_a_durable_environment(dir.path());
        std::fs::write(env_dir.join("MODE"), "default").unwrap();
        let state_dir = dir.path().join("state");
        let session = "nession-restore-sess";

        let mut mgr = EnvManager::new(state_dir.clone());
        mgr.with_tmux(fake.dep());
        let applied = mgr
            .apply_binding(
                session,
                1,
                &[profile_ref("a.env")],
                &[snapshot("a.env", &[("MODE", "profile")])],
            )
            .await
            .expect("the overlay applies");
        assert_eq!(applied.observed.managed_keys, vec!["MODE".to_string()]);
        assert_eq!(
            fake_environment_value(&env_dir, "MODE").as_deref(),
            Some("profile")
        );

        // Only the clear's restore mutation fails.
        std::fs::write(&fail_marker, b"").unwrap();
        let err = mgr
            .apply_binding(session, 2, &[], &[])
            .await
            .expect_err("a failed restoration is not success");
        assert!(
            format!("{err:#}").contains("transient restore failure"),
            "{err:#}"
        );

        let pending = mgr
            .load_state(session)
            .await
            .expect("the state is readable")
            .expect("the failed apply is recorded");
        assert_eq!(
            pending.baseline.get("MODE"),
            Some(&Some("default".to_string())),
            "a failed restoration must keep the exact base value: {pending:?}"
        );
        assert_eq!(pending.status, STATUS_ERROR);
        assert!(pending
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("transient restore failure")));
        let observed = mgr
            .observe(session)
            .await
            .expect("the failed apply is observable");
        assert_eq!(observed.status, STATUS_ERROR);
        assert!(
            observed.managed_keys.contains(&"MODE".to_string()),
            "the pending restoration stays visible until it is released: {observed:?}"
        );
        assert_eq!(
            fake_environment_value(&env_dir, "MODE").as_deref(),
            Some("profile"),
            "the failed restoration left the profile value in tmux"
        );

        std::fs::remove_file(&fail_marker).unwrap();

        // A new Agent process has only the durable state directory, the same
        // tmux dependency, and no in-memory baseline.
        let mut restarted = EnvManager::new(state_dir);
        restarted.with_tmux(fake.dep());
        let recovered = restarted
            .apply_binding(session, 3, &[], &[])
            .await
            .expect("the pending restoration retries");
        assert!(recovered.observed.managed_keys.is_empty());
        assert_eq!(recovered.observed.status, STATUS_UNSUPPORTED_SHELL);
        assert_eq!(
            fake_environment_value(&env_dir, "MODE").as_deref(),
            Some("default"),
            "the retry must restore the captured base value in tmux"
        );

        let released = restarted
            .load_state(session)
            .await
            .expect("the state is readable")
            .expect("the state is durable");
        assert!(
            !released.baseline.contains_key("MODE"),
            "a confirmed restoration releases the baseline: {released:?}"
        );
        assert_eq!(released.status, STATUS_UNSUPPORTED_SHELL);
        assert!(released.last_error.is_none());

        let calls = fake.calls();
        let exact_session = format!("={session}");
        assert_eq!(
            matching_calls(
                &calls,
                &["set-environment", "-t", &exact_session, "MODE", "default"]
            )
            .len(),
            2,
            "one failed restore and one successful retry: {calls:#?}"
        );
    }

    /// #2781: an originally absent key that fails to unset keeps its `None`
    /// baseline and is unset on the next healthy apply.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_unset_keeps_the_absent_baseline_and_a_later_apply_unsets_it() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, fail_marker) = fake_with_a_durable_environment(dir.path());
        let state_dir = dir.path().join("state");
        let session = "nession-unset-sess";

        let mut mgr = EnvManager::new(state_dir.clone());
        mgr.with_tmux(fake.dep());
        let applied = mgr
            .apply_binding(
                session,
                1,
                &[profile_ref("a.env")],
                &[snapshot("a.env", &[("ABSENT", "profile")])],
            )
            .await
            .expect("the overlay applies");
        assert_eq!(applied.observed.managed_keys, vec!["ABSENT".to_string()]);
        assert_eq!(
            fake_environment_value(&env_dir, "ABSENT").as_deref(),
            Some("profile")
        );

        std::fs::write(&fail_marker, b"").unwrap();
        let err = mgr
            .apply_binding(session, 2, &[], &[])
            .await
            .expect_err("a failed unset is not success");
        assert!(
            format!("{err:#}").contains("transient restore failure"),
            "{err:#}"
        );

        let pending = mgr
            .load_state(session)
            .await
            .expect("the state is readable")
            .expect("the failed apply is recorded");
        assert_eq!(
            pending.baseline.get("ABSENT"),
            Some(&None),
            "a key that was absent before the binding must keep its absent marker: {pending:?}"
        );
        assert_eq!(pending.status, STATUS_ERROR);
        let observed = mgr
            .observe(session)
            .await
            .expect("the failed apply is observable");
        assert!(observed.managed_keys.contains(&"ABSENT".to_string()));
        assert_eq!(
            fake_environment_value(&env_dir, "ABSENT").as_deref(),
            Some("profile"),
            "the failed unset left the profile value behind"
        );

        std::fs::remove_file(&fail_marker).unwrap();
        let mut restarted = EnvManager::new(state_dir);
        restarted.with_tmux(fake.dep());
        let recovered = restarted
            .apply_binding(session, 3, &[], &[])
            .await
            .expect("the pending unset retries");
        assert!(recovered.observed.managed_keys.is_empty());
        assert_eq!(
            fake_environment_value(&env_dir, "ABSENT"),
            None,
            "the retry must unset the originally absent key"
        );
        assert!(!restarted
            .load_state(session)
            .await
            .expect("the state is readable")
            .expect("the state is durable")
            .baseline
            .contains_key("ABSENT"));

        let calls = fake.calls();
        let exact_session = format!("={session}");
        assert_eq!(
            matching_calls(
                &calls,
                &["set-environment", "-u", "-t", &exact_session, "ABSENT"]
            )
            .len(),
            2,
            "one failed unset and one successful retry: {calls:#?}"
        );
    }

    /// #2781: retrying while tmux is still unhealthy stays an explicit error
    /// with the pending baseline, never a converged revision.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_repeated_restore_failure_stays_pending_and_never_reports_convergence() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, fail_marker) = fake_with_a_durable_environment(dir.path());
        std::fs::write(env_dir.join("MODE"), "default").unwrap();
        let session = "nession-repeat-sess";

        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());
        mgr.apply_binding(
            session,
            1,
            &[profile_ref("a.env")],
            &[snapshot("a.env", &[("MODE", "profile")])],
        )
        .await
        .expect("the overlay applies");

        std::fs::write(&fail_marker, b"").unwrap();
        for revision in [2, 3] {
            let err = mgr
                .apply_binding(session, revision, &[], &[])
                .await
                .expect_err("a failed restoration is never convergence");
            assert!(
                format!("{err:#}").contains("transient restore failure"),
                "{err:#}"
            );

            let state = mgr
                .load_state(session)
                .await
                .expect("the state is readable")
                .expect("the failed apply is recorded");
            assert_eq!(
                state.baseline.get("MODE"),
                Some(&Some("default".to_string())),
                "revision {revision} dropped the pending base value: {state:?}"
            );
            assert_eq!(state.status, STATUS_ERROR);
            let observed = mgr
                .observe(session)
                .await
                .expect("the failed apply is observable");
            assert_eq!(observed.status, STATUS_ERROR);
            assert_ne!(observed.status, STATUS_IN_SYNC);
            assert_ne!(observed.status, STATUS_PENDING_SHELL);
            assert!(observed.managed_keys.contains(&"MODE".to_string()));
            assert_eq!(
                fake_environment_value(&env_dir, "MODE").as_deref(),
                Some("profile")
            );
        }

        // Once tmux is healthy, the same reapply converges and releases the
        // pending baseline: the failure was pending, not permanent.
        std::fs::remove_file(&fail_marker).unwrap();
        mgr.apply_binding(session, 4, &[], &[])
            .await
            .expect("the restore succeeds once tmux is healthy");
        assert_eq!(
            fake_environment_value(&env_dir, "MODE").as_deref(),
            Some("default")
        );
        assert!(mgr
            .load_state(session)
            .await
            .expect("the state is readable")
            .expect("the state is durable")
            .baseline
            .is_empty());
    }

    /// #3882: an unreadable durable record is not "no binding". The apply fails
    /// before any tmux read or mutation, the untrusted path is left exactly as
    /// found, and the error discloses neither a key nor a value.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unreadable_binding_state_fails_closed_and_preserves_the_original_state() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, _fail_marker) = fake_with_a_durable_environment(dir.path());
        std::fs::write(env_dir.join("MODE"), "default").unwrap();
        let state_dir = dir.path().join("state");
        let session = "nession-unreadable-state-sess";

        let mut mgr = EnvManager::new(state_dir.clone());
        mgr.with_tmux(fake.dep());
        mgr.apply_binding(
            session,
            1,
            &[profile_ref("a.env")],
            &[snapshot("a.env", &[("MODE", "profile")])],
        )
        .await
        .expect("the overlay applies");

        let state_file = mgr.session_dir(session).join(BINDING_STATE_FILE);
        let runtime_file = mgr.session_dir(session).join(ENV_RUNTIME_FILE);
        let original_runtime = std::fs::read(&runtime_file).unwrap();
        let calls_before = fake.calls();

        // A transient read failure: replacing the record with a directory makes
        // `fs::read` fail with EISDIR on every host, independent of the user
        // the suite happens to run as.
        std::fs::remove_file(&state_file).unwrap();
        std::fs::create_dir(&state_file).unwrap();

        let error = mgr
            .apply_binding(
                session,
                2,
                &[profile_ref("a.env")],
                &[snapshot("a.env", &[("MODE", "profile2")])],
            )
            .await
            .expect_err("an unreadable durable record must fail the apply");
        let message = format!("{error:#}");
        assert!(
            message.contains("durable Session environment binding state"),
            "{message}"
        );
        for disclosed in ["default", "profile2", "MODE"] {
            assert!(
                !message.contains(disclosed),
                "the error disclosed {disclosed:?}: {message}"
            );
        }
        assert_eq!(
            fake.calls(),
            calls_before,
            "the apply must not read or mutate tmux before the record is trusted: {:#?}",
            fake.calls()
        );
        assert!(
            state_file.is_dir(),
            "the untrusted path must be preserved as found"
        );
        assert_eq!(
            std::fs::read(&runtime_file).unwrap(),
            original_runtime,
            "the shell overlay must not be overwritten"
        );

        // The observed half never claims convergence while the record is
        // untrusted.
        let observed = mgr
            .observe(session)
            .await
            .expect("the untrusted record is reported, not hidden");
        assert_eq!(observed.status, STATUS_ERROR);
        assert!(observed.managed_keys.is_empty());
        assert!(observed
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("cannot be trusted")));
    }

    /// #3882: malformed JSON is not first use either. The bytes stay on disk
    /// byte-for-byte and no tmux command runs.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_malformed_binding_state_fails_closed_and_keeps_the_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, _fail_marker) = fake_with_a_durable_environment(dir.path());
        std::fs::write(env_dir.join("MODE"), "default").unwrap();
        let state_dir = dir.path().join("state");
        let session = "nession-malformed-state-sess";

        let mut mgr = EnvManager::new(state_dir.clone());
        mgr.with_tmux(fake.dep());
        mgr.apply_binding(
            session,
            1,
            &[profile_ref("a.env")],
            &[snapshot("a.env", &[("MODE", "profile")])],
        )
        .await
        .expect("the overlay applies");

        let state_file = mgr.session_dir(session).join(BINDING_STATE_FILE);
        let malformed = b"{ not json; secret-baseline-value".to_vec();
        std::fs::write(&state_file, &malformed).unwrap();
        let calls_before = fake.calls();

        let error = mgr
            .apply_binding(
                session,
                2,
                &[profile_ref("a.env")],
                &[snapshot("a.env", &[("MODE", "profile2")])],
            )
            .await
            .expect_err("a malformed durable record must fail the apply");
        let message = format!("{error:#}");
        assert!(
            message.contains("cannot parse the durable Session environment binding state"),
            "{message}"
        );
        assert!(
            !message.contains("secret-baseline-value") && !message.contains("profile2"),
            "the error disclosed durable content: {message}"
        );
        assert_eq!(
            fake.calls(),
            calls_before,
            "a malformed record must stop the apply before tmux: {:#?}",
            fake.calls()
        );
        assert_eq!(
            std::fs::read(&state_file).unwrap(),
            malformed,
            "the original malformed bytes must be preserved"
        );
        assert_eq!(
            mgr.observe(session).await.map(|state| state.status),
            Some(STATUS_ERROR.to_string()),
            "a malformed record is an observed error, not an absent binding"
        );
    }

    /// #3882: a missing record beside surviving materialization files is
    /// damaged durable state, not a first use whose baseline may be recaptured.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_missing_record_beside_materialization_files_is_not_first_use() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, _fail_marker) = fake_with_a_durable_environment(dir.path());
        std::fs::write(env_dir.join("MODE"), "default").unwrap();
        let session = "nession-partial-state-sess";

        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());
        mgr.apply_binding(
            session,
            1,
            &[profile_ref("a.env")],
            &[snapshot("a.env", &[("MODE", "profile")])],
        )
        .await
        .expect("the overlay applies");

        let state_file = mgr.session_dir(session).join(BINDING_STATE_FILE);
        std::fs::remove_file(&state_file).unwrap();
        let calls_before = fake.calls();

        let error = mgr
            .apply_binding(
                session,
                2,
                &[profile_ref("a.env")],
                &[snapshot("a.env", &[("MODE", "profile2")])],
            )
            .await
            .expect_err("a missing record beside materialized state is not first use");
        assert!(
            format!("{error:#}").contains("refusing to treat it as first use"),
            "{error:#}"
        );
        assert_eq!(
            fake.calls(),
            calls_before,
            "a damaged partial record must stop the apply before tmux: {:#?}",
            fake.calls()
        );
        assert!(
            !state_file.exists(),
            "the failed apply must not create a replacement record"
        );
        assert_eq!(
            mgr.observe(session).await.map(|state| state.status),
            Some(STATUS_ERROR.to_string())
        );

        // A crash before the record is written can leave only the adapter
        // directory: the initial process already inherited the Layer A
        // overlay, and no baseline is recoverable. That is still not first
        // use.
        for name in [ENV_RUNTIME_FILE, ENV_REVISION_FILE] {
            std::fs::remove_file(mgr.session_dir(session).join(name)).unwrap();
        }
        // No interactive shell reported a revision in this test, so remove the
        // shell-revision marker only if it exists.
        let _ = std::fs::remove_file(mgr.session_dir(session).join(SHELL_REVISION_FILE));
        std::fs::create_dir(mgr.session_dir(session).join("shell")).unwrap();
        let shell_only = mgr
            .apply_binding(
                session,
                3,
                &[profile_ref("a.env")],
                &[snapshot("a.env", &[("MODE", "profile3")])],
            )
            .await
            .expect_err("an adapter-only state dir still proves prior materialization");
        assert!(
            format!("{shell_only:#}").contains("refusing to treat it as first use"),
            "{shell_only:#}"
        );
        assert_eq!(
            fake.calls(),
            calls_before,
            "the adapter-only apply must not touch tmux: {:#?}",
            fake.calls()
        );
    }

    /// #3882: once the record is healthy again, a reapply and a clear restore
    /// the original baseline for both an originally present and an originally
    /// absent key, from a reconstructed manager that only has the state dir.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_recovered_binding_state_still_restores_the_original_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, _fail_marker) = fake_with_a_durable_environment(dir.path());
        std::fs::write(env_dir.join("MODE"), "default").unwrap();
        let state_dir = dir.path().join("state");
        let session = "nession-recovered-state-sess";

        let mut mgr = EnvManager::new(state_dir.clone());
        mgr.with_tmux(fake.dep());
        mgr.apply_binding(
            session,
            1,
            &[profile_ref("a.env")],
            &[snapshot(
                "a.env",
                &[("MODE", "profile"), ("ABSENT", "profile")],
            )],
        )
        .await
        .expect("the overlay applies");

        let state_file = mgr.session_dir(session).join(BINDING_STATE_FILE);
        let original_state = std::fs::read(&state_file).unwrap();
        std::fs::write(&state_file, b"{ damaged").unwrap();
        mgr.apply_binding(
            session,
            2,
            &[profile_ref("a.env")],
            &[snapshot("a.env", &[("MODE", "profile2")])],
        )
        .await
        .expect_err("the damaged record still fails closed");
        std::fs::write(&state_file, &original_state).unwrap();

        // A new Agent process has only the durable state directory and the
        // same tmux dependency.
        let mut restarted = EnvManager::new(state_dir);
        restarted.with_tmux(fake.dep());
        let reapplied = restarted
            .apply_binding(
                session,
                2,
                &[profile_ref("a.env")],
                &[snapshot(
                    "a.env",
                    &[("MODE", "profile2"), ("ABSENT", "profile2")],
                )],
            )
            .await
            .expect("a readable record resumes the apply");
        assert_eq!(
            reapplied.observed.managed_keys,
            vec!["ABSENT".to_string(), "MODE".to_string()]
        );

        let cleared = restarted
            .apply_binding(session, 3, &[], &[])
            .await
            .expect("clearing the binding restores the original baseline");
        assert!(cleared.observed.managed_keys.is_empty());
        assert_eq!(
            fake_environment_value(&env_dir, "MODE").as_deref(),
            Some("default"),
            "the original present key must be restored, not the overlaid value"
        );
        assert_eq!(
            fake_environment_value(&env_dir, "ABSENT"),
            None,
            "the originally absent key must be unset"
        );
        assert!(restarted
            .load_state(session)
            .await
            .expect("the state is readable")
            .expect("the state is durable")
            .baseline
            .is_empty());
    }

    /// #3882 control: a Session with no durable state at all is verified first
    /// use and still captures the real tmux baseline.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_first_use_session_with_no_state_still_captures_the_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, _fail_marker) = fake_with_a_durable_environment(dir.path());
        std::fs::write(env_dir.join("MODE"), "default").unwrap();
        let state_dir = dir.path().join("state");
        let session = "nession-first-use-sess";
        assert!(
            !state_dir.join(session).exists(),
            "the control needs a Session that never materialized a binding"
        );

        let mut mgr = EnvManager::new(state_dir);
        mgr.with_tmux(fake.dep());
        let applied = mgr
            .apply_binding(
                session,
                1,
                &[profile_ref("a.env")],
                &[snapshot("a.env", &[("MODE", "profile")])],
            )
            .await
            .expect("first use is not a state failure");
        assert_eq!(applied.observed.managed_keys, vec!["MODE".to_string()]);
        assert_eq!(
            fake_environment_value(&env_dir, "MODE").as_deref(),
            Some("profile")
        );

        mgr.apply_binding(session, 2, &[], &[])
            .await
            .expect("clearing first use restores the captured baseline");
        assert_eq!(
            fake_environment_value(&env_dir, "MODE").as_deref(),
            Some("default"),
            "the baseline captured on first use is the pre-overlay value"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn materializing_a_binding_never_injects_terminal_input() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake_with_a_base_value(dir.path());
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());

        mgr.apply_binding(
            "nession-no-input-sess",
            1,
            &[profile_ref("a.env")],
            &[snapshot("a.env", &[("X", "1")])],
        )
        .await
        .expect("the fake accepts the overlay");

        // A foreground TUI must receive no input when the binding changes.
        // The mutation path may inspect tmux's environment and mutate it; it
        // must never type into the pane.
        let calls = fake.calls();
        let commands: Vec<&str> = calls
            .iter()
            .filter_map(|call| call.first().map(String::as_str))
            .collect();
        assert!(
            commands
                .iter()
                .all(|command| matches!(*command, "show-environment" | "set-environment")),
            "a binding change wrote to the terminal instead of the environment: {calls:#?}"
        );
        assert!(
            !commands.iter().any(|command| matches!(
                *command,
                "send-keys" | "paste-buffer" | "load-buffer" | "set-buffer"
            )),
            "a binding change injected terminal input: {calls:#?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unsupported_shell_reports_its_status_and_still_materializes_tmux() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake_with_a_base_value(dir.path());
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());

        let adapter = mgr
            .install_shell_adapter("nession-fish-sess", Some("/usr/local/bin/fish"))
            .await;
        assert!(!adapter.supported, "fish has no proven adapter");
        assert_eq!(adapter.shell.as_deref(), Some("fish"));

        let overlay = EnvManager::merge_snapshots(&[snapshot("a.env", &[("X", "1")])]).unwrap();
        mgr.record_created_binding(
            "nession-fish-sess",
            1,
            &[profile_ref("a.env")],
            &overlay,
            BTreeMap::new(),
            &adapter,
        )
        .await
        .expect("the created binding is recorded");

        let observed = mgr
            .observe("nession-fish-sess")
            .await
            .expect("the binding is recorded");
        assert_eq!(observed.status, STATUS_UNSUPPORTED_SHELL);

        let outcome = mgr
            .apply_binding(
                "nession-fish-sess",
                2,
                &[profile_ref("a.env")],
                &[snapshot("a.env", &[("X", "2")])],
            )
            .await
            .expect("the tmux layer still converges");
        assert_eq!(
            outcome.observed.status, STATUS_UNSUPPORTED_SHELL,
            "an unsupported shell must report its real status, not success"
        );
        assert!(
            fake.calls().iter().any(|call| call
                == &vec![
                    "set-environment".to_string(),
                    "-t".to_string(),
                    "=nession-fish-sess".to_string(),
                    "X".to_string(),
                    "2".to_string()
                ]),
            "an unsupported shell still has to materialize the tmux layer: {:#?}",
            fake.calls()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_recorded_binding_survives_an_agent_restart() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake_with_a_base_value(dir.path());
        let state_dir = dir.path().join("state");

        let mut first = EnvManager::new(state_dir.clone());
        first.with_tmux(fake.dep());
        first
            .apply_binding(
                "nession-restart-sess",
                3,
                &[profile_ref("a.env")],
                &[snapshot("a.env", &[("X", "1")])],
            )
            .await
            .expect("the binding applies");
        drop(first);

        // A new process has only the durable state directory, not the old
        // manager's memory.
        let mut restarted = EnvManager::new(state_dir);
        restarted.with_tmux(fake.dep());
        let observed = restarted
            .observe("nession-restart-sess")
            .await
            .expect("the binding survives an Agent restart");
        assert_eq!(observed.applied_revision, 3);
        assert_eq!(observed.managed_keys, vec!["X".to_string()]);

        let live = restarted.live_binding_states().await;
        assert!(
            live.iter()
                .any(|(name, state)| name == "nession-restart-sess" && state.applied_revision == 3),
            "the restart report must include the recovered binding: {live:#?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mcp_token_profile_materializes_in_real_tmux_without_spoofing_identity() {
        if !crate::tmux::cmd::global()
            .std()
            .arg("-V")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
        {
            eprintln!("tmux not available, skipping");
            return;
        }
        let manager = crate::tmux::manager::SessionManager::new();
        let session = crate::test_support::TestSession::new("mcp-token-profile");
        manager
            .create_session(session.name(), 80, 24, "/tmp", &[])
            .await
            .expect("create real tmux Session");
        let instance = manager
            .session_instance_id(session.name())
            .await
            .expect("original instance identity");
        let snapshots = vec![snapshot(
            "mcp.env",
            &[
                ("NESSION_MCP_TOKEN", "fixture-token"),
                ("NESSION_RUNTIME_SESSION_INSTANCE_ID", "forged"),
            ],
        )];
        let profiles = profiles_from_snapshots(&snapshots, "attach");
        let outcome = manager
            .env()
            .apply_binding(session.name(), 1, &profiles, &snapshots)
            .await
            .expect("apply authorized credential profile");

        assert!(
            outcome
                .warnings
                .iter()
                .any(|warning| { warning.contains("NESSION_RUNTIME_SESSION_INSTANCE_ID") }),
            "forged runtime identity must be refused"
        );
        assert_eq!(
            manager
                .get_session_env(session.name(), "NESSION_MCP_TOKEN")
                .await
                .expect("observable tmux environment")
                .as_deref(),
            Some("fixture-token")
        );
        assert_eq!(
            manager
                .session_instance_id(session.name())
                .await
                .expect("identity remains anchored"),
            instance
        );
        manager
            .kill_session(session.name())
            .await
            .expect("cleanup tmux Session");
    }

    // ── the shell adapter, against a real shell ──────────────────────────────

    /// Detach a test shell child from any controlling TTY inherited from the
    /// test runner (e.g. an interactive macOS PTY) by starting a new POSIX
    /// session before `exec`.
    ///
    /// Without this, `zsh -i` opens `/dev/tty` and contends for foreground
    /// job-control signals (`SIGTTIN`/`SIGTTOU`) when invoked from an attached
    /// terminal, stalling before it answers the piped stdin/stdout prompt.
    #[cfg(unix)]
    fn detach_controlling_tty(command: &mut tokio::process::Command) {
        // SAFETY: `libc::setsid` is POSIX async-signal-safe and runs in the
        // freshly forked child process (never a process group leader) before
        // `exec`.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    /// Spawn the generated adapter in a real interactive shell and return the
    /// child, its stdin, and a line reader over stdout.
    #[cfg(unix)]
    async fn spawn_adapter_shell(
        shell_path: &str,
        adapter: &ShellAdapter,
        home: &Path,
    ) -> (
        tokio::process::Child,
        tokio::process::ChildStdin,
        tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    ) {
        use std::process::Stdio;
        use tokio::io::{AsyncBufReadExt, BufReader};

        // not-tmux: this test launches the user's shell to exercise the
        // Session adapter; it never invokes tmux.
        let mut command = tokio::process::Command::new(shell_path);
        if adapter.command.is_empty() {
            command.arg("-i");
        } else {
            command.args(&adapter.command[1..]);
        }
        command
            .env_clear()
            .env("HOME", home)
            .env(
                "PATH",
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
            )
            .env("SHELL", shell_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (key, value) in &adapter.env {
            command.env(key, value);
        }
        // The test's user config lives in `home`; a ZDOTDIR inherited from the
        // developer's own shell must not redirect it.
        command.env("NESSION_RUNTIME_USER_ZDOTDIR", home);
        detach_controlling_tty(&mut command);
        let mut child = command.spawn().expect("the shell starts");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        (child, stdin, BufReader::new(stdout).lines())
    }

    #[cfg(unix)]
    async fn write_and_wait(
        stdin: &mut tokio::process::ChildStdin,
        lines: &mut tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
        command: &str,
        marker: &str,
    ) -> String {
        use tokio::io::AsyncWriteExt;
        stdin
            .write_all(format!("{command}\n").as_bytes())
            .await
            .expect("writing to the shell");
        loop {
            let line = tokio::time::timeout(std::time::Duration::from_secs(10), lines.next_line())
                .await
                .expect("the shell answers a prompt")
                .expect("the shell stdout is readable")
                .expect("the shell is still running");
            if line.contains(marker) {
                return line;
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_bash_adapter_converges_at_the_next_prompt_and_preserves_user_config() {
        let shell = "/bin/bash";
        assert!(
            std::path::Path::new(shell).exists(),
            "bash is required for this test"
        );
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".bash_profile"), "export NESSION_USER_VAR=kept\n").unwrap();

        let mgr = EnvManager::new(dir.path().join("state"));
        let adapter = mgr
            .install_shell_adapter("nession-shell-sess", Some(shell))
            .await;
        assert!(adapter.supported, "{:?}", adapter.reason);
        let session_dir = mgr.session_dir("nession-shell-sess");
        mgr.write_runtime_files(
            &session_dir,
            1,
            &EffectiveOverlay {
                vars: vec![("NESSION_TEST".to_string(), "one".to_string())],
                warnings: Vec::new(),
                origins: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();

        let (mut child, mut stdin, mut lines) = spawn_adapter_shell(shell, &adapter, &home).await;
        let line = write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"USER:$NESSION_USER_VAR VAL1:$NESSION_TEST\"",
            "USER:",
        )
        .await;
        assert!(line.contains("USER:kept"), "user config was lost: {line}");
        assert!(
            line.contains("VAL1:one"),
            "the first overlay did not apply: {line}"
        );

        // The Agent materializes a new revision while the shell is idle at its
        // prompt. Nothing is typed into the terminal; the next prompt boundary
        // is what converges.
        mgr.write_runtime_files(
            &session_dir,
            2,
            &EffectiveOverlay {
                vars: vec![("NESSION_TEST".to_string(), "two".to_string())],
                warnings: Vec::new(),
                origins: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();
        // Writing the runtime files does not wake the shell: PROMPT_COMMAND
        // applies revision 2 only when the next prompt is drawn. Send a
        // marker command and wait for it, so the following command runs
        // after that prompt. Without this handshake the second echo could
        // execute at the prompt that still carries revision 1, which made
        // the assertion load-sensitive instead of wrong.
        let marker = write_and_wait(&mut stdin, &mut lines, "echo \"SYNC2\"", "SYNC2").await;
        assert!(marker.contains("SYNC2"), "{marker}");
        let line = write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"VAL2:$NESSION_TEST\"",
            "VAL2:",
        )
        .await;
        assert!(
            line.contains("VAL2:two"),
            "the new revision did not converge: {line}"
        );

        let marker = tokio::fs::read_to_string(session_dir.join(SHELL_REVISION_FILE))
            .await
            .unwrap();
        assert_eq!(
            marker.trim(),
            "2",
            "the shell reported the revision it applied"
        );

        drop(stdin);
        let _ = child.wait().await;
    }

    /// A child started before the binding changes keeps the environment it was
    /// born with. The shell converges at its next prompt; processes already
    /// running are not rewritten.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_surviving_legacy_bash_adapter_converges_after_runtime_rename() {
        let shell = "/bin/bash";
        assert!(std::path::Path::new(shell).exists(), "bash is required");
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mgr = EnvManager::new(dir.path().join("state"));
        let mut adapter = mgr.install_shell_adapter("legacy-bash", Some(shell)).await;
        assert!(adapter.supported, "{:?}", adapter.reason);

        // This rcfile is the old Agent's previously installed adapter. The
        // upgraded Agent changes its *new* template, not this surviving file.
        let rcfile = std::path::PathBuf::from(&adapter.command[2]);
        let legacy_script = BASH_ADAPTER.replace("NESSION_RUNTIME_", "NESSON_");
        std::fs::write(&rcfile, legacy_script).expect("legacy rcfile");
        for (key, _) in &mut adapter.env {
            *key = key.replace("NESSION_RUNTIME_", "NESSON_");
        }

        let session_dir = mgr.session_dir("legacy-bash");
        mgr.write_runtime_files(
            &session_dir,
            1,
            &EffectiveOverlay {
                vars: vec![("NESSION_TEST".to_string(), "one".to_string())],
                warnings: Vec::new(),
                origins: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();
        let (mut child, mut stdin, mut lines) = spawn_adapter_shell(shell, &adapter, &home).await;
        let first = write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"LEGACY1:$NESSION_TEST\"",
            "LEGACY1:",
        )
        .await;
        assert!(first.contains("LEGACY1:one"), "{first}");

        mgr.write_runtime_files(
            &session_dir,
            2,
            &EffectiveOverlay {
                vars: vec![("NESSION_TEST".to_string(), "two".to_string())],
                warnings: Vec::new(),
                origins: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();
        let _ = write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"LEGACY_SYNC\"",
            "LEGACY_SYNC",
        )
        .await;
        let second = write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"LEGACY2:$NESSION_TEST\"",
            "LEGACY2:",
        )
        .await;
        assert!(second.contains("LEGACY2:two"), "{second}");
        assert_eq!(
            tokio::fs::read_to_string(session_dir.join(SHELL_REVISION_FILE))
                .await
                .unwrap()
                .trim(),
            "2"
        );
        drop(stdin);
        let _ = child.wait().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_running_child_keeps_its_environment_when_the_binding_changes() {
        let shell = "/bin/bash";
        assert!(
            std::path::Path::new(shell).exists(),
            "bash is required for this test"
        );
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();

        let mgr = EnvManager::new(dir.path().join("state"));
        let adapter = mgr
            .install_shell_adapter("nession-child-sess", Some(shell))
            .await;
        assert!(adapter.supported, "{:?}", adapter.reason);
        let session_dir = mgr.session_dir("nession-child-sess");
        mgr.write_runtime_files(
            &session_dir,
            1,
            &EffectiveOverlay {
                vars: vec![("NESSION_TEST".to_string(), "one".to_string())],
                warnings: Vec::new(),
                origins: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();

        let (mut child, mut stdin, mut lines) = spawn_adapter_shell(shell, &adapter, &home).await;

        // The child inherits `one` at fork. It reports the value it was born
        // with after the binding has been replaced in the shell.
        let line = write_and_wait(
            &mut stdin,
            &mut lines,
            "(sleep 2; echo \"CHILD:$NESSION_TEST\") & echo \"CHILD-STARTED\"",
            "CHILD-STARTED",
        )
        .await;
        assert!(line.contains("CHILD-STARTED"), "{line}");

        mgr.write_runtime_files(
            &session_dir,
            2,
            &EffectiveOverlay {
                vars: vec![("NESSION_TEST".to_string(), "two".to_string())],
                warnings: Vec::new(),
                origins: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();
        // Writing the runtime files does not wake the shell: PROMPT_COMMAND
        // applies revision 2 only when the next prompt is drawn. Send a
        // marker command and wait for it, so the following command runs
        // after that prompt. Without this handshake the second echo could
        // execute at the prompt that still carries revision 1, which made
        // the assertion load-sensitive instead of wrong.
        let marker = write_and_wait(&mut stdin, &mut lines, "echo \"SYNC2\"", "SYNC2").await;
        assert!(marker.contains("SYNC2"), "{marker}");
        let line = write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"VAL2:$NESSION_TEST\"",
            "VAL2:",
        )
        .await;
        assert!(
            line.contains("VAL2:two"),
            "the interactive shell did not converge: {line}"
        );

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "the running child never reported its inherited environment"
            );
            let line = tokio::time::timeout(remaining, lines.next_line())
                .await
                .expect("the child reports within the deadline")
                .expect("the shell stdout is readable")
                .expect("the shell is still running");
            if let Some(value) = line.split("CHILD:").nth(1) {
                assert!(
                    value.contains("one"),
                    "a running child's environment was rewritten: {line}"
                );
                break;
            }
        }

        drop(stdin);
        let _ = child.wait().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_zsh_adapter_converges_at_the_next_prompt_and_preserves_user_config() {
        // The zsh adapter is exercised where zsh exists. The Linux Rust runner
        // does not ship it; the macOS developer host does, and the same test is
        // part of the normal suite there. The skip is stated rather than silent
        // so a green Linux run is not read as zsh proof.
        let shell = ["/bin/zsh", "/usr/bin/zsh"]
            .into_iter()
            .find(|path| std::path::Path::new(path).exists());
        let Some(shell) = shell else {
            eprintln!("zsh not available on this host; skipping the zsh adapter test");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".zshrc"), "export NESSION_USER_VAR=kept\n").unwrap();

        let mgr = EnvManager::new(dir.path().join("state"));
        let adapter = mgr
            .install_shell_adapter("nession-zsh-sess", Some(shell))
            .await;
        assert!(adapter.supported, "{:?}", adapter.reason);
        let session_dir = mgr.session_dir("nession-zsh-sess");
        mgr.write_runtime_files(
            &session_dir,
            1,
            &EffectiveOverlay {
                vars: vec![("NESSION_TEST".to_string(), "one".to_string())],
                warnings: Vec::new(),
                origins: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();

        let (mut child, mut stdin, mut lines) = spawn_adapter_shell(shell, &adapter, &home).await;
        let line = write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"USER:$NESSION_USER_VAR VAL1:$NESSION_TEST\"",
            "USER:",
        )
        .await;
        assert!(line.contains("USER:kept"), "user config was lost: {line}");
        assert!(
            line.contains("VAL1:one"),
            "the first overlay did not apply: {line}"
        );

        mgr.write_runtime_files(
            &session_dir,
            2,
            &EffectiveOverlay {
                vars: vec![("NESSION_TEST".to_string(), "two".to_string())],
                warnings: Vec::new(),
                origins: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();
        // Writing the runtime files does not wake the shell: PROMPT_COMMAND
        // applies revision 2 only when the next prompt is drawn. Send a
        // marker command and wait for it, so the following command runs
        // after that prompt. Without this handshake the second echo could
        // execute at the prompt that still carries revision 1, which made
        // the assertion load-sensitive instead of wrong.
        let marker = write_and_wait(&mut stdin, &mut lines, "echo \"SYNC2\"", "SYNC2").await;
        assert!(marker.contains("SYNC2"), "{marker}");
        let line = write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"VAL2:$NESSION_TEST\"",
            "VAL2:",
        )
        .await;
        assert!(
            line.contains("VAL2:two"),
            "the new revision did not converge: {line}"
        );

        let marker = tokio::fs::read_to_string(session_dir.join(SHELL_REVISION_FILE))
            .await
            .unwrap();
        assert_eq!(
            marker.trim(),
            "2",
            "the shell reported the revision it applied"
        );

        drop(stdin);
        let _ = child.wait().await;
    }

    /// #2781 SC-03: a pending restoration is Session-local. A required restore
    /// failing in one Session must not disturb another Session's durable
    /// baseline, status, or simulated tmux environment.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_pending_restore_in_one_session_does_not_touch_another_session() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, env_dir, fail_marker) = fake_with_a_durable_environment(dir.path());
        std::fs::write(env_dir.join("MODE"), "default").unwrap();
        std::fs::write(env_dir.join("OTHER"), "base-other").unwrap();

        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());
        mgr.apply_binding(
            "nession-isolation-a",
            1,
            &[profile_ref("a.env")],
            &[snapshot("a.env", &[("MODE", "profile-a")])],
        )
        .await
        .expect("session A applies");
        mgr.apply_binding(
            "nession-isolation-b",
            1,
            &[profile_ref("b.env")],
            &[snapshot("b.env", &[("OTHER", "profile-b")])],
        )
        .await
        .expect("session B applies");

        // A's required restore fails; B has no mutation in flight.
        std::fs::write(&fail_marker, b"").unwrap();
        mgr.apply_binding("nession-isolation-a", 2, &[], &[])
            .await
            .expect_err("A's failed restore is an error");

        let a = mgr
            .observe("nession-isolation-a")
            .await
            .expect("A is observable");
        assert_eq!(a.status, STATUS_ERROR);
        assert!(a.managed_keys.contains(&"MODE".to_string()));

        let b = mgr
            .observe("nession-isolation-b")
            .await
            .expect("B is observable");
        assert_ne!(
            b.status, STATUS_ERROR,
            "A's failure must not become B's: {b:?}"
        );
        assert!(b.managed_keys.contains(&"OTHER".to_string()));
        assert_eq!(
            fake_environment_value(&env_dir, "OTHER").as_deref(),
            Some("profile-b")
        );

        // B still restores on its own successful path once tmux is healthy.
        std::fs::remove_file(&fail_marker).unwrap();
        mgr.apply_binding("nession-isolation-b", 2, &[], &[])
            .await
            .expect("B's clear succeeds independently");
        assert_eq!(
            fake_environment_value(&env_dir, "OTHER").as_deref(),
            Some("base-other")
        );
        let b = mgr
            .observe("nession-isolation-b")
            .await
            .expect("B is observable");
        assert!(b.managed_keys.is_empty());
    }

    // ── original zsh configuration provenance (#4605) ────────────────────────

    /// A manager whose inherited zsh selection is stated explicitly.
    ///
    /// This is the canonical producer's input. Production reads it from the
    /// Agent process environment; a parallel test must not mutate that
    /// environment, or an unrelated test's shell resolution changes.
    fn zsh_manager(
        state_dir: &Path,
        zdotdir: Option<&str>,
        user_zdotdir: Option<&str>,
    ) -> EnvManager {
        EnvManager::new(state_dir.to_path_buf()).with_inherited_shell_environment(
            InheritedShellEnvironment {
                zdotdir: zdotdir.map(str::to_string),
                user_zdotdir: user_zdotdir.map(str::to_string),
            },
        )
    }

    fn path_string(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    async fn installed_adapter(mgr: &EnvManager, session: &str) -> PathBuf {
        let adapter = mgr.install_shell_adapter(session, Some("/bin/zsh")).await;
        assert!(adapter.supported, "{:?}", adapter.reason);
        mgr.session_dir(session).join("shell").join("zsh")
    }

    #[tokio::test]
    async fn zsh_origin_preserves_an_absolute_custom_zdotdir() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("custom-zsh");
        std::fs::create_dir_all(&custom).unwrap();
        let custom = path_string(&custom);

        let mgr = zsh_manager(&dir.path().join("state"), Some(&custom), None);
        let configuration = mgr.resolve_zsh_user_configuration().await;

        assert_eq!(configuration.directory.as_deref(), Some(custom.as_str()));
        assert!(configuration.degraded_reason.is_none());
    }

    #[tokio::test]
    async fn zsh_origin_never_copies_another_sessions_adapter() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let a = zsh_manager(&state, None, None);
        let a_adapter = installed_adapter(&a, "Test").await;
        let a_adapter = path_string(&a_adapter);

        // The reported launch environment: the Agent inherited Session A's
        // generated adapter as ZDOTDIR and the same path as its user marker.
        let b = zsh_manager(&state, Some(&a_adapter), Some(&a_adapter));
        let configuration = b.resolve_zsh_user_configuration().await;

        assert!(
            configuration.directory.is_none(),
            "another Session's adapter must never become the user baseline"
        );
        assert!(
            configuration.degraded_reason.is_some(),
            "the unverifiable original must be reported, not guessed"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn zsh_origin_rejects_a_symlink_alias_to_a_managed_adapter() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let a = zsh_manager(&state, None, None);
        let a_adapter = installed_adapter(&a, "Test").await;
        let alias = dir.path().join("alias-zsh");
        std::os::unix::fs::symlink(&a_adapter, &alias).unwrap();

        let b = zsh_manager(&state, Some(&path_string(&alias)), None);
        let configuration = b.resolve_zsh_user_configuration().await;

        assert!(
            configuration.directory.is_none(),
            "a symlink alias must not launder a managed adapter into user configuration"
        );
    }

    #[tokio::test]
    async fn zsh_origin_recovers_a_validated_inherited_marker() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let original = dir.path().join("original-zsh");
        std::fs::create_dir_all(&original).unwrap();
        let original = path_string(&original);
        let a = zsh_manager(&state, None, None);
        let a_adapter = installed_adapter(&a, "Test").await;
        let a_adapter = path_string(&a_adapter);

        // The parent shell's marker names the authentic custom directory: it
        // is absolute and not a managed adapter, so it is recoverable.
        let b = zsh_manager(&state, Some(&a_adapter), Some(&original));
        let configuration = b.resolve_zsh_user_configuration().await;

        assert_eq!(
            configuration.directory.as_deref(),
            Some(original.as_str()),
            "a validated marker is the original user directory"
        );
    }

    #[tokio::test]
    async fn zsh_origin_recovers_the_parent_sessions_recorded_origin() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let original = dir.path().join("original-zsh");
        std::fs::create_dir_all(&original).unwrap();
        let original_string = path_string(&original);

        let a = zsh_manager(&state, Some(&original_string), None);
        let adapter = a.install_shell_adapter("Test", Some("/bin/zsh")).await;
        assert!(adapter.supported, "{:?}", adapter.reason);
        assert_eq!(
            adapter.user_zdotdir.as_deref(),
            Some(original_string.as_str())
        );
        a.record_created_binding(
            "Test",
            1,
            &[],
            &EffectiveOverlay::default(),
            BTreeMap::new(),
            &adapter,
        )
        .await
        .expect("the created binding records the validated origin");
        let a_adapter = path_string(&a.session_dir("Test").join("shell").join("zsh"));

        let b = zsh_manager(&state, Some(&a_adapter), Some(&a_adapter));
        let configuration = b.resolve_zsh_user_configuration().await;

        assert_eq!(
            configuration.directory.as_deref(),
            Some(original_string.as_str()),
            "the parent Session's durable origin must be recovered and revalidated"
        );
    }

    #[tokio::test]
    async fn zsh_origin_rejects_a_marker_that_names_a_managed_adapter() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let a = zsh_manager(&state, None, None);
        let a_adapter = path_string(&installed_adapter(&a, "Test").await);

        let b = zsh_manager(&state, Some(&a_adapter), Some(&a_adapter));
        let configuration = b.resolve_zsh_user_configuration().await;

        assert!(configuration.directory.is_none());
        assert!(configuration.degraded_reason.is_some());
    }

    #[tokio::test]
    async fn zsh_origin_rejects_a_relative_zdotdir() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = zsh_manager(&dir.path().join("state"), Some("relative/zsh"), None);
        let configuration = mgr.resolve_zsh_user_configuration().await;

        assert!(
            configuration.directory.is_none(),
            "a relative ZDOTDIR cannot select a stable user configuration"
        );
        assert!(configuration.degraded_reason.is_some());
    }

    #[tokio::test]
    async fn zsh_adapter_does_not_copy_a_managed_zdotdir_as_user_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let a = zsh_manager(&state, None, None);
        let a_adapter = path_string(&installed_adapter(&a, "Test").await);

        let b = zsh_manager(&state, Some(&a_adapter), Some(&a_adapter));
        let adapter = b.install_shell_adapter("bbc-spec", Some("/bin/zsh")).await;

        assert!(adapter.supported, "{:?}", adapter.reason);
        assert!(
            adapter.user_zdotdir.is_none(),
            "an unrelated Session's adapter must not be stored as the user baseline"
        );
        assert!(!adapter.env.iter().any(|(key, _)| key == USER_ZDOTDIR_VAR));
        assert!(
            adapter.warning.is_some(),
            "the degraded original must be reported to the caller"
        );
    }

    #[tokio::test]
    async fn zsh_adapter_preserves_a_valid_custom_zdotdir() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("custom-zsh");
        std::fs::create_dir_all(&custom).unwrap();
        let custom = path_string(&custom);

        let mgr = zsh_manager(&dir.path().join("state"), Some(&custom), None);
        let adapter = mgr.install_shell_adapter("sess", Some("/bin/zsh")).await;

        assert_eq!(adapter.user_zdotdir.as_deref(), Some(custom.as_str()));
        assert!(adapter
            .env
            .iter()
            .any(|(key, value)| key == USER_ZDOTDIR_VAR && value == &custom));
        assert!(adapter.warning.is_none());
    }

    #[tokio::test]
    async fn inherited_environment_drops_only_managed_shell_controls() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let a = zsh_manager(&state, None, None);
        let a_adapter = path_string(&installed_adapter(&a, "Test").await);

        let b = zsh_manager(&state, None, None);
        let mut inherited = vec![
            ("ZDOTDIR".to_string(), a_adapter.clone()),
            (USER_ZDOTDIR_VAR.to_string(), a_adapter.clone()),
            (LEGACY_USER_ZDOTDIR_VAR.to_string(), a_adapter),
            ("NESSION_MCP_TOKEN".to_string(), "fixture-token".to_string()),
            (
                "NESSION_RUNTIME_ENV_REVISION".to_string(),
                "/runtime".to_string(),
            ),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ];
        assert!(
            b.sanitize_inherited_environment(&mut inherited),
            "the managed ZDOTDIR removal is reported for the create path"
        );

        assert!(
            !inherited.iter().any(|(key, _)| key == "ZDOTDIR"),
            "a parent Session's adapter path must not travel into a new Session"
        );
        assert!(!inherited.iter().any(|(key, _)| key == USER_ZDOTDIR_VAR));
        assert!(!inherited
            .iter()
            .any(|(key, _)| key == LEGACY_USER_ZDOTDIR_VAR));
        assert!(inherited.iter().any(|(key, _)| key == "NESSION_MCP_TOKEN"));
        assert!(inherited.iter().any(|(key, _)| key == "PATH"));
        assert!(
            inherited
                .iter()
                .any(|(key, _)| key == "NESSION_RUNTIME_ENV_REVISION"),
            "the prefix policy owns other runtime keys; this boundary only strips shell controls"
        );

        // A legitimate explicit custom ZDOTDIR is part of the Host baseline.
        let mut custom = vec![("ZDOTDIR".to_string(), "/opt/custom-zsh".to_string())];
        assert!(!b.sanitize_inherited_environment(&mut custom));
        assert_eq!(
            custom,
            vec![("ZDOTDIR".to_string(), "/opt/custom-zsh".to_string())]
        );
    }

    // ── the generated wrappers, in real zsh processes (#4605 SC-02) ──────────

    #[cfg(unix)]
    fn zsh_binary() -> Option<&'static str> {
        ["/bin/zsh", "/usr/bin/zsh"]
            .into_iter()
            .find(|path| Path::new(path).exists())
    }

    /// A disposable HOME whose startup files record each phase they run in.
    #[cfg(unix)]
    struct ShellFixture {
        home: PathBuf,
        counts: PathBuf,
        hooks: PathBuf,
        stderr: PathBuf,
    }

    #[cfg(unix)]
    fn shell_fixture(dir: &Path) -> ShellFixture {
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let counts = dir.join("startup-counts");
        let hooks = dir.join("precmd-hooks");
        std::fs::write(
            home.join(".zshenv"),
            format!(
                "printf 'zshenv\\n' >> '{}'\nexport NESSION_USER_VAR=kept\n",
                counts.display()
            ),
        )
        .unwrap();
        for (name, phase) in [(".zprofile", "zprofile"), (".zlogin", "zlogin")] {
            std::fs::write(
                home.join(name),
                format!("printf '{phase}\\n' >> '{}'\n", counts.display()),
            )
            .unwrap();
        }
        std::fs::write(
            home.join(".zshrc"),
            format!(
                "printf 'zshrc\\n' >> '{}'\n\
                 __user_precmd() {{ printf 'precmd\\n' >> '{}'; }}\n\
                 autoload -Uz add-zsh-hook\n\
                 add-zsh-hook precmd __user_precmd\n",
                counts.display(),
                hooks.display()
            ),
        )
        .unwrap();
        ShellFixture {
            home,
            counts,
            hooks,
            stderr: dir.join("shell-stderr"),
        }
    }

    #[cfg(unix)]
    fn startup_phases(fixture: &ShellFixture) -> Vec<String> {
        std::fs::read_to_string(&fixture.counts)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[cfg(unix)]
    fn phase_count(fixture: &ShellFixture, phase: &str) -> usize {
        startup_phases(fixture)
            .iter()
            .filter(|line| *line == phase)
            .count()
    }

    #[cfg(unix)]
    fn shell_stderr(fixture: &ShellFixture) -> String {
        std::fs::read_to_string(&fixture.stderr).unwrap_or_default()
    }

    #[cfg(unix)]
    fn assert_no_recursion(fixture: &ShellFixture) {
        let stderr = shell_stderr(fixture);
        assert!(
            !stderr.contains("recursion") && !stderr.contains("job table full"),
            "the generated adapter recursed: {stderr}"
        );
    }

    /// End a spawned zsh session and prove every generated wrapper, including
    /// the logout phase, parsed and the login shell exited successfully.
    #[cfg(unix)]
    async fn finish_zsh_session(
        mut child: tokio::process::Child,
        stdin: tokio::process::ChildStdin,
        fixture: &ShellFixture,
    ) {
        drop(stdin);
        let status = child.wait().await.expect("the shell exits");
        assert!(status.success(), "the login shell exited with {status}");
        let stderr = shell_stderr(fixture);
        assert!(
            !stderr.contains("parse error")
                && !stderr.contains("syntax error")
                && !stderr.contains("recursion")
                && !stderr.contains("job table full"),
            "a generated wrapper failed: {stderr}"
        );
    }

    #[cfg(unix)]
    async fn spawn_zsh_session(
        shell: &str,
        adapter: &ShellAdapter,
        fixture: &ShellFixture,
        injected_marker: Option<&str>,
    ) -> (
        tokio::process::Child,
        tokio::process::ChildStdin,
        tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    ) {
        use std::process::Stdio;
        use tokio::io::{AsyncBufReadExt, BufReader};

        let stderr = std::fs::File::create(&fixture.stderr).unwrap();
        // not-tmux: this test launches a real zsh to exercise the generated
        // Session adapter; it never invokes tmux.
        let mut command = tokio::process::Command::new(shell);
        command
            .args(["-l", "-i"])
            .env_clear()
            .env("HOME", &fixture.home)
            .env(
                "PATH",
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
            )
            .env("SHELL", shell)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr));
        for (key, value) in &adapter.env {
            command.env(key, value);
        }
        if let Some(marker) = injected_marker {
            command.env(USER_ZDOTDIR_VAR, marker);
        }
        detach_controlling_tty(&mut command);
        let mut child = command.spawn().expect("the shell starts");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        (child, stdin, BufReader::new(stdout).lines())
    }

    /// Session B created from a contaminated launch environment starts within
    /// the bounded wait, never sources A's adapter, runs each legitimate phase
    /// once, and keeps user hooks and ENV revision convergence.
    #[cfg(unix)]
    #[tokio::test]
    async fn zsh_contamination_across_sessions_never_recurses() {
        let Some(shell) = zsh_binary() else {
            eprintln!("zsh not available on this host; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let fixture = shell_fixture(dir.path());

        // Session A's generated adapter is what the Agent inherited as
        // ZDOTDIR after it was launched from Session A.
        let a = zsh_manager(&state, None, None);
        let a_adapter = path_string(&installed_adapter(&a, "Test").await);

        // Session B is created from that contaminated launch environment.
        let b = zsh_manager(&state, Some(&a_adapter), Some(&a_adapter));
        let adapter = b.install_shell_adapter("bbc-spec", Some(shell)).await;
        assert!(adapter.supported, "{:?}", adapter.reason);
        let session_dir = b.session_dir("bbc-spec");
        b.write_runtime_files(
            &session_dir,
            1,
            &EffectiveOverlay {
                vars: vec![("NESSION_TEST".to_string(), "one".to_string())],
                warnings: Vec::new(),
                origins: BTreeMap::new(),
            },
            &[],
        )
        .await
        .unwrap();

        let (child, mut stdin, mut lines) =
            spawn_zsh_session(shell, &adapter, &fixture, None).await;
        let line = write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"READY:$NESSION_USER_VAR ENV:$NESSION_TEST\"",
            "READY:kept",
        )
        .await;
        assert!(line.contains("ENV:one"), "revision sync was lost: {line}");

        assert_eq!(
            phase_count(&fixture, "zshenv"),
            1,
            "{:?}",
            startup_phases(&fixture)
        );
        assert_eq!(phase_count(&fixture, "zprofile"), 1);
        assert_eq!(phase_count(&fixture, "zshrc"), 1);
        assert_eq!(phase_count(&fixture, "zlogin"), 1);
        assert_no_recursion(&fixture);
        assert!(
            std::fs::read_to_string(&fixture.hooks)
                .unwrap_or_default()
                .contains("precmd"),
            "the user precmd hook must survive the generated wrapper"
        );

        finish_zsh_session(child, stdin, &fixture).await;
    }

    /// A corrupted marker injected directly into the Session environment is
    /// refused by the generated wrapper; the user's own configuration still
    /// loads exactly once.
    #[cfg(unix)]
    #[tokio::test]
    async fn zsh_contamination_injected_marker_is_refused() {
        let Some(shell) = zsh_binary() else {
            eprintln!("zsh not available on this host; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let fixture = shell_fixture(dir.path());
        let a = zsh_manager(&state, None, None);
        let a_adapter = path_string(&installed_adapter(&a, "Test").await);
        let b = zsh_manager(&state, None, None);
        let adapter = b.install_shell_adapter("bbc-spec", Some(shell)).await;
        assert!(adapter.supported, "{:?}", adapter.reason);

        let (child, mut stdin, mut lines) =
            spawn_zsh_session(shell, &adapter, &fixture, Some(&a_adapter)).await;
        write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"READY:$NESSION_USER_VAR\"",
            "READY:kept",
        )
        .await;

        assert_eq!(
            phase_count(&fixture, "zshenv"),
            1,
            "{:?}",
            startup_phases(&fixture)
        );
        assert_eq!(phase_count(&fixture, "zshrc"), 1);
        assert_no_recursion(&fixture);
        let stderr = shell_stderr(&fixture);
        let notice = stderr
            .lines()
            .find(|line| line.contains("refusing a Nession-managed zsh adapter"))
            .unwrap_or_else(|| panic!("the refusal must be reported: {stderr}"));
        assert!(
            !notice.contains(&a_adapter),
            "the diagnostic must not print environment values: {notice}"
        );

        finish_zsh_session(child, stdin, &fixture).await;
    }

    /// A marker whose target no longer exists is a stale path, not user
    /// configuration: the wrapper falls back to the Session HOME and reports
    /// the degradation once.
    #[cfg(unix)]
    #[tokio::test]
    async fn zsh_contamination_missing_marker_falls_back_to_home() {
        let Some(shell) = zsh_binary() else {
            eprintln!("zsh not available on this host; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let fixture = shell_fixture(dir.path());
        let b = zsh_manager(&state, None, None);
        let adapter = b.install_shell_adapter("bbc-spec", Some(shell)).await;
        assert!(adapter.supported, "{:?}", adapter.reason);
        let missing = path_string(&dir.path().join("removed-adapter").join("shell").join("zsh"));

        let (child, mut stdin, mut lines) =
            spawn_zsh_session(shell, &adapter, &fixture, Some(&missing)).await;
        write_and_wait(
            &mut stdin,
            &mut lines,
            "echo \"READY:$NESSION_USER_VAR\"",
            "READY:kept",
        )
        .await;
        assert_eq!(
            phase_count(&fixture, "zshenv"),
            1,
            "{:?}",
            startup_phases(&fixture)
        );
        assert_eq!(phase_count(&fixture, "zshrc"), 1);
        assert_no_recursion(&fixture);
        let stderr = shell_stderr(&fixture);
        assert!(
            stderr.contains("configured zsh user directory is missing"),
            "the fallback is reported: {stderr}"
        );

        finish_zsh_session(child, stdin, &fixture).await;
    }

    /// A nested shell is a new process: it initializes its own `.zshenv` once
    /// and does not run interactive-only phases.
    #[cfg(unix)]
    #[tokio::test]
    async fn zsh_contamination_nested_shell_initializes_once() {
        let Some(shell) = zsh_binary() else {
            eprintln!("zsh not available on this host; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let fixture = shell_fixture(dir.path());
        let b = zsh_manager(&state, None, None);
        let adapter = b.install_shell_adapter("bbc-spec", Some(shell)).await;
        assert!(adapter.supported, "{:?}", adapter.reason);

        let (child, mut stdin, mut lines) =
            spawn_zsh_session(shell, &adapter, &fixture, None).await;
        write_and_wait(&mut stdin, &mut lines, "echo \"READY\"", "READY").await;
        let zshenv_before = phase_count(&fixture, "zshenv");
        let zshrc_before = phase_count(&fixture, "zshrc");

        let line = write_and_wait(
            &mut stdin,
            &mut lines,
            "zsh -c 'echo \"NESTED:$NESSION_USER_VAR\"'",
            "NESTED:kept",
        )
        .await;
        assert!(line.contains("NESTED:kept"), "{line}");
        assert_eq!(
            phase_count(&fixture, "zshenv"),
            zshenv_before + 1,
            "the nested shell initializes its own .zshenv exactly once"
        );
        assert_eq!(
            phase_count(&fixture, "zshrc"),
            zshrc_before,
            "a non-interactive nested shell must not run .zshrc"
        );
        assert_no_recursion(&fixture);

        finish_zsh_session(child, stdin, &fixture).await;
    }

    // ── real tmux Sessions A and B (#4605 SC-03) ─────────────────────────────

    /// The pre-fix generated `.zshenv`: it trusted the inherited user marker
    /// and would source another Session's adapter recursively. Used to build a
    /// realistic legacy repair fixture.
    #[cfg(unix)]
    const OLD_ZSH_ZSHENV: &str = r#"# Nession Session-local zsh adapter (#170 Phase B).
__nession_session_zdotdir="${ZDOTDIR:-$HOME}"
__nession_user_zdotdir="${NESSION_RUNTIME_USER_ZDOTDIR:-$HOME}"
if [ -r "${__nession_user_zdotdir}/.zshenv" ]; then
  . "${__nession_user_zdotdir}/.zshenv"
fi
ZDOTDIR="$__nession_session_zdotdir"
export ZDOTDIR
"#;

    #[cfg(unix)]
    async fn tmux_available() -> bool {
        crate::tmux::cmd::global()
            .tokio()
            .arg("-V")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.success())
    }

    #[cfg(unix)]
    async fn create_real_session(
        mgr: &EnvManager,
        name: &str,
        adapter: &ShellAdapter,
        home: &Path,
        shell: &str,
    ) {
        let mut env = adapter.env.clone();
        env.push(("HOME".to_string(), path_string(home)));
        env.push((
            "PATH".to_string(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
        ));
        env.push(("SHELL".to_string(), shell.to_string()));
        let command = if adapter.command.is_empty() {
            vec![shell.to_string(), "-l".to_string(), "-i".to_string()]
        } else {
            adapter.command.clone()
        };
        mgr.tmux()
            .ops()
            .new_session(&nession_tmux::ops::NewSession {
                name: name.to_string(),
                working_dir: "/tmp".to_string(),
                width: 80,
                height: 24,
                env,
                command,
            })
            .await
            .expect("tmux creates the fixture Session");
    }

    #[cfg(unix)]
    async fn wait_for_pane_text(mgr: &EnvManager, session: &str, marker: &str) -> String {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut last_text = String::new();
        loop {
            if let Ok(Some((captured, _, _))) =
                crate::tmux::util::capture_scrollback(mgr.tmux(), session, 400).await
            {
                last_text = String::from_utf8_lossy(&captured).into_owned();
                if last_text.contains(marker) {
                    return last_text;
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the pane never showed {marker}: {last_text}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    #[cfg(unix)]
    async fn tmux_environment(mgr: &EnvManager, session: &str) -> BTreeMap<String, String> {
        mgr.tmux()
            .ops()
            .environment(session)
            .await
            .expect("tmux answers the Session environment")
            .into_iter()
            .collect()
    }

    #[cfg(unix)]
    fn tmux_global_environment() -> String {
        let output = crate::tmux::cmd::global()
            .std()
            .args(["show-environment", "-g"])
            .output()
            .expect("tmux answers the global environment");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[cfg(unix)]
    fn fixture_home(dir: &Path) -> PathBuf {
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".zshrc"), "export NESSION_USER_VAR=kept\n").unwrap();
        home
    }

    /// A Session created from a contaminated launch environment receives its
    /// own adapter as ZDOTDIR, never A's adapter as its user baseline.
    #[cfg(unix)]
    #[tokio::test]
    async fn zsh_session_isolation_creation_from_contaminated_provenance_uses_the_own_adapter() {
        let Some(shell) = zsh_binary() else {
            eprintln!("zsh not available on this host; skipping");
            return;
        };
        if !tmux_available().await {
            eprintln!("tmux not available, skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let home = fixture_home(dir.path());

        // The Agent was launched from Session A, so it inherited A's adapter.
        let a = zsh_manager(&state, None, None);
        let a_adapter = path_string(&installed_adapter(&a, "Test").await);

        // Session B is composed from that contaminated environment through
        // the canonical producer.
        let b = zsh_manager(&state, Some(&a_adapter), Some(&a_adapter));
        let adapter_b = b.install_shell_adapter("bbc-spec", Some(shell)).await;
        assert!(adapter_b.supported, "{:?}", adapter_b.reason);
        assert!(
            adapter_b.warning.is_some(),
            "the degraded original is reported"
        );

        let session = TestSession::new("4605-create");
        create_real_session(&b, session.name(), &adapter_b, &home, shell).await;

        let env = tmux_environment(&b, session.name()).await;
        let own_adapter = path_string(&b.session_dir("bbc-spec").join("shell").join("zsh"));
        assert_eq!(
            env.get("ZDOTDIR").map(String::as_str),
            Some(own_adapter.as_str()),
            "the Session must select its own generated adapter"
        );
        assert!(
            !env.contains_key(USER_ZDOTDIR_VAR),
            "another Session's adapter must never be materialized as the user baseline"
        );

        b.tmux()
            .ops()
            .send_keys(session.name(), "echo \"B:$NESSION_USER_VAR\"")
            .await
            .expect("the test can ask the shell");
        let text = wait_for_pane_text(&b, session.name(), "B:kept").await;
        assert!(
            !text.contains("recursion") && !text.contains("job table full"),
            "the Session shell recursed: {text}"
        );
        assert!(
            a.session_dir("Test")
                .join("shell")
                .join("zsh")
                .join(ZSH_ADAPTER_MARKER_FILE)
                .is_file(),
            "creating B must not modify A's adapter"
        );
    }

    /// Repairing a contaminated Session rewrites its generated adapter and
    /// owned tmux shell controls, leaves Session A, the global environment,
    /// identities and live panes intact, and is idempotent.
    #[cfg(unix)]
    #[tokio::test]
    async fn zsh_session_isolation_repair_preserves_other_sessions_and_is_idempotent() {
        let Some(shell) = zsh_binary() else {
            eprintln!("zsh not available on this host; skipping");
            return;
        };
        if !tmux_available().await {
            eprintln!("tmux not available, skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let home = fixture_home(dir.path());

        // Session A: a healthy Session whose binding must survive B's repair.
        let a = zsh_manager(&state, None, None);
        let session_a = TestSession::new("4605-a");
        let adapter_a = a.install_shell_adapter(session_a.name(), Some(shell)).await;
        assert!(adapter_a.supported, "{:?}", adapter_a.reason);
        create_real_session(&a, session_a.name(), &adapter_a, &home, shell).await;
        a.tmux()
            .ops()
            .set_option(session_a.name(), "@nession_instance_id", "fixture-a")
            .await
            .unwrap();
        let profiles_a = vec![profile_ref("a.env")];
        let snapshots_a = vec![snapshot("a.env", &[("A_ONLY", "a")])];
        let overlay_a = EnvManager::merge_snapshots(&snapshots_a).unwrap();
        a.record_created_binding(
            session_a.name(),
            5,
            &profiles_a,
            &overlay_a,
            BTreeMap::new(),
            &adapter_a,
        )
        .await
        .unwrap();
        a.apply_binding(session_a.name(), 5, &profiles_a, &snapshots_a)
            .await
            .expect("A's own binding applies");

        // Session B: created from the contaminated launch environment, then
        // damaged the way a pre-fix Agent left it.
        let a_adapter = path_string(&a.session_dir(session_a.name()).join("shell").join("zsh"));
        let b = zsh_manager(&state, Some(&a_adapter), Some(&a_adapter));
        let session_b = TestSession::new("4605-b");
        let adapter_b = b.install_shell_adapter(session_b.name(), Some(shell)).await;
        assert!(adapter_b.supported, "{:?}", adapter_b.reason);
        create_real_session(&b, session_b.name(), &adapter_b, &home, shell).await;
        b.tmux()
            .ops()
            .set_option(session_b.name(), "@nession_instance_id", "fixture-b")
            .await
            .unwrap();
        let profiles_b = vec![profile_ref("b.env")];
        let snapshots_b = vec![snapshot("b.env", &[("B_ONLY", "one")])];
        let overlay_b = EnvManager::merge_snapshots(&snapshots_b).unwrap();
        b.record_created_binding(
            session_b.name(),
            1,
            &profiles_b,
            &overlay_b,
            BTreeMap::new(),
            &adapter_b,
        )
        .await
        .unwrap();
        let b_adapter_dir = b.session_dir(session_b.name()).join("shell").join("zsh");
        std::fs::write(b_adapter_dir.join(".zshenv"), OLD_ZSH_ZSHENV).unwrap();
        std::fs::remove_file(b_adapter_dir.join(ZSH_ADAPTER_MARKER_FILE)).unwrap();
        b.tmux()
            .ops()
            .set_environment(session_b.name(), USER_ZDOTDIR_VAR, &a_adapter)
            .await
            .expect("the contaminated marker is installed");
        // The legacy marker is stale-managed here and must be removed; a
        // normal user credential on the same Session must survive.
        b.tmux()
            .ops()
            .set_environment(session_b.name(), LEGACY_USER_ZDOTDIR_VAR, &a_adapter)
            .await
            .unwrap();
        b.tmux()
            .ops()
            .set_environment(session_b.name(), "NESSION_MCP_TOKEN", "fixture-token")
            .await
            .unwrap();
        // A genuinely custom legacy marker on the other Session is legitimate
        // and must remain part of that Session's preserved environment.
        a.tmux()
            .ops()
            .set_environment(
                session_a.name(),
                LEGACY_USER_ZDOTDIR_VAR,
                "/opt/legacy-custom-zsh",
            )
            .await
            .unwrap();

        // Evidence that must not change.
        let a_dir = a.session_dir(session_a.name()).join("shell").join("zsh");
        let a_env_before = tmux_environment(&a, session_a.name()).await;
        let a_files_before = std::fs::read_to_string(a_dir.join(".zshenv")).unwrap();
        let a_state_before =
            std::fs::read_to_string(a.session_dir(session_a.name()).join(BINDING_STATE_FILE))
                .unwrap();
        let global_before = tmux_global_environment();
        let our_sessions = [session_a.name(), session_b.name()];
        let panes_before: Vec<_> = b
            .tmux()
            .ops()
            .list_panes()
            .await
            .unwrap()
            .into_iter()
            .filter(|pane| our_sessions.contains(&pane.session_name.as_str()))
            .collect();
        assert_eq!(panes_before.len(), 2, "both fixture Sessions have one pane");

        let snapshots_b2 = vec![snapshot("b.env", &[("B_ONLY", "two")])];
        let outcome = b
            .apply_binding(session_b.name(), 2, &profiles_b, &snapshots_b2)
            .await
            .expect("the repair applies");
        assert!(
            outcome
                .warnings
                .iter()
                .any(|warning| warning.contains("zsh adapter") && warning.contains("repaired")),
            "the repair outcome is reported: {:?}",
            outcome.warnings
        );

        let repaired = std::fs::read_to_string(b_adapter_dir.join(".zshenv")).unwrap();
        assert!(
            repaired.contains("__nession_is_managed_zdotdir"),
            "the legacy generated adapter is rewritten with the guarded template"
        );
        assert!(
            b_adapter_dir.join(ZSH_ADAPTER_MARKER_FILE).is_file(),
            "the repaired adapter carries the managed marker"
        );
        let b_env_after = tmux_environment(&b, session_b.name()).await;
        let b_adapter_string = path_string(&b_adapter_dir);
        assert_eq!(
            b_env_after.get("ZDOTDIR").map(String::as_str),
            Some(b_adapter_string.as_str())
        );
        assert!(
            !b_env_after.contains_key(USER_ZDOTDIR_VAR),
            "a managed marker is removed when no validated original exists"
        );
        assert!(
            !b_env_after.contains_key(LEGACY_USER_ZDOTDIR_VAR),
            "a stale managed legacy marker is repaired"
        );
        assert_eq!(
            b_env_after.get("NESSION_MCP_TOKEN").map(String::as_str),
            Some("fixture-token"),
            "an ordinary Session credential is not a shell control"
        );
        assert_eq!(b_env_after.get("B_ONLY").map(String::as_str), Some("two"));

        // Session A, its binding record, the global environment, identities
        // and every live pane remain exactly as they were.
        assert_eq!(tmux_environment(&a, session_a.name()).await, a_env_before);
        assert_eq!(
            std::fs::read_to_string(a_dir.join(".zshenv")).unwrap(),
            a_files_before
        );
        assert_eq!(
            std::fs::read_to_string(a.session_dir(session_a.name()).join(BINDING_STATE_FILE))
                .unwrap(),
            a_state_before
        );
        let a_observed = a
            .observe(session_a.name())
            .await
            .expect("A remains observable");
        assert_eq!(a_observed.applied_revision, 5);
        assert!(a_observed
            .profiles
            .iter()
            .any(|profile| profile.name == "a.env"));
        assert_eq!(tmux_global_environment(), global_before);
        assert_eq!(
            b.tmux()
                .ops()
                .show_option(session_a.name(), "@nession_instance_id")
                .await
                .unwrap()
                .as_deref(),
            Some("fixture-a")
        );
        assert_eq!(
            b.tmux()
                .ops()
                .show_option(session_b.name(), "@nession_instance_id")
                .await
                .unwrap()
                .as_deref(),
            Some("fixture-b")
        );
        let panes_after = b.tmux().ops().list_panes().await.unwrap();
        for pane in &panes_before {
            assert!(
                panes_after.iter().any(|after| after.pane_id == pane.pane_id
                    && after.session_name == pane.session_name),
                "a live pane was destroyed by the repair: {}",
                pane.pane_id
            );
        }

        // A repeated recovery writes nothing and does not report a repair.
        let snapshots_b3 = vec![snapshot("b.env", &[("B_ONLY", "three")])];
        let outcome = b
            .apply_binding(session_b.name(), 3, &profiles_b, &snapshots_b3)
            .await
            .expect("the repeated apply succeeds");
        assert!(
            !outcome
                .warnings
                .iter()
                .any(|warning| warning.contains("zsh adapter")),
            "a converged adapter must not report another repair: {:?}",
            outcome.warnings
        );

        // Clearing the whole binding still leaves the Session's own shell
        // controls intact and reports no repair.
        let cleared = b
            .apply_binding(session_b.name(), 4, &[], &[])
            .await
            .expect("clearing the binding converges");
        assert!(
            !cleared
                .warnings
                .iter()
                .any(|warning| warning.contains("zsh adapter")),
            "{:?}",
            cleared.warnings
        );
        let b_env_cleared = tmux_environment(&b, session_b.name()).await;
        assert!(!b_env_cleared.contains_key("B_ONLY"));
        assert_eq!(
            b_env_cleared.get("ZDOTDIR").map(String::as_str),
            Some(b_adapter_string.as_str())
        );

        // A new pane picks up the repaired environment and the user's own
        // configuration, without a recursion.
        let window = b
            .tmux()
            .ops()
            .new_window(&nession_tmux::ops::NewWindow {
                session_name: session_b.name().to_string(),
                name: "repaired".to_string(),
                working_dir: "/tmp".to_string(),
                env: Vec::new(),
                command: vec![shell.to_string(), "-l".to_string(), "-i".to_string()],
            })
            .await
            .expect("a new pane starts in the repaired Session");
        b.tmux()
            .ops()
            .select_window(&window.window_id)
            .await
            .unwrap();
        b.tmux()
            .ops()
            .send_keys(session_b.name(), "echo \"NEWPANE:$NESSION_USER_VAR\"")
            .await
            .unwrap();
        let text = wait_for_pane_text(&b, session_b.name(), "NEWPANE:kept").await;
        assert!(
            !text.contains("recursion") && !text.contains("job table full"),
            "the repaired Session's new pane recursed: {text}"
        );
    }

    /// An Agent restart repairs recorded adapters through the startup pass,
    /// without touching healthy Sessions or needing a binding operation.
    #[cfg(unix)]
    #[tokio::test]
    async fn zsh_session_isolation_agent_restart_repairs_recorded_adapters() {
        let Some(shell) = zsh_binary() else {
            eprintln!("zsh not available on this host; skipping");
            return;
        };
        if !tmux_available().await {
            eprintln!("tmux not available, skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let home = fixture_home(dir.path());

        let a = zsh_manager(&state, None, None);
        let session_a = TestSession::new("4605-restart-a");
        let adapter_a = a.install_shell_adapter(session_a.name(), Some(shell)).await;
        create_real_session(&a, session_a.name(), &adapter_a, &home, shell).await;
        a.record_created_binding(
            session_a.name(),
            1,
            &[],
            &EffectiveOverlay::default(),
            BTreeMap::new(),
            &adapter_a,
        )
        .await
        .unwrap();

        let b = zsh_manager(&state, None, None);
        let session_b = TestSession::new("4605-restart-b");
        let adapter_b = b.install_shell_adapter(session_b.name(), Some(shell)).await;
        create_real_session(&b, session_b.name(), &adapter_b, &home, shell).await;
        b.record_created_binding(
            session_b.name(),
            1,
            &[],
            &EffectiveOverlay::default(),
            BTreeMap::new(),
            &adapter_b,
        )
        .await
        .unwrap();
        let b_adapter_dir = b.session_dir(session_b.name()).join("shell").join("zsh");
        std::fs::write(b_adapter_dir.join(".zshenv"), OLD_ZSH_ZSHENV).unwrap();
        std::fs::remove_file(b_adapter_dir.join(ZSH_ADAPTER_MARKER_FILE)).unwrap();
        let a_adapter = path_string(&a.session_dir(session_a.name()).join("shell").join("zsh"));
        b.tmux()
            .ops()
            .set_environment(session_b.name(), USER_ZDOTDIR_VAR, &a_adapter)
            .await
            .unwrap();
        let a_files_before = std::fs::read_to_string(
            a.session_dir(session_a.name())
                .join("shell")
                .join("zsh")
                .join(".zshenv"),
        )
        .unwrap();

        // A new EnvManager is the Agent restart: it re-reads the durable
        // records and the live tmux Sessions, not this process's earlier
        // in-memory state.
        let restarted = zsh_manager(&state, None, None);
        let repaired = restarted.repair_recorded_zsh_adapters().await;
        assert_eq!(repaired, 1, "only the contaminated Session needed repair");

        let repaired_zshenv = std::fs::read_to_string(b_adapter_dir.join(".zshenv")).unwrap();
        assert!(repaired_zshenv.contains("__nession_is_managed_zdotdir"));
        assert!(b_adapter_dir.join(ZSH_ADAPTER_MARKER_FILE).is_file());
        let env = tmux_environment(&restarted, session_b.name()).await;
        assert_eq!(
            env.get("ZDOTDIR").map(String::as_str),
            Some(path_string(&b_adapter_dir).as_str())
        );
        assert!(!env.contains_key(USER_ZDOTDIR_VAR));
        assert_eq!(
            std::fs::read_to_string(
                a.session_dir(session_a.name())
                    .join("shell")
                    .join("zsh")
                    .join(".zshenv")
            )
            .unwrap(),
            a_files_before,
            "a healthy Session's adapter is not rewritten on restart"
        );

        // Idempotent: another restart has nothing to repair.
        let restarted_again = zsh_manager(&state, None, None);
        assert_eq!(restarted_again.repair_recorded_zsh_adapters().await, 0);
    }

    /// An untrusted durable record stays explicit: the repair path fails before
    /// any tmux mutation and leaves the record as found.
    #[cfg(unix)]
    #[tokio::test]
    async fn zsh_session_isolation_untrusted_record_stays_explicit() {
        let Some(shell) = zsh_binary() else {
            eprintln!("zsh not available on this host; skipping");
            return;
        };
        if !tmux_available().await {
            eprintln!("tmux not available, skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let home = fixture_home(dir.path());
        let mgr = zsh_manager(&state, None, None);
        let session = TestSession::new("4605-untrusted");
        let adapter = mgr.install_shell_adapter(session.name(), Some(shell)).await;
        create_real_session(&mgr, session.name(), &adapter, &home, shell).await;
        mgr.record_created_binding(
            session.name(),
            1,
            &[],
            &EffectiveOverlay::default(),
            BTreeMap::new(),
            &adapter,
        )
        .await
        .unwrap();
        let state_file = mgr.session_dir(session.name()).join(BINDING_STATE_FILE);
        std::fs::write(&state_file, b"{ damaged").unwrap();
        let env_before = tmux_environment(&mgr, session.name()).await;

        let error = mgr
            .apply_binding(
                session.name(),
                2,
                &[profile_ref("b.env")],
                &[snapshot("b.env", &[("B_ONLY", "x")])],
            )
            .await
            .expect_err("the damaged record fails closed");
        assert!(
            format!("{error:#}").contains("cannot parse"),
            "the error is explicit: {error:#}"
        );
        assert_eq!(
            std::fs::read(&state_file).unwrap(),
            b"{ damaged",
            "the untrusted record is preserved as found"
        );
        assert_eq!(
            tmux_environment(&mgr, session.name()).await,
            env_before,
            "no tmux mutation runs before the record is trusted"
        );
    }

    // ── effective-environment observation (#4711) ────────────────────────────

    #[cfg(unix)]
    #[tokio::test]
    async fn effective_observation_is_value_free_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, _, _) = fake_with_a_durable_environment(dir.path());
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());

        mgr.apply_binding(
            "s",
            1,
            &[profile_ref("a.env"), profile_ref("b.env")],
            &[
                snapshot(
                    "a.env",
                    &[
                        ("CAPSULE_PUBLIC", "public-a"),
                        ("CAPSULE_SECRET", "canary-a"),
                    ],
                ),
                snapshot("b.env", &[("CAPSULE_PUBLIC", "public-b"), ("MODE", "beta")]),
            ],
        )
        .await
        .expect("the binding materializes");

        let observed = mgr.observe_effective("s", false).await;
        assert!(observed.bound);
        assert_eq!(observed.applied_revision, 1);
        assert_eq!(
            observed.status, STATUS_UNSUPPORTED_SHELL,
            "a fake-created Session has no shell adapter"
        );
        assert_eq!(
            observed
                .keys
                .iter()
                .map(|key| key.key.as_str())
                .collect::<Vec<_>>(),
            vec!["CAPSULE_PUBLIC", "CAPSULE_SECRET", "MODE"],
            "only binding-managed keys, in stable order"
        );
        for key in &observed.keys {
            assert_eq!(
                key.availability,
                SessionEnvEffectiveKeyAvailability::Redacted,
                "{} must be redacted without the allowlist",
                key.key
            );
            assert_eq!(key.display_value, None);
            assert_eq!(
                key.provenance,
                SessionEnvEffectiveKeyProvenance::Profile,
                "{} has a recorded provenance",
                key.key
            );
        }
        assert_eq!(
            observed
                .keys
                .iter()
                .find(|key| key.key == "CAPSULE_PUBLIC")
                .and_then(|key| key.profile.as_ref())
                .map(|profile| profile.name.as_str()),
            Some("b.env"),
            "the later profile wins the key and its provenance"
        );
        let wire = serde_json::to_string(&observed).unwrap();
        for canary in ["public-a", "public-b", "canary-a"] {
            assert!(
                !wire.contains(canary),
                "the default observation must not carry {canary}: {wire}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn effective_observation_reveals_only_exact_allowlisted_keys() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, _, _) = fake_with_a_durable_environment(dir.path());
        let mut mgr = EnvManager::new(dir.path().join("state"))
            .with_value_allowlist(vec!["CAPSULE_PUBLIC".to_string()]);
        mgr.with_tmux(fake.dep());

        mgr.apply_binding(
            "s",
            1,
            &[profile_ref("a.env")],
            &[snapshot(
                "a.env",
                &[
                    ("CAPSULE_PUBLIC", "public"),
                    ("CAPSULE_SECRET", "canary"),
                    ("CAPSULE_PUBLIC_SUFFIX", "not-allowlisted"),
                ],
            )],
        )
        .await
        .expect("the binding materializes");

        let observed = mgr.observe_effective("s", true).await;
        let by_key = |name: &str| {
            observed
                .keys
                .iter()
                .find(|key| key.key == name)
                .unwrap_or_else(|| panic!("{name} is observed"))
        };
        assert_eq!(
            by_key("CAPSULE_PUBLIC").availability,
            SessionEnvEffectiveKeyAvailability::Available
        );
        assert_eq!(
            by_key("CAPSULE_PUBLIC").display_value.as_deref(),
            Some("public")
        );
        assert_eq!(
            by_key("CAPSULE_SECRET").availability,
            SessionEnvEffectiveKeyAvailability::Redacted
        );
        assert_eq!(by_key("CAPSULE_SECRET").display_value, None);
        assert_eq!(
            by_key("CAPSULE_PUBLIC_SUFFIX").availability,
            SessionEnvEffectiveKeyAvailability::Redacted,
            "an exact allowlist is not a prefix match"
        );
        let wire = serde_json::to_string(&observed).unwrap();
        assert!(
            !wire.contains("canary"),
            "the negative canary never reaches the wire: {wire}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn effective_observation_distinguishes_absent_and_explicitly_empty() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, _, _) = fake_with_a_durable_environment(dir.path());
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());

        mgr.apply_binding(
            "s",
            1,
            &[profile_ref("a.env")],
            &[snapshot(
                "a.env",
                &[("EMPTY_VALUE", ""), ("VANISHING", "temporary")],
            )],
        )
        .await
        .expect("the binding materializes");
        mgr.tmux()
            .ops()
            .unset_environment("s", "VANISHING")
            .await
            .expect("the fake removes the key");

        let observed = mgr.observe_effective("s", false).await;
        let by_key = |name: &str| {
            observed
                .keys
                .iter()
                .find(|key| key.key == name)
                .unwrap_or_else(|| panic!("{name} is observed"))
        };
        assert_eq!(
            by_key("EMPTY_VALUE").availability,
            SessionEnvEffectiveKeyAvailability::Empty
        );
        assert_eq!(by_key("EMPTY_VALUE").display_value, None);
        assert_eq!(
            by_key("VANISHING").availability,
            SessionEnvEffectiveKeyAvailability::Absent
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn effective_observation_is_unbound_only_when_no_record_exists() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = EnvManager::new(dir.path().join("state"));

        let unbound = mgr.observe_effective("missing", false).await;
        assert!(!unbound.bound);
        assert_eq!(unbound.status, "unbound");
        assert!(unbound.keys.is_empty());
        assert_eq!(unbound.error, None);

        // A surviving materialization artifact beside a missing record is
        // damaged state, not a first use. It must be reported as an error and
        // must not invent a binding or a key set.
        let session_dir = dir.path().join("state").join("damaged");
        std::fs::create_dir_all(&session_dir).unwrap();
        std::fs::write(session_dir.join(ENV_RUNTIME_FILE), "export X=1\n").unwrap();
        let damaged = mgr.observe_effective("damaged", false).await;
        assert!(!damaged.bound);
        assert_eq!(damaged.status, STATUS_ERROR);
        assert!(damaged.keys.is_empty());
        assert_eq!(
            damaged
                .error
                .as_deref()
                .map(|error| error.contains("could not be read")),
            Some(true),
            "the error names the unreadable durable record"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_legacy_record_without_provenance_reports_unknown_not_current_content() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, _, _) = fake_with_a_durable_environment(dir.path());
        let mut mgr = EnvManager::new(dir.path().join("state"));
        mgr.with_tmux(fake.dep());
        let session_dir = mgr.session_dir("legacy");
        std::fs::create_dir_all(&session_dir).unwrap();
        // The pre-#4711 record: baseline but no provenance map.
        let record = serde_json::json!({
            "session_name": "legacy",
            "applied_revision": 4,
            "profiles": [],
            "baseline": { "MODE": null },
            "shell": "bash",
            "adapter": true,
            "adapter_reason": null,
            "zdotdir_origin": null,
            "status": "in_sync",
            "last_error": null,
            "updated_at": 1,
        });
        std::fs::write(
            session_dir.join(BINDING_STATE_FILE),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        // The value the legacy revision actually materialized.
        mgr.tmux()
            .ops()
            .set_environment("legacy", "MODE", "legacy-value-canary")
            .await
            .expect("the fake holds the materialized value");

        let observed = mgr.observe_effective("legacy", false).await;
        assert_eq!(observed.applied_revision, 4);
        assert_eq!(observed.keys.len(), 1);
        assert_eq!(
            observed.keys[0].provenance,
            SessionEnvEffectiveKeyProvenance::Unknown,
            "absence of a recorded origin is not a guess"
        );
        assert!(observed.keys[0].profile.is_none());
        assert!(
            !serde_json::to_string(&observed)
                .unwrap()
                .contains("legacy-value-canary"),
            "the observed value is redacted by default"
        );
    }

    // ========================================================================
    // Issue #4800 Runtime & Acceptance Tests (SC-03, SC-04, SC-05, SC-06)
    // ========================================================================

    #[cfg(unix)]
    #[tokio::test]
    async fn env_baseline_sc03_lifecycle_clean_nested_parent_deleted_and_restart() {
        use crate::tmux::env_baseline::{
            AgentEnvironmentBaseline, BaselineInputs, ZshOriginKind, ZshOriginSource,
        };
        use crate::tmux::manager::{SessionBindingInput, SessionManager};

        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("env-bindings");
        let record_path = dir.path().join("env-baseline.json");
        std::fs::create_dir_all(&state_dir).unwrap();
        let home_dir = dir.path().join("home");
        std::fs::create_dir_all(&home_dir).unwrap();

        // 1. Clean host Agent startup persists DefaultHome provenance record.
        let baseline1 = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
            agent_id: "agent-4800".to_string(),
            config_scope: "test-scope-4800".to_string(),
            state_dir: state_dir.clone(),
            record_path: Some(record_path.clone()),
            config: crate::config::SessionEnvConfig::default(),
            raw_env: vec![
                ("HOME".to_string(), home_dir.to_string_lossy().into_owned()),
                (
                    "PATH".to_string(),
                    std::env::var("PATH").unwrap_or_default(),
                ),
                ("SHELL".to_string(), "/bin/zsh".to_string()),
            ],
        }));
        assert_eq!(baseline1.zsh_provenance().kind, ZshOriginKind::DefaultHome);
        assert_eq!(
            baseline1.zsh_provenance().source,
            ZshOriginSource::CleanHostLaunch
        );
        assert!(record_path.is_file());

        let mgr1 = SessionManager::new()
            .with_env_state_dir(state_dir.clone())
            .with_env_baseline(baseline1);

        let snap = snapshot("base.env", &[("SC03_KEY", "v1")]);
        let profiles = profiles_from_snapshots(std::slice::from_ref(&snap), "session");
        let session_a = TestSession::new("sc03-parent");
        let session_c = TestSession::new("sc03-unrelated");

        let out_a = mgr1
            .create_session_with_binding(
                session_a.name(),
                80,
                24,
                &home_dir.to_string_lossy(),
                SessionBindingInput {
                    revision: 1,
                    profiles: &profiles,
                    snapshots: std::slice::from_ref(&snap),
                },
            )
            .await
            .expect("create parent session A");
        assert!(
            out_a.warnings.is_empty(),
            "clean default launch must not emit Unknown warning: {:?}",
            out_a.warnings
        );

        // Create unrelated Session C whose state/binding must remain intact.
        mgr1.create_session_with_binding(
            session_c.name(),
            80,
            24,
            &home_dir.to_string_lossy(),
            SessionBindingInput {
                revision: 1,
                profiles: &profiles,
                snapshots: std::slice::from_ref(&snap),
            },
        )
        .await
        .expect("create unrelated session C");

        // 2. Delete parent Session A's state directory completely!
        let parent_zsh = state_dir.join(session_a.name()).join("shell/zsh");
        std::fs::remove_dir_all(state_dir.join(session_a.name())).unwrap();

        // 3. Restart Agent from contaminated nested environment pointing at deleted parent.
        let baseline2 = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
            agent_id: "agent-4800".to_string(),
            config_scope: "test-scope-4800".to_string(),
            state_dir: state_dir.clone(),
            record_path: Some(record_path.clone()),
            config: crate::config::SessionEnvConfig::default(),
            raw_env: vec![
                ("HOME".to_string(), home_dir.to_string_lossy().into_owned()),
                (
                    "PATH".to_string(),
                    std::env::var("PATH").unwrap_or_default(),
                ),
                ("SHELL".to_string(), "/bin/zsh".to_string()),
                (
                    "ZDOTDIR".to_string(),
                    parent_zsh.to_string_lossy().into_owned(),
                ),
                (
                    "NESSION_SESSION_ID".to_string(),
                    format!("agent-4800:{}", session_a.name()),
                ),
                ("TMUX_PANE".to_string(), "%999".to_string()),
            ],
        }));
        assert_eq!(baseline2.zsh_provenance().kind, ZshOriginKind::DefaultHome);
        assert_eq!(
            baseline2.zsh_provenance().source,
            ZshOriginSource::AgentRecord
        );
        assert!(baseline2.startup_warning().is_none());

        let mgr2 = SessionManager::new()
            .with_env_state_dir(state_dir.clone())
            .with_env_baseline(baseline2);
        let session_b = TestSession::new("sc03-child");
        let out_b = mgr2
            .create_session_with_binding(
                session_b.name(),
                80,
                24,
                &home_dir.to_string_lossy(),
                SessionBindingInput {
                    revision: 1,
                    profiles: &profiles,
                    snapshots: std::slice::from_ref(&snap),
                },
            )
            .await
            .expect("create child session B after restart");
        assert!(
            out_b.warnings.is_empty(),
            "recovered AgentRecord DefaultHome must not emit spurious Unknown warning: {:?}",
            out_b.warnings
        );

        // Verify Session B's zsh adapter uses its own distinct adapter dir and
        // recovered AgentRecord DefaultHome provenance (even on Linux where
        // tmux's default-shell may be bash).
        let zsh_adapter_b = mgr2
            .env()
            .install_shell_adapter_for_target(session_b.name(), Some("/bin/zsh"), false)
            .await;
        assert!(zsh_adapter_b.warning.is_none());
        assert_eq!(
            zsh_adapter_b.zdotdir_origin_kind,
            Some(ZshOriginKind::DefaultHome)
        );
        assert_eq!(
            zsh_adapter_b.zdotdir_origin_source,
            Some(ZshOriginSource::AgentRecord)
        );
        let zdotdir_b = zsh_adapter_b
            .env
            .iter()
            .find(|(k, _)| k == "ZDOTDIR")
            .map(|(_, v)| v.as_str())
            .expect("zsh adapter ZDOTDIR");
        assert!(zdotdir_b.contains(session_b.name()));
        assert!(!zdotdir_b.contains(session_a.name()));

        if let Some(obs_b) = mgr2.env().observe(session_b.name()).await {
            if obs_b.shell.as_deref() == Some("zsh") {
                let live_zdotdir_b = mgr2
                    .tmux_dep()
                    .ops()
                    .show_environment(session_b.name(), "ZDOTDIR")
                    .await
                    .unwrap()
                    .expect("Session B live ZDOTDIR");
                assert!(live_zdotdir_b.contains(session_b.name()));
                assert!(!live_zdotdir_b.contains(session_a.name()));
            }
        }

        let obs_c = mgr2
            .env()
            .observe(session_c.name())
            .await
            .expect("Session C binding survived Agent restart");
        assert_eq!(obs_c.applied_revision, 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn env_baseline_sc04_stale_global_canary_masked_on_initial_and_future_panes() {
        use crate::tmux::env_baseline::{AgentEnvironmentBaseline, BaselineInputs};
        use crate::tmux::manager::{SessionBindingInput, SessionManager};

        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("env-bindings");
        std::fs::create_dir_all(&state_dir).unwrap();
        let home_dir = dir.path().join("home");
        std::fs::create_dir_all(&home_dir).unwrap();

        let baseline = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
            agent_id: "agent-4800-sc04".to_string(),
            config_scope: "test-scope-sc04".to_string(),
            state_dir: state_dir.clone(),
            record_path: None,
            config: crate::config::SessionEnvConfig::default(),
            raw_env: vec![
                ("HOME".to_string(), home_dir.to_string_lossy().into_owned()),
                (
                    "PATH".to_string(),
                    std::env::var("PATH").unwrap_or_default(),
                ),
                ("SHELL".to_string(), "/bin/sh".to_string()),
                (
                    "NESSION_MCP_TOKEN".to_string(),
                    "ambient-canary-must-not-leak".to_string(),
                ),
            ],
        }));

        let mgr = SessionManager::new()
            .with_env_state_dir(state_dir.clone())
            .with_env_baseline(baseline);

        // Ensure the private tmux server is running by creating a seed session,
        // then inject a stale global canary into tmux's global environment.
        let seed = TestSession::new("sc04-seed");
        mgr.create_session(seed.name(), 80, 24, &home_dir.to_string_lossy(), &[])
            .await
            .expect("seed session");

        let status = mgr
            .tmux_dep()
            .ops()
            .command()
            .output(&[
                "set-environment",
                "-g",
                "NESSION_MCP_TOKEN",
                "stale-global-canary",
            ])
            .await
            .expect("inject global canary");
        assert!(status.status.success());

        // Create Session WITHOUT binding NESSION_MCP_TOKEN: canary must be masked!
        let snap = snapshot("safe.env", &[("SAFE_VAR", "ok")]);
        let profiles = profiles_from_snapshots(std::slice::from_ref(&snap), "session");
        let s_masked = TestSession::new("sc04-masked");
        mgr.create_session_with_binding(
            s_masked.name(),
            80,
            24,
            &home_dir.to_string_lossy(),
            SessionBindingInput {
                revision: 1,
                profiles: &profiles,
                snapshots: &[snap],
            },
        )
        .await
        .expect("create masked session");

        // Verify tmux session table holds removal marker (show_environment -> None).
        let session_token = mgr
            .tmux_dep()
            .ops()
            .show_environment(s_masked.name(), "NESSION_MCP_TOKEN")
            .await
            .expect("show_environment on masked key");
        assert_eq!(
            session_token, None,
            "stale global canary must be masked in session environment"
        );

        // Verify tmux global environment was NOT mutated by Session creation.
        let global_out = mgr
            .tmux_dep()
            .ops()
            .command()
            .output(&["show-environment", "-g", "NESSION_MCP_TOKEN"])
            .await
            .expect("show global canary");
        assert!(
            String::from_utf8_lossy(&global_out.stdout).contains("stale-global-canary"),
            "Session creation must never mutate tmux global state"
        );

        // Verify explicit Profile binding of NESSION_MCP_TOKEN still works!
        let snap_auth = snapshot(
            "mcp.env",
            &[("NESSION_MCP_TOKEN", "authorized-profile-token")],
        );
        let profiles_auth = profiles_from_snapshots(std::slice::from_ref(&snap_auth), "session");
        let s_auth = TestSession::new("sc04-auth");
        mgr.create_session_with_binding(
            s_auth.name(),
            80,
            24,
            &home_dir.to_string_lossy(),
            SessionBindingInput {
                revision: 1,
                profiles: &profiles_auth,
                snapshots: &[snap_auth],
            },
        )
        .await
        .expect("create authorized session");
        let auth_val = mgr
            .tmux_dep()
            .ops()
            .show_environment(s_auth.name(), "NESSION_MCP_TOKEN")
            .await
            .unwrap();
        assert_eq!(auth_val.as_deref(), Some("authorized-profile-token"));

        // Clean up the global canary on the test server.
        let _ = mgr
            .tmux_dep()
            .ops()
            .command()
            .output(&["set-environment", "-g", "-u", "NESSION_MCP_TOKEN"])
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn env_baseline_sc05_zsh_dynamic_zdotdir_and_bash_phases() {
        // The zsh phase test runs where zsh exists (macOS developer host and
        // the macOS SC-05 Case lane); the Linux Rust CI runner does not ship
        // zsh, matching `the_zsh_adapter_converges_at_the_next_prompt_and_preserves_user_config`.
        let zsh_shell = ["/bin/zsh", "/usr/bin/zsh"]
            .into_iter()
            .find(|path| std::path::Path::new(path).exists());
        let Some(zsh_shell) = zsh_shell else {
            eprintln!(
                "zsh not available on this host; skipping the zsh dynamic ZDOTDIR phase test"
            );
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let home_dir = dir.path().join("home");
        let dynamic_dir = dir.path().join("dynamic-zsh");
        let adapter_dir = dir.path().join("adapter-zsh");
        let trace_file = dir.path().join("zsh-phases.log");
        std::fs::create_dir_all(&home_dir).unwrap();
        std::fs::create_dir_all(&dynamic_dir).unwrap();
        write_zsh_adapter_files(&adapter_dir).await.unwrap();

        // User's $HOME/.zshenv dynamically redirects ZDOTDIR to dynamic_dir!
        std::fs::write(
            home_dir.join(".zshenv"),
            format!(
                "echo 'home:.zshenv' >> \"{}\"\nexport ZDOTDIR=\"{}\"\n",
                trace_file.display(),
                dynamic_dir.display()
            ),
        )
        .unwrap();
        std::fs::write(
            dynamic_dir.join(".zprofile"),
            format!("echo 'dynamic:.zprofile' >> \"{}\"\n", trace_file.display()),
        )
        .unwrap();
        std::fs::write(
            dynamic_dir.join(".zshrc"),
            format!("echo 'dynamic:.zshrc' >> \"{}\"\n", trace_file.display()),
        )
        .unwrap();
        std::fs::write(
            dynamic_dir.join(".zlogin"),
            format!("echo 'dynamic:.zlogin' >> \"{}\"\n", trace_file.display()),
        )
        .unwrap();
        std::fs::write(
            dynamic_dir.join(".zlogout"),
            format!("echo 'dynamic:.zlogout' >> \"{}\"\n", trace_file.display()),
        )
        .unwrap();

        // Run a real login interactive zsh with the adapter ZDOTDIR.
        let mut zsh_cmd = tokio::process::Command::new(zsh_shell); // not-tmux: real zsh phase test
        zsh_cmd
            .args([
                "-l",
                "-i",
                "-c",
                "typeset -f __nession_env_sync >/dev/null && echo HOOK_OK",
            ])
            .env_clear()
            .env("HOME", &home_dir)
            .env(
                "PATH",
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
            )
            .env("ZDOTDIR", &adapter_dir);
        detach_controlling_tty(&mut zsh_cmd);
        let output = zsh_cmd.output().await.expect("run real zsh");
        assert!(
            output.status.success(),
            "zsh failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("HOOK_OK"), "stdout: {stdout}");

        let trace = std::fs::read_to_string(&trace_file).unwrap();
        let lines: Vec<&str> = trace.lines().collect();
        assert_eq!(
            lines,
            vec![
                "home:.zshenv",
                "dynamic:.zprofile",
                "dynamic:.zshrc",
                "dynamic:.zlogin",
                "dynamic:.zlogout",
            ],
            "dynamic ZDOTDIR set in .zshenv must drive later startup and logout phases once each"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn env_baseline_4904_sc05_bash_zsh_native_parity_and_sandbox_mapping() {
        use crate::config::{SessionEnvConfig, ZshOriginMode};
        use crate::tmux::env_baseline::{
            assemble_session_environment, AgentEnvironmentBaseline, BaselineInputs,
            TargetAvailability, ZshOriginSource,
        };

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let state_dir = dir.path().join("env-bindings");
        let dyn_zdot = dir.path().join("dynamic-zdot");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::create_dir_all(&dyn_zdot).unwrap();

        // 1. Native Bash control comparison.
        let bash_log = dir.path().join("bash-ctrl.log");
        let path_env = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string());
        let bash_out = tokio::process::Command::new("bash") // not-tmux: native bash control for #4904 SC-05
            .args([
                "-c",
                &format!("echo noninteractive > '{}'", bash_log.display()),
            ])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &path_env)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .expect("run native bash control");
        assert!(
            bash_out.status.success(),
            "native bash failed: {}",
            String::from_utf8_lossy(&bash_out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(&bash_log).unwrap().trim(),
            "noninteractive"
        );

        // 2. Native Zsh dynamic ZDOTDIR control comparison (where zsh exists).
        if let Some(zsh_bin) = ["/bin/zsh", "/usr/bin/zsh"]
            .into_iter()
            .find(|path| std::path::Path::new(path).exists())
        {
            let zsh_trace = dir.path().join("zsh-phases.log");
            std::fs::write(
                home.join(".zshenv"),
                format!(
                    "echo zshenv >> '{}'\nexport ZDOTDIR='{}'\n",
                    zsh_trace.display(),
                    dyn_zdot.display()
                ),
            )
            .unwrap();
            std::fs::write(
                dyn_zdot.join(".zprofile"),
                format!("echo zprofile >> '{}'\n", zsh_trace.display()),
            )
            .unwrap();
            std::fs::write(
                dyn_zdot.join(".zshrc"),
                format!("echo zshrc >> '{}'\n", zsh_trace.display()),
            )
            .unwrap();
            std::fs::write(
                dyn_zdot.join(".zlogin"),
                format!("echo zlogin >> '{}'\n", zsh_trace.display()),
            )
            .unwrap();

            let mut ctrl_zsh_cmd = tokio::process::Command::new(zsh_bin); // not-tmux: native zsh control for #4904 SC-05
            ctrl_zsh_cmd
                .args(["-l", "-i", "-c", "true"])
                .env_clear()
                .env("HOME", &home)
                .env("PATH", &path_env)
                .stdin(std::process::Stdio::null());
            detach_controlling_tty(&mut ctrl_zsh_cmd);
            let ctrl_zsh = ctrl_zsh_cmd.output().await.expect("run native zsh control");
            assert!(
                ctrl_zsh.status.success(),
                "native zsh failed: {}",
                String::from_utf8_lossy(&ctrl_zsh.stderr)
            );
            let phases = std::fs::read_to_string(&zsh_trace).unwrap();
            assert_eq!(
                phases.lines().collect::<Vec<_>>(),
                vec!["zshenv", "zprofile", "zshrc", "zlogin"]
            );
        }

        // 3. Canonical Sandbox target HOME & ZDOTDIR mapping (mapped / unmapped / missing).
        let host_unmapped_zdot = dir.path().join("host-only-zdotdir");
        std::fs::create_dir_all(&host_unmapped_zdot).unwrap();
        let baseline_unmapped = AgentEnvironmentBaseline::build(BaselineInputs {
            agent_id: "agent-4904-sc05".to_string(),
            config_scope: "sc05-scope".to_string(),
            state_dir: state_dir.clone(),
            record_path: None,
            config: SessionEnvConfig {
                zsh_origin: ZshOriginMode::ExplicitDirectory,
                zsh_zdotdir: Some(host_unmapped_zdot.to_string_lossy().into_owned()),
                ..Default::default()
            },
            raw_env: vec![("HOME".to_string(), home.to_string_lossy().into_owned())],
        });
        assert_eq!(
            baseline_unmapped.zsh_provenance().source,
            ZshOriginSource::ExplicitAgentConfig
        );

        let sandbox_home = "/workspace/sandbox-home";
        let sandbox_image = nession_sandbox::ImageRuntimeEnvironment {
            defaults: vec![("HOME".to_string(), sandbox_home.to_string())],
            path_prepend: vec!["/opt/sandbox-tools/bin".to_string()],
        };
        let assembled = assemble_session_environment(
            &baseline_unmapped,
            &sandbox_image,
            &[],
            &[],
            &[],
            &[],
            &[],
        );
        assert_eq!(assembled.effective_home.as_deref(), Some(sandbox_home));

        let missing_zdot = dir.path().join("does-not-exist-zdot");
        let baseline_missing = AgentEnvironmentBaseline::build(BaselineInputs {
            agent_id: "agent-4904-sc05-missing".to_string(),
            config_scope: "sc05-missing".to_string(),
            state_dir,
            record_path: None,
            config: SessionEnvConfig {
                zsh_origin: ZshOriginMode::ExplicitDirectory,
                zsh_zdotdir: Some(missing_zdot.to_string_lossy().into_owned()),
                ..Default::default()
            },
            raw_env: vec![("HOME".to_string(), home.to_string_lossy().into_owned())],
        });
        assert_eq!(
            baseline_missing.zsh_provenance().availability,
            TargetAvailability::Missing
        );
        assert!(baseline_missing.startup_warning().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn env_baseline_sc06_image_path_restoration_and_provenance_invariance() {
        use crate::tmux::env_baseline::{
            assemble_session_environment, AgentEnvironmentBaseline, BaselineInputs,
        };

        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("env-bindings");
        let record_path = dir.path().join("env-baseline.json");
        std::fs::create_dir_all(&state_dir).unwrap();
        let target_home = dir.path().join("sandbox-home");
        std::fs::create_dir_all(&target_home).unwrap();

        let baseline = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
            agent_id: "agent-4800-sc06".to_string(),
            config_scope: "test-scope-sc06".to_string(),
            state_dir: state_dir.clone(),
            record_path: Some(record_path.clone()),
            config: crate::config::SessionEnvConfig::default(),
            raw_env: vec![
                ("HOME".to_string(), "/Users/host-user".to_string()),
                ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ],
        }));
        let record_before = std::fs::read_to_string(&record_path).unwrap();

        // Compose with synthetic image defaults + path_prepend, then apply & clear profile.
        let image = nession_sandbox::ImageRuntimeEnvironment {
            defaults: vec![
                ("IMAGE_ONLY".to_string(), "from-image".to_string()),
                (
                    "HOME".to_string(),
                    target_home.to_string_lossy().into_owned(),
                ),
            ],
            path_prepend: vec!["/opt/synth/bin".to_string()],
        };
        let snap1 = snapshot(
            "override.env",
            &[("IMAGE_ONLY", "from-profile"), ("PATH", "/profile/bin")],
        );
        let overlay1 = EnvManager::merge_snapshots(std::slice::from_ref(&snap1)).unwrap();
        let assembled =
            assemble_session_environment(&baseline, &image, &[], &overlay1.vars, &[], &[], &[]);
        assert_eq!(
            assembled.effective_home.as_deref(),
            Some(target_home.to_string_lossy().as_ref())
        );

        let session = TestSession::new("sc06-restore");
        let mut env_mgr = EnvManager::new(state_dir.clone()).with_baseline(baseline);
        env_mgr.with_tmux(TmuxDep::global());
        // Create the backing tmux session with the assembled env.
        env_mgr
            .tmux()
            .ops()
            .new_session(&nession_tmux::ops::NewSession {
                name: session.name().to_string(),
                working_dir: target_home.to_string_lossy().into_owned(),
                width: 80,
                height: 24,
                env: assembled.env,
                command: Vec::new(),
            })
            .await
            .unwrap();

        let adapter = env_mgr
            .install_shell_adapter_for_target(session.name(), Some("/bin/zsh"), true)
            .await;
        let profiles1 = profiles_from_snapshots(&[snap1], "session");
        env_mgr
            .record_created_binding(
                session.name(),
                1,
                &profiles1,
                &overlay1,
                assembled.pre_binding_baseline,
                &adapter,
            )
            .await
            .unwrap();

        // Clear the binding (revision 2, empty profiles) -> must restore image default & composed PATH!
        env_mgr
            .apply_binding(session.name(), 2, &[], &[])
            .await
            .expect("clear binding");
        assert_eq!(
            env_mgr
                .tmux()
                .ops()
                .show_environment(session.name(), "IMAGE_ONLY")
                .await
                .unwrap()
                .as_deref(),
            Some("from-image"),
            "clearing binding must restore pre-binding image default"
        );
        assert_eq!(
            env_mgr
                .tmux()
                .ops()
                .show_environment(session.name(), "PATH")
                .await
                .unwrap()
                .as_deref(),
            Some("/opt/synth/bin:/usr/bin:/bin"),
            "clearing binding must restore pre-binding composed PATH"
        );

        // Agent provenance record must be completely unchanged by profile operations.
        let record_after = std::fs::read_to_string(&record_path).unwrap();
        assert_eq!(record_before, record_after);
    }
}
