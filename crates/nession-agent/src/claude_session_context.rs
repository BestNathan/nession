//! The host side of the Claude Code capability's session boundary (#1005).
//!
//! `nession-claude-code` declares what it needs ([`SessionContext`]); this is
//! the only thing that can answer, because the agent is what owns session
//! lifecycle and addresses tmux.
//!
//! ## The session id is normalised the same way git's resolver normalises it
//!
//! [`extract_session_name`] turns `agent:name` into `name`, and every
//! Session-addressed provider uses it. Using it here too is not tidiness:
//! if this file normalised differently, a conversation request and a git request
//! carrying the same id would address *different sessions*, and the capability
//! would show one session's Claude conversation beside another's repository —
//! both answers individually plausible.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use nession_claude_code::binding::Binding;
use nession_claude_code::session_context::{McpHostContext, SessionClaudeConfig, SessionContext};

use crate::server::websocket::extract_session_name;
use crate::session::activity::ClaudeActivityProvider;
use crate::tmux::manager::{SessionManager, INSTANCE_ID_ENV, LEGACY_INSTANCE_ID_ENV};

/// Answers from the agent's own tmux addressing.
pub struct TmuxSessionContext {
    tmux: Arc<SessionManager>,
    /// Root the binding files live in; `None` is the Agent's own state
    /// directory. Tests own a temporary root, the same way
    /// [`SessionMetadataStore::with_root`](crate::session::metadata::SessionMetadataStore::with_root)
    /// gives them one for metadata.
    binding_root: Option<PathBuf>,
    /// The host's MCP hosting facts (#3600). `None` when the Agent host did not
    /// provide them, which the Claude view reports as "cannot answer".
    mcp_host: Option<McpHostContext>,
    /// The Activity adapter whose verified-observation cache names the live
    /// conversation (#4664 D6). `None` when the host did not provide it; the
    /// verified-identity answer is then "cannot say", and the lifecycle
    /// binding remains the reported evidence.
    claude_activity: Option<Arc<ClaudeActivityProvider>>,
}

impl TmuxSessionContext {
    pub fn new(tmux: Arc<SessionManager>) -> Self {
        Self {
            tmux,
            binding_root: None,
            mcp_host: None,
            claude_activity: None,
        }
    }

    /// Attach the host facts the Claude MCP view needs.
    pub fn with_mcp_host(mut self, host: McpHostContext) -> Self {
        self.mcp_host = Some(host);
        self
    }

    /// Attach the Activity adapter the verified-identity answer reads (#4664).
    ///
    /// The same provider instance the Activity coordinator polls — one cache,
    /// not a second observation engine beside it.
    pub fn with_claude_activity(mut self, provider: Arc<ClaudeActivityProvider>) -> Self {
        self.claude_activity = Some(provider);
        self
    }

    /// A context that reads binding files under `root`, for tests and owned
    /// fixtures. Production reads the Agent's state directory.
    pub fn with_binding_root(tmux: Arc<SessionManager>, root: PathBuf) -> Self {
        Self {
            tmux,
            binding_root: Some(root),
            mcp_host: None,
            claude_activity: None,
        }
    }

    /// The file this Session's hook was told to write (`#2974`).
    ///
    /// A Session created since the instance fence carries [`INSTANCE_ID_ENV`],
    /// delivered by the create that also used that id to build the hook's path;
    /// the durable tmux option is what makes the same id available after an
    /// Agent restart. A Session that predates the fence has no such variable —
    /// it was handed the name-derived path and its hook keeps writing there for
    /// the rest of its life — so that is the file read for it. The variable is
    /// therefore the compatibility marker, not a convenience: it is what lets a
    /// fenced Session treat "no binding" as an answer instead of falling back to
    /// a file a deleted Session may have left behind.
    async fn binding_file(&self, name: &str) -> Option<PathBuf> {
        match self.instance_fence(name).await? {
            Some(instance) => match &self.binding_root {
                Some(root) => Some(crate::claude_binding::file_for_in(root, name, &instance)),
                None => crate::claude_binding::file_for(name, &instance),
            },
            None => match &self.binding_root {
                Some(root) => Some(crate::claude_binding::legacy_file_for_in(root, name)),
                None => crate::claude_binding::legacy_file_for(name),
            },
        }
    }

