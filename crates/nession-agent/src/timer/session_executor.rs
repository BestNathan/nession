//! P0 `session` v1 Timer Executor and managed Session lifecycle (#5675).
//!
//! Ownership boundaries:
//! - Registered inside `#3809`'s single canonical [`super::executor::ExecutorRegistry`]
//!   — zero second registry, scheduler, or event bus.
//! - Delegates execution strictly to Nession's canonical [`SessionManager`] and
//!   [`CodingAgentEndpoint`] runtime seams; never embeds provider CLI scraping.
//! - Consumes canonical `#5581` Session Events by `event_cursor`; expired
//!   cursors fall back to authoritative snapshot reconciliation and quiet
//!   terminal output is **never** treated as completion.
//! - Auto-reclaim of Timer-created (`new_session`) managed Sessions is race-safe,
//!   idempotent, and fenced by `keep_session`, ownership, open-attention, and
//!   human-takeover checks. Borrowed (`existing_session`) Sessions are never
//!   auto-reclaimed.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use nession_coding_agent::protocol::cancel::v1::CancelArguments;
use nession_coding_agent::protocol::enter::v1::{EnterAction, EnterArguments};
use nession_coding_agent::protocol::status::v1::StatusArguments;
use nession_coding_agent::protocol::submit::v1::SubmitArguments;
use nession_coding_agent::{
    Binding, CancelOutcome, ConversationRef, Discovery, Endpoint, EnterOutcome, Freshness,
    ProcessPresence, Refusal, RuntimeActivity, RuntimeControlMode, RuntimeControlTransport,
    SubmitOutcome,
};
use nession_protocol::contracts::env::v1::EnvSnapshot;
use nession_protocol::contracts::project::v1::{
    is_valid_location_id, AgentLocationWorktreeCreatePayload, AgentLocationWorktreeRemovePayload,
    LocationCheckoutMode, LocationCheckoutPolicy, WorktreeOwnership,
};
use nession_protocol::contracts::sandbox::v1::SandboxPolicy;
use nession_protocol::contracts::session::events_v1::{SessionEventDetail, SessionEventType};
use nession_protocol::contracts::session::v1::SessionInitialMetadata;
use nession_protocol::contracts::timer::v1::{
    redact_secret_patterns, supported_provider_capabilities, validate_session_executor_config,
    SessionCleanupPolicy, SessionExecutorConfig, SessionExecutorMode, SessionOrigin,
    SessionPermissionScope, TimerExecutorAvailability, TimerExecutorDescriptor,
    TimerExecutorSideEffect, TimerSessionCleanupStatus, TimerSessionProvenance,
    SESSION_EXECUTOR_PERMISSION, SESSION_EXECUTOR_TYPE, SESSION_EXECUTOR_VERSION,
};
use nession_protocol::contracts::worker::prompt_composer::ResolvedWorkContext;
use nession_protocol::contracts::worker::v1::{
    parse_github_issue_ref, validate_worker_work_ref, WorkerLaunchMode, WorkerWorkRef,
    WorkerWorkRefKind,
};
use serde_json::{json, Value};

use super::executor::{
    ExecutorCancelContext, ExecutorCancelOutcome, ExecutorError, ExecutorFinalizeContext,
    ExecutorFinalizeReceipt, ExecutorInvocationContext, ExecutorObservation,
    ExecutorObserveContext, ExecutorPrepareReceipt, ExecutorSessionMeta, ExecutorStartReceipt,
    ExecutorValidationContext, TimerExecutorHandler,
};
use crate::coding_agent::CodingAgentEndpoint;
use crate::session::events::{LocalSessionEventPoll, SessionEventOutbox};
use crate::session::metadata::SessionMetadataStore;
use crate::tmux::env::profiles_from_snapshots;
use crate::tmux::manager::{InitialSessionMetadata, SessionBindingInput, SessionManager};

/// Observed live metadata for an existing or newly created Session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInspection {
    pub instance_id: String,
    /// Real Coding Agent runtime incarnation (distinct from tmux `instance_id`, #5771).
    pub runtime_instance_id: Option<String>,
    pub provider_id: Option<String>,
    /// Full verified conversation reference preserving sealed [`nession_coding_agent::HistoryScope`] (#5909).
    pub conversation_ref: Option<ConversationRef>,
    pub busy: bool,
    pub manually_controlled: bool,
    pub open_attention_reason: Option<String>,
    pub active_dependent_work: bool,
    pub history_persisted: bool,
}

impl SessionInspection {
    /// Convenience accessor for the provider-issued conversation identifier.
    pub fn conversation_id(&self) -> Option<&str> {
        self.conversation_ref
            .as_ref()
            .map(|c| c.provider_conversation_id.as_str())
    }
}

/// Request handed to [`SessionRuntimeAdapter::create_managed_session`].
#[derive(Debug, Clone)]
pub struct ManagedSessionCreateRequest {
    pub session_name: String,
    pub project_id: String,
    /// Optional Project Location identifier for worktree isolation (#5909).
    pub location_id: Option<String>,
    /// Optional checkout mode (`worktree` creates an isolated worktree via `location_worktree::create_worktree`, #5909).
    pub checkout_mode: Option<LocationCheckoutMode>,
    /// Real absolute working directory (#5771 — never hardcoded `"."`).
    pub working_dir: String,
    pub env_snapshots: Vec<EnvSnapshot>,
    pub sandbox_policy: Option<SandboxPolicy>,
    pub workspace_template: Option<String>,
    pub provider_id: String,
    pub launch_mode: WorkerLaunchMode,
    pub model: Option<String>,
    pub account_ref: Option<String>,
    pub env_profile: Option<String>,
    pub sandbox_profile: Option<String>,
    pub permission_scope: SessionPermissionScope,
    pub provenance: TimerSessionProvenance,
    pub worker_id: Option<String>,
    pub worker_revision: Option<u64>,
    pub worker_name: Option<String>,
    pub work_ref: Option<WorkerWorkRef>,
}

/// Result of submitting a prompt to a Coding Agent inside a Session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterSubmitResult {
    Accepted {
        submission_receipt: String,
        native_turn_ref: Option<String>,
        conversation_id: Option<String>,
    },
    InputDispatched {
        submission_receipt: String,
    },
    RefusedBeforeSend {
        reason: String,
    },
    Indeterminate {
        reason: String,
    },
}

/// Authoritative `#5581` session event projection consumed by `observe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservedSessionEvent {
    ExecutionRunning {
        native_turn_ref: Option<String>,
    },
    ExecutionCompleted {
        result_ref: Option<String>,
        business_outcome: Option<String>,
    },
    ExecutionFailed {
        reason: String,
    },
    AttentionRequired {
        reason: String,
    },
    AttentionResolved,
    SessionTerminated {
        reason: String,
    },
    /// Plain shell/PTY silence — explicitly excluded from completion inference.
    QuietTerminal,
}

/// Result of cursor-based `#5581` event polling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEventPollResult {
    Events {
        events: Vec<ObservedSessionEvent>,
        next_cursor: String,
    },
    /// Stored cursor predates retained history; caller must snapshot-reconcile.
    CursorExpired,
}

/// Authoritative snapshot returned when event cursor is missing or expired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionSnapshotState {
    Running,
    WaitingAttention {
        reason: String,
    },
    Completed {
        result_ref: Option<String>,
        business_outcome: Option<String>,
    },
    Failed {
        reason: String,
    },
    /// No authoritative turn-end signal exists yet (never infer from silence).
    Unknown {
        reason: String,
    },
}

/// Narrow adapter seam over canonical Nession runtime services so unit and
/// integration tests remain 100% deterministic while production delegates to
/// real [`SessionManager`], [`CodingAgentEndpoint`], and [`SessionEventOutbox`].
#[async_trait]
pub trait SessionRuntimeAdapter: Send + Sync {
    async fn inspect_session(
        &self,
        agent_id: &str,
        session_name: &str,
    ) -> Result<SessionInspection, String>;

    async fn check_read_only_enforcement(
        &self,
        provider_id: &str,
        sandbox_profile: Option<&str>,
    ) -> Result<(), String>;

    async fn create_managed_session(
        &self,
        req: &ManagedSessionCreateRequest,
    ) -> Result<String, String>;

    async fn enter_provider(
        &self,
        agent_id: &str,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        operation_request_id: &str,
        control_transport: Option<RuntimeControlTransport>,
    ) -> Result<(String, Option<ConversationRef>), String>;

    /// Capture the current `#5581` event cursor before submitting a prompt so
    /// subsequent `poll_session_events` calls observe only events for this run.
    fn current_event_cursor(&self) -> Option<String> {
        None
    }

    /// Resolve ephemeral live Work context when a scheduled/offline trigger
    /// arrives without a Server-supplied `resolved_work_context` (#5771).
    async fn resolve_work_context(
        &self,
        work_ref: &WorkerWorkRef,
        _working_dir: &str,
    ) -> Result<ResolvedWorkContext, String> {
        Err(format!(
            "cannot resolve work_ref `{}` without live Server context",
            work_ref.canonical_string()
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn submit_prompt(
        &self,
        agent_id: &str,
        session_name: &str,
        instance_id: &str,
        runtime_instance_id: &str,
        provider_id: &str,
        expected_conversation_ref: Option<&ConversationRef>,
        prompt: &str,
        operation_request_id: &str,
    ) -> Result<AdapterSubmitResult, String>;

    async fn poll_session_events(
        &self,
        session_name: &str,
        instance_id: &str,
        cursor: Option<&str>,
    ) -> Result<SessionEventPollResult, String>;

    async fn snapshot_session_state(
        &self,
        agent_id: &str,
        session_name: &str,
        instance_id: &str,
        native_turn_ref: Option<&str>,
    ) -> Result<SessionSnapshotState, String>;

    #[allow(clippy::too_many_arguments)]
    async fn cancel_turn(
        &self,
        agent_id: &str,
        session_name: &str,
        instance_id: &str,
        runtime_instance_id: &str,
        provider_id: &str,
        native_turn_ref: Option<&str>,
        operation_request_id: &str,
    ) -> Result<ExecutorCancelOutcome, String>;

    async fn terminate_managed_session(
        &self,
        session_name: &str,
        expected_instance_id: &str,
    ) -> Result<(), String>;
}

const DEFAULT_ENTER_PENDING_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_ENTER_PENDING_POLL_INTERVAL: Duration = Duration::from_millis(250);
const DEFAULT_GITHUB_RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_GH_STDOUT_BYTES: usize = 256 * 1024;
const MAX_GH_STDERR_CHARS: usize = 256;

/// Production adapter delegating strictly to Nession's canonical
/// [`SessionManager`], [`CodingAgentEndpoint`], and [`SessionEventOutbox`].
pub struct LiveSessionRuntimeAdapter {
    tmux: Arc<SessionManager>,
    coding_agent: Arc<CodingAgentEndpoint>,
    event_outbox: Arc<SessionEventOutbox>,
    session_metadata: Option<Arc<SessionMetadataStore>>,
    terminal_cols: u16,
    enter_pending_timeout: Duration,
    enter_pending_poll_interval: Duration,
    gh_bin: String,
    github_resolve_timeout: Duration,
    worktree_checkout_policy_override: Option<LocationCheckoutPolicy>,
}

impl LiveSessionRuntimeAdapter {
    pub fn new(
        tmux: Arc<SessionManager>,
        coding_agent: Arc<CodingAgentEndpoint>,
        event_outbox: Arc<SessionEventOutbox>,
    ) -> Self {
        Self {
            tmux,
            coding_agent,
            event_outbox,
            session_metadata: None,
            terminal_cols: 120,
            enter_pending_timeout: DEFAULT_ENTER_PENDING_TIMEOUT,
            enter_pending_poll_interval: DEFAULT_ENTER_PENDING_POLL_INTERVAL,
            gh_bin: "gh".to_string(),
            github_resolve_timeout: DEFAULT_GITHUB_RESOLVE_TIMEOUT,
            worktree_checkout_policy_override: None,
        }
    }

    pub fn with_session_metadata(mut self, store: Arc<SessionMetadataStore>) -> Self {
        self.session_metadata = Some(store);
        self
    }

    pub fn with_terminal_cols(mut self, cols: u16) -> Self {
        self.terminal_cols = cols.max(40);
        self
    }

    #[cfg(test)]
    fn with_enter_polling(mut self, timeout: Duration, poll_interval: Duration) -> Self {
        self.enter_pending_timeout = timeout;
        self.enter_pending_poll_interval = poll_interval;
        self
    }

    #[cfg(test)]
    fn with_gh_bin(mut self, bin: impl Into<String>, timeout: Duration) -> Self {
        self.gh_bin = bin.into();
        self.github_resolve_timeout = timeout;
        self
    }

    #[cfg(test)]
    fn with_worktree_checkout_policy(mut self, policy: LocationCheckoutPolicy) -> Self {
        self.worktree_checkout_policy_override = Some(policy);
        self
    }
}

fn agent_github_token() -> Option<String> {
    ["GITHUB_TOKEN", "GH_TOKEN"].into_iter().find_map(|key| {
        std::env::var(key)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    })
}

fn parse_github_issue_parts(ref_key: &str) -> Result<(String, String, String, u64), String> {
    let trimmed = ref_key.trim();
    if let Ok(canonical) =
        nession_protocol::contracts::work::v1::canonicalize_github_issue_key(trimmed)
    {
        let Some((repo_path, num_str)) = canonical.split_once('#') else {
            return Err(format!("malformed github_issue work_ref `{ref_key}`"));
        };
        let mut parts = repo_path.split('/');
        let (Some(host), Some(owner), Some(repo)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("malformed github_issue work_ref `{ref_key}`"));
        };
        let number: u64 = num_str
            .parse()
            .map_err(|_| format!("invalid issue number in github_issue work_ref `{ref_key}`"))?;
        if number == 0 {
            return Err(format!(
                "invalid issue number 0 in github_issue work_ref `{ref_key}`"
            ));
        }
        return Ok((
            host.to_string(),
            owner.to_string(),
            repo.to_string(),
            number,
        ));
    }
    let Some((owner, repo, number)) = parse_github_issue_ref(trimmed) else {
        return Err(format!("malformed github_issue work_ref `{ref_key}`"));
    };
    if number == 0 {
        return Err(format!(
            "invalid issue number 0 in github_issue work_ref `{ref_key}`"
        ));
    }
    Ok(("github.com".to_string(), owner, repo, number))
}

fn sanitize_gh_stderr(stderr: &[u8]) -> String {
    let raw = String::from_utf8_lossy(stderr);
    let redacted = redact_secret_patterns(raw.trim());
    let mut chars = redacted.chars();
    let truncated: String = chars.by_ref().take(MAX_GH_STDERR_CHARS).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

fn parse_gh_issue_view_json(
    work_ref: &WorkerWorkRef,
    expected_number: u64,
    stdout: &[u8],
) -> Result<ResolvedWorkContext, String> {
    let val: Value = serde_json::from_slice(stdout).map_err(|e| {
        format!(
            "failed to parse `gh issue view` JSON for `{}`: {e}",
            work_ref.canonical_string()
        )
    })?;
    let got_number = val.get("number").and_then(Value::as_u64).unwrap_or(0);
    if got_number != expected_number {
        return Err(format!(
            "GitHub Issue number mismatch for `{}`: expected #{expected_number}, got #{got_number}",
            work_ref.canonical_string()
        ));
    }
    let title = val
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "GitHub Issue `{}` returned an empty title",
                work_ref.canonical_string()
            )
        })?
        .to_string();
    let status = val
        .get("state")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let url = val
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let labels = val
        .get("labels")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(ResolvedWorkContext {
        work_ref: work_ref.clone(),
        title,
        status,
        url,
        labels,
        summary: None,
        body: None,
    })
}

