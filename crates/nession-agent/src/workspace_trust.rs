//! Single Agent-wide [`WorkspaceTrustRegistry`] and post-create hook (#5787 SC-10).
//!
//! Replaces the hardcoded Claude-only hook (#4073) with one provider-neutral
//! registry hosting `nession-claude-code`, `nession-codex`, and `nession-agy`
//! adapters:
//! - `SessionCreatedHook` calls `trust_all` after Session creation and `#170`
//!   ENV resolution (warns on failure, never rolls back create).
//! - `CodingAgentEndpoint` calls `trust_provider` fail-closed immediately
//!   before `enter` / `enter_v2` launches a target provider.
//! - 4-gate safe removal of a `nession_managed` Git worktree calls
//!   `untrust_all` with `is_linked_worktree = true`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use nession_coding_agent::{
    TrustOutcome, UntrustOutcome, WorkspaceTrustAdapter, WorkspaceTrustContext, WorkspaceTrustError,
};

use crate::session_created::SessionCreatedHook;
use crate::tmux::manager::SessionManager;

/// Single registry of every Coding Agent [`WorkspaceTrustAdapter`] on this Agent.
#[derive(Clone, Default)]
pub struct WorkspaceTrustRegistry {
    adapters: Vec<Arc<dyn WorkspaceTrustAdapter>>,
}

impl WorkspaceTrustRegistry {
    /// Build an empty registry (for tests).
    pub fn empty() -> Self {
        Self {
            adapters: Vec::new(),
        }
    }

    /// Build the production registry with Claude Code, Codex, and AGY adapters.
    pub fn production() -> Self {
        let mut adapters: Vec<Arc<dyn WorkspaceTrustAdapter>> = vec![
            Arc::new(nession_claude_code::workspace_trust::ClaudeWorkspaceTrustAdapter::new()),
            Arc::new(nession_agy::workspace_trust::AgyWorkspaceTrustAdapter::new()),
        ];
        #[cfg(unix)]
        adapters.push(Arc::new(
            nession_codex::workspace_trust::CodexWorkspaceTrustAdapter::new(),
        ));
        Self { adapters }
    }

    /// Register an adapter (primarily for tests). Replaces any prior entry with
    /// the same `provider_id`.
    pub fn register(&mut self, adapter: Arc<dyn WorkspaceTrustAdapter>) {
        self.adapters
            .retain(|existing| existing.provider_id() != adapter.provider_id());
        self.adapters.push(adapter);
    }

    /// Look up one adapter by canonical or legacy-aliased `provider_id`.
    pub fn adapter(&self, provider_id: &str) -> Option<&Arc<dyn WorkspaceTrustAdapter>> {
        let canonical = nession_protocol::contracts::coding_agent::CodingAgentProviderId::normalize_or_passthrough(provider_id);
        self.adapters
            .iter()
            .find(|adapter| adapter.provider_id() == provider_id)
            .or_else(|| {
                self.adapters
                    .iter()
                    .find(|adapter| adapter.provider_id() == canonical)
            })
    }

