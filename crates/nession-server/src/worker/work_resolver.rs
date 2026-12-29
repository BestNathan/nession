//! Pure-reference live Work context resolver (#5770, aligned with #2541).
//!
//! External GitHub Issue titles, bodies, states, labels, and URLs are fetched
//! live through the Agent's `github.issue-detail` Protocol Unit and returned
//! ephemerally for prompt composition — never cached in Server SQLite.
//! Unresolvable or malformed references fail closed without fabricating context.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_protocol::contracts::worker::v1::{
    parse_github_issue_ref, validate_worker_work_ref, WorkerErrorKind, WorkerWorkRef,
    WorkerWorkRefKind,
};
use serde_json::json;

use crate::db::Database;
use crate::registry::{AgentRegistry, SessionRegistry};
use crate::server::command_broker::CommandBroker;
use crate::worker::prompt_composer::ResolvedWorkContext;
use crate::worker::service::WorkerServiceError;

const GITHUB_ISSUE_FETCH_TIMEOUT: Duration = Duration::from_secs(10);

#[async_trait]
pub trait WorkContextResolver: Send + Sync {
    async fn resolve(
        &self,
        work_ref: &WorkerWorkRef,
        target_agent_id: &str,
        target_project_id: Option<&str>,
        source_session_hint: Option<&str>,
    ) -> Result<ResolvedWorkContext, WorkerServiceError>;
}

/// Production resolver reading `native_works` (when present) and querying live
/// `github.issue-detail` over an online Agent Session.
pub struct LiveWorkContextResolver {
    db: Arc<Database>,
    agent_registry: Arc<AgentRegistry>,
    session_registry: Arc<SessionRegistry>,
    command_broker: Arc<CommandBroker>,
}

impl LiveWorkContextResolver {
    pub fn new(
        db: Arc<Database>,
        agent_registry: Arc<AgentRegistry>,
        session_registry: Arc<SessionRegistry>,
        command_broker: Arc<CommandBroker>,
    ) -> Self {
        Self {
            db,
            agent_registry,
            session_registry,
            command_broker,
        }
    }

    async fn pick_github_session_candidate(
        &self,
        target_agent_id: &str,
        target_project_id: Option<&str>,
        source_session_hint: Option<&str>,
    ) -> Result<(String, String), WorkerServiceError> {
        if let Some(hint) = source_session_hint {
            if let Some((agent_id, session_name)) = hint.split_once(':') {
                if self.agent_supports_issue_detail(agent_id).await {
                    return Ok((agent_id.to_string(), session_name.to_string()));
                }
            }
        }

        // Prefer a live Session bound to the same Project when available.
        if let Some(project_id) = target_project_id {
            let sessions = self.session_registry.list().await;
            let memberships = self
                .session_registry
                .project_memberships_for(&sessions)
                .await;
            for session in &sessions {
                let in_project = memberships
                    .get(&session.session_id)
                    .is_some_and(|m| m.project_id == project_id);
                if in_project && self.agent_supports_issue_detail(&session.agent_id).await {
                    return Ok((session.agent_id.clone(), session.session_name.clone()));
                }
            }
        }

        // Fallback: any live Session on the target Agent.
        if self.agent_supports_issue_detail(target_agent_id).await {
            if let Some(session) = self
                .session_registry
                .list_by_agent(target_agent_id)
                .await
                .into_iter()
                .next()
            {
                return Ok((session.agent_id, session.session_name));
            }
        }

        Err(WorkerServiceError::new(
            WorkerErrorKind::WorkUnresolvable,
            "Failed to resolve live GitHub Issue: no online Agent Session with `github.issue-detail` capability is available (fail-closed; no stale body cached locally)",
        ))
    }

    async fn agent_supports_issue_detail(&self, agent_id: &str) -> bool {
        let Some(agent) = self.agent_registry.get(agent_id).await else {
            return false;
        };
        if !matches!(agent.status, crate::registry::AgentStatus::Online) {
            return false;
        }
        agent
            .protocol_manifest
            .as_ref()
            .is_some_and(|m| m.unit_for_wire("github.issue-detail").is_some())
    }
}

