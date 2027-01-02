//! Unified `WorkerLauncher` (#5770): single canonical launch path shared by
//! manual `server.worker.run`, `#2541` Work dispatch, and downstream `#5771`
//! Timer `worker_execution`.
//!
//! Always delegates Session creation to `ConnectionHandler::create_with_project_context`
//! so real resolved working directories, `#170` / `#3649` ENV snapshots, Sandbox
//! launch barriers, durable Worker provenance, configured `provider_id` +
//! `launch_mode`, and automatic `#2541` `Work <-> Session` bindings apply
//! uniformly in both Project and Direct modes.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use nession_protocol::contracts::coding_agent::capabilities::{
    CapabilityAvailability, CodingAgentOperation,
};
use nession_protocol::contracts::coding_agent::commands::{
    CommandEnvelope, EnterModeV2, EnterRequestV2, ExecutionOutcome, NativeSubmitStatus,
    SubmitContentBlock, SubmitRequestV2, TransportAckStatus,
};
use nession_protocol::contracts::coding_agent::common::{
    BindingState, CodingAgentConversationRef, CodingAgentSessionRef, ControlMode, ControlTransport,
    RuntimeLifecycleState,
};
use nession_protocol::contracts::coding_agent::queries::StatusRequestV2;
use nession_protocol::contracts::coding_agent::CodingAgentProviderId;
use nession_protocol::contracts::env::v1::{EnvFileRef, EnvSource};
use nession_protocol::contracts::sandbox::v1::SandboxPolicy;
use nession_protocol::contracts::session::v1::{
    ClientSessionCreatePayload, ClientSessionCreateResponsePayload, EnvSelectionMode,
    SessionCreateScope, SessionInitialMetadata,
};
use nession_protocol::contracts::worker::v1::{
    validate_worker_definition, validate_worker_run, SessionWorkerProvenance, WorkerDefinition,
    WorkerEnvSelection, WorkerErrorKind, WorkerLaunchMode, WorkerProviderId, WorkerRunPayload,
    WorkerRunResponsePayload, WorkerTarget, WorkerWorkSessionBindingReceipt,
};
use nession_protocol::ProtocolMessage;
use nession_runtime::frame::WsFrame;

use crate::sandbox_policy::SandboxPolicyCatalog;
use crate::server::handler::{ConnectionHandler, HandlerAction};
use crate::worker::prompt_composer::PromptComposer;
use crate::worker::service::WorkerServiceError;
use crate::worker::work_resolver::{LiveWorkContextResolver, WorkContextResolver};

/// Outcome returned by [`WorkerLauncher::launch`].
#[derive(Debug, Clone)]
pub struct WorkerLaunchOutcome {
    pub response: WorkerRunResponsePayload,
}

/// Resolved concrete launch target derived from a [`WorkerDefinition`].
#[derive(Debug, Clone)]
pub struct ResolvedWorkerTarget {
    pub project_id: Option<String>,
    pub location_id: Option<String>,
    pub checkout_mode: Option<nession_protocol::contracts::project::v1::LocationCheckoutMode>,
    pub project_row: Option<crate::db::ProjectRow>,
    pub agent_id: String,
    pub working_dir: Option<String>,
    pub env_selection_mode: EnvSelectionMode,
    pub env_files: Vec<EnvFileRef>,
    /// Explicit Sandbox policy to forward on `ClientSessionCreatePayload`
    /// (populated for Direct Workers with `sandbox_profile`, or Project Workers
    /// whose Project does not declare its own `sandbox_policy_ref`).
    pub sandbox_policy: Option<SandboxPolicy>,
}

const DEFAULT_PENDING_ENTER_POLL_INTERVAL: Duration = Duration::from_millis(250);
const DEFAULT_PENDING_ENTER_POLL_TIMEOUT_SECS: u64 = 60;
const STATUS_POLL_RPC_MAX_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy)]
struct PendingEnterPollPolicy {
    timeout: Duration,
    interval: Duration,
}

fn pending_enter_poll_overrides() -> &'static Mutex<HashMap<String, PendingEnterPollPolicy>> {
    static OVERRIDES: OnceLock<Mutex<HashMap<String, PendingEnterPollPolicy>>> = OnceLock::new();
    OVERRIDES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Scoped per-`worker_id` override for `Pending` enter `status_v2` polling.
#[must_use = "dropping this guard immediately clears the scoped pending-enter poll policy"]
pub struct PendingEnterPollGuard {
    worker_id: String,
}

impl Drop for PendingEnterPollGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = pending_enter_poll_overrides().lock() {
            map.remove(&self.worker_id);
        }
    }
}