    /// Resolve live [`WorkspaceTrustContext`] from the Session's own cwd and
    /// `#170` tmux environment (never the Agent daemon's environment).
    pub async fn resolve_session_context(
        tmux: &SessionManager,
        session_name: &str,
        worktree_base_root: Option<PathBuf>,
        is_linked_worktree: bool,
        active_sessions_on_key: usize,
    ) -> Result<WorkspaceTrustContext, WorkspaceTrustError> {
        let cwd_raw = tmux.get_session_cwd(session_name).await.map_err(|e| {
            WorkspaceTrustError::Unavailable(format!("session cwd unavailable: {e}"))
        })?;
        let cwd = cwd_raw.trim();
        if cwd.is_empty() {
            return Err(WorkspaceTrustError::Unavailable(
                "session cwd is empty".to_string(),
            ));
        }
        let mut env = BTreeMap::new();
        for key in ["HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "AGY_CONFIG_DIR"] {
            if let Ok(Some(value)) = tmux.get_session_env(session_name, key).await {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    env.insert(key.to_string(), trimmed.to_string());
                }
            }
        }
        let home_dir = env.get("HOME").map(PathBuf::from);
        Ok(WorkspaceTrustContext {
            canonical_working_dir: PathBuf::from(cwd),
            home_dir,
            env,
            worktree_base_root,
            is_linked_worktree,
            active_sessions_on_key,
            sandbox_internal: false,
        })
    }

    /// Build a trust context for host-side `untrust_workspace` right after a
    /// `nession_managed` worktree was cleanly removed.
    pub fn host_untrust_context(
        worktree_path: &Path,
        worktree_base_root: Option<PathBuf>,
        is_linked_worktree: bool,
        active_sessions_on_key: usize,
    ) -> WorkspaceTrustContext {
        let mut env = BTreeMap::new();
        for key in ["HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "AGY_CONFIG_DIR"] {
            if let Ok(value) = std::env::var(key) {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    env.insert(key.to_string(), trimmed.to_string());
                }
            }
        }
        let home_dir = env.get("HOME").map(PathBuf::from);
        WorkspaceTrustContext {
            canonical_working_dir: worktree_path.to_path_buf(),
            home_dir,
            env,
            worktree_base_root,
            is_linked_worktree,
            active_sessions_on_key,
            sandbox_internal: false,
        }
    }

    /// Call `trust_workspace` for one specific provider (fail-closed `enter` gate).
    pub async fn trust_provider(
        &self,
        provider_id: &str,
        ctx: &WorkspaceTrustContext,
    ) -> Result<Option<TrustOutcome>, WorkspaceTrustError> {
        let Some(adapter) = self.adapter(provider_id) else {
            return Ok(None);
        };
        adapter.trust_workspace(ctx).await.map(Some)
    }

    /// Call `trust_workspace` across every registered adapter. Returns
    /// per-provider errors without aborting remaining adapters.
    pub async fn trust_all(
        &self,
        ctx: &WorkspaceTrustContext,
    ) -> Vec<Result<TrustOutcome, (&'static str, WorkspaceTrustError)>> {
        let mut results = Vec::with_capacity(self.adapters.len());
        for adapter in &self.adapters {
            let pid = adapter.provider_id();
            match adapter.trust_workspace(ctx).await {
                Ok(outcome) => results.push(Ok(outcome)),
                Err(error) => results.push(Err((pid, error))),
            }
        }
        results
    }

    /// Call `untrust_workspace` across every registered adapter after a
    /// `nession_managed` worktree passed all 4 safety gates and was removed.
    pub async fn untrust_all(
        &self,
        ctx: &WorkspaceTrustContext,
    ) -> Vec<Result<UntrustOutcome, (&'static str, WorkspaceTrustError)>> {
        let mut results = Vec::with_capacity(self.adapters.len());
        for adapter in &self.adapters {
            let pid = adapter.provider_id();
            match adapter.untrust_workspace(ctx).await {
                Ok(outcome) => results.push(Ok(outcome)),
                Err(error) => results.push(Err((pid, error))),
            }
        }
        results
    }
}

/// Post-create hook delegating to the single Agent [`WorkspaceTrustRegistry`].
///
/// Failures return a warning string appended to the create reply and NEVER roll
/// back Session creation; `enter` re-checks fail-closed before launching.
pub struct WorkspaceTrustSessionHook {
    tmux: Arc<SessionManager>,
    registry: Arc<WorkspaceTrustRegistry>,
}

impl WorkspaceTrustSessionHook {
    pub fn new(tmux: Arc<SessionManager>, registry: Arc<WorkspaceTrustRegistry>) -> Self {
        Self { tmux, registry }
    }
}

