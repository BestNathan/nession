//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    info, json, session_create_reply, AgentStatus, ClientSessionCreatePayload,
    ClientSessionCreateResponsePayload, ConnectionHandler, Duration, EnvFileRef, EnvSource,
    HandlerAction, ProtocolMessage,
};
use nession_erofs::oci::descriptor::Platform;
use nession_protocol::contracts::image::v1::{normalize_image_digest, ImageSource};
use nession_protocol::contracts::project::v1::is_valid_project_id;
use nession_protocol::contracts::session::v1::{
    validate_session_name, validate_session_ref, ClientManagedCreate, EnvSelectionMode,
    ManagedImageGrant, ManagedImageObjectGrant, ManagedImageRole, ManagedSessionImages,
    SessionCreateContextError, SessionCreateScope, SessionInitialMetadata, SessionMetadata,
    SessionRef,
};

use crate::image::{agent_platform, ImageResolution};

// How long the Server waits for the Agent's create answer. Production keeps
// the operator-facing 30s/300s windows; unit tests use short values so an
// unanswered reply exercises the deadline deterministically without a
// wall-clock sleep (#3344).
#[cfg(test)]
const CREATE_RESPONSE_WAIT: Duration = Duration::from_millis(100);
#[cfg(not(test))]
const CREATE_RESPONSE_WAIT: Duration = Duration::from_secs(30);
#[cfg(test)]
const MANAGED_CREATE_RESPONSE_WAIT: Duration = Duration::from_millis(200);
#[cfg(not(test))]
const MANAGED_CREATE_RESPONSE_WAIT: Duration = Duration::from_secs(300);

/// One Managed creation the Server has resolved and authorized (#3062).
struct PreparedManagedCreate {
    images: ManagedSessionImages,
    attempt_id: String,
}

/// The identity fields of one resolved Managed image grant.
struct ManagedImageGrantIdentity {
    digest: String,
    path: String,
    objects: Vec<ManagedImageObjectGrant>,
    sources: Vec<nession_protocol::contracts::session::v1::ImageDistributionSource>,
}

/// Canonical Git repository identity for comparing a Project declaration with
/// the source a pinned image was built from.
fn normalized_git_url(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let without_git = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    without_git.trim_end_matches('/').to_ascii_lowercase()
}

fn is_full_commit(reference: &str) -> bool {
    reference.len() == 40 && reference.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Whether a Project's declared Git Source still names the source of its
/// pinned Project image (#3794 SC-03).
///
/// A non-Git image source cannot prove or disprove the Project declaration,
/// so it is not refused here. A full commit `ref` is matched against the
/// image's resolved `source_sha`; any other ref must equal the ref the build
/// recorded. A mismatch means the declaration changed after the pin.
fn project_source_matches_image(
    project_source: &nession_protocol::contracts::project::v1::ProjectSource,
    image_source: &ImageSource,
    image_source_sha: Option<&str>,
) -> bool {
    let ImageSource::GitHub {
        repository_url,
        reference,
    } = image_source
    else {
        return true;
    };
    if normalized_git_url(&project_source.repository_url) != normalized_git_url(repository_url) {
        return false;
    }
    let project_ref = project_source.reference.trim();
    if is_full_commit(project_ref) {
        return image_source_sha.is_some_and(|sha| sha.eq_ignore_ascii_case(project_ref));
    }
    project_ref == reference.trim()
}

/// Both paths are canonical observations from the same Agent. Preserve Unix
/// filenames containing backslashes when the Server runs on another OS.
fn agent_relative_path<'a>(path: &'a str, root: &str, separator: char) -> Option<&'a str> {
    if path == root {
        return Some("");
    }
    path.strip_prefix(root.trim_end_matches(separator))?
        .strip_prefix(separator)
}

fn supports_create_receipts(manifest: &nession_protocol::ProtocolManifest) -> bool {
    let wire = "agent.session.create-receipt";
    manifest
        .unit_for_wire(wire)
        .and_then(|id| manifest.support(id))
        .is_some_and(|support| {
            support
                .versions
                .contains(&nession_protocol::ContractVersion::V1)
        })
}

pub(super) fn refusal(error: &str) -> ClientSessionCreateResponsePayload {
    ClientSessionCreateResponsePayload {
        success: false,
        session_id: None,
        error: Some(error.to_string()),
        candidate_project_ids: Vec::new(),
        context_error: None,
        warnings: Vec::new(),
        project_id: None,
        sandbox: None,
        instance_id: None,
        metadata: None,
        parent: None,
        location_id: None,
        workspace_binding: None,
    }
}

impl ConnectionHandler {
    /// Handle `server.session.create` — create a new session on a target agent.
    pub(super) async fn handle_client_session_create(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        self.create_with_project_context(msg, None).await
    }

