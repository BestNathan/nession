//! Session-incarnation-verified, authorized OS-user HOME context (`#3251`).
//!
//! Strictly excludes `cwd` and any Project-scoped path resolution: Project
//! discovery remains client-extension owned (`#3600`).
//! Never reads the Agent daemon's `std::env::var("HOME")`.

use std::path::{Component, Path, PathBuf};

use nession_protocol::contracts::sandbox::v1::SandboxContextStatus;

use crate::ai_context::fs_util::sha256_hex;
use crate::server::websocket::legacy_session_target;
use crate::tmux::manager::SessionManager;

/// Failure resolving an authorized Session HOME context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextError {
    SessionNotFound(String),
    IncarnationMismatch(String),
    SandboxUnsupported(String),
    ContextUnavailable(String),
}

/// Verified non-project user-level filesystem context for one Session incarnation.
///
/// Deliberately contains NO `cwd` field so no adapter can accidentally scan a
/// Project directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedSessionContext {
    pub agent_id: String,
    pub session_id: String,
    pub session_name: String,
    pub instance_id: String,
    pub os_user: String,
    pub home_dir: PathBuf,
    pub canonical_home: PathBuf,
    pub context_key: String,
    pub claude_config_dir: PathBuf,
    pub claude_state_file: PathBuf,
    pub codex_home: PathBuf,
    pub agy_config_dir: PathBuf,
}

impl AuthorizedSessionContext {
    /// Construct a context directly for isolated unit/runtime tests with a
    /// disposable HOME directory.
    #[cfg(test)]
    pub fn for_test(
        agent_id: impl Into<String>,
        session_id: impl Into<String>,
        instance_id: impl Into<String>,
        os_user: impl Into<String>,
        home_dir: PathBuf,
    ) -> Self {
        let agent_id = agent_id.into();
        let session_id = session_id.into();
        let session_name = legacy_session_target(&session_id).unwrap_or_else(|| session_id.clone());
        let instance_id = instance_id.into();
        let os_user = os_user.into();
        let canonical_home = std::fs::canonicalize(&home_dir).unwrap_or_else(|_| home_dir.clone());
        let context_key = compute_context_key(&agent_id, &os_user, &canonical_home);
        Self {
            agent_id,
            session_id,
            session_name,
            instance_id,
            os_user,
            claude_config_dir: home_dir.join(".claude"),
            claude_state_file: home_dir.join(".claude.json"),
            codex_home: home_dir.join(".codex"),
            agy_config_dir: home_dir.join(".gemini").join("config"),
            home_dir,
            canonical_home,
            context_key,
        }
    }
}

/// Explicit observed Session environment inputs used to construct [`AuthorizedSessionContext`].
pub struct ObservedSessionEnv {
    pub agent_id: String,
    pub session_id: String,
    pub session_name: String,
    pub instance_id: String,
    pub os_user: Option<String>,
    pub home_env: Option<String>,
    pub claude_config_dir_env: Option<String>,
    pub codex_home_env: Option<String>,
    pub agy_config_dir_env: Option<String>,
}

impl AuthorizedSessionContext {
    /// Build a context from explicit observed Session environment values.
    pub fn from_observed_env(env: ObservedSessionEnv) -> Result<Self, ContextError> {
        let ObservedSessionEnv {
            agent_id,
            session_id,
            session_name,
            instance_id,
            os_user,
            home_env,
            claude_config_dir_env,
            codex_home_env,
            agy_config_dir_env,
        } = env;
        let home_raw = home_env
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                ContextError::ContextUnavailable(
                    "Session HOME is unobservable; refusing to fall back to Agent daemon HOME"
                        .to_string(),
                )
            })?;
        let home_dir = validate_abs_no_parent(&home_raw, "HOME")?;
        if !home_dir.is_dir() {
            return Err(ContextError::ContextUnavailable(format!(
                "Session HOME does not exist or is not a directory: {}",
                home_dir.display()
            )));
        }
        let canonical_home = std::fs::canonicalize(&home_dir).map_err(|err| {
            ContextError::ContextUnavailable(format!(
                "Failed to canonicalize Session HOME {}: {err}",
                home_dir.display()
            ))
        })?;

        let os_user = os_user
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                canonical_home
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "unknown".to_string())
            });

        let (claude_config_dir, claude_state_file) = match non_empty_trimmed(claude_config_dir_env)
        {
            Some(dir) => {
                let parsed = validate_abs_no_parent(&dir, "CLAUDE_CONFIG_DIR")?;
                let state = parsed.join(".claude.json");
                (parsed, state)
            }
            None => (home_dir.join(".claude"), home_dir.join(".claude.json")),
        };

        let codex_home = match non_empty_trimmed(codex_home_env) {
            Some(dir) => validate_abs_no_parent(&dir, "CODEX_HOME")?,
            None => home_dir.join(".codex"),
        };

        let agy_config_dir = match non_empty_trimmed(agy_config_dir_env) {
            Some(dir) => validate_abs_no_parent(&dir, "AGY_CONFIG_DIR")?,
            None => home_dir.join(".gemini").join("config"),
        };

        let context_key = compute_context_key(&agent_id, &os_user, &canonical_home);
        Ok(Self {
            agent_id,
            session_id,
            session_name,
            instance_id,
            os_user,
            home_dir,
            canonical_home,
            context_key,
            claude_config_dir,
            claude_state_file,
            codex_home,
            agy_config_dir,
        })
    }

    /// Derive a stable, opaque instance identifier scoped to this Agent,
    /// authorized OS-user HOME context, domain, adapter, and entry name.
    pub fn scoped_instance_id(&self, domain: &str, adapter: &str, name: &str) -> String {
        let material = format!(
            "{domain}\0{}\0{}\0{adapter}\0{name}",
            self.agent_id, self.context_key
        );
        let digest = sha256_hex(material.as_bytes());
        let short = digest.get(..24).unwrap_or(digest.as_str());
        format!("{domain}:{adapter}:{short}")
    }
}