    /// The instance fence state of `name`: outer `None` when the environment
    /// cannot be read at all, `Some(None)` for a pre-fence Session, and
    /// `Some(Some(instance))` for a fenced one.
    ///
    /// One derivation for every file the fence addresses — the current binding
    /// and the lifecycle history (#4664 D5) — so the two cannot disagree about
    /// which instance a Session is.
    async fn instance_fence(&self, name: &str) -> Option<Option<String>> {
        // A surviving pre-upgrade Session may still carry only the old marker.
        let fenced = match self.tmux.get_session_env(name, INSTANCE_ID_ENV).await {
            Ok(Some(_)) => true,
            Ok(None) => match self
                .tmux
                .get_session_env(name, LEGACY_INSTANCE_ID_ENV)
                .await
            {
                Ok(Some(_)) => true,
                Ok(None) => false,
                Err(err) => {
                    tracing::debug!(
                        session = %name,
                        variable = %LEGACY_INSTANCE_ID_ENV,
                        error = %err,
                        "claude-code: legacy session environment unavailable"
                    );
                    return None;
                }
            },
            Err(err) => {
                tracing::debug!(
                    session = %name,
                    variable = %INSTANCE_ID_ENV,
                    error = %err,
                    "claude-code: session environment unavailable"
                );
                return None;
            }
        };
        if !fenced {
            return Some(None);
        }
        match self.tmux.session_instance_id(name).await {
            Ok(instance) => Some(Some(instance)),
            Err(err) => {
                tracing::debug!(
                    session = %name,
                    error = %err,
                    "claude-code: session instance unavailable"
                );
                None
            }
        }
    }

    /// The lifecycle history file this Session's hook was told to append to
    /// (#4664 D5).
    ///
    /// Fenced Sessions only: a Session created before the log existed was never
    /// handed the variable, so there is no file to read for it — `None`, the
    /// same "no history" answer as a fenced Session whose Claude has not
    /// started.
    async fn history_file(&self, name: &str) -> Option<PathBuf> {
        let instance = self.instance_fence(name).await??;
        match &self.binding_root {
            Some(root) => Some(crate::claude_binding::history_file_for_in(
                root, name, &instance,
            )),
            None => crate::claude_binding::history_file_for(name, &instance),
        }
    }

    /// One observed variable, or `None` when the question could not be asked.
    ///
    /// A missing variable is `Some(None)`: that is an observation. An error is
    /// the host having no answer at all, which the memory resolver reports as
    /// an unsupported override rather than reading defaults.
    async fn session_var(&self, session: &str, name: &str) -> Option<Option<String>> {
        match self.tmux.get_session_env(session, name).await {
            Ok(value) => Some(value),
            Err(err) => {
                tracing::debug!(
                    session = %session,
                    variable = %name,
                    error = %err,
                    "claude-code: session environment unavailable"
                );
                None
            }
        }
    }
}

/// The command names that mean "Claude Code is running here".
///
/// `claude.exe` is in the list because a real Claude Code install reports that
/// on some platforms — the Web projection already recognises both, and this
/// must agree with it rather than form a second opinion.
const CLAUDE_COMMANDS: [&str; 2] = ["claude", "claude.exe"];

#[async_trait]
impl SessionContext for TmuxSessionContext {
    /// The session's working directory, as tmux reports it.
    ///
    /// `None` rather than an error for every way this can fail: the session may
    /// have exited between the request and this call, the tmux server may be
    /// gone, or the id may name a session this agent never had. All of those
    /// mean "cannot say", and `#1005` requires that to be reported rather than
    /// guessed at — a wrong cwd would silently produce another session's
    /// conversation.
    async fn session_cwd(&self, session_id: &str) -> Option<String> {
        let name = extract_session_name(session_id);
        if name.is_empty() {
            return None;
        }
        match self.tmux.get_session_cwd(&name).await {
            Ok(path) if !path.trim().is_empty() => Some(path.trim().to_string()),
            Ok(_) => None,
            Err(err) => {
                tracing::debug!(session = %name, error = %err, "claude-code: session cwd unavailable");
                None
            }
        }
    }

    /// The Session's Claude Code environment, observed through tmux (#2689).
    ///
    /// The values come from the Session's own tmux environment, not from this
    /// agent process: an agent started under one `CLAUDE_CONFIG_DIR` may serve
    /// sessions that set another, and reading the process environment would
    /// resolve the wrong Memory directory. All five queries must succeed to
    /// return `Some`; one unanswerable variable makes the effective location
    /// unverifiable, which is a distinct answer rather than "unset".
    async fn session_claude_config(&self, session_id: &str) -> Option<SessionClaudeConfig> {
        let name = extract_session_name(session_id);
        if name.is_empty() {
            return None;
        }

        Some(SessionClaudeConfig {
            home: self.session_var(&name, "HOME").await?,
            config_dir: self.session_var(&name, "CLAUDE_CONFIG_DIR").await?,
            project_dir_name: self
                .session_var(&name, "CLAUDE_CODE_PROJECT_DIR_NAME")
                .await?,
            memory_path_override: self
                .session_var(&name, "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE")
                .await?,
            remote_memory_dir: self
                .session_var(&name, "CLAUDE_CODE_REMOTE_MEMORY_DIR")
                .await?,
        })
    }

