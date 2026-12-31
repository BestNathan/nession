//! Host-injected Session execution context for `nession-agy` (#4873).
//!
//! Inverts the dependency between `nession-agy` and `nession-agent`: this crate
//! declares what it needs to observe a Nession Session's own execution
//! environment, processes, and hook evidence; `nession-agent` supplies the live
//! tmux-backed implementation. `nession-agy` never depends on `nession-agent`,
//! `nession-claude-code`, or Agent daemon `PATH`/`HOME`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use async_trait::async_trait;

use crate::binding::AgyHookEvidence;
use crate::compat::{EnvProvenance, SessionExecutionContext};
use crate::process::ObservedAgyProcess;

/// Point-in-time observation of one Nession Session provided by the Agent host.
#[derive(Debug, Clone)]
pub struct AgySessionSnapshot {
    pub session_id: String,
    /// Immutable Session instance identifier (fences recreated same-name Sessions).
    pub instance_id: String,
    pub execution: SessionExecutionContext,
    pub observed_processes: Vec<ObservedAgyProcess>,
    pub hook_events: Vec<AgyHookEvidence>,
}

impl AgySessionSnapshot {
    pub fn with_basic_context(
        session_id: impl Into<String>,
        instance_id: impl Into<String>,
        cwd: Option<PathBuf>,
        effective_home: Option<PathBuf>,
        effective_path: Option<String>,
        effective_os_user: Option<String>,
        sandbox_contained: Option<bool>,
    ) -> Self {
        let env_provenance = if effective_home.is_some() || effective_path.is_some() {
            Some(EnvProvenance::SessionObserved)
        } else {
            Some(EnvProvenance::Unobservable)
        };
        Self {
            session_id: session_id.into(),
            instance_id: instance_id.into(),
            execution: SessionExecutionContext {
                effective_home,
                effective_path,
                effective_cwd: cwd,
                effective_os_user,
                sandbox_contained,
                env_provenance,
            },
            observed_processes: Vec::new(),
            hook_events: Vec::new(),
        }
    }
}

/// Live AGY occupancy reported for one Nession Session on this host Agent (#5835).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveAgySessionOccupancy {
    pub session_name: String,
    pub session_instance_id: String,
    pub selected_alias: Option<String>,
    pub live_agy_pids: Vec<u32>,
}

/// Host boundary injected into [`crate::agent::AgyAgentExtension`].
#[async_trait]
pub trait AgySessionContext: Send + Sync {
    /// Observe the current execution context, processes, and hook evidence for
    /// `session_id`.
    ///
    /// Returns `None` when the Session does not exist or cannot be observed by
    /// this Agent. Never falls back to Agent daemon `PATH`/`HOME`.
    async fn session_snapshot(&self, session_id: &str) -> Option<AgySessionSnapshot>;

    /// Return the set of `NESSION_AGY_ACCOUNT` aliases currently selected by
    /// active Sessions on this Agent (#5239 SC-04).
    ///
    /// Used to refuse removal of an in-use account. Default is empty for
    /// lightweight test contexts.
    async fn active_selected_agy_accounts(&self) -> BTreeSet<String> {
        BTreeSet::new()
    }

    /// Return per-Session AGY account selection and real observed AGY PIDs
    /// for host-wide single-active-account conflict checks (#5835).
    async fn active_agy_host_occupancy(&self) -> Vec<ActiveAgySessionOccupancy> {
        Vec::new()
    }
}