fn pending_enter_poll_policy(worker: &WorkerDefinition) -> (Duration, Duration) {
    if let Ok(map) = pending_enter_poll_overrides().lock() {
        if let Some(policy) = map.get(&worker.worker_id) {
            return (policy.timeout, policy.interval);
        }
    }
    (
        Duration::from_secs(
            worker
                .default_timeout_seconds
                .min(DEFAULT_PENDING_ENTER_POLL_TIMEOUT_SECS),
        ),
        DEFAULT_PENDING_ENTER_POLL_INTERVAL,
    )
}

/// Canonical Worker launcher.
pub struct WorkerLauncher;

impl WorkerLauncher {
    /// Install a concurrency-safe, scoped `status_v2` polling timeout and
    /// interval override for `worker_id` (used by deterministic integration
    /// tests without mutating process-wide environment variables).
    pub fn scope_pending_enter_poll_policy(
        worker_id: impl Into<String>,
        timeout: Duration,
        interval: Duration,
    ) -> PendingEnterPollGuard {
        let worker_id = worker_id.into();
        if let Ok(mut map) = pending_enter_poll_overrides().lock() {
            map.insert(
                worker_id.clone(),
                PendingEnterPollPolicy { timeout, interval },
            );
        }
        PendingEnterPollGuard { worker_id }
    }
    /// Resolve a Worker's target, ENV selection mode, and Sandbox launch
    /// barrier before any Session side effect occurs.
    pub async fn resolve_target(
        db: &crate::db::Database,
        sandbox_policies: &SandboxPolicyCatalog,
        worker: &WorkerDefinition,
    ) -> Result<ResolvedWorkerTarget, WorkerServiceError> {
        validate_worker_definition(worker)
            .map_err(|e| WorkerServiceError::new(e.kind, e.message))?;

        let (project_id, location_id, checkout_mode, project_row, agent_id, working_dir) =
            match &worker.target {
                WorkerTarget::Project {
                    project_id,
                    location_id,
                    checkout_mode,
                    agent_id,
                    path,
                } => {
                    let project = db
                        .get_project(project_id)
                        .await
                        .map_err(|e| {
                            WorkerServiceError::new(
                                WorkerErrorKind::Unavailable,
                                format!("Failed to load Project `{project_id}`: {e}"),
                            )
                        })?
                        .ok_or_else(|| {
                            WorkerServiceError::new(
                                WorkerErrorKind::NotFound,
                                format!("Project `{project_id}` not found"),
                            )
                        })?;

                    let location = if let Some(loc_id) = location_id.as_deref() {
                        project
                        .locations
                        .iter()
                        .find(|loc| loc.location_id == loc_id)
                        .ok_or_else(|| {
                            WorkerServiceError::new(
                                WorkerErrorKind::NotFound,
                                format!("Project `{project_id}` has no Location `{loc_id}` for Worker `{}`", worker.worker_id),
                            )
                        })?
                    } else {
                        let matching: Vec<_> = project
                            .locations
                            .iter()
                            .filter(|loc| {
                                agent_id.as_deref().is_none_or(|a| loc.agent_id() == a)
                                    && path
                                        .as_deref()
                                        .is_none_or(|p| loc.existing_path() == Some(p))
                            })
                            .collect();
                        match matching.as_slice() {
                        [only] => *only,
                        [] => {
                            return Err(WorkerServiceError::new(
                                WorkerErrorKind::NotFound,
                                format!(
                                    "Project `{project_id}` has no matching Location for Worker `{}`",
                                    worker.worker_id
                                ),
                            ));
                        }
                        many => many
                            .iter()
                            .copied()
                            .find(|loc| loc.is_default)
                            .ok_or_else(|| {
                                WorkerServiceError::new(
                                    WorkerErrorKind::Invalid,
                                    format!(
                                        "Project `{project_id}` declares multiple Locations; set target.location_id on Worker `{}`",
                                        worker.worker_id
                                    ),
                                )
                            })?,
                    }
                    };
                    (
                        Some(project_id.clone()),
                        Some(location.location_id.clone()),
                        *checkout_mode,
                        Some(project.clone()),
                        location.agent_id().to_string(),
                        location.existing_path().map(str::to_owned),
                    )
                }
                WorkerTarget::Direct {
                    agent_id,
                    working_dir,
                } => {
                    if matches!(worker.env_selection, WorkerEnvSelection::InheritProject) {
                        return Err(WorkerServiceError::new(
                            WorkerErrorKind::Invalid,
                            "env_selection `inherit_project` is forbidden on Direct targets",
                        ));
                    }
                    (
                        None,
                        None,
                        None,
                        None,
                        agent_id.clone(),
                        Some(working_dir.clone()),
                    )
                }
            };

        let (env_selection_mode, env_files) = match &worker.env_selection {
            WorkerEnvSelection::InheritProject => (EnvSelectionMode::Inherit, Vec::new()),
            WorkerEnvSelection::Replace { env_files } => (
                EnvSelectionMode::Replace,
                env_files
                    .iter()
                    .map(|name| EnvFileRef {
                        name: name.clone(),
                        source: EnvSource::Server,
                        agent_id: None,
                    })
                    .collect(),
            ),
        };

        let project_policy_ref = project_row
            .as_ref()
            .and_then(|p| p.session_defaults.as_ref())
            .and_then(|d| d.sandbox_policy_ref.as_deref());

        let sandbox_policy = match (worker.sandbox_profile.as_deref(), project_policy_ref) {
            (Some(worker_ref), Some(proj_ref)) if worker_ref != proj_ref => {
                return Err(WorkerServiceError::new(
                    WorkerErrorKind::SandboxRefused,
                    format!(
                        "Worker sandbox_profile `{worker_ref}` conflicts with Project sandbox_policy_ref `{proj_ref}`"
                    ),
                ));
            }
            (Some(_), Some(_)) | (None, Some(_)) => {
                // Canonical Project Session create resolves and enforces the
                // Project's declared sandbox_policy_ref (and refuses a caller
                // sandbox override).
                None
            }
            (Some(worker_ref), None) => {
                let resolved = sandbox_policies
                    .resolve_for_worker(worker_ref, project_id.as_deref(), &agent_id)
                    .map_err(|e| {
                        WorkerServiceError::new(WorkerErrorKind::SandboxRefused, e.to_string())
                    })?;
                Some(resolved.policy)
            }
            (None, None) => None,
        };

        Ok(ResolvedWorkerTarget {
            project_id,
            location_id,
            checkout_mode,
            project_row,
            agent_id,
            working_dir,
            env_selection_mode,
            env_files,
            sandbox_policy,
        })
    }