    /// Whether Claude Code is the pane's foreground command right now.
    ///
    /// No pane answer is `None`, not `false`: "Claude is not running" and "this
    /// agent cannot see the pane" are different claims, and only the first is
    /// safe to show a user as "this conversation is finished".
    async fn session_claude_active(&self, session_id: &str) -> Option<bool> {
        let name = extract_session_name(session_id);
        if name.is_empty() {
            return None;
        }
        match self.tmux.get_session_command(&name).await {
            Ok(command) => {
                let base = command.trim();
                Some(CLAUDE_COMMANDS.contains(&base))
            }
            Err(err) => {
                tracing::debug!(session = %name, error = %err, "claude-code: session command unavailable");
                None
            }
        }
    }

    /// The binding this session's Claude reported, read from the agent's own
    /// state directory.
    ///
    /// The path comes from [`Self::binding_file`], which resolves the file the
    /// hook was actually handed — see that method and [`claude_binding`] for why
    /// the derivation is shared rather than repeated. The session id is
    /// normalised the same way every other lookup here normalises it, so a
    /// request naming `agent:s` reads the binding filed under `s`.
    ///
    /// Nothing is created here. A missing file is the ordinary state for a
    /// session whose Claude has not started, so this is a read on a path that
    /// usually does not exist yet — and it must not be the thing that creates
    /// the directory, because the answer to "is it there" would then always be
    /// yes.
    async fn session_claude_binding(&self, session_id: &str) -> Option<Binding> {
        let name = extract_session_name(session_id);
        if name.is_empty() {
            return None;
        }
        let path = self.binding_file(&name).await?;

        // A small file read, but still file I/O on an async worker — the same
        // treatment every other blocking read in this crate gets.
        match tokio::task::spawn_blocking(move || nession_claude_code::binding::read(&path)).await {
            Ok(binding) => binding,
            Err(err) => {
                tracing::debug!(session = %name, error = %err, "claude-code: binding read task failed");
                None
            }
        }
    }

    /// Every lifecycle report this Session instance's hook appended (#4664 D5).
    ///
    /// The same fence and the same read discipline as the current binding; an
    /// absent file is an empty history, and a pre-log Session answers `None`
    /// because it was never handed a log path.
    async fn session_claude_history(&self, session_id: &str) -> Option<Vec<Binding>> {
        let name = extract_session_name(session_id);
        if name.is_empty() {
            return None;
        }
        let path = self.history_file(&name).await?;
        match tokio::task::spawn_blocking(move || nession_claude_code::binding::read_history(&path))
            .await
        {
            Ok(history) => Some(history),
            Err(err) => {
                tracing::debug!(session = %name, error = %err, "claude-code: history read task failed");
                None
            }
        }
    }

    /// The conversation the host's fresh verified observation names (#4664 D6).
    ///
    /// Read from the Activity adapter's existing cache — the same observation
    /// the Activity projection publishes — never a new CLI probe. `None` when
    /// the host did not attach the adapter, the instance cannot be named, or
    /// no fresh verified observation exists.
    async fn session_claude_verified_conversation(&self, session_id: &str) -> Option<String> {
        let provider = self.claude_activity.as_ref()?;
        let name = extract_session_name(session_id);
        if name.is_empty() {
            return None;
        }
        let instance = self.tmux.session_instance_id(&name).await.ok()?;
        provider.verified_conversation(&name, &instance)
    }

    /// One variable from the Session's own tmux environment (#3600).
    async fn session_environment_variable(
        &self,
        session_id: &str,
        name: &str,
    ) -> Option<Option<String>> {
        let session = extract_session_name(session_id);
        if session.is_empty() {
            return None;
        }
        self.session_var(&session, name).await
    }

    /// The Agent's own MCP hosting facts (#3600).
    async fn claude_mcp_host(&self) -> Option<McpHostContext> {
        self.mcp_host.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recognised_command_names_are_the_ones_the_web_projection_uses() {
        // Pinned together on purpose: if the projection learns a third spelling
        // and this does not, the terminal would say Claude is running while the
        // conversation said it had stopped.
        assert!(CLAUDE_COMMANDS.contains(&"claude"));
        assert!(CLAUDE_COMMANDS.contains(&"claude.exe"));
    }

    #[tokio::test]
    async fn an_id_with_no_session_name_resolves_to_nothing() {
        // `extract_session_name("")` is empty, and asking tmux for the empty
        // session name would address something rather than nothing.
        let context = TmuxSessionContext::new(Arc::new(SessionManager::new()));
        assert_eq!(context.session_cwd("").await, None);
        assert_eq!(context.session_claude_active("").await, None);
        assert_eq!(context.session_claude_config("").await, None);
    }

    #[tokio::test]
    async fn an_unanswerable_session_environment_is_none_rather_than_all_unset() {
        // The memory resolver must be able to tell "this Session's variables
        // are unset" from "tmux would not answer" (#2689). A session this
        // manager does not have is the second case.
        let context = TmuxSessionContext::new(Arc::new(SessionManager::new()));
        assert_eq!(context.session_claude_config("agent:missing").await, None);
    }
}