    /// Internal Project conversations may pass the Project already resolved
    /// by their authenticated product owner. Wire clients never supply this
    /// argument. Re-read the declaration at admission in case it changed.
    pub(crate) async fn create_with_project_context(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
        harness_project: Option<&crate::db::ProjectRow>,
    ) -> anyhow::Result<HandlerAction> {
        // Typed at the contract boundary. This unit's `error` carries
        // `skip_serializing_if`, so unlike `session.kill` the type *omits* it
        // when absent — which is why the created branch below loses an
        // `error: null` it used to send rather than gaining one.
        let context_refusal = |classification, message: &str| {
            info!(
                correlation_id = %msg.id,
                ?classification,
                refusal_reason = message,
                "Session create refused during Project context resolution"
            );
            ClientSessionCreateResponsePayload {
                context_error: Some(classification),
                ..refusal(message)
            }
        };

        if !self.authenticated_client {
            return Ok(session_create_reply(&msg.id, refusal("Not authenticated")));
        }

        let entry = if harness_project.is_some() {
            "project_harness"
        } else if self.embedded_mcp {
            "embedded_mcp"
        } else {
            "server_protocol"
        };
        let scope_kind = match msg
            .payload
            .pointer("/scope/kind")
            .and_then(|kind| kind.as_str())
        {
            Some("project") => "project",
            Some("standalone") => "standalone",
            Some(_) => "invalid",
            None => "absent",
        };
        info!(correlation_id = %msg.id, entry, scope = scope_kind, "Session create admission");
        if self.embedded_mcp
            && msg
                .payload
                .get("scope")
                .is_none_or(serde_json::Value::is_null)
        {
            return Ok(session_create_reply(
                &msg.id,
                context_refusal(
                    SessionCreateContextError::ProjectContextRequired,
                    "MCP creation requires an explicit Project or standalone scope",
                ),
            ));
        }

        if let Some(value) = msg.payload.get("scope").filter(|value| !value.is_null()) {
            if serde_json::from_value::<SessionCreateScope>(value.clone()).is_err() {
                return Ok(session_create_reply(
                    &msg.id,
                    context_refusal(
                        SessionCreateContextError::ProjectContextRequired,
                        "Select Project scope with a project_id or standalone scope with a reason",
                    ),
                ));
            }
        }

        // Pre-read the explicit selection mode so an unsupported value names
        // itself. The typed parse below remains the single owner of the shape;
        // this only prevents it from collapsing every malformed field into the
        // generic "agent_id and name are required" refusal.
        let env_selection_mode = match msg.payload.get("env_selection_mode") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => match serde_json::from_value::<EnvSelectionMode>(value.clone()) {
                Ok(mode) => Some(mode),
                Err(_) => {
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal("env_selection_mode must be 'inherit' or 'replace'"),
                    ));
                }
            },
        };

        // Pre-read the initial metadata object so an owner-written or unknown
        // field names itself. `SessionInitialMetadata` is closed, so the typed
        // parse below would otherwise collapse the whole payload into the
        // generic identity refusal (#4761). Validation of the values remains
        // with the shared contract below.
        if let Some(value) = msg.payload.get("initial_metadata") {
            if !value.is_null() {
                if let Err(error) = serde_json::from_value::<SessionInitialMetadata>(value.clone())
                {
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal(&format!("invalid initial_metadata: {error}")),
                    ));
                }
            }
        }

        // Pre-read the typed parent object so an unknown key or malformed
        // value inside it names itself instead of collapsing into the generic
        // identity refusal. The shared validator below owns the bounds (#4729).
        if let Some(value) = msg.payload.get("parent") {
            if !value.is_null() {
                if let Err(error) = serde_json::from_value::<SessionRef>(value.clone()) {
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal(&format!("invalid parent: {error}")),
                    ));
                }
            }
        }

        // `env_files` is declared now. The handler read it off the payload after
        // this parse would have moved it, so the compiler showed the contract
        // was missing a field rather than a reviewer having to notice.
        let Ok(payload) = serde_json::from_value::<ClientSessionCreatePayload>(msg.payload) else {
            return Ok(session_create_reply(
                &msg.id,
                refusal("agent_id and name are required"),
            ));
        };
        use sha2::{Digest, Sha256};
        let intent_hash = if payload.attempt_id.is_some() {
            Some(format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&payload)?)
            ))
        } else {
            None
        };
        let ClientSessionCreatePayload {
            attempt_id,
            scope,
            agent_id,
            name,
            mut working_dir,
            env_files: env_refs,
            env_selection_mode: _,
            sandbox,
            project_id,
            managed,
            initial_metadata,
            parent,
            location_id: requested_location_id,
            checkout: requested_checkout,
        } = payload;

        if agent_id.is_empty() || name.is_empty() {
            return Ok(session_create_reply(
                &msg.id,
                refusal("agent_id and name are required"),
            ));
        }
        // One creation-time name policy for every Server create route (#4614).
        // The Agent repeats it at its own boundary; this refusal is earlier
        // and avoids a round trip that cannot succeed.
        if let Err(error) = validate_session_name(&name) {
            return Ok(session_create_reply(
                &msg.id,
                refusal(&format!("invalid Session name: {error}")),
            ));
        }
        // The one shared metadata contract validates the initial work context
        // before anything is staged or sent to an Agent (#4081). The Agent
        // validates again at its own boundary; this refusal is the earlier,
        // cleaner answer for a Server client. The forwarded value is the
        // normalized one, so the Server, the Agent and the success reply all
        // describe the same context (#4761).
        let initial_metadata = match initial_metadata {
            Some(metadata) => match metadata.normalized() {
                Ok(normalized) => Some(SessionInitialMetadata {
                    title: normalized.title,
                    description: normalized.description,
                    tags: normalized.tags,
                }),
                Err(error) => {
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal(&format!("invalid: {error}")),
                    ));
                }
            },
            None => None,
        };
        let agent_id = agent_id.as_str();

        let project_id = match &scope {
            Some(SessionCreateScope::Project {
                project_id: scoped_id,
            }) => {
                if project_id.as_ref().is_some_and(|id| id != scoped_id) {
                    return Ok(session_create_reply(
                        &msg.id,
                        context_refusal(
                            SessionCreateContextError::ProjectContextConflict,
                            "The Project selection disagrees with scope.project_id",
                        ),
                    ));
                }
                Some(scoped_id.clone())
            }
            Some(SessionCreateScope::Standalone { reason }) => {
                if project_id.is_some() || managed.is_some() {
                    return Ok(session_create_reply(
                        &msg.id,
                        context_refusal(
                            SessionCreateContextError::ProjectContextConflict,
                            "A standalone Session cannot select a Project or a Managed target",
                        ),
                    ));
                }
                if reason.trim().is_empty()
                    || reason.len() > 512
                    || reason.chars().any(char::is_control)
                {
                    return Ok(session_create_reply(&msg.id, context_refusal(
                        SessionCreateContextError::ProjectContextRequired,
                        "Supply a nonempty standalone reason of at most 512 bytes without control characters",
                    )));
                }
                None
            }
            None => project_id,
        };

        let parent_project = match parent.as_ref() {
            Some(parent) => {
                if let Err(error) = validate_session_ref(parent) {
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal(&format!("invalid parent: {error}")),
                    ));
                }
                if parent.session_id == format!("{agent_id}:{name}") || parent.session_id == name {
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal("a Session cannot declare itself as its parent"),
                    ));
                }
                match self
                    .resolve_create_parent_project(parent, scope.is_some())
                    .await
                {
                    Ok(project) => project,
                    Err(error) => {
                        return Ok(session_create_reply(
                            &msg.id,
                            context_refusal(
                                SessionCreateContextError::ProjectContextConflict,
                                &error,
                            ),
                        ));
                    }
                }
            }
            None => None,
        };
        let harness_id = harness_project.map(|project| project.project_id.as_str());
        if let Some(id) = harness_id {
            if matches!(scope, Some(SessionCreateScope::Standalone { .. }))
                || project_id.as_deref().is_some_and(|explicit| explicit != id)
                || parent_project.as_deref().is_some_and(|parent| parent != id)
            {
                let mut refusal = context_refusal(
                    SessionCreateContextError::ProjectContextConflict,
                    "The requested scope conflicts with the authenticated Project conversation",
                );
                refusal.candidate_project_ids.push(id.to_owned());
                return Ok(session_create_reply(&msg.id, refusal));
            }
        }
        if matches!(scope, Some(SessionCreateScope::Standalone { .. })) {
            if let Some(inherited) = &parent_project {
                let mut refusal = context_refusal(
                    SessionCreateContextError::ProjectContextConflict,
                    "The confirmed parent belongs to a Project. Retry using that Project",
                );
                refusal.candidate_project_ids.push(inherited.clone());
                return Ok(session_create_reply(&msg.id, refusal));
            }
            match self
                .directory_project_candidates(agent_id, working_dir.as_deref())
                .await
            {
                Ok(candidates) if candidates.is_empty() => {}
                Ok(candidates) => {
                    let mut refusal = context_refusal(
                        SessionCreateContextError::ProjectContextRequired,
                        "This directory matches declared Project locations. Select a Project and retry",
                    );
                    refusal.candidate_project_ids = candidates;
                    return Ok(session_create_reply(&msg.id, refusal));
                }
                Err(error) => {
                    return Ok(session_create_reply(
                        &msg.id,
                        context_refusal(SessionCreateContextError::ProjectContextRequired, &error),
                    ))
                }
            }
        }
        if let (Some(explicit), Some(inherited)) =
            (project_id.as_deref(), parent_project.as_deref())
        {
            if explicit != inherited {
                let mut correction = context_refusal(
                    SessionCreateContextError::ProjectContextConflict,
                    &format!("Requested Project '{explicit}' conflicts with parent Session Project '{inherited}'"),
                );
                correction.candidate_project_ids.push(inherited.to_owned());
                return Ok(session_create_reply(&msg.id, correction));
            }
        }
        let project_source = match (project_id.as_ref(), parent_project.as_ref()) {
            _ if harness_id.is_some() => "authenticated_harness",
            (Some(_), Some(_)) => "explicit_and_parent",
            (Some(_), None) => "explicit",
            (None, Some(_)) => "parent",
            (None, None) if scope.is_some() => "explicit_standalone",
            (None, None) => "legacy",
        };
        let project_id = project_id
            .or(parent_project)
            .or_else(|| harness_id.map(str::to_owned));

        // A Project is a declaration; the Session owns its realized
        // environment (#3025). Naming one ties this create to an Existing
        // Location the Project actually declares, so a client cannot attach an
        // arbitrary Agent/path pair by asserting a Project id. The Project may
        // be edited or deleted later without mutating this Session.
        let mut resolved_location_id: Option<String> = None;
        let mut resolved_workspace_binding: Option<
            nession_protocol::contracts::session::v1::SessionWorkspaceBinding,
        > = None;
        let mut location_warnings: Vec<String> = Vec::new();
        let mut rollback_worktree: Option<(
            String,
            nession_protocol::contracts::project::v1::AgentLocationWorktreeRemovePayload,
        )> = None;
        let mut resolved_sandbox_policy: Option<(
            nession_protocol::contracts::sandbox::v1::SandboxPolicy,
            Option<String>,
            Option<String>,
        )> = None;
        let project = if let Some(project_id) = project_id.as_deref() {
            if !is_valid_project_id(project_id) {
                return Ok(session_create_reply(
                    &msg.id,
                    context_refusal(
                        SessionCreateContextError::ProjectContextRequired,
                        "Resolve a valid Nession Project ID before creating this Session",
                    ),
                ));
            }
            let project = match self.db.get_project(project_id).await {
                Ok(Some(project)) => project,
                Ok(None) => {
                    return Ok(session_create_reply(
                        &msg.id,
                        context_refusal(
                            SessionCreateContextError::ProjectContextRequired,
                            &format!("Project '{project_id}' not found"),
                        ),
                    ));
                }
                Err(e) => {
                    tracing::error!("Failed to read project {project_id}: {e:#}");
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal("Project could not be loaded"),
                    ));
                }
            };
            // Resolve any declared Project Sandbox policy before location
            // checks, attempt reservation, Managed preparation, or Agent
            // dispatch (#5559). Enforced on all Project-bound creates (v2
            // scoped, authenticated Project harness, and legacy v1).
            if let Some(policy_ref) = project
                .session_defaults
                .as_ref()
                .and_then(|defaults| defaults.sandbox_policy_ref.as_deref())
            {
                if sandbox.is_some() {
                    info!(
                        correlation_id = %msg.id,
                        project_id,
                        agent_id,
                        sandbox_policy_ref = policy_ref,
                        "Session create refused: caller supplied sandbox override for Project with sandbox_policy_ref"
                    );
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal(&format!(
                            "Project '{project_id}' declares sandbox_policy_ref '{policy_ref}' and refuses a caller-supplied sandbox override"
                        )),
                    ));
                }
                if managed.is_some() {
                    info!(
                        correlation_id = %msg.id,
                        project_id,
                        agent_id,
                        sandbox_policy_ref = policy_ref,
                        "Session create refused: Project sandbox_policy_ref cannot be combined with Managed EROFS create"
                    );
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal(&format!(
                            "Project '{project_id}' declares sandbox_policy_ref '{policy_ref}', which cannot be combined with a Managed EROFS Session create"
                        )),
                    ));
                }
                match self
                    .sandbox_policies
                    .resolve(policy_ref, project_id, agent_id)
                {
                    Ok(resolved) => {
                        resolved_sandbox_policy = Some((
                            resolved.policy,
                            Some(resolved.digest),
                            Some(resolved.policy_ref),
                        ));
                    }
                    Err(error) => {
                        info!(
                            correlation_id = %msg.id,
                            project_id,
                            agent_id,
                            sandbox_policy_ref = policy_ref,
                            refusal_reason = %error,
                            "Session create refused during Project Sandbox policy resolution"
                        );
                        return Ok(session_create_reply(&msg.id, refusal(&error.to_string())));
                    }
                }
            }
            // #5787: Unified ProjectLocation resolution (`location_id` -> legacy
            // `(agent_id, working_dir)` -> Project `is_default` -> single match).
            let selected_location = if let Some(loc_id) = requested_location_id.as_deref() {
                let Some(loc) = project
                    .locations
                    .iter()
                    .find(|l| l.location_id == loc_id && l.agent_id() == agent_id)
                else {
                    return Ok(session_create_reply(
                        &msg.id,
                        context_refusal(
                            SessionCreateContextError::ProjectContextConflict,
                            &format!(
                                "Location '{loc_id}' does not belong to Project '{project_id}' on Agent '{agent_id}'"
                            ),
                        ),
                    ));
                };
                Some(loc.clone())
            } else if managed.is_some() {
                project
                    .locations
                    .iter()
                    .find(|l| l.is_managed() && l.agent_id() == agent_id)
                    .cloned()
            } else if let Some(wd) = working_dir.as_deref() {
                project
                    .locations
                    .iter()
                    .find(|l| l.agent_id() == agent_id && l.existing_path() == Some(wd))
                    .cloned()
            } else {
                let candidates: Vec<_> = project
                    .locations
                    .iter()
                    .filter(|l| l.agent_id() == agent_id)
                    .collect();
                match candidates.as_slice() {
                    [only] => Some((*only).clone()),
                    many if !many.is_empty() => {
                        many.iter().find(|l| l.is_default).map(|l| (*l).clone())
                    }
                    _ => None,
                }
            };

            if managed.is_none() {
                let Some(loc) = selected_location.as_ref() else {
                    if requested_location_id.is_none() && working_dir.is_none() {
                        return Ok(session_create_reply(
                            &msg.id,
                            context_refusal(
                                SessionCreateContextError::ProjectContextRequired,
                                "A Project Session requires a location_id or default Existing Location on this Agent",
                            ),
                        ));
                    }
                    let wd = working_dir.as_deref().unwrap_or_default();
                    if scope.is_some() {
                        let mut correction = context_refusal(
                            SessionCreateContextError::ProjectContextConflict,
                            "Select a declared Existing Location of the chosen Project and retry",
                        );
                        match self.directory_project_candidates(agent_id, Some(wd)).await {
                            Ok(candidates) => correction.candidate_project_ids = candidates,
                            Err(error) => {
                                correction.error =
                                    Some(format!("Project location does not match. {error}"))
                            }
                        }
                        return Ok(session_create_reply(&msg.id, correction));
                    }
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal(&format!(
                            "Agent '{agent_id}' and directory '{wd}' are not an Existing Location of Project '{project_id}'"
                        )),
                    ));
                };

                use nession_protocol::contracts::project::v1::{
                    AgentLocationObservePayload, AgentLocationWorktreeCreatePayload,
                    AgentLocationWorktreeRemovePayload, LocationKind, ProjectLocationObservation,
                    RootProtection, WorktreeOwnership,
                };
                use nession_protocol::contracts::session::v1::{
                    SessionCheckoutIntent, SessionCheckoutMode, SessionWorkspaceBinding,
                    SessionWorktreeBinding,
                };

                resolved_location_id = Some(loc.location_id.clone());
                match &loc.kind {
                    LocationKind::Managed { .. } => {
                        if matches!(
                            requested_checkout,
                            Some(SessionCheckoutIntent::NewWorktree { .. })
                                | Some(SessionCheckoutIntent::AttachWorktree { .. })
                        ) {
                            return Ok(session_create_reply(
                                &msg.id,
                                refusal("Git worktrees are not supported on Managed Locations"),
                            ));
                        }
                        // Never expose a Managed Location's host cache path.
                        working_dir = None;
                        resolved_workspace_binding = Some(SessionWorkspaceBinding {
                            project_id: project_id.to_string(),
                            location_id: loc.location_id.clone(),
                            checkout_mode: SessionCheckoutMode::Direct,
                            effective_working_dir: None,
                            worktree: None,
                        });
                    }
                    LocationKind::Existing { path: loc_path, .. } => {
                        let effective_intent = requested_checkout
                            .clone()
                            .unwrap_or(SessionCheckoutIntent::Direct);
                        match effective_intent {
                            SessionCheckoutIntent::Direct => {
                                match loc.checkout_policy.root_protection {
                                    RootProtection::None => {}
                                    RootProtection::Warn => {
                                        location_warnings.push(format!(
                                            "Session launched directly in protected root `{loc_path}` (root_protection=warn); prefer a Git worktree."
                                        ));
                                    }
                                    RootProtection::ForbidDirect => {
                                        return Ok(session_create_reply(
                                            &msg.id,
                                            refusal(&format!(
                                                "Direct root checkout refused for Location `{}` (root_protection=forbid_direct). Choose new_worktree or attach_worktree.",
                                                loc.name
                                            )),
                                        ));
                                    }
                                }
                                working_dir = Some(loc_path.clone());
                                resolved_workspace_binding = Some(SessionWorkspaceBinding {
                                    project_id: project_id.to_string(),
                                    location_id: loc.location_id.clone(),
                                    checkout_mode: SessionCheckoutMode::Direct,
                                    effective_working_dir: Some(loc_path.clone()),
                                    worktree: None,
                                });
                            }
                            SessionCheckoutIntent::NewWorktree {
                                branch,
                                base_ref,
                                slug,
                                cleanup_policy,
                            } => {
                                let wt_req = AgentLocationWorktreeCreatePayload {
                                    request_id: uuid::Uuid::new_v4().to_string(),
                                    location_id: loc.location_id.clone(),
                                    location_path: loc_path.clone(),
                                    branch: branch.clone(),
                                    base_ref: base_ref.clone(),
                                    slug,
                                    checkout_policy: loc.checkout_policy.clone(),
                                };
                                let wt_resp = match self
                                    .agent_command_with_timeout(
                                        agent_id,
                                        "agent.location.worktree.create",
                                        serde_json::to_value(&wt_req).unwrap_or(json!({})),
                                        super::project_location::LOCATION_COMMAND_TIMEOUT,
                                    )
                                    .await
                                {
                                    Ok(r)
                                        if r.get("success")
                                            .and_then(serde_json::Value::as_bool)
                                            == Some(true) =>
                                    {
                                        r
                                    }
                                    Ok(r) => {
                                        let err = r
                                            .get("error")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("Failed to create Git worktree");
                                        return Ok(session_create_reply(&msg.id, refusal(err)));
                                    }
                                    Err(err) => {
                                        return Ok(session_create_reply(
                                            &msg.id,
                                            refusal(&format!("Worktree creation failed: {err}")),
                                        ));
                                    }
                                };
                                let wt_path = wt_resp
                                    .pointer("/worktree/path")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or_default()
                                    .to_string();
                                let created_base_ref = wt_resp
                                    .get("base_ref")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_owned);
                                let created_base_sha = wt_resp
                                    .get("base_sha")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_owned);
                                rollback_worktree = Some((
                                    agent_id.to_string(),
                                    AgentLocationWorktreeRemovePayload {
                                        request_id: uuid::Uuid::new_v4().to_string(),
                                        location_id: loc.location_id.clone(),
                                        location_path: loc_path.clone(),
                                        worktree_path: wt_path.clone(),
                                        ownership: WorktreeOwnership::NessionManaged,
                                        checkout_policy: loc.checkout_policy.clone(),
                                        active_sibling_session_count: 0,
                                        rollback_empty_create: true,
                                        rollback_branch: Some(branch.clone()),
                                        base_sha: created_base_sha.clone(),
                                    },
                                ));
                                working_dir = Some(wt_path.clone());
                                resolved_workspace_binding = Some(SessionWorkspaceBinding {
                                    project_id: project_id.to_string(),
                                    location_id: loc.location_id.clone(),
                                    checkout_mode: SessionCheckoutMode::Worktree,
                                    effective_working_dir: Some(wt_path.clone()),
                                    worktree: Some(SessionWorktreeBinding {
                                        path: wt_path,
                                        branch: Some(branch),
                                        base_ref: created_base_ref,
                                        base_sha: created_base_sha,
                                        ownership: WorktreeOwnership::NessionManaged,
                                        cleanup_policy,
                                    }),
                                });
                            }
                            SessionCheckoutIntent::AttachWorktree { worktree_path } => {
                                let obs_req = AgentLocationObservePayload {
                                    request_id: uuid::Uuid::new_v4().to_string(),
                                    location_id: loc.location_id.clone(),
                                    kind: loc.kind.clone(),
                                    checkout_policy: loc.checkout_policy.clone(),
                                };
                                let obs_resp = match self
                                    .agent_command_with_timeout(
                                        agent_id,
                                        "agent.location.observe",
                                        serde_json::to_value(&obs_req).unwrap_or(json!({})),
                                        super::project_location::LOCATION_COMMAND_TIMEOUT,
                                    )
                                    .await
                                {
                                    Ok(r) => r,
                                    Err(err) => {
                                        return Ok(session_create_reply(
                                            &msg.id,
                                            refusal(&format!(
                                                "Could not verify worktree belongs to Location: {err}"
                                            )),
                                        ));
                                    }
                                };
                                let obs: Option<ProjectLocationObservation> = obs_resp
                                    .get("observation")
                                    .cloned()
                                    .and_then(|v| serde_json::from_value(v).ok());
                                let norm_target =
                                    super::project_location::normalize_wt_path(&worktree_path);
                                let Some(matched_wt) = obs
                                    .as_ref()
                                    .and_then(|o| o.git.as_ref())
                                    .filter(|g| g.is_git_repo)
                                    .and_then(|g| {
                                        g.worktrees.iter().find(|w| {
                                            super::project_location::normalize_wt_path(&w.path)
                                                == norm_target
                                        })
                                    })
                                    .cloned()
                                else {
                                    return Ok(session_create_reply(
                                        &msg.id,
                                        refusal(&format!(
                                            "Worktree `{worktree_path}` does not belong to Location `{}` (common_dir mismatch or non-Git)",
                                            loc.name
                                        )),
                                    ));
                                };
                                let effective_ownership = if matched_wt.ownership
                                    == WorktreeOwnership::ExternalDiscovered
                                {
                                    WorktreeOwnership::AttachedExisting
                                } else {
                                    matched_wt.ownership
                                };
                                working_dir = Some(matched_wt.path.clone());
                                resolved_workspace_binding = Some(SessionWorkspaceBinding {
                                    project_id: project_id.to_string(),
                                    location_id: loc.location_id.clone(),
                                    checkout_mode: SessionCheckoutMode::Worktree,
                                    effective_working_dir: Some(matched_wt.path.clone()),
                                    worktree: Some(SessionWorktreeBinding {
                                        path: matched_wt.path,
                                        branch: matched_wt.branch,
                                        base_ref: None,
                                        base_sha: matched_wt.head_sha,
                                        ownership: effective_ownership,
                                        cleanup_policy: nession_protocol::contracts::project::v1::WorktreeCleanupPolicy::Retain,
                                    }),
                                });
                            }
                        }
                    }
                }
            } else if let Some(loc) = selected_location.as_ref() {
                resolved_location_id = Some(loc.location_id.clone());
                resolved_workspace_binding = Some(
                    nession_protocol::contracts::session::v1::SessionWorkspaceBinding {
                        project_id: project_id.to_string(),
                        location_id: loc.location_id.clone(),
                        checkout_mode:
                            nession_protocol::contracts::session::v1::SessionCheckoutMode::Direct,
                        effective_working_dir: None,
                        worktree: None,
                    },
                );
            }
            Some(project)
        } else {
            None
        };

        let (effective_sandbox, expected_sandbox_digest, sandbox_policy_ref) =
            match resolved_sandbox_policy {
                Some((policy, digest, policy_ref)) => (Some(policy), digest, policy_ref),
                None => match sandbox {
                    Some(policy) => match nession_sandbox::compile(&policy) {
                        Ok(compiled) => {
                            let digest = compiled.normalized.enabled.then_some(compiled.digest);
                            (Some(compiled.normalized), digest, None)
                        }
                        Err(error) => {
                            return Ok(session_create_reply(
                                &msg.id,
                                refusal(&format!("Invalid Sandbox policy: {error}")),
                            ));
                        }
                    },
                    None => (None, None, None),
                },
            };

        // Check agent exists and is online
        // Capture the live transport before resolving the advertised contract.
        // Sending below is pinned to this generation so a reconnect cannot
        // silently substitute an older Agent after admission.
        let scoped_generation = if scope.is_some() || attempt_id.is_some() {
            self.command_broker.active_generation(agent_id).await
        } else {
            None
        };
        let agent = self.agent_registry.get(agent_id).await;
        // The Agent's advertised OCI platform selects a platform Manifest from
        // an Index. An older Agent that advertises none keeps the legacy
        // digest-addressed path only (#3499).
        let managed_platform = agent.as_ref().and_then(agent_platform);
        match agent.as_ref() {
            Some(a) if a.status == AgentStatus::Online => {}
            Some(_) => {
                return Ok(session_create_reply(
                    &msg.id,
                    refusal(&format!("Agent '{agent_id}' is offline")),
                ));
            }
            None => {
                return Ok(session_create_reply(
                    &msg.id,
                    refusal(&format!("Agent '{agent_id}' not found")),
                ));
            }
        }

        if scope.is_some() || attempt_id.is_some() {
            let supports_receipt = agent
                .as_ref()
                .and_then(|agent| agent.protocol_manifest.as_ref())
                .is_some_and(supports_create_receipts);
            if !supports_receipt || scoped_generation.is_none() {
                return Ok(session_create_reply(&msg.id, refusal(
                    "Scoped creation requires a connected Agent supporting create receipt readback v1. Upgrade or reconnect the target Agent and retry the same attempt_id",
                )));
            }
        }

        // Precedence (#3025 SC-03, #3649): an explicit selection mode states
        // the caller's intent. `replace` uses the request exactly, including an
        // empty list that deliberately binds no environment. `inherit` resolves
        // the named Project's declared ENV profile ids and refuses a
        // simultaneous explicit selection. Absent keeps the legacy precedence:
        // a non-empty request selection wins; only when the request selects
        // none do the Project's declared ENV profile ids apply. The resolved
        // set becomes the Session's own binding below, so a later Project edit
        // cannot mutate an existing Session's environment.
        let inherited_refs = |project: Option<&crate::db::ProjectRow>| -> Vec<EnvFileRef> {
            project
                .and_then(|project| project.session_defaults.as_ref())
                .map(|defaults| {
                    defaults
                        .env_profile_ids
                        .iter()
                        .map(|id| EnvFileRef {
                            name: id.clone(),
                            source: EnvSource::Server,
                            agent_id: None,
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let env_refs: Vec<EnvFileRef> = match env_selection_mode {
            Some(EnvSelectionMode::Inherit) => {
                if !env_refs.is_empty() {
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal(
                            "env_selection_mode 'inherit' cannot be combined with env_files; use 'replace' for an explicit selection",
                        ),
                    ));
                }
                if project.is_none() {
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal("env_selection_mode 'inherit' requires a Project"),
                    ));
                }
                inherited_refs(project.as_ref())
            }
            Some(EnvSelectionMode::Replace) => env_refs,
            None => {
                if env_refs.is_empty() {
                    inherited_refs(project.as_ref())
                } else {
                    env_refs
                }
            }
        };

        // `env_refs` is the effective create-time binding selection — the
        // explicit request or the Project defaults above. The same resolution
        // produces both the Agent's snapshots and the desired binding the
        // Server persists, so the two cannot describe different content.
        let snapshots = if env_refs.is_empty() {
            Vec::new()
        } else {
            match self.resolve_snapshots(agent_id, &env_refs).await {
                Ok(s) => s,
                Err(e) => {
                    return Ok(session_create_reply(&msg.id, refusal(&e)));
                }
            }
        };
        // #5835: Deliver and activate any Server-managed AGY account selected via
        // `NESSION_AGY_ACCOUNT=<alias>` BEFORE dispatching `agent.session.create`.
        // Covers both direct Session create and `WorkerLauncher::launch`.
        if let Some(agy_alias) =
            crate::agy_accounts::activation::extract_agy_account_alias_from_snapshots(&snapshots)
        {
            if let Err(refusal_err) = self
                .ensure_server_agy_account_active_on_agent(agent_id, &agy_alias)
                .await
            {
                return Ok(session_create_reply(
                    &msg.id,
                    refusal(&refusal_err.format_error()),
                ));
            }
        }
        let mut materialized = crate::env::binding::materialized_profiles(&[], &env_refs, "create");
        for (materialized, snapshot) in materialized.iter_mut().zip(&snapshots) {
            materialized.content_hash = Some(crate::env::binding::snapshot_hash(snapshot));
        }
        let binding_profiles: Vec<super::SessionEnvProfile> = materialized
            .iter()
            .map(|materialized| super::SessionEnvProfile {
                profile: materialized.profile.clone(),
                phase: materialized.phase.clone(),
                content_hash: materialized.content_hash.clone(),
            })
            .collect();
        let binding_revision = if env_refs.is_empty() { 0 } else { 1 };
        let session_id_for_binding = format!("{agent_id}:{name}");
        // Stage the attempt's desired binding; do not persist it yet. An Agent
        // that refuses a duplicate name never owned this Session, so writing
        // here would replace or clear the live Session's binding before that
        // refusal arrives (#2999). The candidate is applied only after a
        // successful create, or on the ambiguous answer where the Agent may
        // have created the Session.
        let candidate_binding = if env_refs.is_empty() {
            None
        } else {
            Some(crate::env::BindingRecord {
                session_id: session_id_for_binding.clone(),
                agent_id: agent_id.to_string(),
                desired_revision: binding_revision,
                profiles: materialized,
                updated_at: i64::try_from(super::current_timestamp()).unwrap_or(0),
            })
        };

        let attempt_id = match attempt_id.as_deref().map(uuid::Uuid::parse_str).transpose() {
            Ok(id) => id.map(|id| id.to_string()),
            Err(_) => {
                return Ok(session_create_reply(
                    &msg.id,
                    refusal("attempt_id must be a UUID"),
                ))
            }
        };
        if scope.is_some() && attempt_id.is_none() {
            return Ok(session_create_reply(
                &msg.id,
                refusal("Scoped creation requires a stable attempt_id"),
            ));
        }
        let mut request_id = uuid::Uuid::new_v4().to_string();
        let mut recovered_response = None;
        if let (Some(id), Some(hash)) = (&attempt_id, intent_hash.as_deref()) {
            use crate::db::create_attempts::Reservation;
            let effective_hash = format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&(
                    &project_id,
                    &binding_profiles,
                    &effective_sandbox,
                    &expected_sandbox_digest,
                ))?)
            );
            let reservation = self
                .db
                .reserve_create_attempt(
                    id,
                    hash,
                    agent_id,
                    &request_id,
                    &effective_hash,
                    &session_id_for_binding,
                )
                .await?;
            // A readback can recover a lost ACK, but never recreates a Session.
            // Re-read the reservation after the query to recheck its mutation fence.
            let reservation = if let Reservation::Pending { ref command_id } = reservation {
                if let Some(ack) = self
                    .read_agent_create_receipt(agent_id, &session_id_for_binding, &name, command_id)
                    .await
                {
                    self.db
                        .observe_create_receipt(agent_id, command_id, &ack)
                        .await?;
                }
                self.db
                    .reserve_create_attempt(
                        id,
                        hash,
                        agent_id,
                        command_id,
                        &effective_hash,
                        &session_id_for_binding,
                    )
                    .await?
            } else {
                reservation
            };
            let outcome = match reservation {
                Reservation::New => None,
                Reservation::Conflict => Some(context_refusal(
                    SessionCreateContextError::ProjectContextConflict,
                    "The attempt intent or resolved Project context has changed",
                )),
                Reservation::Pending { .. } => Some(refusal(
                    "The creation attempt is unresolved. Read back the Session and retry the same attempt_id.",
                )),
                Reservation::Acknowledged { command_id, response } => {
                    // The authenticated command receipt and Agent inventory must agree.
                    if response.get("success").and_then(serde_json::Value::as_bool) == Some(true) {
                        let instance = response.get("instance_id").and_then(serde_json::Value::as_str);
                        let live = self.session_registry.get(&session_id_for_binding).await;
                        if instance.is_none()
                            || response.get("session_name").and_then(serde_json::Value::as_str) != Some(name.as_str())
                            || live.as_ref().and_then(|session| session.instance_id.as_deref()) != instance
                        {
                            return Ok(session_create_reply(&msg.id, refusal(
                                "Awaiting inventory confirmation of the Agent create receipt",
                            )));
                        }
                        let binding = self.db.get_session_project_binding(&session_id_for_binding).await?;
                        if binding.is_some_and(|binding| {
                            Some(binding.incarnation_id.as_str()) != instance
                                || Some(&binding.project_id) != project_id.as_ref()
                        }) {
                            return Ok(session_create_reply(&msg.id, refusal(
                                "Existing Project membership differs from the Agent create receipt",
                            )));
                        }
                    }
                    request_id = command_id;
                    recovered_response = Some(response);
                    None
                }
                Reservation::Finished(receipt) => {
                    if receipt.success && !self.confirm_create_replay(
                        &session_id_for_binding, project_id.as_deref(), &receipt,
                    ).await? {
                        return Ok(session_create_reply(&msg.id, context_refusal(
                            SessionCreateContextError::ProjectContextConflict,
                            "The recorded Session incarnation or its Project membership has changed",
                        )));
                    }
                    Some(*receipt)
                }
            };
            if let Some(outcome) = outcome {
                return Ok(session_create_reply(&msg.id, outcome));
            }
        }

        // Managed creation (#3062): resolve and authorize every pinned artifact
        // before the Agent prepares its cache. A failure here refuses the
        // create and no Session is started.
        let managed_context = if recovered_response.is_some() && managed.is_some() {
            let previous = self
                .db
                .get_session_managed_context(&session_id_for_binding)
                .await?;
            if previous.is_none_or(|context| context.attempt_id != request_id) {
                return Ok(session_create_reply(
                    &msg.id,
                    refusal("Managed workspace belongs to a different attempt"),
                ));
            }
            None
        } else if let Some(request) = managed.as_ref() {
            match self
                .begin_managed_create(
                    project.as_ref(),
                    project_id.as_deref(),
                    agent_id,
                    &name,
                    request,
                    &request_id,
                    managed_platform.as_ref(),
                )
                .await
            {
                Ok(context) => Some(context),
                Err(error) => {
                    let result = refusal(&error);
                    return self
                        .finish_create_reply(&msg.id, attempt_id.as_deref(), result)
                        .await;
                }
            }
        } else {
            None
        };

        info!(
            correlation_id = %msg.id,
            create_request_id = %request_id,
            agent_id,
            session_name = %name,
            scope = if project_id.is_some() { "project" } else if scope.is_some() { "standalone" } else { "legacy_unscoped" },
            project_source,
            standalone_reason = match scope.as_ref() { Some(SessionCreateScope::Standalone { reason }) => Some(reason.as_str()), _ => None },
            project_id = project_id.as_deref(),
            sandbox_policy_ref = sandbox_policy_ref.as_deref(),
            sandbox_policy_digest = expected_sandbox_digest.as_deref(),
            "Requesting Session create from the Agent"
        );

        // An ambiguous create reply (disconnect/timeout) must not overwrite
        // the membership of a Session that already existed under this name.
        let session_pre_existed = self
            .session_registry
            .get(&session_id_for_binding)
            .await
            .is_some();
        // A Managed Session's cwd is `/workspace` inside the prepared
        // sandbox; the Agent owns the host-side tmux cwd and the writable
        // workspace directory.
        let agent_working_dir = if managed_context.is_some() {
            None
        } else {
            working_dir
        };
        let response = if let Some(receipt) = recovered_response {
            Ok(Ok(receipt))
        } else {
            let command = json!({
                "persist_receipt": attempt_id.is_some(),
                "request_id": request_id,
                "name": name,
                // Ignored on the far side: the Agent creates every session at
                // its own fixed starting size and lets the first attach
                // resize it (`TmuxManager::create_session`, and the sizing
                // decision of 2026-08-15). Kept because the agent payload
                // field exists and a missing key is not the same wire as one
                // that says 80×24 — see the note on the CLI's `--width`.
                "width": 80,
                "height": 24,
                // The fixed column count this release selects (#2487).
                // The Agent validates and creates at this width; the
                // `width` above remains for an Agent built before the
                // field existed and is ignored by a current one.
                "terminal_cols": self.config.terminal_cols,
                "working_dir": agent_working_dir,
                "env_snapshots": snapshots,
                "binding_profiles": binding_profiles,
                "binding_revision": if binding_revision == 0 {
                    None
                } else {
                    Some(binding_revision)
                },
                "sandbox": effective_sandbox,
                "managed": managed_context.as_ref().map(|context| &context.images),
                // Initial Session work context (#4081). The Agent owns the
                // commit; this is the same field on the direct projection.
                "initial_metadata": initial_metadata,
                // Declared parent association (#4729). The Agent owns the
                // durable write and echoes what it committed.
                "parent": &parent,
            });
            let admitted = if attempt_id.is_some() {
                self.command_broker
                    .try_send_command(
                        agent_id,
                        scoped_generation,
                        "agent.session.create",
                        &request_id,
                        command,
                    )
                    .await
            } else {
                Ok(self
                    .command_broker
                    .send_command(agent_id, "agent.session.create", &request_id, command)
                    .await)
            };

            // A Managed create waits for the Agent's cache preparation before the
            // Session exists, so it gets a bounded longer window than the ordinary
            // create. Both are explicit timeouts; neither retries on its own.
            let response_wait = if managed_context.is_some() {
                MANAGED_CREATE_RESPONSE_WAIT
            } else {
                CREATE_RESPONSE_WAIT
            };
            match admitted {
                Ok(rx) => tokio::time::timeout(response_wait, rx).await,
                // Only an explicit pre-enqueue refusal is definitive. Settle
                // it with the same Managed cleanup and durable outcome as an
                // Agent refusal; a closed admitted receiver remains pending.
                Err(reason) => Ok(Ok(json!({
                    "success": false,
                    "error": format!("Session create was not dispatched: {reason}"),
                }))),
            }
        };
        match response {
            Ok(Ok(response)) => {
                let success = response
                    .get("success")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let managed_workspace = response
                    .get("workspace")
                    .and_then(serde_json::Value::as_str)
                    .map(std::string::ToString::to_string);
                let sandbox_report = response.get("sandbox").and_then(|value| {
                    serde_json::from_value::<
                        nession_protocol::contracts::sandbox::v1::SandboxExecutionReport,
                    >(value.clone())
                    .ok()
                });
                let instance_id = response
                    .get("instance_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let requires_project = project_id.is_some();
                if success {
                    // Verify the Agent confirmed the expected Sandbox policy
                    // BEFORE recording the Session or committing Project/ENV
                    // bindings (#5559). A missing, malformed, or mismatched
                    // report is never recorded as an effective Sandbox policy.
                    if let Some(expected_digest) = expected_sandbox_digest.as_deref() {
                        let confirmed = sandbox_report.as_ref().is_some_and(|report| {
                            !report.execution_id.is_empty()
                                && !report.backend.is_empty()
                                && report.policy_digest == expected_digest
                        });
                        if !confirmed {
                            let sid = format!("{agent_id}:{name}");
                            return self
                                .finish_create_reply(
                                    &msg.id,
                                    attempt_id.as_deref(),
                                    ClientSessionCreateResponsePayload {
                                        success: false,
                                        error: Some(format!(
                                            "Session '{sid}' was created, but the Agent did not confirm the requested Sandbox policy (expected digest {expected_digest}). Read back the Session and its Sandbox context before retrying; do not create the Session again."
                                        )),
                                        candidate_project_ids: Vec::new(),
                                        context_error: None,
                                        session_id: Some(sid),
                                        warnings: Vec::new(),
                                        project_id: None,
                                        sandbox: None,
                                        instance_id,
                                        metadata: None,
                                        parent: None,
                                        location_id: None,
                                        workspace_binding: None,
                                    },
                                )
                                .await;
                        }
                    }
                }
                let (session_id, binding_warning, project_id, managed_workspace_confirmed) =
                    if success {
                        let sid = format!("{agent_id}:{name}");
                        // The SessionWatcher may have reported the real pane
                        // command *before* this create ACK was delivered (#2021).
                        // Only fill an absent row. Overwriting an existing Agent
                        // report with foreground_command=None would roll "bash"
                        // back to "unknown" even after the server already pushed
                        // the authoritative value to the browser.
                        let session_info = crate::registry::session::SessionInfo {
                            session_id: sid.clone(),
                            agent_id: agent_id.to_string(),
                            session_name: name.to_string(),
                            status: crate::registry::session::SessionStatus::Detached,
                            window_count: 1,
                            attached_clients: 0,
                            // Just created: the agent reports the pane command on
                            // its next update.
                            foreground_command: None,
                            working_dir: None,
                            created_at: chrono::Utc::now(),
                            last_activity: chrono::Utc::now(),
                            // The Agent's create reply is the first authoritative
                            // report of this incarnation; a later inventory
                            // restates the same value. Recording it now keeps a
                            // list readback immediately after the create
                            // instance-aware (#4729).
                            instance_id: response
                                .get("instance_id")
                                .and_then(serde_json::Value::as_str)
                                .map(std::string::ToString::to_string),
                            // Scoped identity is reported by the Agent's first
                            // scoped inventory; this create placeholder has no
                            // verified server evidence (#4601).
                            server_instance_id: None,
                            native_session_id: None,
                            // The Agent's reply is the first report; a later
                            // inventory restates it authoritatively.
                            parent: response
                                .get("parent")
                                .cloned()
                                .and_then(|raw| serde_json::from_value::<SessionRef>(raw).ok()),
                            // The Agent's first inventory reports the summary.
                            metadata: None,
                            activity: None,
                            activity_epoch: None,
                            activity_generation: 0,
                        };
                        let instance_id = session_info.instance_id.clone();
                        if attempt_id.is_some()
                            && response
                                .get("session_name")
                                .and_then(serde_json::Value::as_str)
                                != Some(name.as_str())
                        {
                            return Ok(session_create_reply(
                                &msg.id,
                                refusal("Agent did not confirm the requested Session name"),
                            ));
                        }
                        if attempt_id.is_some() && instance_id.as_deref().is_none_or(str::is_empty)
                        {
                            return Ok(session_create_reply(&msg.id, refusal("The Agent create receipt has no Session incarnation; read back before retrying")));
                        }
                        self.session_registry
                            .insert_session_if_absent(session_info)
                            .await;
                        // Keep a replacement incarnation from receiving a stale create's
                        // Environment, Project or Managed workspace.
                        let agent_guard = self.session_registry.agent_guard(agent_id).await;
                        let lifecycle_guard = self.session_registry.lifecycle_guard(&sid).await;
                        if attempt_id.is_some()
                            && self
                                .session_registry
                                .get(&sid)
                                .await
                                .is_none_or(|live| live.instance_id != instance_id)
                        {
                            return Ok(session_create_reply(&msg.id, refusal("The Agent create receipt identifies a different Session incarnation")));
                        }
                        // Apply the staged Environment Binding before the broadcast:
                        // the create reply is the frame this client expects next,
                        // and awaiting the binding after the broadcast let the
                        // queued sessions-changed frame arrive first.
                        let (binding_warning, project_id) = if let Some(id) = &attempt_id {
                            let row = project_id.as_deref().map(|pid| {
                                Self::create_project_binding_row(&sid, pid, instance_id.as_deref())
                            });
                            let env = candidate_binding
                                .as_ref()
                                .map(crate::env::binding::binding_row)
                                .transpose()?;
                            if let Err(error) = self
                                .db
                                .commit_create_bindings(id, &sid, env.as_ref(), row.as_ref())
                                .await
                            {
                                return Ok(session_create_reply(&msg.id, ClientSessionCreateResponsePayload {
                                    session_id: Some(sid), instance_id,
                                    ..refusal(&format!("Session was created but bindings were not confirmed: {error}"))
                                }));
                            }
                            let current =
                                self.session_registry.get(&sid).await.ok_or_else(|| {
                                    anyhow::anyhow!("Created Session disappeared before readback")
                                })?;
                            let actual = self
                                .session_registry
                                .project_membership_for(&current)
                                .await?
                                .map(|m| m.project_id);
                            if actual != project_id {
                                return Ok(session_create_reply(&msg.id, refusal("Project Session List differs from the recorded create intent")));
                            }
                            (None, actual)
                        } else {
                            let binding_warning = self
                                .apply_create_binding(
                                    &session_id_for_binding,
                                    candidate_binding.as_ref(),
                                )
                                .await;
                            // Persist membership against the incarnation in the ACK,
                            // then confirm it through the same projection used by
                            // the Project Session List before reporting success.
                            let project_id = if let Some(pid) = project_id.as_deref() {
                                match self
                                    .commit_observed_create_project_binding(
                                        &session_id_for_binding,
                                        pid,
                                        instance_id.as_deref(),
                                    )
                                    .await
                                {
                                    Ok(()) => Some(pid.to_string()),
                                    Err(e) => {
                                        tracing::error!(
                                    "Failed to persist Project membership for {session_id_for_binding}: {e:#}"
                                );
                                        None
                                    }
                                }
                            } else {
                                None
                            };
                            (binding_warning, project_id)
                        };
                        if managed.is_some() {
                            // A success without the prepared workspace is not a
                            // Managed Session; record the failed disposition so
                            // a retry and the UI never see it as ready.
                            let disposition = if managed_workspace.is_some() {
                                self.db
                                    .mark_session_managed_context_ready(
                                        &session_id_for_binding,
                                        &request_id,
                                        managed_workspace.as_deref(),
                                    )
                                    .await
                            } else {
                                self.db
                                    .mark_session_managed_context_failed(
                                        &session_id_for_binding,
                                        &request_id,
                                        "the Agent's success reply did not confirm the Managed workspace",
                                    )
                                    .await
                            };
                            if attempt_id.is_some() && !matches!(disposition, Ok(true)) {
                                return Ok(session_create_reply(&msg.id, ClientSessionCreateResponsePayload {
                                    session_id: Some(sid), instance_id, project_id,
                                    ..refusal("The Managed create disposition was not committed. Read back this attempt before dispatch.")
                                }));
                            }
                            if let Err(e) = disposition {
                                tracing::error!(
                                    "Failed to record the managed context disposition for {session_id_for_binding}: {e:#}"
                                );
                            }
                        }
                        // Broadcast the current registry snapshot, which might
                        // contain a newer Agent report than this create reply.
                        drop(lifecycle_guard);
                        drop(agent_guard);
                        self.broadcast_sessions().await;
                        (
                            Some(sid),
                            binding_warning,
                            project_id,
                            managed.is_none() || managed_workspace.is_some(),
                        )
                    } else {
                        // The Agent refused the create (a duplicate name or another
                        // refusal). This attempt does not own the Session, so its
                        // staged candidate is discarded without touching the
                        // existing binding. A Managed attempt records the refusal
                        // so a retry sees a truthful failed disposition.
                        if managed.is_some() {
                            let reason = response
                                .get("error")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("Managed creation was refused by the Agent");
                            if let Err(e) = self
                                .db
                                .mark_session_managed_context_failed(
                                    &session_id_for_binding,
                                    &request_id,
                                    reason,
                                )
                                .await
                            {
                                tracing::error!(
                                "Failed to mark managed context failed for {session_id_for_binding}: {e:#}"
                            );
                            }
                        }
                        (None, None, None, true)
                    };
                let error = response
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(std::string::ToString::to_string);
                let mut warnings = response
                    .get("warnings")
                    .and_then(|value| value.as_array())
                    .map(|warnings| {
                        warnings
                            .iter()
                            .filter_map(|warning| warning.as_str().map(str::to_string))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if let Some(warning) = binding_warning {
                    warnings.push(warning);
                }
                // The Agent's committed initial work context and the durable
                // identity it belongs to (#4081). A successful create reports
                // both; a refusal reports neither. A malformed committed record
                // is never silently projected as "no metadata" when the request
                // asked for one (#4761).
                let (metadata, metadata_error) = match response.get("metadata") {
                    None | Some(serde_json::Value::Null) => (None, None),
                    Some(value) => match serde_json::from_value::<SessionMetadata>(value.clone()) {
                        Ok(metadata) => (Some(metadata), None),
                        Err(error) => (None, Some(error.to_string())),
                    },
                };
                // The parent the Agent says it committed (#4729). A malformed
                // value is an unconfirmed association, never a silent drop.
                let (committed_parent, committed_parent_error) = match response.get("parent") {
                    None | Some(serde_json::Value::Null) => (None, None),
                    Some(value) => match serde_json::from_value::<SessionRef>(value.clone()) {
                        Ok(parent) => (Some(parent), None),
                        Err(error) => (None, Some(error.to_string())),
                    },
                };
                // A requested initial context is part of this create's success
                // boundary. A legacy/unaware Agent, a malformed reply or a
                // different committed record is an explicit partial outcome:
                // the Session exists, so the caller must read back instead of
                // retrying blindly.
                if success {
                    if requires_project && project_id.is_none() {
                        return self.finish_create_reply(
                            &msg.id, attempt_id.as_deref(),
                            ClientSessionCreateResponsePayload {
                                success: false,
                                error: Some(format!(
                                    "Session '{session_id_for_binding}' was created, but its Project membership could not be confirmed. Read the Project's Sessions before retrying; do not create the Session again."
                                )),
                                candidate_project_ids: Vec::new(),
                                context_error: None,
                                session_id,
                                warnings,
                                project_id: None,
                                sandbox: sandbox_report,
                                instance_id,
                                metadata,
                                parent: committed_parent,
                                location_id: None,
                                workspace_binding: None,
                            },
                        ).await;
                    }
                    // A requested parent is part of the create's success
                    // boundary (#4729). A legacy Agent that ignores the field,
                    // a malformed reply or a different committed reference is
                    // an explicit partial outcome: the Session exists, so the
                    // caller must read back instead of retrying blindly.
                    if let Some(requested) = parent.as_ref() {
                        let confirmed = committed_parent_error.is_none()
                            && committed_parent.as_ref() == Some(requested);
                        if !confirmed {
                            let sid = session_id
                                .as_deref()
                                .unwrap_or(session_id_for_binding.as_str())
                                .to_string();
                            return self.finish_create_reply(
                                &msg.id, attempt_id.as_deref(),
                                ClientSessionCreateResponsePayload {
                                    success: false,
                                    error: Some(format!(
                                        "Session '{sid}' was created, but the requested parent association could not be confirmed. Read the Agent's Sessions before retrying; do not create the Session again."
                                    )),
                                    candidate_project_ids: Vec::new(),
                                    context_error: None,
                                    session_id: Some(sid),
                                    warnings,
                                    project_id,
                                    sandbox: sandbox_report,
                                    instance_id,
                                    metadata: None,
                                    parent: None,
                                    location_id: None,
                                    workspace_binding: None,
                                },
                            ).await;
                        }
                    }
                    // A Managed create is only successful when the Agent
                    // confirms the workspace it prepared. A legacy Agent that
                    // ignored `managed` used to answer success for a Native
                    // Session, which the Server then recorded as a ready
                    // Managed context (#4761 forwarding-chain review).
                    if !managed_workspace_confirmed {
                        let sid = session_id
                            .as_deref()
                            .unwrap_or(session_id_for_binding.as_str())
                            .to_string();
                        return self.finish_create_reply(
                            &msg.id, attempt_id.as_deref(),
                            ClientSessionCreateResponsePayload {
                                success: false,
                                error: Some(format!(
                                    "Session '{sid}' was created, but the Agent did not confirm the requested Managed workspace context. Read the Agent's Sessions and the Session's Managed context before retrying; do not create the Session again."
                                )),
                                candidate_project_ids: Vec::new(),
                                context_error: None,
                                session_id: Some(sid),
                                warnings,
                                project_id,
                                sandbox: sandbox_report,
                                instance_id,
                                metadata: None,
                                parent: None,
                                location_id: None,
                                workspace_binding: None,
                            },
                        ).await;
                    }
                    if let Some(requested) = initial_metadata.as_ref() {
                        let confirmed = metadata_error.is_none()
                            && metadata.as_ref().is_some_and(|committed| {
                                committed.revision > 0
                                    && committed.title == requested.title
                                    && committed.description == requested.description
                                    && committed.tags == requested.tags
                            });
                        if !confirmed {
                            let sid = session_id
                                .as_deref()
                                .unwrap_or(session_id_for_binding.as_str())
                                .to_string();
                            return self.finish_create_reply(
                                &msg.id, attempt_id.as_deref(),
                                ClientSessionCreateResponsePayload {
                                    success: false,
                                    error: Some(format!(
                                        "Session '{sid}' was created, but the requested initial metadata could not be confirmed as its committed work context. Read the Session's metadata and the Project's Sessions before retrying; do not create the Session again."
                                    )),
                                    candidate_project_ids: Vec::new(),
                                    context_error: None,
                                    session_id: Some(sid),
                                    warnings,
                                    project_id,
                                    sandbox: sandbox_report,
                                    instance_id,
                                    metadata: None,
                                    parent: None,
                                    location_id: None,
                                    workspace_binding: None,
                                },
                            ).await;
                        }
                    }
                }

                // Roll back freshly created empty worktree if Agent refused Session create (#5787).
                if !success {
                    if let Some((rb_agent, rb_req)) = rollback_worktree.take() {
                        let _ = self
                            .agent_command_with_timeout(
                                &rb_agent,
                                "agent.location.worktree.remove",
                                serde_json::to_value(&rb_req).unwrap_or(json!({})),
                                super::project_location::LOCATION_COMMAND_TIMEOUT,
                            )
                            .await;
                    }
                } else {
                    warnings.extend(location_warnings.clone());
                    if let (Some(sid), Some(wb)) =
                        (session_id.as_deref(), resolved_workspace_binding.as_ref())
                    {
                        let row = crate::db::SessionProjectBindingRow {
                            session_id: sid.to_string(),
                            agent_id: agent_id.to_string(),
                            project_id: wb.project_id.clone(),
                            incarnation_id: instance_id.clone().unwrap_or_default(),
                            agent_created_at: 0,
                            revision: 1,
                            updated_at: chrono::Utc::now().timestamp(),
                            location_id: Some(wb.location_id.clone()),
                            checkout_mode: Some(wb.checkout_mode),
                            effective_working_dir: wb.effective_working_dir.clone(),
                            worktree: wb.worktree.clone(),
                        };
                        let _ = self.db.upsert_session_project_binding(&row).await;
                    }
                }

                info!(
                    correlation_id = %msg.id,
                    create_request_id = %request_id,
                    session_id = session_id.as_deref(),
                    instance_id = instance_id.as_deref(),
                    project_id = project_id.as_deref(),
                    success,
                    "Session create completed"
                );
                let receipt = ClientSessionCreateResponsePayload {
                    success,
                    session_id,
                    error,
                    candidate_project_ids: Vec::new(),
                    context_error: None,
                    warnings,
                    project_id,
                    sandbox: sandbox_report,
                    instance_id,
                    metadata,
                    parent: if parent.is_some() {
                        committed_parent
                    } else {
                        None
                    },
                    location_id: resolved_location_id.clone(),
                    workspace_binding: resolved_workspace_binding.clone(),
                };
                self.finish_create_reply(&msg.id, attempt_id.as_deref(), receipt)
                    .await
            }
            // The Agent may have processed the create even though its answer
            // did not arrive. A genuinely new Session keeps the ambiguous-create
            // recovery semantics: apply the staged candidate, because losing a
            // real Session's intent is worse than a stale row a later session
            // list can clean up. An attempt that targeted an already-live
            // Session owns no new incarnation, so it must not replace or clear
            // that Session's desired binding (#3344).
            Ok(Err(_)) => {
                if attempt_id.is_some() {
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal(
                            "The Agent create receipt is pending. Retry with the same attempt_id.",
                        ),
                    ));
                }
                if let Some(context) = &managed_context {
                    let _ = self
                        .db
                        .mark_session_managed_context_failed(
                            &session_id_for_binding,
                            &context.attempt_id,
                            "Agent disconnected during Managed creation",
                        )
                        .await;
                }
                self.apply_ambiguous_create_binding(
                    &session_id_for_binding,
                    candidate_binding.as_ref(),
                    project_id.as_deref(),
                    session_pre_existed,
                )
                .await;
                Ok(session_create_reply(&msg.id, refusal("Agent disconnected")))
            }
            Err(_) => {
                // The caller's deadline settles the pending entry (#4434,
                // SC-03): the entry is removed now, so a late create reply is
                // counted as `late` instead of being delivered to a request
                // whose caller has already been answered. Kill and the generic
                // timeout path already do this; create ran its own timeout and
                // was the rollout miss.
                self.command_broker
                    .expire_pending(agent_id, &request_id)
                    .await;
                if attempt_id.is_some() {
                    return Ok(session_create_reply(
                        &msg.id,
                        refusal(
                            "The Agent create receipt is pending. Retry with the same attempt_id.",
                        ),
                    ));
                }
                if let Some(context) = &managed_context {
                    let _ = self
                        .db
                        .mark_session_managed_context_failed(
                            &session_id_for_binding,
                            &context.attempt_id,
                            "Timeout waiting for the Agent during Managed creation",
                        )
                        .await;
                }
                // Same ownership fence as the disconnect branch (#3344).
                self.apply_ambiguous_create_binding(
                    &session_id_for_binding,
                    candidate_binding.as_ref(),
                    project_id.as_deref(),
                    session_pre_existed,
                )
                .await;
                Ok(session_create_reply(
                    &msg.id,
                    refusal("Timeout waiting for agent response"),
                ))
            }
        }
    }

    /// A pending reservation has no authority over a same-name replacement.
    /// Use only the private receipt of the exact Agent command and the
    /// independently observed current incarnation.
    async fn read_agent_create_receipt(
        &self,
        agent_id: &str,
        session_id: &str,
        name: &str,
        command_id: &str,
    ) -> Option<serde_json::Value> {
        let manifest = self.agent_registry.get(agent_id).await?.protocol_manifest?;
        if !supports_create_receipts(&manifest) {
            return None;
        }
        let instance = self.session_registry.get(session_id).await?.instance_id?;
        let reply = self
            .agent_command_with_timeout(
                agent_id,
                "agent.session.create-receipt",
                json!({"command_id": command_id, "name":name, "instance_id":instance}),
                Duration::from_secs(5),
            )
            .await
            .ok()?;
        let ack = reply.get("receipt")?;
        (reply.get("success").and_then(serde_json::Value::as_bool) == Some(true)
            && ack.get("success").and_then(serde_json::Value::as_bool) == Some(true)
            && ack.get("request_id").and_then(serde_json::Value::as_str) == Some(command_id)
            && ack.get("command").and_then(serde_json::Value::as_str) == Some("session.create")
            && ack.get("session_name").and_then(serde_json::Value::as_str) == Some(name)
            && ack.get("instance_id").and_then(serde_json::Value::as_str)
                == Some(instance.as_str()))
        .then(|| ack.clone())
    }

    /// The Agent owns path semantics, including symlink resolution. Compare
    /// observations only within a single Agent's declared locations.
    async fn directory_project_candidates(
        &self,
        agent_id: &str,
        working_dir: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let projects = self.db.list_projects().await.map_err(|_| {
            "Project locations could not be read; retry after restoring the database"
        })?;
        let mut roots = std::collections::BTreeMap::<String, Vec<String>>::new();
        for project in projects {
            for location in project.locations {
                if location.agent_id() == agent_id {
                    if let Some(path) = location.existing_path() {
                        roots
                            .entry(path.to_string())
                            .or_default()
                            .push(project.project_id.clone());
                    }
                }
            }
        }
        if roots.is_empty() {
            return Ok(Vec::new());
        }
        use nession_protocol::contracts::directory::v1::DirectoryRepository;
        // One overall budget for directory resolution keeps stale or numerous
        // declarations from occupying the Session mutation lane indefinitely.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let observe = async |path: &str| -> Result<(String, DirectoryRepository), String> {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .filter(|budget| !budget.is_zero())
                .ok_or("Project location observations timed out. Check the Agent and retry")?;
            let raw = self
                .agent_command_with_timeout(
                    agent_id,
                    "agent.directory.list",
                    json!({"path": path, "limit": 1, "observe_repository": true}),
                    remaining,
                )
                .await?;
            let listing =
                super::server_agent_directory_list_v1::directory_response_from_agent(&raw, 1);
            let canonical = listing.path.ok_or("Agent could not confirm a directory identity. Check its declared locations and retry")?;
            let repository = raw
                .get("repository")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .ok_or(
                    "Agent did not confirm the repository identity. Upgrade the Agent and retry",
                )?;
            Ok((canonical, repository))
        };
        let (cwd, cwd_repository) = observe(
            working_dir
                .filter(|path| !path.trim().is_empty())
                .ok_or("Supply an explicit working directory to check Project locations")?,
        )
        .await?;
        let mut candidates = std::collections::BTreeSet::new();
        for (root, ids) in roots {
            let (location, location_repository) = observe(&root).await?;
            let separator = if location.starts_with('/') { '/' } else { '\\' };
            let linked = match (&cwd_repository, &location_repository) {
                (
                    DirectoryRepository::Worktree {
                        root: cwd_root,
                        common_dir: cwd_common,
                    },
                    DirectoryRepository::Worktree { root, common_dir },
                ) if cwd_common == common_dir => {
                    let relative_cwd = agent_relative_path(&cwd, cwd_root, separator);
                    let relative_location = agent_relative_path(&location, root, separator);
                    match (relative_cwd, relative_location) {
                        (Some(_), Some("")) => true,
                        (Some(cwd), Some(location)) => {
                            agent_relative_path(cwd, location, separator).is_some()
                        }
                        _ => false,
                    }
                }
                _ => false,
            };
            if agent_relative_path(&cwd, &location, separator).is_some() || linked {
                candidates.extend(ids);
            }
        }
        Ok(candidates.into_iter().collect())
    }

    /// Resolve only an observed parent incarnation and its persisted Project
    /// membership. An unobserved legacy reference remains an opaque link.
    async fn resolve_create_parent_project(
        &self,
        parent: &SessionRef,
        require_observation: bool,
    ) -> Result<Option<String>, String> {
        let Some(known) = self.session_registry.get(&parent.session_id).await else {
            return if require_observation {
                Err("The parent Session is not observed. Refresh the Session list and retry".into())
            } else {
                Ok(None)
            };
        };
        let _lifecycle = self
            .session_registry
            .lifecycle_guard(&parent.session_id)
            .await;
        let Some(known) = self.session_registry.get(&known.session_id).await else {
            return Err("The parent Session disappeared while resolving Project context".into());
        };
        let Some(instance) = known.instance_id.as_deref() else {
            return if require_observation {
                Err("The parent Session has no observed incarnation. Refresh the Session list and retry".into())
            } else {
                Ok(None)
            };
        };
        if instance != parent.instance_id {
            return Err(format!(
                "parent Session '{}' is now incarnation {instance}, not the requested {}; a same-name replacement is never substituted",
                parent.session_id, parent.instance_id
            ));
        }
        let binding = self
            .db
            .get_session_project_binding(&known.session_id)
            .await
            .map_err(|error| {
                tracing::error!(session_id = %parent.session_id, %error, "Failed to resolve parent Project");
                "The parent Session's Project membership could not be verified".to_string()
            })?;
        match binding {
            Some(binding) if binding.incarnation_id == instance => Ok(Some(binding.project_id)),
            Some(_) => Err("The parent Session's persisted Project binding is not confirmed for this incarnation".into()),
            None => Ok(None),
        }
    }

    /// Resolve and authorize one Managed creation's pinned artifacts.
    ///
    /// Every digest is normalized and required to be a ready Image Manager
    /// artifact; the Server mints a scoped grant for each one and records the
    /// `preparing` context. The Agent remains the owner of cache preparation
    /// and sandbox capability validation.
    /// Resolve one Managed artifact to its pinned Manifest grant.
    ///
    /// A catalog image yields the final Manifest digest plus the Manifest,
    /// Config and EROFS routes the Agent may fetch. A historical
    /// digest-addressed EROFS row keeps the accepted single-digest grant.
    #[allow(clippy::too_many_arguments)]
    async fn resolve_managed_grant(
        &self,
        project_id: &str,
        session_id: &str,
        digest: &str,
        platform: Option<&Platform>,
        role: &str,
        label: &str,
    ) -> Result<(ManagedImageGrantIdentity, crate::db::ResolvedImageBinding), String> {
        match self
            .image_manager
            .resolve_managed_image(project_id, session_id, digest, platform)
            .await
            .map_err(|error| format!("{label}: {error}"))?
        {
            ImageResolution::Manifest(access) => {
                let path = access
                    .objects
                    .first()
                    .map(|object| object.path.clone())
                    .ok_or_else(|| format!("{label}: resolved Manifest has no route"))?;
                let objects = access
                    .objects
                    .iter()
                    .map(|object| ManagedImageObjectGrant {
                        digest: object.digest.clone(),
                        media_type: object.media_type.clone(),
                        size_bytes: object.size_bytes,
                        path: object.path.clone(),
                    })
                    .collect();
                let binding = crate::db::ResolvedImageBinding {
                    role: role.to_string(),
                    requested_digest: digest.to_string(),
                    manifest_digest: Some(access.manifest_digest.clone()),
                    layer_digest: access.layer_digest.clone(),
                };
                Ok((
                    ManagedImageGrantIdentity {
                        digest: access.manifest_digest,
                        path,
                        objects,
                        sources: access.sources,
                    },
                    binding,
                ))
            }
            ImageResolution::Legacy(grant) => {
                let binding = crate::db::ResolvedImageBinding {
                    role: role.to_string(),
                    requested_digest: digest.to_string(),
                    manifest_digest: None,
                    layer_digest: digest.to_string(),
                };
                Ok((
                    ManagedImageGrantIdentity {
                        digest: digest.to_string(),
                        path: grant.path,
                        objects: Vec::new(),
                        sources: Vec::new(),
                    },
                    binding,
                ))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn begin_managed_create(
        &self,
        project: Option<&crate::db::ProjectRow>,
        project_id: Option<&str>,
        agent_id: &str,
        session_name: &str,
        request: &ClientManagedCreate,
        attempt_id: &str,
        platform: Option<&Platform>,
    ) -> Result<PreparedManagedCreate, String> {
        let Some(project) = project else {
            return Err("Managed creation requires a Project".to_string());
        };
        let Some(project_id) = project_id else {
            return Err("Managed creation requires a Project".to_string());
        };
        // A Managed Session that already reached `ready` owns its workspace
        // and its durable context. A same-named create is not a retry of that
        // Session — the Agent would refuse the duplicate tmux name — and
        // starting a new attempt here would overwrite the live context with a
        // `preparing` row before the refusal arrived. Remove the Session
        // first; a stale ready row is reclaimed by Session reconciliation.
        let session_id = format!("{agent_id}:{session_name}");
        if let Some(existing) = self
            .db
            .get_session_managed_context(&session_id)
            .await
            .map_err(|error| format!("Managed context could not be read: {error:#}"))?
        {
            if existing.status == "ready" {
                return Err(format!(
                    "Session '{session_name}' already exists with a ready Managed context; remove it before creating again"
                ));
            }
        }
        let Some(workspace_digest) = project.image_digest.clone() else {
            return Err(format!(
                "Project '{project_id}' does not pin an EROFS image required for a Managed Session"
            ));
        };
        let workspace_digest = normalize_image_digest(&workspace_digest)
            .map_err(|error| format!("Project Source image: {}", error.message()))?;
        // The legacy source commit remains available for a digest-addressed
        // EROFS row; a catalog Manifest identity may have no legacy row. The
        // same descriptor is the staleness boundary for the Project's Git
        // Source: a create never silently consumes an image built from a
        // different declaration (#3794 SC-03).
        let workspace_descriptor = self
            .image_manager
            .get(Some(&workspace_digest), None)
            .await
            .ok();
        if let (Some(project_source), Some(descriptor)) =
            (project.source.as_ref(), workspace_descriptor.as_ref())
        {
            if !project_source_matches_image(
                project_source,
                &descriptor.source,
                descriptor.source_sha.as_deref(),
            ) {
                return Err(format!(
                    "Project '{project_id}' Git Source changed since its pinned image was built; re-pin the Project image before creating a Managed Session"
                ));
            }
        }
        let workspace_source_sha =
            workspace_descriptor.and_then(|descriptor| descriptor.source_sha);

        let base_digest = normalize_image_digest(&request.base_digest)
            .map_err(|error| format!("Base Runtime image: {}", error.message()))?;
        let (base_grant, base_binding) = self
            .resolve_managed_grant(
                project_id,
                &session_id,
                &base_digest,
                platform,
                "base",
                "Base Runtime image",
            )
            .await?;
        let (workspace_grant, workspace_binding) = self
            .resolve_managed_grant(
                project_id,
                &session_id,
                &workspace_digest,
                platform,
                "workspace",
                "Project Source image",
            )
            .await?;

        let mut images = vec![
            ManagedImageGrant {
                role: ManagedImageRole::Base,
                digest: base_grant.digest,
                path: base_grant.path,
                target: None,
                objects: base_grant.objects,
                sources: base_grant.sources,
            },
            ManagedImageGrant {
                role: ManagedImageRole::Workspace,
                digest: workspace_grant.digest,
                path: workspace_grant.path,
                target: None,
                objects: workspace_grant.objects,
                sources: workspace_grant.sources,
            },
        ];
        let mut resolved_images = vec![base_binding, workspace_binding];
        for toolchain in &request.toolchains {
            let digest = normalize_image_digest(&toolchain.digest)
                .map_err(|error| format!("Toolchain image: {}", error.message()))?;
            let (grant, binding) = self
                .resolve_managed_grant(
                    project_id,
                    &session_id,
                    &digest,
                    platform,
                    "toolchain",
                    &format!("Toolchain image {digest}"),
                )
                .await?;
            images.push(ManagedImageGrant {
                role: ManagedImageRole::Toolchain,
                digest: grant.digest,
                path: grant.path,
                target: toolchain.target.clone(),
                objects: grant.objects,
                sources: grant.sources,
            });
            resolved_images.push(binding);
        }

        let row = crate::db::SessionManagedContextRow {
            session_id,
            agent_id: agent_id.to_string(),
            project_id: project_id.to_string(),
            attempt_id: attempt_id.to_string(),
            base_digest,
            workspace_digest,
            toolchains: request.toolchains.clone(),
            source_sha: workspace_source_sha,
            workspace: None,
            status: "preparing".to_string(),
            error: None,
            updated_at: chrono::Utc::now().timestamp(),
            resolved_images,
        };
        self.db
            .begin_session_managed_context(&row)
            .await
            .map_err(|error| format!("Managed context could not be recorded: {error:#}"))?;
        Ok(PreparedManagedCreate {
            images: ManagedSessionImages { images },
            attempt_id: attempt_id.to_string(),
        })
    }

    async fn finish_create_reply(
        &self,
        message_id: &str,
        attempt_id: Option<&str>,
        result: ClientSessionCreateResponsePayload,
    ) -> anyhow::Result<HandlerAction> {
        let result = match attempt_id {
            Some(id) => self.db.finish_create_attempt(id, result).await?,
            None => result,
        };
        Ok(session_create_reply(message_id, result))
    }

    async fn confirm_create_replay(
        &self,
        session_id: &str,
        project_id: Option<&str>,
        receipt: &ClientSessionCreateResponsePayload,
    ) -> anyhow::Result<bool> {
        let Some(live) = self.session_registry.get(session_id).await else {
            return Ok(false);
        };
        if receipt.instance_id.is_none()
            || live.instance_id != receipt.instance_id
            || receipt.project_id.as_deref() != project_id
        {
            return Ok(false);
        }
        let membership = self.session_registry.project_membership_for(&live).await?;
        Ok(membership.map(|binding| binding.project_id) == receipt.project_id)
    }

    async fn commit_observed_create_project_binding(
        &self,
        session_id: &str,
        project_id: &str,
        instance_id: Option<&str>,
    ) -> anyhow::Result<()> {
        // The caller holds the Agent and Session lifecycle guards while
        // persisting and reading back the acknowledged incarnation.
        let session =
            self.session_registry.get(session_id).await.ok_or_else(|| {
                anyhow::anyhow!("Created Session no longer appears in the registry")
            })?;
        anyhow::ensure!(
            session.instance_id.as_deref() == instance_id,
            "The Session list reports a different incarnation than the create reply"
        );
        self.apply_create_project_binding(session_id, project_id, instance_id)
            .await?;
        let membership = self
            .session_registry
            .project_membership_for(&session)
            .await?;
        anyhow::ensure!(
            membership.is_some_and(|membership| membership.project_id == project_id),
            "The Project Session List does not confirm the created Session's membership"
        );
        Ok(())
    }

    /// Acknowledged creates bind directly to the Agent-reported instance.
    /// A legacy or ambiguous reply retains the existing pending binding flow.
    fn create_project_binding_row(
        session_id: &str,
        project_id: &str,
        instance_id: Option<&str>,
    ) -> crate::db::SessionProjectBindingRow {
        let agent_id = session_id
            .split_once(':')
            .map(|(agent_id, _)| agent_id)
            .unwrap_or_default();
        crate::db::SessionProjectBindingRow {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            project_id: project_id.to_string(),
            incarnation_id: instance_id.unwrap_or_default().to_string(),
            agent_created_at: 0,
            revision: 1,
            updated_at: chrono::Utc::now().timestamp(),
            location_id: None,
            checkout_mode: None,
            effective_working_dir: None,
            worktree: None,
        }
    }

    async fn apply_create_project_binding(
        &self,
        session_id: &str,
        project_id: &str,
        instance_id: Option<&str>,
    ) -> anyhow::Result<()> {
        let row = Self::create_project_binding_row(session_id, project_id, instance_id);
        self.db.upsert_session_project_binding(&row).await
    }

    /// Reconcile the staged binding for an ambiguous create outcome (reply
    /// channel closed, or the create deadline elapsed).
    ///
    /// An attempt that targeted an already-live Session (`session_pre_existed`)
    /// owns no new Session incarnation: its speculative candidate must not
    /// replace or clear that Session's desired binding or Project membership
    /// (#3344). A genuinely new Session keeps the ambiguous-create recovery
    /// semantics — the Agent may have created it — so the candidate is applied
    /// exactly as before.
    async fn apply_ambiguous_create_binding(
        &self,
        session_id: &str,
        candidate: Option<&crate::env::BindingRecord>,
        project_id: Option<&str>,
        session_pre_existed: bool,
    ) {
        if session_pre_existed {
            return;
        }
        let _ = self.apply_create_binding(session_id, candidate).await;
        if let Some(pid) = project_id {
            let _ = self
                .apply_create_project_binding(session_id, pid, None)
                .await;
        }
    }

    /// Apply a create's staged Environment Binding once the Agent has answered.
    ///
    /// A successful create owns the Session, so the attempt may replace a stale
    /// row or start a new Session empty. The candidate is `None` when the
    /// request selected no profiles; a successful Session then clears any stale
    /// same-named row rather than inheriting it. A refusal never calls this.
    async fn apply_create_binding(
        &self,
        session_id: &str,
        candidate: Option<&crate::env::BindingRecord>,
    ) -> Option<String> {
        match candidate {
            Some(record) => match self.env_service.bindings.put(record).await {
                Ok(()) => None,
                Err(e) => {
                    tracing::error!(
                        "Failed to persist env binding for {session_id} after create: {e:#}"
                    );
                    Some(format!(
                        "Session created, but the Environment Binding could not be persisted: {e:#}"
                    ))
                }
            },
            None => {
                // A new Session with no selected profiles starts empty; a row
                // from a dead same-named Session must not leak into it.
                self.env_service.bindings.clear_session(session_id).await;
                None
            }
        }
    }
}