#[async_trait]
impl SessionCreatedHook for WorkspaceTrustSessionHook {
    async fn session_created(&self, _agent_id: &str, session_name: &str) -> Option<String> {
        let ctx = match WorkspaceTrustRegistry::resolve_session_context(
            &self.tmux,
            session_name,
            None,
            false,
            0,
        )
        .await
        {
            Ok(ctx) => ctx,
            Err(error) => {
                return Some(format!(
                    "Workspace Trust was not prepared on Session create; coding_agent.enter re-checks fail-closed before launch: {error}"
                ));
            }
        };
        let mut warnings = Vec::new();
        for res in self.registry.trust_all(&ctx).await {
            if let Err((provider_id, error)) = res {
                warnings.push(format!("{provider_id}: {error}"));
            }
        }
        if warnings.is_empty() {
            None
        } else {
            Some(format!(
                "Workspace Trust could not be prepared for all providers (coding_agent.enter re-checks fail-closed): {}",
                warnings.join("; ")
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct StubAdapter {
        id: &'static str,
        trusted: Mutex<Vec<PathBuf>>,
        untrusted: Mutex<Vec<PathBuf>>,
        fail_trust: bool,
    }

    #[async_trait]
    impl WorkspaceTrustAdapter for StubAdapter {
        fn provider_id(&self) -> &'static str {
            self.id
        }

        async fn trust_workspace(
            &self,
            ctx: &WorkspaceTrustContext,
        ) -> Result<TrustOutcome, WorkspaceTrustError> {
            if self.fail_trust {
                return Err(WorkspaceTrustError::Malformed("bad config".to_string()));
            }
            self.trusted
                .lock()
                .unwrap()
                .push(ctx.canonical_working_dir.clone());
            Ok(TrustOutcome {
                provider_id: self.id,
                config_file: PathBuf::from("/tmp/cfg"),
                key: ctx.canonical_working_dir.to_string_lossy().into_owned(),
                changed: true,
            })
        }

        async fn untrust_workspace(
            &self,
            ctx: &WorkspaceTrustContext,
        ) -> Result<UntrustOutcome, WorkspaceTrustError> {
            self.untrusted
                .lock()
                .unwrap()
                .push(ctx.canonical_working_dir.clone());
            Ok(UntrustOutcome::Removed {
                provider_id: self.id,
                config_file: PathBuf::from("/tmp/cfg"),
                key: ctx.canonical_working_dir.to_string_lossy().into_owned(),
            })
        }
    }

    #[tokio::test]
    async fn registry_trusts_and_untrusts_all_and_isolates_provider_failures() {
        let ok = Arc::new(StubAdapter {
            id: "codex",
            trusted: Mutex::new(Vec::new()),
            untrusted: Mutex::new(Vec::new()),
            fail_trust: false,
        });
        let failing = Arc::new(StubAdapter {
            id: "agy",
            trusted: Mutex::new(Vec::new()),
            untrusted: Mutex::new(Vec::new()),
            fail_trust: true,
        });
        let mut reg = WorkspaceTrustRegistry::empty();
        reg.register(ok.clone());
        reg.register(failing.clone());

        let ctx = WorkspaceTrustContext {
            canonical_working_dir: PathBuf::from("/tmp/wt-a"),
            home_dir: Some(PathBuf::from("/tmp/home")),
            env: BTreeMap::new(),
            worktree_base_root: None,
            is_linked_worktree: true,
            active_sessions_on_key: 0,
            sandbox_internal: false,
        };
        let results = reg.trust_all(&ctx).await;
        assert_eq!(results.len(), 2);
        assert!(results[0].is_ok());
        assert!(results[1].is_err());
        assert_eq!(ok.trusted.lock().unwrap().len(), 1);
        assert!(reg.trust_provider("agy", &ctx).await.is_err());
        assert!(reg.trust_provider("codex", &ctx).await.is_ok());

        let untrust = reg.untrust_all(&ctx).await;
        assert_eq!(untrust.len(), 2);
        assert!(untrust.iter().all(Result::is_ok));
        assert_eq!(ok.untrusted.lock().unwrap().len(), 1);
        assert_eq!(failing.untrusted.lock().unwrap().len(), 1);
    }
}
