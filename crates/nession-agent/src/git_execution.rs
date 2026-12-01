//! Agent-owned Session execution resolution for the Git providers (#4457).
//!
//! The resolver joins the two authorities the Agent already owns:
//!
//! - the tmux Session's durable instance identity, active Pane, Pane root
//!   process and current directory ([`SessionManager`]);
//! - the verified Sandbox execution record that owns that Pane, when one does
//!   ([`crate::sandbox_runtime::SandboxRuntime`], the owner from #3124).
//!
//! It adds the Session's materialized Environment Binding values (#4080) and
//! returns one immutable [`SessionExecution`] for the Git providers. A provider
//! never sees tmux, the Sandbox runtime or a path the client supplied.
//!
//! ## Fail closed
//!
//! - A Session id that does not name a live local Session is refused.
//! - A Session with no observable active Pane or directory is refused.
//! - A tracked Sandbox execution whose instance does not match the Session's
//!   current instance is refused as stale. It is **not** downgraded to Native:
//!   the Pane may still be inside the older execution, and running host Git on
//!   its visible path is exactly the fallback #4457 forbids.
//! - A verified Sandbox execution resolves to the Sandbox backend; `GitCmd`
//!   refuses to bind it until an approved in-Sandbox executor exists.
//!
//! ## Classification authority and its limit
//!
//! The Pane-keyed durable execution record owned by
//! [`crate::sandbox_runtime::SandboxRuntime`] (#3124) decides whether the
//! active Pane is inside a verified execution. A Pane with no tracked record is
//! Native, which is also how the Sandbox context capability classifies it.
//! Known limitation: if that owner cannot be observed (poisoned in-process map,
//! failed startup reconciliation) or Sandbox Panes outlive an Agent restart
//! without their records, absence of a record cannot be distinguished from
//! "not tracked". A strict fix needs a fallible classification API from the
//! Sandbox owner; this module deliberately does not add a second probe or a
//! guessed launcher check.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use nession_common::session_env::SessionEnvironment;
use nession_git::{
    ContextUnavailable, ExecutionBackend, ExecutionContextResolver, ExecutionToolchain,
    SandboxExecution, SessionExecution, ToolchainSource,
};

use crate::server::websocket::extract_session_name;
use crate::tmux::manager::SessionManager;
use crate::tmux::sandbox_context::active_pane_of;

/// The facts a Sandbox execution contributes to the context.
///
/// A small copied view rather than the whole durable record: the resolver only
/// needs identity, and the pure composition below stays testable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SandboxFacts<'a> {
    pub execution_id: &'a str,
    pub backend: &'a str,
    pub policy_digest: &'a str,
    pub instance_id: &'a str,
}

/// The observed facts one resolution composes.
pub(crate) struct ObservedExecution<'a> {
    pub session_id: &'a str,
    pub instance_id: &'a str,
    pub pane_id: &'a str,
    pub pane_pid: Option<u32>,
    pub sandbox: Option<SandboxFacts<'a>>,
    pub working_dir: &'a str,
    pub environment: BTreeMap<String, String>,
}

/// Compose the immutable execution context from observed facts.
///
/// Pure so the refusal and backend decisions can be tested without a tmux
/// Server or a Sandbox host.
pub(crate) fn compose(
    observed: ObservedExecution<'_>,
) -> Result<SessionExecution, ContextUnavailable> {
    let (backend, toolchain) = match observed.sandbox {
        Some(sandbox) => {
            if sandbox.instance_id != observed.instance_id {
                return Err(ContextUnavailable::new(
                    "session_instance_stale",
                    "The active Pane's tracked Sandbox execution belongs to an earlier \
                     Session instance; refusing to use Agent-native Git for it.",
                ));
            }
            (
                ExecutionBackend::Sandbox(SandboxExecution {
                    execution_id: sandbox.execution_id.to_string(),
                    backend: sandbox.backend.to_string(),
                    policy_digest: sandbox.policy_digest.to_string(),
                }),
                ExecutionToolchain {
                    identity: format!("sandbox:{}:{}", sandbox.backend, sandbox.policy_digest),
                    source: ToolchainSource::SandboxComposition,
                },
            )
        }
        None => (
            ExecutionBackend::Native,
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        ),
    };
    Ok(SessionExecution::new(
        observed.session_id,
        observed.instance_id,
        observed.pane_id,
        observed.pane_pid,
        backend,
        observed.working_dir,
        observed.environment,
        toolchain,
    ))
}

/// The Agent's [`ExecutionContextResolver`].
pub struct TmuxExecutionContextResolver {
    tmux: Arc<SessionManager>,
    session_env: Arc<dyn SessionEnvironment>,
}

impl TmuxExecutionContextResolver {
    pub fn new(tmux: Arc<SessionManager>, session_env: Arc<dyn SessionEnvironment>) -> Self {
        Self { tmux, session_env }
    }
}