fn is_human_blocking_waiting_reason(reason: Option<&str>) -> bool {
    reason.is_some_and(|r| {
        r == "permission_required" || r == "user_input_required" || r.starts_with("startup_")
    })
}

#[async_trait]
impl SessionRuntimeAdapter for LiveSessionRuntimeAdapter {
    async fn inspect_session(
        &self,
        agent_id: &str,
        session_name: &str,
    ) -> Result<SessionInspection, String> {
        let observed = self
            .tmux
            .tmux_dep()
            .ops()
            .list_sessions_observing()
            .await
            .map_err(|e| format!("failed to list tmux sessions: {e}"))?
            .into_iter()
            .find(|s| s.name == session_name)
            .ok_or_else(|| format!("session `{session_name}` not found"))?;
        let instance_id = observed
            .instance_id
            .ok_or_else(|| format!("session `{session_name}` has no instance_id"))?;

        let mut runtime_instance_id = None;
        let mut provider_id = None;
        let mut conversation_ref = None;
        let mut busy = false;
        let mut manually_controlled = observed.attached_clients > 0;
        let mut open_attention_reason = None;
        let mut active_dependent_work = false;
        let mut history_persisted = false;

        if let Ok(statuses) = self
            .coding_agent
            .status(StatusArguments {
                agent_id: agent_id.to_string(),
                session: session_name.to_string(),
                provider_id: None,
            })
            .await
        {
            for st in statuses {
                if let Discovery::Present { observation } = st.discovery {
                    runtime_instance_id = Some(observation.runtime_ref.runtime_instance_id);
                    provider_id = Some(st.provider_id);
                    history_persisted = matches!(observation.binding, Binding::Verified { .. });
                    conversation_ref = match observation.binding {
                        Binding::Verified { conversation_ref } => Some(conversation_ref),
                        _ => None,
                    };
                    if matches!(
                        observation.activity,
                        RuntimeActivity::Busy | RuntimeActivity::Waiting
                    ) {
                        busy = true;
                        active_dependent_work = true;
                    }
                    if matches!(
                        observation.control_mode,
                        Some(RuntimeControlMode::ObservationOnly)
                    ) || matches!(
                        observation.control_transport,
                        Some(
                            RuntimeControlTransport::ObservedPty
                                | RuntimeControlTransport::ObservationOnly
                        )
                    ) {
                        manually_controlled = true;
                    }
                    if observation.activity == RuntimeActivity::Waiting
                        && is_human_blocking_waiting_reason(observation.waiting_reason.as_deref())
                    {
                        open_attention_reason = observation.waiting_reason;
                    }
                    break;
                }
            }
        }

        Ok(SessionInspection {
            instance_id,
            runtime_instance_id,
            provider_id,
            conversation_ref,
            busy,
            manually_controlled,
            open_attention_reason,
            active_dependent_work,
            history_persisted,
        })
    }

    async fn check_read_only_enforcement(
        &self,
        provider_id: &str,
        _sandbox_profile: Option<&str>,
    ) -> Result<(), String> {
        let caps = supported_provider_capabilities(provider_id)
            .ok_or_else(|| format!("unsupported provider `{provider_id}`"))?;
        if !caps.supports_read_only_enforcement {
            return Err(format!(
                "provider `{provider_id}` cannot enforce read_only permission scope on this host"
            ));
        }
        Ok(())
    }

    async fn create_managed_session(
        &self,
        req: &ManagedSessionCreateRequest,
    ) -> Result<String, String> {
        let session_name = req.session_name.clone();
        let mut rollback_worktree: Option<AgentLocationWorktreeRemovePayload> = None;
        let effective_working_dir = if req.checkout_mode == Some(LocationCheckoutMode::Worktree) {
            let loc_path = req.working_dir.trim();
            if loc_path.is_empty() {
                return Err(
                    "checkout_mode=worktree requires a non-empty working_dir (Managed Locations do not support Git worktrees)"
                        .to_string(),
                );
            }
            let location_id = req
                .location_id
                .as_deref()
                .map(str::trim)
                .filter(|id| is_valid_location_id(id))
                .ok_or_else(|| {
                    "checkout_mode=worktree requires a valid location_id (`loc-<uuid>`)".to_string()
                })?;
            let checkout_policy = self
                .worktree_checkout_policy_override
                .clone()
                .unwrap_or_default();
            let branch = format!("timer/{session_name}");
            let created =
                crate::location_worktree::create_worktree(&AgentLocationWorktreeCreatePayload {
                    request_id: format!("timer-wt-{}", req.provenance.run_id),
                    location_id: location_id.to_string(),
                    location_path: loc_path.to_string(),
                    branch: branch.clone(),
                    base_ref: None,
                    slug: None,
                    checkout_policy: checkout_policy.clone(),
                })
                .await
                .map_err(|e| {
                    format!("failed to create isolated worktree for Timer session: {e}")
                })?;
            let wt_path = created.worktree.path.clone();
            rollback_worktree = Some(AgentLocationWorktreeRemovePayload {
                request_id: format!("timer-wt-rollback-{}", req.provenance.run_id),
                location_id: location_id.to_string(),
                location_path: loc_path.to_string(),
                worktree_path: wt_path.clone(),
                ownership: WorktreeOwnership::NessionManaged,
                checkout_policy,
                active_sibling_session_count: 0,
                rollback_empty_create: true,
                rollback_branch: Some(branch),
                base_sha: Some(created.base_sha),
            });
            wt_path
        } else {
            req.working_dir.clone()
        };
        let working_dir = match SessionManager::validate_initial_working_dir(&effective_working_dir)
        {
            Ok(dir) => dir,
            Err(e) => {
                if let Some(rb) = &rollback_worktree {
                    let _ = crate::location_worktree::remove_worktree(rb, None).await;
                }
                return Err(format!(
                    "invalid working_dir `{effective_working_dir}`: {e}"
                ));
            }
        };
        let profiles = profiles_from_snapshots(&req.env_snapshots, "timer");
        let binding = if req.env_snapshots.is_empty() {
            None
        } else {
            Some(SessionBindingInput {
                revision: 1,
                profiles: &profiles,
                snapshots: &req.env_snapshots,
            })
        };
        let initial_meta_owned = SessionInitialMetadata {
            title: Some(
                req.worker_name
                    .clone()
                    .unwrap_or_else(|| format!("Timer {}", req.provenance.timer_id)),
            ),
            description: Some(match (req.worker_id.as_deref(), req.worker_revision) {
                (Some(wid), Some(rev)) => {
                    format!(
                        "Timer {} · Worker {wid}@r{rev} · run {}",
                        req.provenance.timer_id, req.provenance.run_id
                    )
                }
                _ => format!(
                    "Timer {} · run {}",
                    req.provenance.timer_id, req.provenance.run_id
                ),
            }),
            tags: {
                let mut tags = vec!["timer".to_string(), req.provider_id.clone()];
                if req.worker_id.is_some() {
                    tags.push("worker".to_string());
                }
                tags
            },
        };
        let normalized_meta = initial_meta_owned.normalized().ok();
        let initial_ref = self
            .session_metadata
            .as_ref()
            .zip(normalized_meta.as_ref())
            .map(|(store, metadata)| InitialSessionMetadata {
                store: store.as_ref(),
                metadata,
            });
        let outcome = match self
            .tmux
            .create_session_with_options(
                &session_name,
                self.terminal_cols,
                40,
                &working_dir,
                binding,
                req.sandbox_policy.as_ref(),
                initial_ref.as_ref(),
                None,
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(e) => {
                if let Some(rb) = &rollback_worktree {
                    let _ = crate::location_worktree::remove_worktree(rb, None).await;
                }
                return Err(format!(
                    "failed to create managed session `{session_name}`: {e}"
                ));
            }
        };
        let instance_id = match outcome.instance_id {
            Some(iid) => iid,
            None => self
                .tmux
                .session_instance_id(&session_name)
                .await
                .map_err(|e| format!("failed to read managed session instance id: {e}"))?,
        };
        let ops = self.tmux.tmux_dep().ops();
        let _ = ops
            .set_option(&session_name, "@nession_origin", "timer")
            .await;
        let _ = ops
            .set_option(&session_name, "@nession_timer_id", &req.provenance.timer_id)
            .await;
        let _ = ops
            .set_option(&session_name, "@nession_run_id", &req.provenance.run_id)
            .await;
        if let Some(wid) = req.worker_id.as_deref() {
            let _ = ops
                .set_option(&session_name, "@nession_worker_id", wid)
                .await;
        }
        if let Some(rev) = req.worker_revision {
            let _ = ops
                .set_option(&session_name, "@nession_worker_revision", &rev.to_string())
                .await;
        }
        Ok(instance_id)
    }