    /// Return the effective `#170` ENV file references for a resolved Worker
    /// target (`InheritProject` reads `project.session_defaults.env_profile_ids`;
    /// `Replace` uses the Worker's explicit `env_files`).
    pub fn effective_env_files(target: &ResolvedWorkerTarget) -> Vec<EnvFileRef> {
        match target.env_selection_mode {
            EnvSelectionMode::Inherit => target
                .project_row
                .as_ref()
                .and_then(|p| p.session_defaults.as_ref())
                .map(|d| {
                    d.env_profile_ids
                        .iter()
                        .map(|name| EnvFileRef {
                            name: name.clone(),
                            source: EnvSource::Server,
                            agent_id: None,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            EnvSelectionMode::Replace => target.env_files.clone(),
        }
    }

    /// Resolve the effective `SandboxPolicy` for Server-side materialization
    /// (#5771), honoring Project `sandbox_policy_ref` or Worker
    /// `sandbox_profile` (already conflict-checked by `resolve_target`).
    pub fn resolve_effective_sandbox_policy(
        sandbox_policies: &SandboxPolicyCatalog,
        target: &ResolvedWorkerTarget,
    ) -> Result<Option<SandboxPolicy>, WorkerServiceError> {
        if let Some(policy) = &target.sandbox_policy {
            return Ok(Some(policy.clone()));
        }
        let Some(project_ref) = target
            .project_row
            .as_ref()
            .and_then(|p| p.session_defaults.as_ref())
            .and_then(|d| d.sandbox_policy_ref.as_deref())
        else {
            return Ok(None);
        };
        let Some(project_id) = target.project_id.as_deref() else {
            return Ok(None);
        };
        let resolved = sandbox_policies
            .resolve(project_ref, project_id, &target.agent_id)
            .map_err(|e| WorkerServiceError::new(WorkerErrorKind::SandboxRefused, e.to_string()))?;
        Ok(Some(resolved.policy))
    }

    /// Canonical writer for durable `worker_session_provenance` and optional
    /// `#2541` `Work <-> Session` binding, shared by manual Worker launches and
    /// `#5771` Timer `worker_execution` runs.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_session_provenance_and_work_binding(
        db: &crate::db::Database,
        session_id: &str,
        agent_id: &str,
        instance_id: &str,
        origin: &str,
        worker_id: &str,
        worker_revision: u64,
        work_ref: Option<&nession_protocol::contracts::worker::v1::WorkerWorkRef>,
        now_ms: i64,
    ) -> Result<
        (
            SessionWorkerProvenance,
            Option<WorkerWorkSessionBindingReceipt>,
        ),
        WorkerServiceError,
    > {
        let provenance = SessionWorkerProvenance {
            origin: origin.to_string(),
            worker_id: worker_id.to_string(),
            worker_revision,
            work_ref: work_ref.cloned(),
        };
        db.record_worker_session_provenance(session_id, instance_id, &provenance, now_ms)
            .await
            .map_err(|e| {
                WorkerServiceError::new(
                    WorkerErrorKind::Unavailable,
                    format!("Session created, but failed to persist Worker provenance: {e}"),
                )
            })?;
        let binding = match work_ref {
            Some(wr) => {
                let now_secs = u64::try_from((now_ms / 1000).max(0)).unwrap_or(0);
                let receipt = db
                    .upsert_work_session_binding(
                        wr,
                        agent_id,
                        session_id,
                        instance_id,
                        "active",
                        now_secs,
                    )
                    .await
                    .map_err(|e| {
                        WorkerServiceError::new(
                            WorkerErrorKind::Unavailable,
                            format!(
                                "Session created, but failed to persist Work <-> Session binding: {e}"
                            ),
                        )
                    })?;
                Some(receipt)
            }
            None => None,
        };
        Ok((provenance, binding))
    }

    /// Mint a valid, unique tmux Session name for a Worker launch.
    pub fn build_session_name(worker: &WorkerDefinition) -> String {
        let slug: String = worker
            .name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let slug = slug.trim_matches('-');
        let slug = if slug.is_empty() { "run" } else { slug };
        let short_slug: String = slug.chars().take(24).collect();
        let short_id = uuid::Uuid::new_v4().simple().to_string();
        format!("wrk-{short_slug}-{}", &short_id[..6])
    }

    /// Map `(provider_id, launch_mode)` to the canonical coding-agent v2
    /// [`ControlTransport`].
    pub fn control_transport_for(
        provider_id: WorkerProviderId,
        launch_mode: WorkerLaunchMode,
    ) -> ControlTransport {
        use nession_protocol::contracts::coding_agent::CodingAgentProviderId;
        match launch_mode {
            WorkerLaunchMode::InteractiveTui => ControlTransport::ManagedPty,
            WorkerLaunchMode::ManagedAcp => match provider_id.canonical() {
                CodingAgentProviderId::Claude => ControlTransport::NativeStreamJson,
                CodingAgentProviderId::Codex => ControlTransport::NativeAppServer,
                CodingAgentProviderId::Agy => ControlTransport::NativeAcp,
            },
        }
    }

    /// Execute a Worker run through the canonical Project/Direct Session
    /// creation pipeline using the live [`LiveWorkContextResolver`].
    pub async fn launch(
        handler: &mut ConnectionHandler,
        correlation_id: &str,
        worker: &WorkerDefinition,
        run: &WorkerRunPayload,
    ) -> WorkerLaunchOutcome {
        let resolver = LiveWorkContextResolver::new(
            handler.db_arc(),
            handler.agent_registry_arc(),
            handler.session_registry_arc(),
            handler.command_broker_arc(),
        );
        Self::launch_with_resolver(handler, correlation_id, worker, run, &resolver).await
    }

    /// Execute a Worker run with an injected [`WorkContextResolver`] (used by
    /// both production and deterministic integration tests).
    pub async fn launch_with_resolver(
        handler: &mut ConnectionHandler,
        correlation_id: &str,
        worker: &WorkerDefinition,
        run: &WorkerRunPayload,
        work_resolver: &dyn WorkContextResolver,
    ) -> WorkerLaunchOutcome {
        if let Err(err) = validate_worker_run(run) {
            return failure_outcome(err.kind, err.message);
        }

        let target =
            match Self::resolve_target(&handler.db_arc(), &handler.sandbox_policies_arc(), worker)
                .await
            {
                Ok(t) => t,
                Err(err) => return failure_outcome(err.kind, err.message),
            };

        // Resolve live Work context BEFORE creating any Session so an
        // unresolvable or offline Work reference fails closed cleanly.
        let resolved_work = match &run.work_ref {
            Some(work_ref) => match work_resolver
                .resolve(
                    work_ref,
                    &target.agent_id,
                    target.project_id.as_deref(),
                    run.source_session_id.as_deref(),
                )
                .await
            {
                Ok(ctx) => Some(ctx),
                Err(err) => return failure_outcome(err.kind, err.message),
            },
            None => None,
        };

        let composed_prompt = PromptComposer::compose(
            &worker.base_prompt,
            resolved_work.as_ref(),
            run.extra_prompt.as_deref(),
        );

        let session_name = Self::build_session_name(worker);
        let title = resolved_work
            .as_ref()
            .map(|w| format!("{} · {}", worker.name, w.work_ref.ref_key))
            .unwrap_or_else(|| worker.name.clone());
        let description = resolved_work
            .as_ref()
            .map(|w| {
                format!(
                    "Worker {}@r{} · {}",
                    worker.worker_id, worker.revision, w.title
                )
            })
            .unwrap_or_else(|| format!("Worker {}@r{}", worker.worker_id, worker.revision));

        let (scope, attempt_id) = if handler.is_embedded_mcp() {
            let scope = match &target.project_id {
                Some(project_id) => SessionCreateScope::Project {
                    project_id: project_id.clone(),
                },
                None => SessionCreateScope::Standalone {
                    reason: format!("Direct Worker `{}` launch", worker.worker_id),
                },
            };
            (Some(scope), Some(uuid::Uuid::new_v4().to_string()))
        } else {
            (None, None)
        };

        let create_payload = ClientSessionCreatePayload {
            attempt_id,
            scope,
            agent_id: target.agent_id.clone(),
            name: session_name.clone(),
            working_dir: target.working_dir.clone(),
            env_files: target.env_files.clone(),
            env_selection_mode: Some(target.env_selection_mode),
            sandbox: target.sandbox_policy.clone(),
            project_id: target.project_id.clone(),
            managed: None,
            initial_metadata: Some(SessionInitialMetadata {
                title: Some(truncate_metadata(&title, 120)),
                description: Some(truncate_metadata(&description, 400)),
                tags: vec![
                    "worker".to_string(),
                    worker.provider_id.as_str().to_string(),
                ],
            }),
            parent: None,
            location_id: target.location_id.clone(),
            checkout: target.checkout_mode.map(|mode| match mode {
                nession_protocol::contracts::project::v1::LocationCheckoutMode::Direct => {
                    nession_protocol::contracts::session::v1::SessionCheckoutIntent::Direct
                }
                nession_protocol::contracts::project::v1::LocationCheckoutMode::Worktree => {
                    nession_protocol::contracts::session::v1::SessionCheckoutIntent::NewWorktree {
                        branch: format!("worker/{session_name}"),
                        base_ref: None,
                        slug: None,
                        cleanup_policy: nession_protocol::contracts::project::v1::WorktreeCleanupPolicy::RemoveIfCleanOnKill,
                    }
                }
            }),
        };

        let create_json = match serde_json::to_value(&create_payload) {
            Ok(v) => v,
            Err(e) => {
                return failure_outcome(
                    WorkerErrorKind::Invalid,
                    format!("Failed to encode session create payload: {e}"),
                );
            }
        };

        let create_msg = ProtocolMessage {
            msg_type: "server.session.create".to_string(),
            id: format!("{correlation_id}-create"),
            timestamp: u64::try_from(chrono::Utc::now().timestamp().max(0)).unwrap_or(0),
            payload: create_json,
        };

        let create_action = match Box::pin(
            handler.create_with_project_context(create_msg, target.project_row.as_ref()),
        )
        .await
        {
            Ok(a) => a,
            Err(e) => {
                return failure_outcome(
                    WorkerErrorKind::Unavailable,
                    format!("Session creation failed: {e}"),
                );
            }
        };

        let create_reply = match decode_session_create_reply(create_action) {
            Ok(r) => r,
            Err(msg) => return failure_outcome(WorkerErrorKind::Unavailable, msg),
        };

        if !create_reply.success {
            return failure_outcome(
                WorkerErrorKind::Unavailable,
                create_reply
                    .error
                    .unwrap_or_else(|| "Session creation refused".to_string()),
            );
        }

        let session_id = create_reply
            .session_id
            .clone()
            .unwrap_or_else(|| format!("{}:{session_name}", target.agent_id));
        let instance_id = create_reply
            .instance_id
            .clone()
            .unwrap_or_else(|| "unknown".to_string());

        let now_ms = chrono::Utc::now().timestamp_millis();
        let (provenance, work_binding) = match Self::record_session_provenance_and_work_binding(
            &handler.db_arc(),
            &session_id,
            &target.agent_id,
            &instance_id,
            "worker",
            &worker.worker_id,
            worker.revision,
            run.work_ref.as_ref(),
            now_ms,
        )
        .await
        {
            Ok(pair) => pair,
            Err(err) => return failure_outcome(err.kind, err.message),
        };

        // Enter configured provider + launch mode and submit composed prompt
        // when the target Agent advertises the unified coding-agent v2 units.
        let (provider_entered, prompt_submitted, submission_receipt, dispatch_error) =
            dispatch_provider_and_prompt(
                handler,
                &target.agent_id,
                &session_name,
                &instance_id,
                worker,
                &composed_prompt,
            )
            .await;

        if let Some(error) = dispatch_error {
            if !provider_entered {
                match handler
                    .rollback_worker_session(correlation_id, &session_id, Some(&instance_id))
                    .await
                {
                    Ok(()) => {
                        if let Some(ref binding) = work_binding {
                            let _ = handler
                                .db_arc()
                                .delete_work_session_binding(&binding.binding_id)
                                .await;
                        }
                        handler.broadcast_sessions_snapshot().await;
                        return WorkerLaunchOutcome {
                            response: WorkerRunResponsePayload {
                                success: false,
                                session_id: None,
                                agent_id: Some(target.agent_id),
                                session_name: None,
                                instance_id: None,
                                project_id: create_reply.project_id.or(target.project_id),
                                provenance: None,
                                work_binding: None,
                                composed_prompt: Some(composed_prompt),
                                provider_entered: false,
                                prompt_submitted: false,
                                submission_receipt: None,
                                error: Some(error),
                                error_kind: Some(WorkerErrorKind::Unavailable),
                            },
                        };
                    }
                    Err(rollback_err) => {
                        tracing::warn!(
                            session_id = %session_id,
                            instance_id = %instance_id,
                            "Failed to roll back blank Worker session after provider enter failure: {rollback_err}"
                        );
                        handler.broadcast_sessions_snapshot().await;
                        return WorkerLaunchOutcome {
                            response: WorkerRunResponsePayload {
                                success: false,
                                session_id: Some(session_id.clone()),
                                agent_id: Some(target.agent_id),
                                session_name: Some(session_name),
                                instance_id: Some(instance_id.clone()),
                                project_id: create_reply.project_id.or(target.project_id),
                                provenance: Some(provenance),
                                work_binding,
                                composed_prompt: Some(composed_prompt),
                                provider_entered: false,
                                prompt_submitted: false,
                                submission_receipt: None,
                                error: Some(format!(
                                    "{error}; warning: failed to roll back blank session `{session_id}` (instance `{instance_id}`): {rollback_err}"
                                )),
                                error_kind: Some(WorkerErrorKind::Unavailable),
                            },
                        };
                    }
                }
            }

            handler.broadcast_sessions_snapshot().await;
            return WorkerLaunchOutcome {
                response: WorkerRunResponsePayload {
                    success: false,
                    session_id: Some(session_id),
                    agent_id: Some(target.agent_id),
                    session_name: Some(session_name),
                    instance_id: Some(instance_id),
                    project_id: create_reply.project_id.or(target.project_id),
                    provenance: Some(provenance),
                    work_binding,
                    composed_prompt: Some(composed_prompt),
                    provider_entered,
                    prompt_submitted,
                    submission_receipt,
                    error: Some(error),
                    error_kind: Some(WorkerErrorKind::Unavailable),
                },
            };
        }

        handler.broadcast_sessions_snapshot().await;

        WorkerLaunchOutcome {
            response: WorkerRunResponsePayload {
                success: true,
                session_id: Some(session_id),
                agent_id: Some(target.agent_id),
                session_name: Some(session_name),
                instance_id: Some(instance_id),
                project_id: create_reply.project_id.or(target.project_id),
                provenance: Some(provenance),
                work_binding,
                composed_prompt: Some(composed_prompt),
                provider_entered,
                prompt_submitted,
                submission_receipt,
                error: None,
                error_kind: None,
            },
        }
    }
}

async fn dispatch_provider_and_prompt(
    handler: &ConnectionHandler,
    agent_id: &str,
    session_name: &str,
    instance_id: &str,
    worker: &WorkerDefinition,
    composed_prompt: &str,
) -> (bool, bool, Option<String>, Option<String>) {
    let manifest = handler
        .agent_registry_arc()
        .get(agent_id)
        .await
        .and_then(|a| a.protocol_manifest);
    let supports_enter_v2 = manifest.as_ref().is_some_and(|m| {
        m.unit_for_wire("agent.coding-agent.enter")
            .and_then(|id| m.support(id))
            .is_some_and(|s| s.versions.contains(&nession_protocol::ContractVersion::V2))
    });
    let supports_submit_v2 = manifest.as_ref().is_some_and(|m| {
        m.unit_for_wire("agent.coding-agent.submit")
            .and_then(|id| m.support(id))
            .is_some_and(|s| s.versions.contains(&nession_protocol::ContractVersion::V2))
    });
    let supports_status_v2 = manifest.as_ref().is_some_and(|m| {
        m.unit_for_wire("agent.coding-agent.status")
            .and_then(|id| m.support(id))
            .is_some_and(|s| s.versions.contains(&nession_protocol::ContractVersion::V2))
    });

    if !supports_enter_v2 || !supports_submit_v2 {
        return (false, false, None, None);
    }

    let timeout = Duration::from_secs(worker.default_timeout_seconds.min(60));
    let session_ref = CodingAgentSessionRef {
        agent_id: agent_id.to_string(),
        session: session_name.to_string(),
        session_instance_id: Some(instance_id.to_string()),
    };
    let enter_req = EnterRequestV2 {
        contract_version: 2,
        agent_id: agent_id.to_string(),
        envelope: CommandEnvelope {
            request_id: uuid::Uuid::new_v4().to_string(),
            operation: CodingAgentOperation::EnterNew,
            session_ref: session_ref.clone(),
            expected_session_instance_id: instance_id.to_string(),
            provider_id: worker.provider_id.canonical(),
            expected_runtime_generation: None,
            expected_conversation_ref: None,
            expected_turn_ref: None,
            expected_permission_ref: None,
            expected_revision: None,
        },
        mode: EnterModeV2::New,
        control_transport: Some(WorkerLauncher::control_transport_for(
            worker.provider_id,
            worker.launch_mode,
        )),
    };
    let enter_resp = match handler
        .call_agent_typed::<crate::server::agent_rpc::CodingAgentEnterV2Spec>(
            agent_id, &enter_req, timeout,
        )
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return (
                false,
                false,
                None,
                Some(format!("Provider enter failed: {e}")),
            )
        }
    };
    if enter_resp.receipt.transport_ack != TransportAckStatus::Admitted
        || enter_resp.error.is_some()
        || enter_resp.receipt.error.is_some()
    {
        let reason = enter_resp
            .error
            .or(enter_resp.receipt.error)
            .map(|e| e.message)
            .unwrap_or_else(|| "Provider enter rejected".to_string());
        return (false, false, None, Some(reason));
    }

    let (runtime_generation, expected_conversation_ref) = match enter_resp.receipt.execution_outcome
    {
        ExecutionOutcome::Succeeded => {
            let rt_gen = enter_resp
                .runtime_ref
                .as_ref()
                .map(|r| r.runtime_generation)
                .or(enter_resp.receipt.runtime_generation);
            let conv_ref = extract_verified_conversation_ref(enter_resp.binding.as_ref())
                .or(enter_resp.receipt.conversation_ref);
            (rt_gen, conv_ref)
        }
        ExecutionOutcome::Pending => {
            if !supports_status_v2 {
                return (
                    false,
                    false,
                    None,
                    Some(
                        "Provider enter returned pending, but agent does not advertise agent.coding-agent.status v2"
                            .to_string(),
                    ),
                );
            }
            match await_pending_enter_ready(handler, agent_id, &session_ref, instance_id, worker)
                .await
            {
                Ok(settled) => settled,
                Err(reason) => return (false, false, None, Some(reason)),
            }
        }
        other => {
            return (
                false,
                false,
                None,
                Some(format!("Provider enter did not succeed ({other:?})")),
            );
        }
    };

    let submit_req = SubmitRequestV2 {
        contract_version: 2,
        agent_id: agent_id.to_string(),
        envelope: CommandEnvelope {
            request_id: uuid::Uuid::new_v4().to_string(),
            operation: CodingAgentOperation::SubmitText,
            session_ref,
            expected_session_instance_id: instance_id.to_string(),
            provider_id: worker.provider_id.canonical(),
            expected_runtime_generation: runtime_generation,
            expected_conversation_ref,
            expected_turn_ref: None,
            expected_permission_ref: None,
            expected_revision: None,
        },
        blocks: vec![SubmitContentBlock::Text {
            text: composed_prompt.to_string(),
        }],
    };
    let submit_resp = match handler
        .call_agent_typed::<crate::server::agent_rpc::CodingAgentSubmitV2Spec>(
            agent_id,
            &submit_req,
            timeout,
        )
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return (
                true,
                false,
                None,
                Some(format!("Prompt submit failed: {e}")),
            )
        }
    };
    let submitted = submit_resp.error.is_none()
        && submit_resp.receipt.error.is_none()
        && submit_resp.receipt.transport_ack == TransportAckStatus::Admitted
        && matches!(
            submit_resp.receipt.execution_outcome,
            ExecutionOutcome::Pending | ExecutionOutcome::Succeeded
        )
        && matches!(
            submit_resp.receipt.native_submit,
            NativeSubmitStatus::Accepted | NativeSubmitStatus::Unknown
        );
    let receipt_id = submit_resp
        .turn_ref
        .map(|t| t.turn_id)
        .or(Some(submit_resp.receipt.request_id));
    if !submitted {
        let reason = submit_resp
            .error
            .or(submit_resp.receipt.error)
            .map(|e| e.message)
            .unwrap_or_else(|| "Prompt submission was not accepted by provider".to_string());
        return (true, false, receipt_id, Some(reason));
    }

    (true, true, receipt_id, None)
}