#[async_trait]
impl ExecutionContextResolver for TmuxExecutionContextResolver {
    async fn resolve(&self, session: &str) -> Result<SessionExecution, ContextUnavailable> {
        // A scoped opaque id is not a tmux name; `extract_session_name` refuses
        // it as empty rather than guessing a target.
        let session_name = extract_session_name(session);
        if session_name.is_empty() {
            return Err(ContextUnavailable::new(
                "session_id_not_addressable",
                "This Session id cannot be addressed as a local tmux Session.",
            ));
        }

        let instance_id = self
            .tmux
            .session_instance_id(&session_name)
            .await
            .map_err(|error| {
                tracing::debug!(
                    session = %session_name,
                    error = %error,
                    "git execution: instance identity unavailable"
                );
                ContextUnavailable::new(
                    "session_instance_unknown",
                    "The Session's durable instance identity could not be read.",
                )
            })?;

        let panes = self.tmux.list_panes().await.map_err(|error| {
            tracing::debug!(
                session = %session_name,
                error = %error,
                "git execution: pane listing failed"
            );
            ContextUnavailable::new(
                "session_panes_unavailable",
                "The Session's panes could not be observed.",
            )
        })?;
        let pane = active_pane_of(&panes, &session_name).ok_or_else(|| {
            ContextUnavailable::new(
                "session_pane_unknown",
                "The Session has no observable active Pane.",
            )
        })?;

        // Address the exact Pane we selected, so a concurrent focus change
        // cannot pair this Pane's identity with a different Pane's directory.
        let working_dir = self
            .tmux
            .get_pane_cwd(&pane.pane_id)
            .await
            .map_err(|error| {
                tracing::debug!(
                    session = %session_name,
                    pane = %pane.pane_id,
                    error = %error,
                    "git execution: pane cwd unavailable"
                );
                ContextUnavailable::new(
                    "session_workdir_unknown",
                    "The active Pane's working directory could not be read.",
                )
            })?;
        if working_dir.trim().is_empty() {
            return Err(ContextUnavailable::new(
                "session_workdir_unknown",
                "The active Pane has no working directory.",
            ));
        }

        let sandbox_record = self.tmux.sandbox_runtime().and_then(|runtime| {
            runtime
                .execution_for_pane(&session_name, &pane.pane_id)
                .or_else(|| runtime.legacy_execution_for_pane(&session_name, pane.pane_pid))
        });

        // A binding that cannot be verified is never "no overrides"; the
        // refusal keeps an explicitly bound credential or PATH from silently
        // becoming the Agent's (#4080).
        let environment = self
            .session_env
            .session_overrides(session, None)
            .await
            .map_err(|error| {
                ContextUnavailable::new(
                    "session_environment_unavailable",
                    format!(
                        "this Session's environment could not be verified: {}",
                        error.message()
                    ),
                )
            })?;

        compose(ObservedExecution {
            session_id: session,
            instance_id: &instance_id,
            pane_id: &pane.pane_id,
            pane_pid: pane.pane_pid,
            sandbox: sandbox_record.as_ref().map(|record| SandboxFacts {
                execution_id: &record.execution_id,
                backend: &record.backend,
                policy_digest: &record.policy_digest,
                instance_id: &record.instance_id,
            }),
            working_dir: working_dir.trim(),
            environment,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_git::ExecutionBackend;

    fn observed<'a>(sandbox: Option<SandboxFacts<'a>>) -> ObservedExecution<'a> {
        ObservedExecution {
            session_id: "agent1:dev",
            instance_id: "instance-1",
            pane_id: "%3",
            pane_pid: Some(4242),
            sandbox,
            working_dir: "/home/u/project",
            environment: BTreeMap::new(),
        }
    }

    #[test]
    fn a_native_pane_resolves_to_the_native_backend() {
        let execution = compose(observed(None)).expect("native context");
        assert!(execution.backend().is_native());
        assert_eq!(execution.session_id(), "agent1:dev");
        assert_eq!(execution.instance_id(), "instance-1");
        assert_eq!(execution.pane_id(), "%3");
        assert_eq!(execution.pane_pid(), Some(4242));
        assert_eq!(execution.toolchain().source, ToolchainSource::NativeHost);
    }

    #[test]
    fn a_matching_sandbox_record_resolves_to_the_sandbox_backend() {
        let execution = compose(observed(Some(SandboxFacts {
            execution_id: "exec-1",
            backend: "bwrap",
            policy_digest: "sha256:abc",
            instance_id: "instance-1",
        })))
        .expect("sandbox context");
        match execution.backend() {
            ExecutionBackend::Sandbox(sandbox) => {
                assert_eq!(sandbox.execution_id, "exec-1");
                assert_eq!(sandbox.backend, "bwrap");
                assert_eq!(sandbox.policy_digest, "sha256:abc");
            }
            ExecutionBackend::Native => panic!("a tracked execution must not resolve to Native"),
        }
        assert_eq!(
            execution.toolchain().source,
            ToolchainSource::SandboxComposition
        );
    }

    #[test]
    fn a_stale_sandbox_instance_refuses_rather_than_using_native_git() {
        let failure = compose(observed(Some(SandboxFacts {
            execution_id: "exec-1",
            backend: "bwrap",
            policy_digest: "sha256:abc",
            instance_id: "instance-old",
        })))
        .expect_err("stale instance must refuse");
        assert_eq!(failure.reason(), "session_instance_stale");
        assert!(failure.message().contains("refusing"));
    }

    #[test]
    fn the_generation_changes_with_the_environment_and_pane() {
        let base = compose(observed(None)).unwrap();
        let mut environment = BTreeMap::new();
        environment.insert("PATH".to_string(), "/session/bin".to_string());
        let changed_environment = compose(ObservedExecution {
            environment,
            ..observed(None)
        })
        .unwrap();
        assert_ne!(base.generation(), changed_environment.generation());

        let changed_pane = compose(ObservedExecution {
            pane_id: "%4",
            ..observed(None)
        })
        .unwrap();
        assert_ne!(base.generation(), changed_pane.generation());
    }
}