    async fn enter_provider(
        &self,
        agent_id: &str,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        operation_request_id: &str,
        control_transport: Option<RuntimeControlTransport>,
    ) -> Result<(String, Option<ConversationRef>), String> {
        let provider_id = nession_protocol::contracts::coding_agent::CodingAgentProviderId::normalize_or_passthrough(provider_id);
        let args = EnterArguments {
            agent_id: agent_id.to_string(),
            session: session_name.to_string(),
            expected_session_instance_id: instance_id.to_string(),
            provider_id: provider_id.to_string(),
            mode: EnterAction::New,
            conversation_ref: None,
            operation_request_id: operation_request_id.to_string(),
            control_transport,
        };
        match self.coding_agent.enter(args).await {
            Ok(EnterOutcome::Entered {
                runtime_ref,
                conversation_ref,
            }) => Ok((runtime_ref.runtime_instance_id, conversation_ref)),
            Ok(EnterOutcome::Pending) => {
                let deadline = tokio::time::Instant::now() + self.enter_pending_timeout;
                loop {
                    let last_state: String;
                    match self
                        .coding_agent
                        .status(StatusArguments {
                            agent_id: agent_id.to_string(),
                            session: session_name.to_string(),
                            provider_id: Some(provider_id.to_string()),
                        })
                        .await
                    {
                        Ok(statuses) => {
                            let matching = statuses.into_iter().find(|st| {
                                nession_protocol::contracts::coding_agent::CodingAgentProviderId::normalize_or_passthrough(
                                    &st.provider_id,
                                ) == provider_id
                            });
                            if let Some(st) = matching {
                                match st.discovery {
                                    Discovery::Present { observation } => {
                                        if observation.runtime_ref.session_instance_id
                                            != instance_id
                                        {
                                            return Err(format!(
                                                "session instance changed while waiting for provider enter: expected `{instance_id}`, observed `{}`",
                                                observation.runtime_ref.session_instance_id
                                            ));
                                        }
                                        if observation.process == ProcessPresence::Running
                                            && observation.freshness == Freshness::Current
                                            && observation.activity == RuntimeActivity::Idle
                                        {
                                            match observation.binding {
                                                Binding::Verified { conversation_ref } => {
                                                    return Ok((
                                                        observation.runtime_ref.runtime_instance_id,
                                                        Some(conversation_ref),
                                                    ));
                                                }
                                                Binding::Unbound => {
                                                    return Ok((
                                                        observation.runtime_ref.runtime_instance_id,
                                                        None,
                                                    ));
                                                }
                                                other_binding => {
                                                    last_state = format!(
                                                        "present idle with binding={other_binding:?}"
                                                    );
                                                }
                                            }
                                        } else {
                                            last_state = format!(
                                                "process={:?} freshness={:?} activity={:?} binding={:?}",
                                                observation.process,
                                                observation.freshness,
                                                observation.activity,
                                                observation.binding
                                            );
                                        }
                                    }
                                    other => {
                                        last_state = format!("discovery={other:?}");
                                    }
                                }
                            } else {
                                last_state = format!("provider `{provider_id}` absent from status");
                            }
                        }
                        Err(refusal)
                            if matches!(
                                refusal,
                                Refusal::Forbidden
                                    | Refusal::InvalidArgument
                                    | Refusal::NotFound
                                    | Refusal::Unsupported
                            ) =>
                        {
                            return Err(format!(
                                "provider enter pending status poll refused: {}",
                                refusal.code()
                            ));
                        }
                        Err(refusal) => {
                            last_state = format!("status error: {}", refusal.code());
                        }
                    }

                    let now = tokio::time::Instant::now();
                    if now >= deadline {
                        return Err(format!(
                            "provider enter stayed Pending past {:?} (last state: {last_state})",
                            self.enter_pending_timeout
                        ));
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    tokio::time::sleep(self.enter_pending_poll_interval.min(remaining)).await;
                }
            }
            Ok(other) => Err(format!("provider enter did not succeed: {other:?}")),
            Err(refusal) => Err(format!("provider enter refused: {}", refusal.code())),
        }
    }

    async fn resolve_work_context(
        &self,
        work_ref: &WorkerWorkRef,
        working_dir: &str,
    ) -> Result<ResolvedWorkContext, String> {
        validate_worker_work_ref(work_ref).map_err(|e| e.message)?;
        match work_ref.kind {
            WorkerWorkRefKind::Native => Err(format!(
                "cannot resolve native work_ref `{}` without live Server context",
                work_ref.canonical_string()
            )),
            WorkerWorkRefKind::GithubIssue => {
                let (host, owner, repo, number) = parse_github_issue_parts(&work_ref.ref_key)?;
                let repo_slug = if host.eq_ignore_ascii_case("github.com") {
                    format!("{owner}/{repo}")
                } else {
                    format!("{host}/{owner}/{repo}")
                };
                let mut cmd = tokio::process::Command::new(&self.gh_bin); // not-tmux: invokes GitHub CLI (`gh issue view`) for ephemeral Work context resolution
                cmd.args([
                    "issue",
                    "view",
                    &number.to_string(),
                    "--repo",
                    &repo_slug,
                    "--json",
                    "number,title,state,url,labels",
                ])
                .env("GH_PROMPT_DISABLED", "1")
                .env("NO_COLOR", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
                let trimmed_dir = working_dir.trim();
                if !trimmed_dir.is_empty() && Path::new(trimmed_dir).is_dir() {
                    cmd.current_dir(trimmed_dir);
                }

                let output = match tokio::time::timeout(self.github_resolve_timeout, cmd.output())
                    .await
                {
                    Ok(Ok(out)) => out,
                    Ok(Err(err))
                        if err.kind() == std::io::ErrorKind::NotFound
                            && self.gh_bin == "gh"
                            && host.eq_ignore_ascii_case("github.com") =>
                    {
                        let client = nession_github::runtime::client::GithubClient::api_transport()
                            .with_token(agent_github_token());
                        let identity =
                            nession_github::runtime::remote::GithubIdentity { host, owner, repo };
                        let detail = client.issue_detail(&identity, number).await.map_err(|e| {
                            format!(
                                "failed to resolve github_issue `{}` via GitHub API fallback: {}",
                                work_ref.canonical_string(),
                                e.message
                            )
                        })?;
                        if detail.issue.number != number {
                            return Err(format!(
                                "GitHub Issue number mismatch for `{}`: expected #{number}, got #{}",
                                work_ref.canonical_string(),
                                detail.issue.number
                            ));
                        }
                        let title = detail.issue.title.trim().to_string();
                        if title.is_empty() {
                            return Err(format!(
                                "GitHub Issue `{}` returned an empty title",
                                work_ref.canonical_string()
                            ));
                        }
                        return Ok(ResolvedWorkContext {
                            work_ref: work_ref.clone(),
                            title,
                            status: Some(detail.issue.state.trim().to_ascii_lowercase())
                                .filter(|s| !s.is_empty()),
                            url: Some(detail.issue.url.trim().to_string())
                                .filter(|s| !s.is_empty()),
                            labels: detail
                                .issue
                                .labels
                                .into_iter()
                                .map(|l| l.name)
                                .filter(|n| !n.trim().is_empty())
                                .collect(),
                            summary: None,
                            body: None,
                        });
                    }
                    Ok(Err(err)) => {
                        return Err(format!(
                            "failed to invoke `{}` for github_issue `{}`: {err}",
                            self.gh_bin,
                            work_ref.canonical_string()
                        ));
                    }
                    Err(_) => {
                        return Err(format!(
                            "timed out after {:?} resolving github_issue `{}` via `{}`",
                            self.github_resolve_timeout,
                            work_ref.canonical_string(),
                            self.gh_bin
                        ));
                    }
                };

                if !output.status.success() {
                    let stderr = sanitize_gh_stderr(&output.stderr);
                    return Err(format!(
                        "`gh issue view` failed for `{}` (exit {:?}): {stderr}",
                        work_ref.canonical_string(),
                        output.status.code()
                    ));
                }
                if output.stdout.len() > MAX_GH_STDOUT_BYTES {
                    return Err(format!(
                        "`gh issue view` response for `{}` exceeded {} bytes",
                        work_ref.canonical_string(),
                        MAX_GH_STDOUT_BYTES
                    ));
                }
                parse_gh_issue_view_json(work_ref, number, &output.stdout)
            }
        }
    }

    fn current_event_cursor(&self) -> Option<String> {
        Some(self.event_outbox.latest_sequence().to_string())
    }

    async fn submit_prompt(
        &self,
        agent_id: &str,
        session_name: &str,
        instance_id: &str,
        runtime_instance_id: &str,
        provider_id: &str,
        expected_conversation_ref: Option<&ConversationRef>,
        prompt: &str,
        operation_request_id: &str,
    ) -> Result<AdapterSubmitResult, String> {
        let provider_id = nession_protocol::contracts::coding_agent::CodingAgentProviderId::normalize_or_passthrough(provider_id);
        let args = SubmitArguments {
            agent_id: agent_id.to_string(),
            session: session_name.to_string(),
            expected_session_instance_id: instance_id.to_string(),
            runtime_instance_id: runtime_instance_id.to_string(),
            provider_id: provider_id.to_string(),
            expected_conversation_ref: expected_conversation_ref.cloned(),
            prompt: prompt.to_string(),
            operation_request_id: operation_request_id.to_string(),
        };
        match self.coding_agent.submit(args).await {
            Ok(SubmitOutcome::Accepted {
                native_turn_ref,
                conversation_ref,
                ..
            }) => Ok(AdapterSubmitResult::Accepted {
                submission_receipt: native_turn_ref
                    .clone()
                    .unwrap_or_else(|| format!("accepted-{operation_request_id}")),
                native_turn_ref,
                conversation_id: Some(conversation_ref.provider_conversation_id),
            }),
            Ok(SubmitOutcome::InputDispatched) => Ok(AdapterSubmitResult::InputDispatched {
                submission_receipt: format!("dispatched-{operation_request_id}"),
            }),
            Ok(SubmitOutcome::RefusedBeforeSend { reason }) => {
                Ok(AdapterSubmitResult::RefusedBeforeSend {
                    reason: format!("{reason:?}"),
                })
            }
            Ok(SubmitOutcome::Indeterminate) => Ok(AdapterSubmitResult::Indeterminate {
                reason: "coding agent returned indeterminate submission outcome".into(),
            }),
            Err(Refusal::Conflict) => Ok(AdapterSubmitResult::RefusedBeforeSend {
                reason: "session busy or stale instance conflict".into(),
            }),
            Err(refusal) => Err(format!("coding agent submit refused: {}", refusal.code())),
        }
    }

    async fn poll_session_events(
        &self,
        session_name: &str,
        instance_id: &str,
        cursor: Option<&str>,
    ) -> Result<SessionEventPollResult, String> {
        let parsed_cursor = cursor.and_then(|raw| raw.parse::<u64>().ok());
        match self
            .event_outbox
            .poll_session_events(session_name, instance_id, parsed_cursor)
        {
            LocalSessionEventPoll::CursorExpired => Ok(SessionEventPollResult::CursorExpired),
            LocalSessionEventPoll::Events {
                events,
                next_sequence,
            } => {
                let mapped = events
                    .into_iter()
                    .map(|ev| match (ev.event_type, ev.detail) {
                        (
                            SessionEventType::ExecutionSubmitted
                            | SessionEventType::ExecutionStarted,
                            _,
                        ) => ObservedSessionEvent::ExecutionRunning {
                            native_turn_ref: ev.execution_ref,
                        },
                        (
                            SessionEventType::ExecutionCompleted,
                            SessionEventDetail::Execution { reason, .. },
                        ) => ObservedSessionEvent::ExecutionCompleted {
                            result_ref: ev.execution_ref,
                            business_outcome: reason,
                        },
                        (SessionEventType::ExecutionCompleted, _) => {
                            ObservedSessionEvent::ExecutionCompleted {
                                result_ref: ev.execution_ref,
                                business_outcome: None,
                            }
                        }
                        (
                            SessionEventType::ExecutionFailed
                            | SessionEventType::ExecutionInterrupted,
                            SessionEventDetail::Execution { reason, .. },
                        ) => ObservedSessionEvent::ExecutionFailed {
                            reason: reason.unwrap_or_else(|| "execution failed".into()),
                        },
                        (
                            SessionEventType::ExecutionFailed
                            | SessionEventType::ExecutionInterrupted,
                            _,
                        ) => ObservedSessionEvent::ExecutionFailed {
                            reason: "execution failed or interrupted".into(),
                        },
                        (
                            SessionEventType::AttentionRequired,
                            SessionEventDetail::AttentionRequired { title, summary, .. },
                        ) => ObservedSessionEvent::AttentionRequired {
                            reason: format!("{title}: {summary}"),
                        },
                        (SessionEventType::AttentionRequired, _) => {
                            ObservedSessionEvent::AttentionRequired {
                                reason: "attention required".into(),
                            }
                        }
                        (SessionEventType::AttentionResolved, _) => {
                            ObservedSessionEvent::AttentionResolved
                        }
                        (
                            SessionEventType::SessionTerminated,
                            SessionEventDetail::Lifecycle { reason, .. },
                        ) => ObservedSessionEvent::SessionTerminated {
                            reason: reason.unwrap_or_else(|| "session terminated".into()),
                        },
                        (SessionEventType::SessionTerminated, _) => {
                            ObservedSessionEvent::SessionTerminated {
                                reason: "session terminated".into(),
                            }
                        }
                        _ => ObservedSessionEvent::QuietTerminal,
                    })
                    .collect();
                Ok(SessionEventPollResult::Events {
                    events: mapped,
                    next_cursor: next_sequence.to_string(),
                })
            }
        }
    }

    async fn snapshot_session_state(
        &self,
        agent_id: &str,
        session_name: &str,
        instance_id: &str,
        _native_turn_ref: Option<&str>,
    ) -> Result<SessionSnapshotState, String> {
        match self.tmux.session_instance_id(session_name).await {
            Ok(actual) if actual == instance_id => {
                if let Ok(statuses) = self
                    .coding_agent
                    .status(StatusArguments {
                        agent_id: agent_id.to_string(),
                        session: session_name.to_string(),
                        provider_id: None,
                    })
                    .await
                {
                    for st in statuses {
                        if let Discovery::Present { observation } = st.discovery {
                            return Ok(match observation.activity {
                                RuntimeActivity::Busy => SessionSnapshotState::Running,
                                RuntimeActivity::Waiting
                                    if is_human_blocking_waiting_reason(
                                        observation.waiting_reason.as_deref(),
                                    ) =>
                                {
                                    SessionSnapshotState::WaitingAttention {
                                        reason: observation
                                            .waiting_reason
                                            .unwrap_or_else(|| "waiting for input".into()),
                                    }
                                }
                                _ => SessionSnapshotState::Unknown {
                                    reason: "awaiting authoritative #5581 execution event (never inferred from quiet terminal)".into(),
                                },
                            });
                        }
                    }
                }
                Ok(SessionSnapshotState::Unknown {
                    reason: "awaiting authoritative #5581 execution event (never inferred from quiet terminal)".into(),
                })
            }
            Ok(_) => Ok(SessionSnapshotState::Failed {
                reason: "managed session instance was replaced".into(),
            }),
            Err(_) => Ok(SessionSnapshotState::Unknown {
                reason: "session no longer visible during snapshot reconciliation".into(),
            }),
        }
    }

    async fn cancel_turn(
        &self,
        agent_id: &str,
        session_name: &str,
        instance_id: &str,
        runtime_instance_id: &str,
        provider_id: &str,
        native_turn_ref: Option<&str>,
        operation_request_id: &str,
    ) -> Result<ExecutorCancelOutcome, String> {
        let args = CancelArguments {
            agent_id: agent_id.to_string(),
            session: session_name.to_string(),
            expected_session_instance_id: instance_id.to_string(),
            runtime_instance_id: runtime_instance_id.to_string(),
            provider_id: provider_id.to_string(),
            expected_conversation_ref: None,
            expected_native_turn_ref: native_turn_ref.map(str::to_string),
            operation_request_id: operation_request_id.to_string(),
        };
        match self.coding_agent.cancel(args).await {
            Ok(CancelOutcome::Confirmed) => Ok(ExecutorCancelOutcome::Stopped {
                reason: Some("coding agent turn cancellation confirmed".into()),
            }),
            Ok(CancelOutcome::Requested) => Ok(ExecutorCancelOutcome::Ambiguous {
                reason: "cancellation requested but not yet confirmed stopped".into(),
            }),
            Ok(other) => Ok(ExecutorCancelOutcome::Ambiguous {
                reason: format!("cancellation outcome ambiguous: {other:?}"),
            }),
            Err(refusal) => Ok(ExecutorCancelOutcome::Ambiguous {
                reason: format!("cancel refused: {}", refusal.code()),
            }),
        }
    }

    async fn terminate_managed_session(
        &self,
        session_name: &str,
        expected_instance_id: &str,
    ) -> Result<(), String> {
        let actual = self
            .tmux
            .session_instance_id(session_name)
            .await
            .map_err(|e| format!("cannot verify instance before cleanup: {e}"))?;
        if actual != expected_instance_id {
            return Err(format!(
                "replacement fenced: expected `{expected_instance_id}`, live is `{actual}`"
            ));
        }
        self.tmux
            .kill_session(session_name)
            .await
            .map_err(|e| format!("failed to terminate managed session `{session_name}`: {e}"))
    }
}

/// Durable in-process state tracking ownership & `keep_session` fences per run.
#[derive(Debug, Clone)]
struct ManagedSessionEntry {
    agent_id: String,
    session_name: String,
    session_instance_id: String,
    runtime_instance_id: String,
    provider_id: String,
    mode: SessionExecutorMode,
    cleanup_policy: SessionCleanupPolicy,
    keep_session: bool,
    cleaned_up: bool,
}

/// P0 `session` v1 [`TimerExecutorHandler`] registered in the single canonical
/// [`super::executor::ExecutorRegistry`] (#5675).
pub struct SessionExecutor {
    adapter: Arc<dyn SessionRuntimeAdapter>,
    availability: TimerExecutorAvailability,
    availability_reason: Option<String>,
    managed: Mutex<BTreeMap<String, ManagedSessionEntry>>,
}

impl SessionExecutor {
    pub fn new(adapter: Arc<dyn SessionRuntimeAdapter>) -> Self {
        Self {
            adapter,
            availability: TimerExecutorAvailability::Available,
            availability_reason: None,
            managed: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn unavailable(adapter: Arc<dyn SessionRuntimeAdapter>, reason: impl Into<String>) -> Self {
        Self {
            adapter,
            availability: TimerExecutorAvailability::Unavailable,
            availability_reason: Some(reason.into()),
            managed: Mutex::new(BTreeMap::new()),
        }
    }

    /// JSON Schema matching [`SessionExecutorConfig`] strictly (`additionalProperties: false`).
    pub fn input_schema() -> Value {
        json!({
            "type": "object",
            "required": ["mode", "prompt"],
            "additionalProperties": false,
            "properties": {
                "mode": { "type": "string", "enum": ["existing_session", "new_session"] },
                "prompt": { "type": "string" },
                "target_session": { "type": "string" },
                "target_instance_id": { "type": "string" },
                "expected_conversation_id": { "type": "string" },
                "project_id": { "type": "string" },
                "workspace_template": { "type": "string" },
                "provider_id": {
                    "type": "string",
                    "enum": nession_protocol::contracts::coding_agent::CodingAgentProviderId::legacy_compat_input_values()
                },
                "model": { "type": "string" },
                "account_ref": { "type": "string" },
                "env_profile": { "type": "string" },
                "sandbox_profile": { "type": "string" },
                "permission_scope": { "type": "string", "enum": ["read_only", "workspace_write"] },
                "cleanup_policy": { "type": "string", "enum": ["reclaim_on_success", "retain_always"] }
            }
        })
    }

    fn parse_config(raw: &Value) -> Result<SessionExecutorConfig, ExecutorError> {
        serde_json::from_value(raw.clone())
            .map_err(|e| ExecutorError::blocked(format!("invalid session executor config: {e}")))
    }

    /// Race-safe managed Session reclaim enforcing all 9 safety conditions.
    pub async fn try_reclaim_managed_session(
        &self,
        ctx: &ExecutorFinalizeContext,
    ) -> ExecutorFinalizeReceipt {
        let entry = {
            let Ok(guard) = self.managed.lock() else {
                return ExecutorFinalizeReceipt {
                    cleanup_status: Some(TimerSessionCleanupStatus::Failed),
                    cleanup_note: Some("managed session lock poisoned".into()),
                };
            };
            guard.get(&ctx.run_id).cloned()
        };

        let Some(entry) = entry else {
            return ExecutorFinalizeReceipt::default();
        };

        // 1. Existing/borrowed Sessions are NEVER auto-reclaimed.
        if entry.mode == SessionExecutorMode::ExistingSession {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::NotApplicable),
                cleanup_note: None,
            };
        }

        // 2 & 7. Keep-session flag or retain_always fences auto-reclaim.
        if entry.keep_session || ctx.keep_session {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::DetachedKeepSession),
                cleanup_note: Some("management detached via keep_session".into()),
            };
        }
        if entry.cleanup_policy == SessionCleanupPolicy::RetainAlways {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("cleanup_policy=retain_always".into()),
            };
        }
        if entry.cleaned_up {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Reclaimed),
                cleanup_note: None,
            };
        }

        // 3. Only confirmed success permits auto-reclaim.
        if !ctx.succeeded {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("run did not succeed; session retained".into()),
            };
        }

        // 4. Durable result/history must exist before reclaiming.
        if ctx.result_ref.is_none() {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("no durable result_ref recorded; session retained".into()),
            };
        }

        // 5, 6, 8, 9. Re-verify live incarnation, ownership, attention, takeover,
        // dependent work, and persisted history right before termination.
        let insp = match self
            .adapter
            .inspect_session(&entry.agent_id, &entry.session_name)
            .await
        {
            Ok(i) => i,
            Err(err) => {
                return ExecutorFinalizeReceipt {
                    cleanup_status: Some(TimerSessionCleanupStatus::Failed),
                    cleanup_note: Some(format!("inspect failed during cleanup: {err}")),
                };
            }
        };
        if insp.instance_id != entry.session_instance_id {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("replacement fenced: live instance_id changed".into()),
            };
        }
        if insp.open_attention_reason.is_some() {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("pending attention request prevents reclaim".into()),
            };
        }
        if insp.manually_controlled {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("human takeover detected; session retained".into()),
            };
        }
        if insp.active_dependent_work {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("active dependent/background work prevents reclaim".into()),
            };
        }
        if !insp.history_persisted {
            return ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Retained),
                cleanup_note: Some("conversation history not durably persisted".into()),
            };
        }

        // Atomic final fence against a concurrent keep_session call.
        {
            let Ok(guard) = self.managed.lock() else {
                return ExecutorFinalizeReceipt {
                    cleanup_status: Some(TimerSessionCleanupStatus::Failed),
                    cleanup_note: Some("managed session lock poisoned".into()),
                };
            };
            if let Some(latest) = guard.get(&ctx.run_id) {
                if latest.keep_session {
                    return ExecutorFinalizeReceipt {
                        cleanup_status: Some(TimerSessionCleanupStatus::DetachedKeepSession),
                        cleanup_note: Some("keep_session won race before terminate".into()),
                    };
                }
            }
        }

        match self
            .adapter
            .terminate_managed_session(&entry.session_name, &entry.session_instance_id)
            .await
        {
            Ok(()) => {
                if let Ok(mut guard) = self.managed.lock() {
                    if let Some(e) = guard.get_mut(&ctx.run_id) {
                        e.cleaned_up = true;
                    }
                }
                ExecutorFinalizeReceipt {
                    cleanup_status: Some(TimerSessionCleanupStatus::Reclaimed),
                    cleanup_note: None,
                }
            }
            Err(err) => ExecutorFinalizeReceipt {
                cleanup_status: Some(TimerSessionCleanupStatus::Failed),
                cleanup_note: Some(format!("managed session terminate failed: {err}")),
            },
        }
    }
}