fn extract_verified_conversation_ref(
    binding: Option<&BindingState>,
) -> Option<CodingAgentConversationRef> {
    match binding {
        Some(BindingState::Verified {
            conversation_ref, ..
        }) => Some(conversation_ref.clone()),
        _ => None,
    }
}

fn binding_failure_reason(binding: &BindingState) -> &str {
    match binding {
        BindingState::Unbound { reason: Some(r) } => r.as_str(),
        BindingState::Stale { reason, .. } => reason.as_str(),
        BindingState::Ambiguous { reason, .. } => reason.as_str(),
        BindingState::Unsupported { reason } => reason.as_str(),
        _ => "runtime_offline",
    }
}

async fn await_pending_enter_ready(
    handler: &ConnectionHandler,
    agent_id: &str,
    session_ref: &CodingAgentSessionRef,
    instance_id: &str,
    worker: &WorkerDefinition,
) -> Result<(Option<u64>, Option<CodingAgentConversationRef>), String> {
    let canonical_provider = worker.provider_id.canonical().as_str();
    let (poll_timeout, poll_interval) = pending_enter_poll_policy(worker);
    let deadline = tokio::time::Instant::now() + poll_timeout;
    let status_req = StatusRequestV2 {
        contract_version: 2,
        agent_id: agent_id.to_string(),
        session_ref: session_ref.clone(),
        provider_id: Some(canonical_provider.to_string()),
    };
    let mut saw_runtime_ref = false;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "Timed out after {}ms waiting for provider `{canonical_provider}` enter handshake to settle",
                poll_timeout.as_millis()
            ));
        }
        let status_resp = match handler
            .call_agent_typed::<crate::server::agent_rpc::CodingAgentStatusV2Spec>(
                agent_id,
                &status_req,
                remaining.min(STATUS_POLL_RPC_MAX_TIMEOUT),
            )
            .await
        {
            Ok(resp) => resp,
            Err(err) if err.is_timeout() && tokio::time::Instant::now() >= deadline => {
                return Err(format!(
                    "Timed out after {}ms waiting for provider `{canonical_provider}` enter handshake to settle",
                    poll_timeout.as_millis()
                ));
            }
            Err(err) => {
                return Err(format!("Provider enter status poll failed: {err}"));
            }
        };

        if let Some(entry) = status_resp.entries.iter().find(|entry| {
            CodingAgentProviderId::normalize_or_passthrough(&entry.provider_id)
                == canonical_provider
        }) {
            if entry
                .runtime_ref
                .as_ref()
                .is_some_and(|r| r.session_instance_id != instance_id)
            {
                return Err(
                    "Session incarnation changed while waiting for provider enter to settle"
                        .to_string(),
                );
            }
            if entry.state == RuntimeLifecycleState::Offline && entry.runtime_ref.is_some() {
                let reason = binding_failure_reason(&entry.binding);
                return Err(format!("Provider enter failed before ready: {reason}"));
            }
            if entry.state == RuntimeLifecycleState::Offline && saw_runtime_ref {
                return Err("Provider runtime exited before enter handshake settled".to_string());
            }
            if entry.control_mode == ControlMode::ManualObserveOnly && entry.runtime_ref.is_some() {
                return Err(
                    "Provider enter settled in observe-only mode and cannot accept prompt submission"
                        .to_string(),
                );
            }
            if entry.runtime_ref.is_some() {
                saw_runtime_ref = true;
            }
            let submit_available = entry.capabilities.iter().any(|cap| {
                cap.operation == CodingAgentOperation::SubmitText
                    && cap.availability == CapabilityAvailability::Available
            });
            let verified_conv = extract_verified_conversation_ref(Some(&entry.binding));
            let binding_ready = match worker.launch_mode {
                WorkerLaunchMode::ManagedAcp => verified_conv.is_some(),
                WorkerLaunchMode::InteractiveTui => {
                    !matches!(entry.binding, BindingState::Pending { .. })
                }
            };
            if entry.runtime_ref.is_some() && submit_available && binding_ready {
                return Ok((
                    entry.runtime_ref.as_ref().map(|r| r.runtime_generation),
                    verified_conv,
                ));
            }
        }

        let sleep_for =
            poll_interval.min(deadline.saturating_duration_since(tokio::time::Instant::now()));
        if !sleep_for.is_zero() {
            tokio::time::sleep(sleep_for).await;
        }
    }
}

fn decode_session_create_reply(
    action: HandlerAction,
) -> Result<ClientSessionCreateResponsePayload, String> {
    let HandlerAction::Reply(Some(WsFrame::Text(text))) = action else {
        return Err("Session create returned no reply frame".to_string());
    };
    let envelope: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("Invalid session create envelope: {e}"))?;
    let payload = envelope
        .get("payload")
        .cloned()
        .ok_or_else(|| "Session create envelope omitted payload".to_string())?;
    serde_json::from_value(payload).map_err(|e| format!("Invalid session create payload: {e}"))
}

fn failure_outcome(kind: WorkerErrorKind, error: String) -> WorkerLaunchOutcome {
    WorkerLaunchOutcome {
        response: WorkerRunResponsePayload {
            success: false,
            session_id: None,
            agent_id: None,
            session_name: None,
            instance_id: None,
            project_id: None,
            provenance: None,
            work_binding: None,
            composed_prompt: None,
            provider_entered: false,
            prompt_submitted: false,
            submission_receipt: None,
            error: Some(error),
            error_kind: Some(kind),
        },
    }
}

fn truncate_metadata(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}