#[async_trait]
impl WorkContextResolver for LiveWorkContextResolver {
    async fn resolve(
        &self,
        work_ref: &WorkerWorkRef,
        target_agent_id: &str,
        target_project_id: Option<&str>,
        source_session_hint: Option<&str>,
    ) -> Result<ResolvedWorkContext, WorkerServiceError> {
        validate_worker_work_ref(work_ref)
            .map_err(|e| WorkerServiceError::new(WorkerErrorKind::WorkUnresolvable, e.message))?;

        match work_ref.kind {
            WorkerWorkRefKind::Native => {
                let Some(native) = self
                    .db
                    .get_native_work_if_table_exists(&work_ref.ref_key)
                    .await
                    .map_err(|e| {
                        WorkerServiceError::new(
                            WorkerErrorKind::WorkUnresolvable,
                            format!("Failed to query native Work `{}`: {e}", work_ref.ref_key),
                        )
                    })?
                else {
                    return Err(WorkerServiceError::new(
                        WorkerErrorKind::WorkUnresolvable,
                        format!("Native Work reference `{}` not found", work_ref.ref_key),
                    ));
                };

                Ok(ResolvedWorkContext {
                    work_ref: work_ref.clone(),
                    title: native.title,
                    status: Some(native.status),
                    url: None,
                    labels: Vec::new(),
                    summary: None,
                    body: native.description,
                })
            }
            WorkerWorkRefKind::GithubIssue => {
                let (owner, repo, number) =
                    parse_github_issue_ref(&work_ref.ref_key).ok_or_else(|| {
                        WorkerServiceError::new(
                            WorkerErrorKind::WorkUnresolvable,
                            format!("Malformed GitHub Issue reference `{}`", work_ref.ref_key),
                        )
                    })?;

                let (agent_id, session_name) = self
                    .pick_github_session_candidate(
                        target_agent_id,
                        target_project_id,
                        source_session_hint,
                    )
                    .await?;

                let request_id = uuid::Uuid::new_v4().to_string();
                let payload = json!({
                    "request_id": request_id,
                    "session": session_name,
                    "number": number,
                });
                let rx = self
                    .command_broker
                    .send_command(&agent_id, "github.issue-detail", &request_id, payload)
                    .await;
                let reply = match tokio::time::timeout(GITHUB_ISSUE_FETCH_TIMEOUT, rx).await {
                    Ok(Ok(val)) => val,
                    Ok(Err(_)) => {
                        return Err(WorkerServiceError::new(
                            WorkerErrorKind::WorkUnresolvable,
                            format!(
                                "Failed to resolve live GitHub Issue `{}`: Agent `{agent_id}` disconnected",
                                work_ref.ref_key
                            ),
                        ));
                    }
                    Err(_) => {
                        self.command_broker
                            .expire_pending(&agent_id, &request_id)
                            .await;
                        return Err(WorkerServiceError::new(
                            WorkerErrorKind::WorkUnresolvable,
                            format!(
                                "Failed to resolve live GitHub Issue `{}`: timed out waiting for Agent `{agent_id}`",
                                work_ref.ref_key
                            ),
                        ));
                    }
                };

                parse_github_issue_detail_reply(work_ref, &owner, &repo, number, &reply)
            }
        }
    }
}

pub(crate) fn parse_github_issue_detail_reply(
    work_ref: &WorkerWorkRef,
    expected_owner: &str,
    expected_repo: &str,
    expected_number: u64,
    reply: &serde_json::Value,
) -> Result<ResolvedWorkContext, WorkerServiceError> {
    if reply.get("state").and_then(|v| v.as_str()) != Some("ok") {
        let message = reply
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("GitHub Issue source returned an error");
        return Err(WorkerServiceError::new(
            WorkerErrorKind::WorkUnresolvable,
            format!(
                "Failed to resolve live GitHub Issue `{}`: {message}",
                work_ref.ref_key
            ),
        ));
    }

    let got_owner = reply
        .pointer("/repository/owner")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let got_repo = reply
        .pointer("/repository/repo")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !got_owner.eq_ignore_ascii_case(expected_owner)
        || !got_repo.eq_ignore_ascii_case(expected_repo)
    {
        return Err(WorkerServiceError::new(
            WorkerErrorKind::WorkUnresolvable,
            format!(
                "Live GitHub Issue repository mismatch: expected `{expected_owner}/{expected_repo}`, got `{got_owner}/{got_repo}`"
            ),
        ));
    }

    let Some(issue) = reply.get("issue") else {
        return Err(WorkerServiceError::new(
            WorkerErrorKind::WorkUnresolvable,
            format!(
                "GitHub Issue response for `{}` omitted `issue` payload",
                work_ref.ref_key
            ),
        ));
    };
    let got_number = issue
        .get("number")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if got_number != expected_number {
        return Err(WorkerServiceError::new(
            WorkerErrorKind::WorkUnresolvable,
            format!("GitHub Issue number mismatch: expected #{expected_number}, got #{got_number}"),
        ));
    }

    let title = issue
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            WorkerServiceError::new(
                WorkerErrorKind::WorkUnresolvable,
                format!(
                    "GitHub Issue `{}` returned an empty title",
                    work_ref.ref_key
                ),
            )
        })?
        .to_string();
    let status = issue
        .get("state")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let url = issue
        .get("url")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let body = issue
        .get("body")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let labels = issue
        .get("labels")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.get("name")
                        .and_then(|v| v.as_str())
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
        body,
    })
}