#[async_trait]
impl TimerExecutorHandler for SessionExecutor {
    fn descriptor(&self) -> TimerExecutorDescriptor {
        TimerExecutorDescriptor {
            executor_type: SESSION_EXECUTOR_TYPE.into(),
            executor_version: SESSION_EXECUTOR_VERSION,
            owner: "core.session".into(),
            description: "P0 intelligent Session Executor (existing & new managed Sessions)".into(),
            input_schema: Self::input_schema(),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "session_name": { "type": "string" },
                    "session_instance_id": { "type": "string" },
                    "provider_id": { "type": "string" },
                    "conversation_id": { "type": "string" },
                    "native_turn_ref": { "type": "string" },
                    "business_outcome": { "type": "string" },
                    "cleanup_status": { "type": "string" }
                }
            }),
            portability: vec!["linux".into(), "macos".into()],
            availability: self.availability,
            availability_reason: self.availability_reason.clone(),
            required_permissions: vec![SESSION_EXECUTOR_PERMISSION.into()],
            side_effect: TimerExecutorSideEffect::Mutating,
            supports_idempotent_replay: false,
            supports_cancellation: true,
        }
    }

    fn validate_config(
        &self,
        config: &Value,
        ctx: &ExecutorValidationContext,
    ) -> Result<(), ExecutorError> {
        let parsed = Self::parse_config(config)?;
        validate_session_executor_config(&parsed, &ctx.owner_kind, &ctx.owner_id)
            .map_err(|e| ExecutorError::blocked(e.message))
    }

    async fn prepare(
        &self,
        ctx: &ExecutorInvocationContext,
    ) -> Result<ExecutorPrepareReceipt, ExecutorError> {
        let cfg = Self::parse_config(&ctx.config)?;
        if cfg.permission_scope == SessionPermissionScope::ReadOnly {
            if let Some(provider_id) = cfg.provider_id.as_deref() {
                let canonical = nession_protocol::contracts::coding_agent::CodingAgentProviderId::normalize_or_passthrough(provider_id);
                self.adapter
                    .check_read_only_enforcement(canonical, cfg.sandbox_profile.as_deref())
                    .await
                    .map_err(ExecutorError::blocked)?;
            }
        }
        Ok(ExecutorPrepareReceipt {
            prepared_ref: Some(format!("session-prep-{}", ctx.run_id)),
            env_keys: Vec::new(),
            work_ref_status: Some("none".into()),
            detail: None,
        })
    }

    async fn start(
        &self,
        ctx: &ExecutorInvocationContext,
    ) -> Result<ExecutorStartReceipt, ExecutorError> {
        let cfg = Self::parse_config(&ctx.config)?;
        match cfg.mode {
            SessionExecutorMode::ExistingSession => self.start_existing(ctx, cfg).await,
            SessionExecutorMode::NewSession => self.start_new(ctx, cfg).await,
        }
    }

    async fn observe(
        &self,
        ctx: &ExecutorObserveContext,
    ) -> Result<ExecutorObservation, ExecutorError> {
        let (Some(session_name), Some(instance_id)) = (
            ctx.session_name.as_deref(),
            ctx.session_instance_id.as_deref(),
        ) else {
            return Ok(ExecutorObservation::Unknown {
                reason: "missing session identity for observation".into(),
                session_meta: None,
            });
        };

        let poll = self
            .adapter
            .poll_session_events(session_name, instance_id, ctx.event_cursor.as_deref())
            .await
            .map_err(ExecutorError::unknown)?;

        match poll {
            SessionEventPollResult::Events {
                events,
                next_cursor,
            } => {
                let mut outcome: Option<ExecutorObservation> = None;
                let mut quiet_ticks: u32 = 0;
                for ev in events {
                    match ev {
                        ObservedSessionEvent::QuietTerminal => {
                            // Never infer completion from quiet terminal output.
                            quiet_ticks = quiet_ticks.saturating_add(1);
                        }
                        ObservedSessionEvent::ExecutionRunning { .. } => {
                            outcome = Some(ExecutorObservation::Running {
                                session_meta: Some(ExecutorSessionMeta {
                                    event_cursor: Some(next_cursor.clone()),
                                    ..Default::default()
                                }),
                            });
                        }
                        ObservedSessionEvent::AttentionRequired { reason } => {
                            outcome = Some(ExecutorObservation::WaitingAttention {
                                reason: reason.clone(),
                                session_meta: Some(ExecutorSessionMeta {
                                    event_cursor: Some(next_cursor.clone()),
                                    attention_reason: Some(reason),
                                    ..Default::default()
                                }),
                            });
                        }
                        ObservedSessionEvent::AttentionResolved => {
                            outcome = Some(ExecutorObservation::Running {
                                session_meta: Some(ExecutorSessionMeta {
                                    event_cursor: Some(next_cursor.clone()),
                                    attention_reason: None,
                                    ..Default::default()
                                }),
                            });
                        }
                        ObservedSessionEvent::ExecutionCompleted {
                            result_ref,
                            business_outcome,
                        } => {
                            outcome = Some(ExecutorObservation::Completed {
                                result_ref,
                                result_summary: business_outcome.clone(),
                                raw_log: None,
                                session_meta: Some(ExecutorSessionMeta {
                                    event_cursor: Some(next_cursor.clone()),
                                    business_outcome,
                                    attention_reason: None,
                                    ..Default::default()
                                }),
                            });
                        }
                        ObservedSessionEvent::ExecutionFailed { reason } => {
                            outcome = Some(ExecutorObservation::Failed {
                                reason: reason.clone(),
                                raw_log: None,
                                session_meta: Some(ExecutorSessionMeta {
                                    event_cursor: Some(next_cursor.clone()),
                                    business_outcome: Some(reason),
                                    ..Default::default()
                                }),
                            });
                        }
                        ObservedSessionEvent::SessionTerminated { reason } => {
                            outcome = Some(ExecutorObservation::Unknown {
                                reason: format!(
                                    "session terminated before authoritative completion: {reason}"
                                ),
                                session_meta: Some(ExecutorSessionMeta {
                                    event_cursor: Some(next_cursor.clone()),
                                    ..Default::default()
                                }),
                            });
                        }
                    }
                }
                let mut obs = outcome.unwrap_or_else(|| ExecutorObservation::Running {
                    session_meta: Some(ExecutorSessionMeta {
                        event_cursor: Some(next_cursor),
                        ..Default::default()
                    }),
                });
                if quiet_ticks > 0 {
                    match &mut obs {
                        ExecutorObservation::Running { session_meta }
                        | ExecutorObservation::WaitingAttention { session_meta, .. }
                        | ExecutorObservation::Completed { session_meta, .. }
                        | ExecutorObservation::Failed { session_meta, .. }
                        | ExecutorObservation::Unknown { session_meta, .. } => {
                            let meta =
                                session_meta.get_or_insert_with(ExecutorSessionMeta::default);
                            meta.quiet_terminal_ticks =
                                meta.quiet_terminal_ticks.saturating_add(quiet_ticks);
                        }
                    }
                }
                Ok(obs)
            }
            SessionEventPollResult::CursorExpired => {
                match self
                    .adapter
                    .snapshot_session_state(
                        "",
                        session_name,
                        instance_id,
                        ctx.native_turn_ref.as_deref(),
                    )
                    .await
                    .map_err(ExecutorError::unknown)?
                {
                    SessionSnapshotState::Running => {
                        Ok(ExecutorObservation::Running { session_meta: None })
                    }
                    SessionSnapshotState::WaitingAttention { reason } => {
                        Ok(ExecutorObservation::WaitingAttention {
                            reason: reason.clone(),
                            session_meta: Some(ExecutorSessionMeta {
                                attention_reason: Some(reason),
                                ..Default::default()
                            }),
                        })
                    }
                    SessionSnapshotState::Completed {
                        result_ref,
                        business_outcome,
                    } => Ok(ExecutorObservation::Completed {
                        result_ref,
                        result_summary: business_outcome.clone(),
                        raw_log: None,
                        session_meta: Some(ExecutorSessionMeta {
                            business_outcome,
                            ..Default::default()
                        }),
                    }),
                    SessionSnapshotState::Failed { reason } => Ok(ExecutorObservation::Failed {
                        reason,
                        raw_log: None,
                        session_meta: None,
                    }),
                    SessionSnapshotState::Unknown { reason } => Ok(ExecutorObservation::Unknown {
                        reason,
                        session_meta: None,
                    }),
                }
            }
        }
    }

    async fn cancel(
        &self,
        ctx: &ExecutorCancelContext,
    ) -> Result<ExecutorCancelOutcome, ExecutorError> {
        let entry = self
            .managed
            .lock()
            .ok()
            .and_then(|g| g.get(&ctx.run_id).cloned());
        let (Some(entry), Some(native_turn_ref)) = (entry, ctx.native_turn_ref.as_deref()) else {
            return Ok(ExecutorCancelOutcome::Ambiguous {
                reason: "missing active runtime binding to confirm cancellation".into(),
            });
        };
        self.adapter
            .cancel_turn(
                &entry.agent_id,
                &entry.session_name,
                &entry.session_instance_id,
                &entry.runtime_instance_id,
                &entry.provider_id,
                Some(native_turn_ref),
                &format!("cancel-{}", ctx.run_id),
            )
            .await
            .map_err(ExecutorError::unknown)
    }

    async fn finalize(
        &self,
        ctx: &ExecutorFinalizeContext,
    ) -> Result<ExecutorFinalizeReceipt, ExecutorError> {
        Ok(self.try_reclaim_managed_session(ctx).await)
    }

    async fn on_keep_session(&self, run_id: &str) -> Result<(), ExecutorError> {
        if let Ok(mut guard) = self.managed.lock() {
            if let Some(entry) = guard.get_mut(run_id) {
                entry.keep_session = true;
            }
        }
        Ok(())
    }
}