pub fn compute_context_key(agent_id: &str, os_user: &str, canonical_home: &Path) -> String {
    let material = format!(
        "{agent_id}\0{os_user}\0{}",
        canonical_home.to_string_lossy()
    );
    sha256_hex(material.as_bytes())
}

fn non_empty_trimmed(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn validate_abs_no_parent(raw: &str, label: &str) -> Result<PathBuf, ContextError> {
    if raw.contains('\0') {
        return Err(ContextError::ContextUnavailable(format!(
            "Session {label} contains NUL byte"
        )));
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(ContextError::ContextUnavailable(format!(
            "Session {label} must be an absolute path: {raw}"
        )));
    }
    for component in path.components() {
        if matches!(component, Component::ParentDir) {
            return Err(ContextError::ContextUnavailable(format!(
                "Session {label} must not contain '..': {raw}"
            )));
        }
    }
    Ok(path)
}

/// Resolve and verify the authorized OS-user HOME context directly from the
/// live tmux Session and its exact `@nession_instance_id` incarnation.
pub async fn resolve_authorized_session_context(
    agent_id: &str,
    tmux: &SessionManager,
    session_id: &str,
    expected_instance_id: &str,
) -> Result<AuthorizedSessionContext, ContextError> {
    let session_name = legacy_session_target(session_id).ok_or_else(|| {
        ContextError::SessionNotFound(format!("Invalid or scoped session_id: {session_id}"))
    })?;
    let expected = expected_instance_id.trim();
    if expected.is_empty() {
        return Err(ContextError::IncarnationMismatch(
            "expected_instance_id is required".to_string(),
        ));
    }

    let panes = tmux.list_panes().await.map_err(|err| {
        ContextError::ContextUnavailable(format!("Failed to list tmux panes: {err}"))
    })?;
    let matching: Vec<_> = panes
        .into_iter()
        .filter(|pane| pane.session_name == session_name)
        .collect();
    let native_session_id = matching
        .first()
        .ok_or_else(|| ContextError::SessionNotFound(format!("Session not found: {session_id}")))?
        .session_id
        .clone();

    let observed_instance = tmux
        .observed_instance_id(&native_session_id)
        .await
        .map_err(|err| {
            ContextError::ContextUnavailable(format!(
                "Failed to observe Session incarnation: {err}"
            ))
        })?
        .ok_or_else(|| {
            ContextError::IncarnationMismatch(format!(
                "Session {session_id} has no @nession_instance_id"
            ))
        })?;

    if observed_instance != expected {
        return Err(ContextError::IncarnationMismatch(format!(
            "Session incarnation mismatch: expected {expected}, current {observed_instance}"
        )));
    }

    let sandbox = tmux
        .observed_sandbox_context(&session_name)
        .await
        .map_err(|err| {
            ContextError::ContextUnavailable(format!(
                "Failed to observe Session sandbox context: {err}"
            ))
        })?;
    if sandbox.status != SandboxContextStatus::Outside || !sandbox.sandbox_panes.is_empty() {
        return Err(ContextError::SandboxUnsupported(
            "Host-path AI resource management is unavailable for sandboxed Sessions".to_string(),
        ));
    }

    let ops = tmux.tmux_dep().ops();
    let home = ops
        .inherited_environment(&native_session_id, "HOME")
        .await
        .map_err(|err| {
            ContextError::ContextUnavailable(format!("Failed to observe Session HOME: {err}"))
        })?;
    let user = ops
        .inherited_environment(&native_session_id, "USER")
        .await
        .ok()
        .flatten();
    let logname = ops
        .inherited_environment(&native_session_id, "LOGNAME")
        .await
        .ok()
        .flatten();
    let claude_config_dir = ops
        .inherited_environment(&native_session_id, "CLAUDE_CONFIG_DIR")
        .await
        .ok()
        .flatten();
    let codex_home = ops
        .inherited_environment(&native_session_id, "CODEX_HOME")
        .await
        .ok()
        .flatten();
    let agy_config_dir = ops
        .inherited_environment(&native_session_id, "AGY_CONFIG_DIR")
        .await
        .ok()
        .flatten();

    AuthorizedSessionContext::from_observed_env(ObservedSessionEnv {
        agent_id: agent_id.to_string(),
        session_id: session_id.to_string(),
        session_name,
        instance_id: observed_instance,
        os_user: user.or(logname),
        home_env: home,
        claude_config_dir_env: claude_config_dir,
        codex_home_env: codex_home,
        agy_config_dir_env: agy_config_dir,
    })
}
