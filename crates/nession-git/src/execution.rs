//! Authorized Session execution context for the Git capability (#4457).
//!
//! # Why a working directory is not an authorization
//!
//! Until this module, a Git provider resolved a Session to a directory and ran
//! `git -C` there. That was sufficient while every Session was a Native tmux
//! shell: the path named one host repository, and the Agent host was the only
//! place a process could run. It is not sufficient once a Session Pane can run
//! inside a different rootfs/mount/PID/network/toolchain. The same visible path
//! — `/workspace` — can name different physical repositories in two
//! executions, and a host `git` addressed at the Sandbox's path would read the
//! host's bytes with the host's tools. That is the fallback this module exists
//! to make unrepresentable.
//!
//! The Agent owns resolution, because only the Agent can see the tmux Server,
//! the Session's durable instance identity, its active Pane and its verified
//! Sandbox execution. A provider receives an immutable [`SessionExecution`]
//! and binds its process construction to it. A request payload has no field
//! that can name a path, an execution or an environment, so there is nothing
//! for Web input or a host `GIT_DIR` to fabricate.
//!
//! # Sandbox is truthful, not silently unsupported
//!
//! A Pane inside a verified Sandbox execution resolves to
//! [`ExecutionBackend::Sandbox`] with that execution's identity. There is
//! currently no approved in-Sandbox command executor, so
//! [`GitCmd::bind`](crate::GitCmd::bind) refuses it with a typed
//! `sandbox_execution_unsupported` failure. The resolver does **not** downgrade
//! the context to Native and the provider does not run host Git on the visible
//! path. When an approved executor exists, it consumes this same handle; the
//! contract does not change.
//!
//! # Staleness
//!
//! `generation` is a stable digest of the Session instance, active Pane, Pane
//! root process, backend execution identity, working directory, approved
//! environment overrides and toolchain. A recreated Session/Pane or a changed
//! execution produces a different generation, so a late result can be
//! recognised as belonging to a predecessor. Mutations revalidate after the
//! lock and before executing; reads revalidate before publishing.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use async_trait::async_trait;
use sha2::{Digest, Sha256};

/// A typed, actionable "this Session cannot be safely addressed" answer.
///
/// `reason` is machine-readable and stable; `message` is for a person and is
/// value-free — it never contains an environment value, a credential or a
/// caller-supplied path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextUnavailable {
    reason: String,
    message: String,
}

impl ContextUnavailable {
    pub fn new(reason: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            message: message.into(),
        }
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ContextUnavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ContextUnavailable {}

/// Where the resolved execution runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionBackend {
    /// The Agent host, exactly as before this package. The working directory is
    /// a host path and the host's Git toolchain is the execution's toolchain.
    Native,
    /// A verified Sandbox execution. The handle names the execution the Agent
    /// already tracks; it is not a second launcher or namespace join.
    Sandbox(SandboxExecution),
}

impl ExecutionBackend {
    /// A bounded tag used in generations and cache identities. Never a path.
    pub fn tag(&self) -> String {
        match self {
            Self::Native => "native".to_string(),
            Self::Sandbox(execution) => format!(
                "sandbox:{}:{}:{}",
                execution.execution_id, execution.backend, execution.policy_digest
            ),
        }
    }

    pub fn is_native(&self) -> bool {
        matches!(self, Self::Native)
    }
}

/// The identity of one verified Sandbox execution that owns the active Pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxExecution {
    /// Stable execution id (`SandboxExecutionReport.execution_id`).
    pub execution_id: String,
    /// The installed backend (`bwrap`, `seatbelt`, ...).
    pub backend: String,
    /// The normalized policy digest the execution was verified against.
    pub policy_digest: String,
}

/// The toolchain the execution's Git would use.
///
/// Native Sessions use the Agent host's toolchain. A Sandbox execution uses its
/// prepared composition; the policy digest is the bounded identity available
/// without reading the composition again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionToolchain {
    pub identity: String,
    pub source: ToolchainSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolchainSource {
    NativeHost,
    SandboxComposition,
}