impl SessionExecutor {
    async fn start_existing(
        &self,
        ctx: &ExecutorInvocationContext,
        cfg: SessionExecutorConfig,
    ) -> Result<ExecutorStartReceipt, ExecutorError> {
        let target_session = cfg
            .target_session
            .ok_or_else(|| ExecutorError::blocked("missing target_session"))?;
        let target_instance_id = cfg
            .target_instance_id
            .ok_or_else(|| ExecutorError::blocked("missing target_instance_id"))?;

        let insp = self
            .adapter
            .inspect_session(&ctx.agent_id, &target_session)
            .await
            .map_err(ExecutorError::blocked)?;

        if insp.instance_id != target_instance_id {
            return Err(ExecutorError::blocked(format!(
                "stale Session instance for `{target_session}`: expected `{target_instance_id}`, live is `{}`",
                insp.instance_id
            )));
        }
        if let Some(expected_conv) = cfg.expected_conversation_id.as_deref() {
            if insp.conversation_id() != Some(expected_conv) {
                return Err(ExecutorError::blocked(format!(
                    "conversation identity mismatch for `{target_session}`: expected `{expected_conv}`"
                )));
            }
        }
        if insp.busy {
            return Err(ExecutorError::blocked(format!(
                "target Session `{target_session}` is busy; refusing concurrent prompt injection"
            )));
        }
        if insp.manually_controlled {
            return Err(ExecutorError::blocked(format!(
                "target Session `{target_session}` is manually controlled; refusing automated prompt injection"
            )));
        }

        let inspected_conv_id = insp.conversation_id().map(str::to_string);
        let provider_id = cfg
            .provider_id
            .or(insp.provider_id)
            .map(|raw| {
                nession_protocol::contracts::coding_agent::CodingAgentProviderId::normalize_or_passthrough(&raw).to_string()
            })
            .ok_or_else(|| {
                ExecutorError::blocked("unable to resolve provider_id for existing session")
            })?;

        let runtime_instance_id = insp.runtime_instance_id.ok_or_else(|| {
            ExecutorError::blocked(format!(
                "target Session `{target_session}` has no active Coding Agent runtime_instance_id"
            ))
        })?;
        let submit = self
            .adapter
            .submit_prompt(
                &ctx.agent_id,
                &target_session,
                &insp.instance_id,
                &runtime_instance_id,
                &provider_id,
                insp.conversation_ref.as_ref(),
                &cfg.prompt,
                &ctx.idempotency_key,
            )
            .await
            .map_err(ExecutorError::unknown)?;

        match submit {
            AdapterSubmitResult::Accepted {
                submission_receipt,
                native_turn_ref,
                conversation_id,
            } => {
                let conv = conversation_id.or(inspected_conv_id);
                if let Ok(mut guard) = self.managed.lock() {
                    guard.insert(
                        ctx.run_id.clone(),
                        ManagedSessionEntry {
                            agent_id: ctx.agent_id.clone(),
                            session_name: target_session.clone(),
                            session_instance_id: insp.instance_id.clone(),
                            runtime_instance_id: runtime_instance_id.clone(),
                            provider_id: provider_id.clone(),
                            mode: SessionExecutorMode::ExistingSession,
                            cleanup_policy: SessionCleanupPolicy::RetainAlways,
                            keep_session: true,
                            cleaned_up: false,
                        },
                    );
                }
                Ok(ExecutorStartReceipt::InFlight {
                    submission_receipt,
                    external_ref: native_turn_ref.clone(),
                    session_meta: Some(ExecutorSessionMeta {
                        session_name: Some(target_session),
                        session_instance_id: Some(insp.instance_id),
                        runtime_instance_id: Some(runtime_instance_id),
                        provider_id: Some(provider_id),
                        conversation_id: conv,
                        native_turn_ref,
                        cleanup_status: Some(TimerSessionCleanupStatus::NotApplicable),
                        keep_session: Some(true),
                        ..Default::default()
                    }),
                })
            }
            AdapterSubmitResult::InputDispatched { submission_receipt } => {
                Ok(ExecutorStartReceipt::InFlight {
                    submission_receipt,
                    external_ref: None,
                    session_meta: Some(ExecutorSessionMeta {
                        session_name: Some(target_session),
                        session_instance_id: Some(insp.instance_id),
                        runtime_instance_id: Some(runtime_instance_id),
                        provider_id: Some(provider_id),
                        conversation_id: inspected_conv_id,
                        cleanup_status: Some(TimerSessionCleanupStatus::NotApplicable),
                        keep_session: Some(true),
                        ..Default::default()
                    }),
                })
            }
            AdapterSubmitResult::RefusedBeforeSend { reason } => Err(ExecutorError::failed(reason)),
            AdapterSubmitResult::Indeterminate { reason } => Err(ExecutorError::unknown(reason)),
        }
    }

    async fn start_new(
        &self,
        ctx: &ExecutorInvocationContext,
        cfg: SessionExecutorConfig,
    ) -> Result<ExecutorStartReceipt, ExecutorError> {
        let project_id = cfg
            .project_id
            .ok_or_else(|| ExecutorError::blocked("missing project_id"))?;
        let raw_provider_id = cfg
            .provider_id
            .ok_or_else(|| ExecutorError::blocked("missing provider_id"))?;
        let provider_id =
            nession_protocol::contracts::coding_agent::CodingAgentProviderId::parse_legacy_compat(
                &raw_provider_id,
            )
            .map(|p| p.as_str().to_string())
            .ok_or_else(|| {
                ExecutorError::blocked(format!("unsupported provider_id `{raw_provider_id}`"))
            })?;
        let session_name = format!("timer-{}", ctx.run_id);

        let provenance = TimerSessionProvenance {
            origin: SessionOrigin::Timer,
            owner_ref: ctx.timer_id.clone(),
            timer_id: ctx.timer_id.clone(),
            run_id: ctx.run_id.clone(),
            managed_policy: cfg.cleanup_policy,
            managed_revision: ctx.config_revision,
            keep_session: false,
        };

        let instance_id = self
            .adapter
            .create_managed_session(&ManagedSessionCreateRequest {
                session_name: session_name.clone(),
                project_id,
                location_id: cfg.location_id.clone(),
                checkout_mode: cfg.checkout_mode,
                working_dir: std::env::current_dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| "/tmp".into()),
                env_snapshots: Vec::new(),
                sandbox_policy: None,
                workspace_template: cfg.workspace_template,
                provider_id: provider_id.clone(),
                launch_mode: WorkerLaunchMode::ManagedAcp,
                model: cfg.model,
                account_ref: cfg.account_ref,
                env_profile: cfg.env_profile,
                sandbox_profile: cfg.sandbox_profile,
                permission_scope: cfg.permission_scope,
                provenance,
                worker_id: None,
                worker_revision: None,
                worker_name: None,
                work_ref: None,
            })
            .await
            .map_err(ExecutorError::failed)?;

        let (runtime_instance_id, entered_conv_ref) = self
            .adapter
            .enter_provider(
                &ctx.agent_id,
                &session_name,
                &instance_id,
                &provider_id,
                &format!("enter-{}", ctx.run_id),
                None,
            )
            .await
            .map_err(ExecutorError::failed)?;
        let entered_conv_id = entered_conv_ref
            .as_ref()
            .map(|c| c.provider_conversation_id.clone());

        let submit = self
            .adapter
            .submit_prompt(
                &ctx.agent_id,
                &session_name,
                &instance_id,
                &runtime_instance_id,
                &provider_id,
                entered_conv_ref.as_ref(),
                &cfg.prompt,
                &ctx.idempotency_key,
            )
            .await
            .map_err(ExecutorError::unknown)?;