/// An immutable, Agent-authorized execution context.
///
/// Constructed only by [`SessionExecution::new`], which is the one place the
/// generation and environment fingerprint are derived. Fields are private so a
/// caller cannot assemble a context whose generation disagrees with its
/// authority.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionExecution {
    session_id: String,
    instance_id: String,
    pane_id: String,
    pane_pid: Option<u32>,
    generation: String,
    backend: ExecutionBackend,
    working_dir: PathBuf,
    environment: BTreeMap<String, String>,
    environment_fingerprint: String,
    toolchain: ExecutionToolchain,
}

impl SessionExecution {
    /// Compose the one immutable context for an observed execution.
    ///
    /// Every argument is a fact the Agent observed: the full routed Session id,
    /// the durable instance id, the active Pane and its root process, the
    /// backend handle, the working directory *in that execution*, the
    /// Session's materialized environment overrides and the toolchain. The
    /// generation is derived here rather than passed in, so it cannot describe
    /// a different execution than the fields do.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session_id: impl Into<String>,
        instance_id: impl Into<String>,
        pane_id: impl Into<String>,
        pane_pid: Option<u32>,
        backend: ExecutionBackend,
        working_dir: impl Into<PathBuf>,
        environment: BTreeMap<String, String>,
        toolchain: ExecutionToolchain,
    ) -> Self {
        let session_id = session_id.into();
        let instance_id = instance_id.into();
        let pane_id = pane_id.into();
        let working_dir = working_dir.into();
        let environment_fingerprint = fingerprint_environment(&environment);
        let generation = generation(
            &session_id,
            &instance_id,
            &pane_id,
            pane_pid,
            &backend,
            &working_dir,
            &environment_fingerprint,
            &toolchain,
        );
        Self {
            session_id,
            instance_id,
            pane_id,
            pane_pid,
            generation,
            backend,
            working_dir,
            environment,
            environment_fingerprint,
            toolchain,
        }
    }

    /// The full Session id exactly as routed to this Agent.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The durable tmux Session instance (`@nession_instance_id`).
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// The active Pane this context authorizes.
    pub fn pane_id(&self) -> &str {
        &self.pane_id
    }

    /// The Pane's root process at resolution time, when observable.
    pub fn pane_pid(&self) -> Option<u32> {
        self.pane_pid
    }

    /// Stable digest of the complete authority this context carries.
    pub fn generation(&self) -> &str {
        &self.generation
    }

    pub fn backend(&self) -> &ExecutionBackend {
        &self.backend
    }

    /// The working directory **inside the execution**.
    ///
    /// For Native this is a host path. For Sandbox it is the guest-visible
    /// path; it is never used to spawn a host process.
    pub fn working_dir(&self) -> &std::path::Path {
        &self.working_dir
    }

    /// The Session's materialized explicit environment overrides (#4080).
    ///
    /// These are values, not a fingerprint; they can include credentials. They
    /// are applied to the Git child but never serialized into a response,
    /// cache key or diagnostic.
    pub fn environment(&self) -> &BTreeMap<String, String> {
        &self.environment
    }

    /// A stable digest of the overrides; safe for logs and keys.
    pub fn environment_fingerprint(&self) -> &str {
        &self.environment_fingerprint
    }

    pub fn toolchain(&self) -> &ExecutionToolchain {
        &self.toolchain
    }

    /// The bounded identity of this execution, without environment values.
    ///
    /// This is what a `RepositoryContext` retains and what keyed caches should
    /// carry when they do not need the full authorization handle.
    pub fn identity(&self) -> ExecutionIdentity {
        ExecutionIdentity {
            session_id: self.session_id.clone(),
            instance_id: self.instance_id.clone(),
            pane_id: self.pane_id.clone(),
            generation: self.generation.clone(),
            backend: self.backend.tag(),
            toolchain: self.toolchain.identity.clone(),
        }
    }

    /// Whether `other` authorizes the same execution.
    ///
    /// The generation covers every field, so equality is the whole check; the
    /// explicit comparison of the durable identities is a second, readable
    /// statement of the intent.
    pub fn same_authority(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.session_id == other.session_id
            && self.instance_id == other.instance_id
            && self.pane_id == other.pane_id
            && self.pane_pid == other.pane_pid
            && self.backend == other.backend
            && self.working_dir == other.working_dir
    }
}

impl fmt::Debug for SessionExecution {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Environment values can be credentials. The fingerprint is the useful
        // diagnostic; the keys say which values participated without printing
        // them.
        formatter
            .debug_struct("SessionExecution")
            .field("session_id", &self.session_id)
            .field("instance_id", &self.instance_id)
            .field("pane_id", &self.pane_id)
            .field("pane_pid", &self.pane_pid)
            .field("generation", &self.generation)
            .field("backend", &self.backend)
            .field("working_dir", &self.working_dir)
            .field(
                "environment_keys",
                &self.environment.keys().collect::<Vec<_>>(),
            )
            .field("environment_fingerprint", &self.environment_fingerprint)
            .field("toolchain", &self.toolchain)
            .finish()
    }
}

/// The bounded, value-free identity of one execution.
///
/// It travels with a `RepositoryContext` so resource and cache identities can
/// distinguish executions without carrying credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionIdentity {
    pub session_id: String,
    pub instance_id: String,
    pub pane_id: String,
    pub generation: String,
    pub backend: String,
    pub toolchain: String,
}

impl ExecutionIdentity {
    /// A stable cache/authorization key. Length-delimited so two field
    /// sequences cannot alias.
    pub fn key(&self) -> String {
        digest(&[
            ("session", self.session_id.as_bytes()),
            ("instance", self.instance_id.as_bytes()),
            ("pane", self.pane_id.as_bytes()),
            ("generation", self.generation.as_bytes()),
            ("backend", self.backend.as_bytes()),
            ("toolchain", self.toolchain.as_bytes()),
        ])
    }
}

/// How a provider asks its Agent for the live execution context.
///
/// Implemented by the Agent, which owns tmux, the Session's durable instance
/// identity, its active Pane, its Environment Binding and the Sandbox runtime.
/// Injected as `Arc<dyn ExecutionContextResolver>`; a provider test can supply
/// a fake without a host.
#[async_trait]
pub trait ExecutionContextResolver: Send + Sync {
    /// Resolve the execution a request for `session` is authorized to address.
    ///
    /// The Session id is the full routed id. An `Err` is a typed refusal, never
    /// a hint to try a different backend; `Ok` may still carry a Sandbox
    /// backend that [`GitCmd::bind`](crate::GitCmd::bind) refuses until an
    /// approved in-Sandbox executor exists.
    async fn resolve(&self, session: &str) -> Result<SessionExecution, ContextUnavailable>;
}

/// A stable digest of a Session's explicit environment overrides.
///
/// Length-delimited and label-separated so `{"A": "bc"}` and `{"AB": "c"}`
/// cannot collide. Values participate but are never printed.
pub fn fingerprint_environment(environment: &BTreeMap<String, String>) -> String {
    let mut parts: Vec<(&str, &[u8])> = Vec::with_capacity(environment.len() * 2);
    for (key, value) in environment {
        parts.push(("key", key.as_bytes()));
        parts.push(("value", value.as_bytes()));
    }
    digest(&parts)
}