        match submit {
            AdapterSubmitResult::Accepted {
                submission_receipt,
                native_turn_ref,
                conversation_id,
            } => {
                let conv = conversation_id.or(entered_conv_id);
                if let Ok(mut guard) = self.managed.lock() {
                    guard.insert(
                        ctx.run_id.clone(),
                        ManagedSessionEntry {
                            agent_id: ctx.agent_id.clone(),
                            session_name: session_name.clone(),
                            session_instance_id: instance_id.clone(),
                            runtime_instance_id,
                            provider_id: provider_id.clone(),
                            mode: SessionExecutorMode::NewSession,
                            cleanup_policy: cfg.cleanup_policy,
                            keep_session: false,
                            cleaned_up: false,
                        },
                    );
                }
                Ok(ExecutorStartReceipt::InFlight {
                    submission_receipt,
                    external_ref: native_turn_ref.clone(),
                    session_meta: Some(ExecutorSessionMeta {
                        session_name: Some(session_name),
                        session_instance_id: Some(instance_id),
                        provider_id: Some(provider_id),
                        conversation_id: conv,
                        native_turn_ref,
                        cleanup_status: Some(TimerSessionCleanupStatus::Pending),
                        keep_session: Some(false),
                        ..Default::default()
                    }),
                })
            }
            AdapterSubmitResult::InputDispatched { submission_receipt } => {
                if let Ok(mut guard) = self.managed.lock() {
                    guard.insert(
                        ctx.run_id.clone(),
                        ManagedSessionEntry {
                            agent_id: ctx.agent_id.clone(),
                            session_name: session_name.clone(),
                            session_instance_id: instance_id.clone(),
                            runtime_instance_id,
                            provider_id: provider_id.clone(),
                            mode: SessionExecutorMode::NewSession,
                            cleanup_policy: cfg.cleanup_policy,
                            keep_session: false,
                            cleaned_up: false,
                        },
                    );
                }
                Ok(ExecutorStartReceipt::InFlight {
                    submission_receipt,
                    external_ref: None,
                    session_meta: Some(ExecutorSessionMeta {
                        session_name: Some(session_name),
                        session_instance_id: Some(instance_id),
                        provider_id: Some(provider_id),
                        conversation_id: entered_conv_id,
                        cleanup_status: Some(TimerSessionCleanupStatus::Pending),
                        keep_session: Some(false),
                        ..Default::default()
                    }),
                })
            }
            AdapterSubmitResult::RefusedBeforeSend { reason } => Err(ExecutorError::failed(reason)),
            AdapterSubmitResult::Indeterminate { reason } => Err(ExecutorError::unknown(reason)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeRuntime {
        sessions: Mutex<BTreeMap<String, SessionInspection>>,
        submit_mode: Mutex<AdapterSubmitResult>,
        poll_mode: Mutex<SessionEventPollResult>,
        snapshot_mode: Mutex<SessionSnapshotState>,
        cancel_mode: Mutex<ExecutorCancelOutcome>,
        fail_terminate: Mutex<Option<String>>,
        read_only_ok: Mutex<bool>,
        submit_calls: AtomicUsize,
        terminate_calls: AtomicUsize,
    }

    impl FakeRuntime {
        fn new() -> Self {
            Self {
                sessions: Mutex::new(BTreeMap::new()),
                submit_mode: Mutex::new(AdapterSubmitResult::Accepted {
                    submission_receipt: "rcpt-1".into(),
                    native_turn_ref: Some("turn-1".into()),
                    conversation_id: Some("conv-1".into()),
                }),
                poll_mode: Mutex::new(SessionEventPollResult::Events {
                    events: vec![ObservedSessionEvent::QuietTerminal],
                    next_cursor: "cur-1".into(),
                }),
                snapshot_mode: Mutex::new(SessionSnapshotState::Unknown {
                    reason: "no authoritative completion".into(),
                }),
                cancel_mode: Mutex::new(ExecutorCancelOutcome::Stopped {
                    reason: Some("confirmed".into()),
                }),
                fail_terminate: Mutex::new(None),
                read_only_ok: Mutex::new(true),
                submit_calls: AtomicUsize::new(0),
                terminate_calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl SessionRuntimeAdapter for FakeRuntime {
        async fn inspect_session(
            &self,
            _agent_id: &str,
            session_name: &str,
        ) -> Result<SessionInspection, String> {
            self.sessions
                .lock()
                .unwrap()
                .get(session_name)
                .cloned()
                .ok_or_else(|| "missing".into())
        }

        async fn check_read_only_enforcement(
            &self,
            _provider_id: &str,
            _sandbox_profile: Option<&str>,
        ) -> Result<(), String> {
            if *self.read_only_ok.lock().unwrap() {
                Ok(())
            } else {
                Err("read_only enforcement unavailable".into())
            }
        }

        async fn create_managed_session(
            &self,
            req: &ManagedSessionCreateRequest,
        ) -> Result<String, String> {
            let inst = format!("inst-{}", req.provenance.run_id);
            self.sessions.lock().unwrap().insert(
                req.session_name.clone(),
                SessionInspection {
                    instance_id: inst.clone(),
                    runtime_instance_id: Some(format!("rt-{inst}")),
                    provider_id: Some(req.provider_id.clone()),
                    conversation_ref: Some(ConversationRef {
                        scope: nession_coding_agent::HistoryScope {
                            agent_id: "agent-a".into(),
                            provider_id: req.provider_id.clone(),
                            storage_scope_id: "scope-new".into(),
                        },
                        provider_conversation_id: "conv-new".into(),
                    }),
                    busy: false,
                    manually_controlled: false,
                    open_attention_reason: None,
                    active_dependent_work: false,
                    history_persisted: true,
                },
            );
            Ok(inst)
        }

        async fn enter_provider(
            &self,
            agent_id: &str,
            _session_name: &str,
            instance_id: &str,
            provider_id: &str,
            _operation_request_id: &str,
            _control_transport: Option<RuntimeControlTransport>,
        ) -> Result<(String, Option<ConversationRef>), String> {
            Ok((
                format!("rt-{instance_id}"),
                Some(ConversationRef {
                    scope: nession_coding_agent::HistoryScope {
                        agent_id: agent_id.into(),
                        provider_id: provider_id.into(),
                        storage_scope_id: "scope-new".into(),
                    },
                    provider_conversation_id: "conv-new".into(),
                }),
            ))
        }

        async fn submit_prompt(
            &self,
            _agent_id: &str,
            _session_name: &str,
            _instance_id: &str,
            _runtime_instance_id: &str,
            _provider_id: &str,
            _expected_conversation_ref: Option<&ConversationRef>,
            _prompt: &str,
            _operation_request_id: &str,
        ) -> Result<AdapterSubmitResult, String> {
            self.submit_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.submit_mode.lock().unwrap().clone())
        }

        async fn poll_session_events(
            &self,
            _session_name: &str,
            _instance_id: &str,
            _cursor: Option<&str>,
        ) -> Result<SessionEventPollResult, String> {
            Ok(self.poll_mode.lock().unwrap().clone())
        }

        async fn snapshot_session_state(
            &self,
            _agent_id: &str,
            _session_name: &str,
            _instance_id: &str,
            _native_turn_ref: Option<&str>,
        ) -> Result<SessionSnapshotState, String> {
            Ok(self.snapshot_mode.lock().unwrap().clone())
        }

        async fn cancel_turn(
            &self,
            _agent_id: &str,
            _session_name: &str,
            _instance_id: &str,
            _runtime_instance_id: &str,
            _provider_id: &str,
            _native_turn_ref: Option<&str>,
            _operation_request_id: &str,
        ) -> Result<ExecutorCancelOutcome, String> {
            Ok(self.cancel_mode.lock().unwrap().clone())
        }

        async fn terminate_managed_session(
            &self,
            session_name: &str,
            expected_instance_id: &str,
        ) -> Result<(), String> {
            self.terminate_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(err) = self.fail_terminate.lock().unwrap().clone() {
                return Err(err);
            }
            let mut sessions = self.sessions.lock().unwrap();
            let cur = sessions
                .get(session_name)
                .ok_or_else(|| "missing".to_string())?;
            if cur.instance_id != expected_instance_id {
                return Err("replaced".into());
            }
            sessions.remove(session_name);
            Ok(())
        }
    }

    fn inv_ctx(run_id: &str, config: Value) -> ExecutorInvocationContext {
        ExecutorInvocationContext {
            run_id: run_id.into(),
            timer_id: "timer-s1".into(),
            agent_id: "agent-a".into(),
            epoch: 1,
            desired_revision: 1,
            config_revision: 1,
            planned_slot_ms: 1000,
            attempt: 1,
            idempotency_key: format!("idem-{run_id}"),
            config,
            granted_permissions: vec![SESSION_EXECUTOR_PERMISSION.into()],
            fencing_token: "agent-a:1:1".into(),
            materialized: None,
            resolved_work_context: None,
        }
    }

    #[tokio::test]
    async fn existing_session_validates_instance_skips_busy_manual_and_never_reclaims() {
        let rt = Arc::new(FakeRuntime::new());
        rt.sessions.lock().unwrap().insert(
            "sess-a".into(),
            SessionInspection {
                instance_id: "inst-live".into(),
                runtime_instance_id: Some("rt-live".into()),
                provider_id: Some("claude-code".into()),
                conversation_ref: Some(ConversationRef {
                    scope: nession_coding_agent::HistoryScope {
                        agent_id: "agent-a".into(),
                        provider_id: "claude".into(),
                        storage_scope_id: "scope-1".into(),
                    },
                    provider_conversation_id: "conv-1".into(),
                }),
                busy: false,
                manually_controlled: false,
                open_attention_reason: None,
                active_dependent_work: false,
                history_persisted: true,
            },
        );
        let exec = SessionExecutor::new(rt.clone());
        let cfg = json!({
            "mode": "existing_session",
            "prompt": "Summarize open diffs",
            "target_session": "sess-a",
            "target_instance_id": "inst-stale",
            "expected_conversation_id": "conv-1",
            "provider_id": "claude-code",
            "cleanup_policy": "retain_always"
        });
        assert!(exec.start(&inv_ctx("run-stale", cfg)).await.is_err());

        // Busy / manual control refused without submit
        rt.sessions.lock().unwrap().get_mut("sess-a").unwrap().busy = true;
        let ok_cfg = json!({
            "mode": "existing_session",
            "prompt": "Summarize open diffs",
            "target_session": "sess-a",
            "target_instance_id": "inst-live",
            "expected_conversation_id": "conv-1",
            "provider_id": "claude-code",
            "cleanup_policy": "retain_always"
        });
        assert!(exec
            .start(&inv_ctx("run-busy", ok_cfg.clone()))
            .await
            .is_err());
        rt.sessions.lock().unwrap().get_mut("sess-a").unwrap().busy = false;
        rt.sessions
            .lock()
            .unwrap()
            .get_mut("sess-a")
            .unwrap()
            .manually_controlled = true;
        assert!(exec
            .start(&inv_ctx("run-manual", ok_cfg.clone()))
            .await
            .is_err());
        assert_eq!(rt.submit_calls.load(Ordering::SeqCst), 0);

        // Clean idle submit succeeds and NEVER auto-reclaims
        rt.sessions
            .lock()
            .unwrap()
            .get_mut("sess-a")
            .unwrap()
            .manually_controlled = false;
        let started = exec.start(&inv_ctx("run-ok", ok_cfg)).await.unwrap();
        assert!(matches!(started, ExecutorStartReceipt::InFlight { .. }));
        let fin = exec
            .finalize(&ExecutorFinalizeContext {
                run_id: "run-ok".into(),
                timer_id: "timer-s1".into(),
                submission_receipt: Some("rcpt-1".into()),
                succeeded: true,
                result_ref: Some("res-1".into()),
                keep_session: false,
            })
            .await
            .unwrap();
        assert_eq!(
            fin.cleanup_status,
            Some(TimerSessionCleanupStatus::NotApplicable)
        );
        assert_eq!(rt.terminate_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn new_session_reclaim_keep_race_replacement_fence_and_cursor_fallback() {
        let rt = Arc::new(FakeRuntime::new());
        let exec = SessionExecutor::new(rt.clone());
        let cfg = json!({
            "mode": "new_session",
            "prompt": "Run read-only audit",
            "project_id": "proj-1",
            "provider_id": "claude-code",
            "sandbox_profile": "read_only",
            "permission_scope": "read_only",
            "cleanup_policy": "reclaim_on_success"
        });

        // Quiet terminal never completes
        let started = exec.start(&inv_ctx("run-1", cfg.clone())).await.unwrap();
        assert!(matches!(started, ExecutorStartReceipt::InFlight { .. }));
        let obs = exec
            .observe(&ExecutorObserveContext {
                run_id: "run-1".into(),
                timer_id: "timer-s1".into(),
                submission_receipt: Some("rcpt-1".into()),
                external_ref: Some("turn-1".into()),
                event_cursor: None,
                session_name: Some("timer-run-1".into()),
                session_instance_id: Some("inst-run-1".into()),
                runtime_instance_id: Some("rt-inst-run-1".into()),
                provider_id: Some("claude-code".into()),
                native_turn_ref: Some("turn-1".into()),
            })
            .await
            .unwrap();
        assert!(matches!(obs, ExecutorObservation::Running { .. }));

        // Expired cursor triggers snapshot fallback
        *rt.poll_mode.lock().unwrap() = SessionEventPollResult::CursorExpired;
        *rt.snapshot_mode.lock().unwrap() = SessionSnapshotState::Completed {
            result_ref: Some("res-1".into()),
            business_outcome: Some("audit ok".into()),
        };
        let obs2 = exec
            .observe(&ExecutorObserveContext {
                run_id: "run-1".into(),
                timer_id: "timer-s1".into(),
                submission_receipt: Some("rcpt-1".into()),
                external_ref: Some("turn-1".into()),
                event_cursor: Some("expired".into()),
                session_name: Some("timer-run-1".into()),
                session_instance_id: Some("inst-run-1".into()),
                runtime_instance_id: Some("rt-inst-run-1".into()),
                provider_id: Some("claude-code".into()),
                native_turn_ref: Some("turn-1".into()),
            })
            .await
            .unwrap();
        assert!(matches!(obs2, ExecutorObservation::Completed { .. }));

        // Keep session detaches and fences reclaim
        exec.on_keep_session("run-1").await.unwrap();
        let fin_kept = exec
            .finalize(&ExecutorFinalizeContext {
                run_id: "run-1".into(),
                timer_id: "timer-s1".into(),
                submission_receipt: Some("rcpt-1".into()),
                succeeded: true,
                result_ref: Some("res-1".into()),
                keep_session: false,
            })
            .await
            .unwrap();
        assert_eq!(
            fin_kept.cleanup_status,
            Some(TimerSessionCleanupStatus::DetachedKeepSession)
        );
        assert_eq!(rt.terminate_calls.load(Ordering::SeqCst), 0);

        // Replacement fenced
        exec.start(&inv_ctx("run-2", cfg.clone())).await.unwrap();
        rt.sessions
            .lock()
            .unwrap()
            .get_mut("timer-run-2")
            .unwrap()
            .instance_id = "inst-replaced".into();
        let fin_rep = exec
            .finalize(&ExecutorFinalizeContext {
                run_id: "run-2".into(),
                timer_id: "timer-s1".into(),
                submission_receipt: Some("rcpt-1".into()),
                succeeded: true,
                result_ref: Some("res-2".into()),
                keep_session: false,
            })
            .await
            .unwrap();
        assert_eq!(
            fin_rep.cleanup_status,
            Some(TimerSessionCleanupStatus::Retained)
        );

        // Clean success reclaims; failed cleanup reports Failed independently
        exec.start(&inv_ctx("run-3", cfg.clone())).await.unwrap();
        let fin_ok = exec
            .finalize(&ExecutorFinalizeContext {
                run_id: "run-3".into(),
                timer_id: "timer-s1".into(),
                submission_receipt: Some("rcpt-1".into()),
                succeeded: true,
                result_ref: Some("res-3".into()),
                keep_session: false,
            })
            .await
            .unwrap();
        assert_eq!(
            fin_ok.cleanup_status,
            Some(TimerSessionCleanupStatus::Reclaimed)
        );

        // Read-only enforcement refusal fails closed in prepare
        *rt.read_only_ok.lock().unwrap() = false;
        assert!(exec.prepare(&inv_ctx("run-ro", cfg)).await.is_err());

        // Indeterminate submit becomes possible_external_side_effect=true (unknown)
        *rt.read_only_ok.lock().unwrap() = true;
        *rt.submit_mode.lock().unwrap() = AdapterSubmitResult::Indeterminate {
            reason: "socket dropped during submit".into(),
        };
        let err = exec
            .start(&inv_ctx(
                "run-indet",
                json!({
                    "mode": "new_session",
                    "prompt": "Run check",
                    "project_id": "proj-1",
                    "provider_id": "claude-code",
                    "permission_scope": "read_only"
                }),
            ))
            .await
            .unwrap_err();
        assert!(err.possible_external_side_effect);
    }

    struct PendingTestProvider {
        provider_id: String,
        status_calls: AtomicUsize,
        status_script: Mutex<Vec<Discovery>>,
        enter_outcome: Mutex<EnterOutcome>,
    }

    #[async_trait]
    impl nession_coding_agent::Provider for PendingTestProvider {
        fn descriptor(&self) -> nession_coding_agent::ProviderDescriptor {
            nession_coding_agent::ProviderDescriptor {
                provider_id: self.provider_id.clone(),
                display_name: "Test Provider".into(),
            }
        }

        async fn status(
            &self,
            _target: &nession_coding_agent::SessionRef,
        ) -> Result<Discovery, Refusal> {
            let idx = self.status_calls.fetch_add(1, Ordering::SeqCst);
            let script = self.status_script.lock().unwrap();
            Ok(script
                .get(idx)
                .or_else(|| script.last())
                .cloned()
                .unwrap_or(Discovery::Absent))
        }

        async fn enter(
            &self,
            _target: &nession_coding_agent::EnterTarget,
        ) -> Result<EnterOutcome, Refusal> {
            Ok(self.enter_outcome.lock().unwrap().clone())
        }

        async fn submit(
            &self,
            target: &nession_coding_agent::GuardedRuntime,
            _prompt: &str,
        ) -> SubmitOutcome {
            let conv = target
                .expected_conversation_ref
                .clone()
                .expect("bound submit must receive verified conversation_ref");
            SubmitOutcome::Accepted {
                conversation_ref: conv,
                native_turn_ref: Some("turn-5909".into()),
            }
        }

        async fn cancel(
            &self,
            _target: &nession_coding_agent::CancelTarget,
        ) -> Result<CancelOutcome, Refusal> {
            Ok(CancelOutcome::Confirmed)
        }

        async fn exit(
            &self,
            _target: &nession_coding_agent::GuardedRuntime,
        ) -> Result<nession_coding_agent::ExitOutcome, Refusal> {
            Ok(nession_coding_agent::ExitOutcome::Exited)
        }

        async fn conversations(
            &self,
            _scope: &nession_coding_agent::HistoryScope,
        ) -> Result<nession_coding_agent::HistorySnapshot, Refusal> {
            Ok(nession_coding_agent::HistorySnapshot {
                generation: "g1".into(),
                completeness: nession_coding_agent::Completeness::Complete,
                items: vec![],
            })
        }

        async fn messages(
            &self,
            _conversation_ref: &ConversationRef,
        ) -> Result<nession_coding_agent::MessageSnapshot, Refusal> {
            Err(Refusal::NotFound)
        }
    }

    struct FixedScopeResolver;
    #[async_trait]
    impl nession_coding_agent::HistoryScopeResolver for FixedScopeResolver {
        async fn resolve(
            &self,
            agent_id: &str,
            provider_id: &str,
            _selector: nession_coding_agent::HistorySelector<'_>,
        ) -> Result<nession_coding_agent::HistoryScope, Refusal> {
            Ok(nession_coding_agent::HistoryScope {
                agent_id: agent_id.into(),
                provider_id: provider_id.into(),
                storage_scope_id: "sealed-scope-5909".into(),
            })
        }
    }

    fn make_live_observation(
        agent_id: &str,
        session: &str,
        session_instance_id: &str,
        runtime_instance_id: &str,
        provider_id: &str,
        activity: RuntimeActivity,
        binding: Binding,
    ) -> Discovery {
        Discovery::Present {
            observation: Box::new(nession_coding_agent::RuntimeObservation {
                runtime_ref: nession_coding_agent::RuntimeRef {
                    target: nession_coding_agent::SessionRef {
                        agent_id: agent_id.into(),
                        session: session.into(),
                    },
                    session_instance_id: session_instance_id.into(),
                    runtime_instance_id: runtime_instance_id.into(),
                    provider_id: provider_id.into(),
                },
                process: ProcessPresence::Running,
                activity,
                waiting_reason: None,
                native_turn_ref: None,
                binding,
                observed_at: chrono::Utc::now(),
                source: nession_coding_agent::ObservationSource::Provider,
                freshness: Freshness::Current,
                control_mode: Some(RuntimeControlMode::NativeManaged),
                recovery_hint: None,
                control_transport: Some(RuntimeControlTransport::NativeAcp),
                delivery_guarantee: None,
                binding_reason: None,
                last_verified_conversation_ref: None,
            }),
        }
    }

    #[cfg(unix)]
    fn build_fake_tmux_for_session(
        dir: &Path,
        session_name: &str,
        instance_id: &str,
    ) -> (crate::test_support::FakeTmux, Arc<SessionManager>) {
        let script = format!(
            "case \"$1\" in\n\
             list-sessions) echo \"{session_name}|{instance_id}|||1000|1|0|120|40|/tmp|zsh\" ;;\n\
             new-session) exit 0 ;;\n\
             set-option) exit 0 ;;\n\
             display-message) echo \"{instance_id}\" ;;\n\
             *) exit 0 ;;\n\
             esac"
        );
        let fake = crate::test_support::FakeTmux::new(dir, &script);
        let mgr = Arc::new(crate::test_support::manager_with_fake(&fake));
        (fake, mgr)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn live_adapter_polls_pending_enter_and_round_trips_sealed_storage_scope_id() {
        let dir = tempfile::tempdir().unwrap();
        let (_fake, tmux) = build_fake_tmux_for_session(dir.path(), "s-5909", "inst-5909");
        let conv_ref = ConversationRef {
            scope: nession_coding_agent::HistoryScope {
                agent_id: "agent-a".into(),
                provider_id: "claude".into(),
                storage_scope_id: "sealed-scope-5909".into(),
            },
            provider_conversation_id: "conv-5909".into(),
        };
        let provider = Arc::new(PendingTestProvider {
            provider_id: "claude".into(),
            status_calls: AtomicUsize::new(0),
            // First status (enter's initial check): Absent; second: Absent; third: Present+Idle+Verified.
            status_script: Mutex::new(vec![
                Discovery::Absent,
                Discovery::Absent,
                make_live_observation(
                    "agent-a",
                    "s-5909",
                    "inst-5909",
                    "rt-5909",
                    "claude",
                    RuntimeActivity::Idle,
                    Binding::Verified {
                        conversation_ref: conv_ref.clone(),
                    },
                ),
            ]),
            enter_outcome: Mutex::new(EnterOutcome::Pending),
        });
        let endpoint = Arc::new(
            CodingAgentEndpoint::new(
                "agent-a",
                Arc::clone(&tmux),
                crate::execution::mutation_scheduler(),
                vec![provider as Arc<dyn nession_coding_agent::Provider>],
                Arc::new(FixedScopeResolver),
            )
            .unwrap(),
        );
        let outbox = SessionEventOutbox::in_memory("agent-a");
        let adapter = LiveSessionRuntimeAdapter::new(tmux, endpoint, outbox)
            .with_enter_polling(Duration::from_secs(2), Duration::from_millis(10));

        // 1. enter_provider must poll status on Pending and preserve full sealed ConversationRef.
        let (rt_id, entered_conv) = adapter
            .enter_provider(
                "agent-a",
                "s-5909",
                "inst-5909",
                "claude",
                "op-enter-5909",
                Some(RuntimeControlTransport::NativeAcp),
            )
            .await
            .expect("Pending enter must converge via status polling");
        assert_eq!(rt_id, "rt-5909");
        assert_eq!(entered_conv.as_ref(), Some(&conv_ref));

        // 2. inspect_session must preserve exact sealed ConversationRef.
        let insp = adapter
            .inspect_session("agent-a", "s-5909")
            .await
            .expect("inspect_session succeeds");
        assert_eq!(insp.conversation_ref.as_ref(), Some(&conv_ref));

        // 3. submit_prompt with real ConversationRef succeeds through real CodingAgentService.
        let submit_ok = adapter
            .submit_prompt(
                "agent-a",
                "s-5909",
                "inst-5909",
                "rt-5909",
                "claude",
                insp.conversation_ref.as_ref(),
                "hello",
                "op-submit-ok",
            )
            .await
            .expect("submit with sealed storage_scope_id succeeds");
        assert!(matches!(
            submit_ok,
            AdapterSubmitResult::Accepted {
                conversation_id: Some(ref id),
                ..
            } if id == "conv-5909"
        ));

        // 4. Empty fabricated storage_scope_id is rejected by CodingAgentService (InvalidArgument).
        let empty_scope = ConversationRef {
            scope: nession_coding_agent::HistoryScope {
                agent_id: "agent-a".into(),
                provider_id: "claude".into(),
                storage_scope_id: String::new(),
            },
            provider_conversation_id: "conv-5909".into(),
        };
        let err_empty = adapter
            .submit_prompt(
                "agent-a",
                "s-5909",
                "inst-5909",
                "rt-5909",
                "claude",
                Some(&empty_scope),
                "hello",
                "op-submit-empty",
            )
            .await
            .unwrap_err();
        assert!(err_empty.contains("invalid_argument"), "got: {err_empty}");

        // 5. Omitting conversation_ref on bound runtime returns Conflict.
        let res_none = adapter
            .submit_prompt(
                "agent-a",
                "s-5909",
                "inst-5909",
                "rt-5909",
                "claude",
                None,
                "hello",
                "op-submit-none",
            )
            .await
            .expect("Conflict maps to RefusedBeforeSend");
        assert!(matches!(
            res_none,
            AdapterSubmitResult::RefusedBeforeSend { .. }
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn live_adapter_pending_enter_times_out_and_fails_fast_on_instance_change() {
        let dir = tempfile::tempdir().unwrap();
        let (_fake, tmux) = build_fake_tmux_for_session(dir.path(), "s-to", "inst-expected");

        // Timeout case: stays Absent forever.
        let provider_absent = Arc::new(PendingTestProvider {
            provider_id: "claude".into(),
            status_calls: AtomicUsize::new(0),
            status_script: Mutex::new(vec![Discovery::Absent]),
            enter_outcome: Mutex::new(EnterOutcome::Pending),
        });
        let endpoint_absent = Arc::new(
            CodingAgentEndpoint::new(
                "agent-a",
                Arc::clone(&tmux),
                crate::execution::mutation_scheduler(),
                vec![provider_absent as Arc<dyn nession_coding_agent::Provider>],
                Arc::new(FixedScopeResolver),
            )
            .unwrap(),
        );
        let adapter_absent = LiveSessionRuntimeAdapter::new(
            Arc::clone(&tmux),
            endpoint_absent,
            SessionEventOutbox::in_memory("agent-a"),
        )
        .with_enter_polling(Duration::from_millis(80), Duration::from_millis(15));
        let err_timeout = adapter_absent
            .enter_provider("agent-a", "s-to", "inst-expected", "claude", "op-to", None)
            .await
            .unwrap_err();
        assert!(
            err_timeout.contains("stayed Pending"),
            "expected timeout error, got: {err_timeout}"
        );

        // Instance-change case: fails closed immediately without waiting for timeout.
        let provider_replaced = Arc::new(PendingTestProvider {
            provider_id: "claude".into(),
            status_calls: AtomicUsize::new(0),
            status_script: Mutex::new(vec![
                Discovery::Absent,
                make_live_observation(
                    "agent-a",
                    "s-to",
                    "inst-REPLACED",
                    "rt-replaced",
                    "claude",
                    RuntimeActivity::Idle,
                    Binding::Unbound,
                ),
            ]),
            enter_outcome: Mutex::new(EnterOutcome::Pending),
        });
        let endpoint_replaced = Arc::new(
            CodingAgentEndpoint::new(
                "agent-a",
                Arc::clone(&tmux),
                crate::execution::mutation_scheduler(),
                vec![provider_replaced as Arc<dyn nession_coding_agent::Provider>],
                Arc::new(FixedScopeResolver),
            )
            .unwrap(),
        );
        let adapter_replaced = LiveSessionRuntimeAdapter::new(
            tmux,
            endpoint_replaced,
            SessionEventOutbox::in_memory("agent-a"),
        )
        .with_enter_polling(Duration::from_secs(5), Duration::from_millis(15));
        let started = tokio::time::Instant::now();
        let err_replaced = adapter_replaced
            .enter_provider("agent-a", "s-to", "inst-expected", "claude", "op-rep", None)
            .await
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(
            err_replaced.contains("session instance changed"),
            "expected instance change error, got: {err_replaced}"
        );
    }

    #[cfg(unix)]
    fn init_temp_git_repo(repo_dir: &Path) {
        std::fs::create_dir_all(repo_dir).unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(repo_dir)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .expect("git must succeed");
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-b", "main"]);
        std::fs::write(repo_dir.join("README.md"), "hello\n").unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "-m", "initial"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn live_adapter_create_managed_session_creates_isolated_worktree_and_validates_inputs() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("repo");
        let wt_base = tmp.path().join("wt-base");
        init_temp_git_repo(&repo_dir);

        let marker = tmp.path().join("session-created");
        let fake_script = format!(
            "case \"$1\" in\n\
             has-session) [ -f \"{}\" ] && exit 0 || exit 1 ;;\n\
             list-sessions) [ -f \"{}\" ] && echo \"timer-run-wt|inst-wt|||1000|1|0|120|40|/tmp|zsh\" ; exit 0 ;;\n\
             new-session) touch \"{}\" && exit 0 ;;\n\
             set-option) exit 0 ;;\n\
             show-option) echo \"inst-wt\" ;;\n\
             display-message) echo \"inst-wt\" ;;\n\
             *) exit 0 ;;\n\
             esac",
            marker.display(),
            marker.display(),
            marker.display(),
        );
        let fake = crate::test_support::FakeTmux::new(tmp.path(), &fake_script);
        let tmux = Arc::new(crate::test_support::manager_with_fake(&fake));
        let endpoint = Arc::new(
            CodingAgentEndpoint::new(
                "agent-a",
                Arc::clone(&tmux),
                crate::execution::mutation_scheduler(),
                vec![],
                Arc::new(FixedScopeResolver),
            )
            .unwrap(),
        );
        let adapter = LiveSessionRuntimeAdapter::new(
            tmux,
            endpoint,
            SessionEventOutbox::in_memory("agent-a"),
        )
        .with_worktree_checkout_policy(LocationCheckoutPolicy {
            worktree_base_dir: Some(wt_base.to_string_lossy().into_owned()),
            default_base_ref: Some("main".to_string()),
            fetch_before_worktree: false,
            ..LocationCheckoutPolicy::default()
        });

        let base_req = ManagedSessionCreateRequest {
            session_name: "timer-run-wt".into(),
            project_id: "proj-1".into(),
            location_id: Some("loc-59095909-5909-4909-8909-590959095909".into()),
            checkout_mode: Some(LocationCheckoutMode::Worktree),
            working_dir: repo_dir.to_string_lossy().into_owned(),
            env_snapshots: vec![],
            sandbox_policy: None,
            workspace_template: None,
            provider_id: "claude".into(),
            launch_mode: WorkerLaunchMode::ManagedAcp,
            model: None,
            account_ref: None,
            env_profile: None,
            sandbox_profile: None,
            permission_scope: SessionPermissionScope::ReadOnly,
            provenance: TimerSessionProvenance {
                origin: SessionOrigin::Timer,
                owner_ref: "timer-wt".into(),
                timer_id: "timer-wt".into(),
                run_id: "run-wt".into(),
                managed_policy: SessionCleanupPolicy::ReclaimOnSuccess,
                managed_revision: 1,
                keep_session: false,
            },
            worker_id: Some("worker-wt".into()),
            worker_revision: Some(1),
            worker_name: Some("WT Worker".into()),
            work_ref: None,
        };

        // Missing location_id fails closed before calling tmux.
        let mut missing_loc = base_req.clone();
        missing_loc.location_id = None;
        assert!(adapter.create_managed_session(&missing_loc).await.is_err());

        // Empty working_dir (Managed Location) fails closed before calling tmux.
        let mut empty_dir = base_req.clone();
        empty_dir.working_dir = String::new();
        assert!(adapter.create_managed_session(&empty_dir).await.is_err());
        assert!(fake.calls().is_empty());

        // Valid request creates isolated worktree and launches tmux inside it (not repo root).
        let _inst = adapter
            .create_managed_session(&base_req)
            .await
            .expect("create_managed_session with Worktree succeeds");
        let stdins = fake.stdins();
        let new_session_line = stdins
            .iter()
            .flat_map(|s| s.lines())
            .find(|line| line.contains("new-session"))
            .unwrap_or_else(|| {
                panic!("new-session must be submitted via source-file stdin; stdins: {stdins:?}")
            });
        let canon_wt_base = std::fs::canonicalize(&wt_base).unwrap();
        let canon_repo = std::fs::canonicalize(&repo_dir).unwrap();
        let wt_entries: Vec<std::path::PathBuf> = std::fs::read_dir(&canon_wt_base)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(
            wt_entries.len(),
            1,
            "expected exactly one isolated worktree in {canon_wt_base:?}, got {wt_entries:?}"
        );
        let launched_dir = std::fs::canonicalize(&wt_entries[0]).unwrap();
        assert!(launched_dir.starts_with(&canon_wt_base));
        assert_ne!(launched_dir, canon_repo);
        assert!(launched_dir.join(".git").is_file());
        assert!(
            new_session_line.contains(&launched_dir.to_string_lossy().into_owned()),
            "expected new-session command to target worktree {launched_dir:?}, got: {new_session_line}"
        );
        assert!(
            !new_session_line.contains(&format!("-c {}", canon_repo.display()))
                && !new_session_line.contains(&format!("-c '{}'", canon_repo.display()))
                && !new_session_line.contains(&format!("-c \"{}\"", canon_repo.display())),
            "new-session must not launch in repo root {canon_repo:?}: {new_session_line}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn live_adapter_resolve_work_context_handles_success_offline_timeout_bad_json_and_native()
    {
        let tmp = tempfile::tempdir().unwrap();
        let (_fake, tmux) = build_fake_tmux_for_session(tmp.path(), "s-gh", "inst-gh");
        let endpoint = Arc::new(
            CodingAgentEndpoint::new(
                "agent-a",
                Arc::clone(&tmux),
                crate::execution::mutation_scheduler(),
                vec![],
                Arc::new(FixedScopeResolver),
            )
            .unwrap(),
        );
        let outbox = SessionEventOutbox::in_memory("agent-a");
        let gh_ref = WorkerWorkRef {
            kind: WorkerWorkRefKind::GithubIssue,
            ref_key: "github.com/BestNathan/nession#5909".into(),
        };

        // 1. Valid gh output returns title/status/url/labels and NEVER caches body.
        let gh_ok = tmp.path().join("gh-ok");
        crate::test_support::install_via_a_child(
            &gh_ok,
            "#!/bin/sh\nprintf '%s' '{\"number\":5909,\"title\":\"Fix scope\",\"state\":\"OPEN\",\"url\":\"https://github.com/BestNathan/nession/issues/5909\",\"labels\":[{\"name\":\"bug\"}],\"body\":\"must not cache\"}'\n",
        )
        .unwrap();
        let adapter_ok = LiveSessionRuntimeAdapter::new(
            Arc::clone(&tmux),
            Arc::clone(&endpoint),
            Arc::clone(&outbox),
        )
        .with_gh_bin(gh_ok.to_string_lossy().into_owned(), Duration::from_secs(2));
        let resolved = adapter_ok.resolve_work_context(&gh_ref, "").await.unwrap();
        assert_eq!(resolved.title, "Fix scope");
        assert_eq!(resolved.status.as_deref(), Some("open"));
        assert_eq!(
            resolved.url.as_deref(),
            Some("https://github.com/BestNathan/nession/issues/5909")
        );
        assert_eq!(resolved.labels, vec!["bug".to_string()]);
        assert_eq!(resolved.body, None);
        assert_eq!(resolved.summary, None);

        // 2. Non-zero exit (offline / auth error) fails closed without fabricating context.
        let gh_fail = tmp.path().join("gh-fail");
        crate::test_support::install_via_a_child(
            &gh_fail,
            "#!/bin/sh\necho 'network unreachable token=ghp_secret123' >&2\nexit 1\n",
        )
        .unwrap();
        let adapter_fail = LiveSessionRuntimeAdapter::new(
            Arc::clone(&tmux),
            Arc::clone(&endpoint),
            Arc::clone(&outbox),
        )
        .with_gh_bin(
            gh_fail.to_string_lossy().into_owned(),
            Duration::from_secs(2),
        );
        let err_fail = adapter_fail
            .resolve_work_context(&gh_ref, "")
            .await
            .unwrap_err();
        assert!(
            !err_fail.contains("ghp_secret123"),
            "stderr leaked secret: {err_fail}"
        );

        // 3. Timeout fails closed.
        let gh_slow = tmp.path().join("gh-slow");
        crate::test_support::install_via_a_child(&gh_slow, "#!/bin/sh\nsleep 2\n").unwrap();
        let adapter_slow = LiveSessionRuntimeAdapter::new(
            Arc::clone(&tmux),
            Arc::clone(&endpoint),
            Arc::clone(&outbox),
        )
        .with_gh_bin(
            gh_slow.to_string_lossy().into_owned(),
            Duration::from_millis(80),
        );
        let err_slow = adapter_slow
            .resolve_work_context(&gh_ref, "")
            .await
            .unwrap_err();
        assert!(err_slow.contains("timed out"), "got: {err_slow}");

        // 4. Mismatched issue number fails closed.
        let gh_mismatch = tmp.path().join("gh-mismatch");
        crate::test_support::install_via_a_child(
            &gh_mismatch,
            "#!/bin/sh\nprintf '%s' '{\"number\":9999,\"title\":\"Wrong\"}'\n",
        )
        .unwrap();
        let adapter_mismatch = LiveSessionRuntimeAdapter::new(
            Arc::clone(&tmux),
            Arc::clone(&endpoint),
            Arc::clone(&outbox),
        )
        .with_gh_bin(
            gh_mismatch.to_string_lossy().into_owned(),
            Duration::from_secs(2),
        );
        assert!(adapter_mismatch
            .resolve_work_context(&gh_ref, "")
            .await
            .is_err());

        // 5. Empty title fails closed.
        let gh_empty = tmp.path().join("gh-empty");
        crate::test_support::install_via_a_child(
            &gh_empty,
            "#!/bin/sh\nprintf '%s' '{\"number\":5909,\"title\":\"   \"}'\n",
        )
        .unwrap();
        let adapter_empty = LiveSessionRuntimeAdapter::new(
            Arc::clone(&tmux),
            Arc::clone(&endpoint),
            Arc::clone(&outbox),
        )
        .with_gh_bin(
            gh_empty.to_string_lossy().into_owned(),
            Duration::from_secs(2),
        );
        assert!(adapter_empty
            .resolve_work_context(&gh_ref, "")
            .await
            .is_err());

        // 6. Native work_ref fails closed without live Server context.
        let native_ref = WorkerWorkRef {
            kind: WorkerWorkRefKind::Native,
            ref_key: "work-11111111-1111-4111-8111-111111111111".into(),
        };
        assert!(adapter_ok
            .resolve_work_context(&native_ref, "")
            .await
            .is_err());
    }
}