// The arguments are exactly the authority facts the digest covers; grouping
// them would add a second, parallel struct that could disagree with the
// context fields.
#[allow(clippy::too_many_arguments)]
fn generation(
    session_id: &str,
    instance_id: &str,
    pane_id: &str,
    pane_pid: Option<u32>,
    backend: &ExecutionBackend,
    working_dir: &std::path::Path,
    environment_fingerprint: &str,
    toolchain: &ExecutionToolchain,
) -> String {
    let backend_tag = backend.tag();
    let pane_pid = pane_pid.map_or_else(|| "none".to_string(), |pid| pid.to_string());
    let working_dir = working_dir.to_string_lossy();
    digest(&[
        ("version", b"nession-git/execution/v1"),
        ("session", session_id.as_bytes()),
        ("instance", instance_id.as_bytes()),
        ("pane", pane_id.as_bytes()),
        ("pane_pid", pane_pid.as_bytes()),
        ("backend", backend_tag.as_bytes()),
        ("working_dir", working_dir.as_bytes()),
        ("environment", environment_fingerprint.as_bytes()),
        ("toolchain", toolchain.identity.as_bytes()),
    ])
}

/// SHA-256 over length-delimited label/value pairs.
fn digest(parts: &[(&str, &[u8])]) -> String {
    let mut hasher = Sha256::new();
    for (label, value) in parts {
        hasher.update(label.as_bytes());
        hasher.update([0u8]);
        hasher.update((value.len() as u64).to_le_bytes());
        hasher.update(value);
        hasher.update([0u8]);
    }
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn native() -> SessionExecution {
        SessionExecution::new(
            "agent1:dev",
            "instance-1",
            "%3",
            Some(4242),
            ExecutionBackend::Native,
            "/home/u/project",
            BTreeMap::new(),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        )
    }

    #[test]
    fn the_generation_changes_with_every_authority_fact() {
        let base = native();
        let changed_instance = SessionExecution::new(
            "agent1:dev",
            "instance-2",
            "%3",
            Some(4242),
            ExecutionBackend::Native,
            "/home/u/project",
            BTreeMap::new(),
            base.toolchain().clone(),
        );
        assert_ne!(base.generation(), changed_instance.generation());
        assert!(!base.same_authority(&changed_instance));

        let changed_env = SessionExecution::new(
            "agent1:dev",
            "instance-1",
            "%3",
            Some(4242),
            ExecutionBackend::Native,
            "/home/u/project",
            BTreeMap::from([("PATH".to_string(), "/session/bin".to_string())]),
            base.toolchain().clone(),
        );
        assert_ne!(base.generation(), changed_env.generation());
        assert_ne!(
            base.environment_fingerprint(),
            changed_env.environment_fingerprint()
        );
    }

    #[test]
    fn environment_fingerprints_are_length_delimited() {
        let first = BTreeMap::from([("A".to_string(), "bc".to_string())]);
        let second = BTreeMap::from([("AB".to_string(), "c".to_string())]);
        assert_ne!(
            fingerprint_environment(&first),
            fingerprint_environment(&second)
        );
    }

    #[test]
    fn debug_redacts_environment_values() {
        let execution = SessionExecution::new(
            "agent1:dev",
            "instance-1",
            "%3",
            None,
            ExecutionBackend::Native,
            "/repo",
            BTreeMap::from([("GITHUB_TOKEN".to_string(), "secret-value".to_string())]),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        );
        let debug = format!("{execution:?}");
        assert!(debug.contains("GITHUB_TOKEN"));
        assert!(!debug.contains("secret-value"));
        assert!(debug.contains("environment_fingerprint"));
    }

    #[test]
    fn the_bounded_identity_never_carries_environment_values() {
        let execution = SessionExecution::new(
            "agent1:dev",
            "instance-1",
            "%3",
            None,
            ExecutionBackend::Native,
            "/repo",
            BTreeMap::from([("GITHUB_TOKEN".to_string(), "secret-value".to_string())]),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        );
        let identity = execution.identity();
        assert!(!identity.key().contains("secret-value"));
        assert!(!format!("{identity:?}").contains("secret-value"));
    }
}
