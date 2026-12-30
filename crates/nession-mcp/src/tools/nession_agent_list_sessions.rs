//! `nession_agent_list_sessions` — Agent-owned Session discovery.
//!
//! The answer is the real tmux Session state of the Agent named in
//! `agent_id`. It is never the Server registry's view, and an omitted or empty
//! target is refused rather than defaulting to the MCP host.
//!
//! ## Stabilized output (#3735, #3910)
//!
//! The three hosting modes reach the same Agent truth through different
//! routes: an Agent's `agent.session.list` reply, the Server-embedded broker's
//! copy of it, and the Server's `server.session.list` projection. Those wire
//! shapes are not identical, so this Tool owns one MCP projection of the fields
//! every owner can state truthfully. A field only one route can produce stays
//! in that route's own Protocol contract and is not advertised here.
//!
//! A Server-route projection already carries the Session's current Project
//! association. A direct-Agent route does not, so the Tool asks the configured
//! Server for that metadata and merges it where the Session id matches. The
//! three `project_id` states are therefore distinct: a string is a confirmed
//! association, `null` is a confirmed non-association, and an omitted field
//! means the Server could not be asked — never that the Session is
//! unassociated.

use std::collections::HashMap;

use async_trait::async_trait;
use nession_protocol::contracts::session::v1::{
    SessionInfo, SessionMetadataAvailability, SessionRef, WebSessionInfo, WebSessionsListResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, schema_for, ToolContext, ToolHandler};

/// The Tool definition.
pub struct NessionAgentListSessions;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// The Agent node whose Sessions are listed.
    agent_id: String,
}

/// One live tmux Session on the named Agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSummary {
    /// Canonical Session identity (`<agent_id>:<session_name>`).
    pub session_id: String,
    /// The tmux Session name on the named Agent.
    pub name: String,
    /// Number of tmux windows in the Session.
    pub window_count: u32,
    /// Number of clients currently attached to the Session.
    pub attached_clients: u32,
    /// Foreground command of the Session's active pane, when tmux reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_command: Option<String>,
    /// Live working directory of the Session's active pane, when the Agent
    /// reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// Durable tmux Session instance identity. Absent for a Session the Agent
    /// has not reported an identity for yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// The explicit parent association this incarnation declared at creation
    /// (#4729). Absent means independent, or a legacy Agent that does not
    /// report associations — never an inferred link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
    /// The Server-owned Project association for this Session incarnation.
    ///
    /// A string is the Server's current authoritative association; explicit
    /// `null` is a confirmed non-association; the field is omitted only when
    /// the Server could not report the Session's metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<Option<String>>,
    /// The Agent's bounded work-context summary for this Session (#4007).
    ///
    /// `available` is the Agent's answer at list time (revision 0 = confirmed
    /// empty); `unavailable` means the metadata read failed and must never be
    /// rendered as an empty task. Never includes `description`; use
    /// `nession_agent_get_session_metadata` for the full record.
    #[serde(default = "metadata_unknown")]
    pub metadata: SessionMetadataAvailability,
    /// Optional authoritative Coding Agent binding & activity projection (#5707),
    /// sourced in batch from `session_execution_projections` with zero N+1 scans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding_agent_binding:
        Option<nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection>,
}

fn metadata_unknown() -> SessionMetadataAvailability {
    SessionMetadataAvailability::unavailable()
}

impl SessionSummary {
    /// Project an Agent-owned `agent.session.list` entry.
    ///
    /// A scoped external row carries `server_instance_id` and `native_session_id`
    /// and is encoded via the canonical route codec (#4601/#4832) instead of
    /// fabricating a colliding `agent_id:name` alias.
    pub fn from_agent_session(agent_id: &str, session: &SessionInfo) -> Self {
        let session_id = match (
            session.server_instance_id.as_deref(),
            session.native_session_id.as_deref(),
        ) {
            (Some(server), Some(native)) => {
                nession_protocol::contracts::session::v1::encode_session_id(
                    &nession_protocol::contracts::session::v1::SessionRoute::scoped(
                        agent_id,
                        session.name.clone(),
                        server,
                        native,
                        session.instance_id.clone(),
                    ),
                )
                .unwrap_or_else(|_| format!("{agent_id}:{}", session.name))
            }
            _ => format!("{agent_id}:{}", session.name),
        };
        Self {
            session_id,
            name: session.name.clone(),
            window_count: session.window_count,
            attached_clients: session.attached_clients,
            foreground_command: session.foreground_command.clone(),
            working_dir: session.working_dir.clone(),
            instance_id: session.instance_id.clone(),
            parent: session.parent.clone(),
            project_id: None,
            metadata: session
                .metadata
                .clone()
                .unwrap_or(SessionMetadataAvailability::unavailable()),
            coding_agent_binding: None,
        }
    }

    /// Project the Server's `server.session.list` entry.
    ///
    /// The Server projection names the Session `session_name`; the stable MCP
    /// field is the bare tmux name the Agent owns. The Server list is
    /// authoritative for Project association, so an absent wire value is a
    /// **confirmed** non-association and becomes an explicit `null`.
    pub fn from_web_session(session: &WebSessionInfo) -> Self {
        Self {
            session_id: session.session_id.clone(),
            name: session.session_name.clone(),
            window_count: session.window_count,
            attached_clients: session.attached_clients,
            foreground_command: session.foreground_command.clone(),
            working_dir: session.working_dir.clone(),
            instance_id: session.instance_id.clone(),
            parent: session.parent.clone(),
            project_id: Some(session.project_id.clone()),
            metadata: session
                .metadata
                .clone()
                .unwrap_or(SessionMetadataAvailability::unavailable()),
            coding_agent_binding: session.coding_agent_binding.clone(),
        }
    }
}

/// The success reply of `nession_agent_list_sessions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionListOutput {
    /// The named Agent's live tmux Sessions.
    pub sessions: Vec<SessionSummary>,
    /// Agents that did not answer a forced refresh, so the list may be
    /// incomplete. Empty when the named Agent answered its own live state.
    #[serde(default)]
    pub stale_agents: Vec<String>,
}

impl SessionListOutput {
    /// Project one Agent's `agent.session.list` reply for an undeclared MCP consumer.
    ///
    /// Scoped external rows are omitted unless the caller declares
    /// `session.scoped_id.v1` via [`Self::from_agent_reply_with_capability`] (#4832).
    pub fn from_agent_sessions(agent_id: &str, sessions: &[SessionInfo]) -> Self {
        Self::from_agent_reply(agent_id, sessions, Vec::new())
    }

    /// Project one Agent's reply together with any stale-Agent names the route
    /// reports, omitting scoped external rows for undeclared consumers (#4832).
    pub fn from_agent_reply(
        agent_id: &str,
        sessions: &[SessionInfo],
        stale_agents: Vec<String>,
    ) -> Self {
        Self::from_agent_reply_with_capability(agent_id, sessions, stale_agents, false)
    }

    /// Project one Agent's reply with explicit scoped-id capability gating (#4832).
    pub fn from_agent_reply_with_capability(
        agent_id: &str,
        sessions: &[SessionInfo],
        stale_agents: Vec<String>,
        scoped_capable: bool,
    ) -> Self {
        Self {
            sessions: sessions
                .iter()
                .filter(|session| scoped_capable || session.server_instance_id.is_none())
                .map(|session| SessionSummary::from_agent_session(agent_id, session))
                .collect(),
            stale_agents,
        }
    }

    /// Project the Server's `server.session.list` reply for an undeclared MCP consumer (#4832).
    pub fn from_web_sessions(sessions: &[WebSessionInfo], stale_agents: Vec<String>) -> Self {
        Self::from_web_sessions_with_capability(sessions, stale_agents, false)
    }

    /// Project the Server's `server.session.list` reply with explicit scoped-id
    /// capability gating (#4832).
    pub fn from_web_sessions_with_capability(
        sessions: &[WebSessionInfo],
        stale_agents: Vec<String>,
        scoped_capable: bool,
    ) -> Self {
        Self {
            sessions: sessions
                .iter()
                .filter(|session| {
                    scoped_capable
                        || (session.server_instance_id.is_none()
                            && !nession_protocol::contracts::session::v1::is_scoped_session_id(
                                &session.session_id,
                            ))
                })
                .map(SessionSummary::from_web_session)
                .collect(),
            stale_agents,
        }
    }

    /// Fill unresolved Project metadata from the Server's current projection.
    ///
    /// Only Sessions the Server actually listed are enriched: a missing entry
    /// is **unresolved**, not an unassociation. A route that already reported
    /// an association (or a confirmed `null`) is never overwritten.
    pub fn apply_project_metadata(&mut self, listed: &WebSessionsListResponse) {
        let associations: HashMap<&str, Option<&str>> = listed
            .sessions
            .iter()
            .map(|session| (session.session_id.as_str(), session.project_id.as_deref()))
            .collect();
        for session in &mut self.sessions {
            if session.project_id.is_some() {
                continue;
            }
            if let Some(project_id) = associations.get(session.session_id.as_str()) {
                session.project_id = Some(project_id.map(str::to_owned));
            }
        }
    }
}

#[async_trait]
impl ToolHandler for NessionAgentListSessions {
    fn name(&self) -> &'static str {
        "nession_agent_list_sessions"
    }

    fn description(&self) -> &'static str {
        "List the real tmux Sessions on one explicitly named Agent node. This is Agent truth, \
         not the Server registry view. `agent_id` is required; the call never falls back to the \
         host running MCP. Each Session's `project_id` is the Server's current authoritative \
         Project association; explicit null means unassociated and an omitted field means the \
         Server metadata was unavailable. `metadata` is the Agent's bounded title/tag summary: \
         state `available` with revision 0 is a confirmed empty record, state `unavailable` is a \
         failed lookup and is never an empty task; use `nession_agent_get_session_metadata` for \
         the full description and authoritative instance identity."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<Arguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<SessionListOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        non_empty(&arguments.agent_id, "agent_id")?;
        let mut reply = context.node.list_sessions(&arguments.agent_id).await?;
        // A direct-Agent route reports no Project metadata. Enrichment is
        // best-effort and must never turn Agent truth into a failure: an
        // unreachable Server leaves the field omitted, which is the truthful
        // "unknown" state, not a guessed `null`.
        if reply
            .sessions
            .iter()
            .any(|session| session.project_id.is_none())
        {
            if let Ok(listed) = context
                .cluster
                .list_sessions(Some(&arguments.agent_id), false)
                .await
            {
                reply.apply_project_metadata(&listed);
            }
        }
        reply_value(&reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_support::{arguments, context, Recorded, Recording};
    use nession_protocol::contracts::session::v1::SessionMetadataSummary;
    use std::sync::Arc;

    #[tokio::test]
    async fn it_asks_the_named_agent() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionAgentListSessions
            .call(
                &context(&recorder),
                arguments(serde_json::json!({ "agent_id": "agent-1" })),
            )
            .await
            .expect("reply");
        assert_eq!(reply["sessions"], serde_json::json!([]));
        assert_eq!(
            recorder.calls(),
            vec![Recorded::ListSessions("agent-1".to_string())]
        );
    }

    #[test]
    fn agent_id_is_required_and_statically_typed() {
        let schema = NessionAgentListSessions.input_schema();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], serde_json::json!(["agent_id"]));
        assert_eq!(schema["properties"]["agent_id"]["type"], "string");
    }

    #[tokio::test]
    async fn a_missing_target_is_refused() {
        let recorder = Arc::new(Recording::default());
        let error = NessionAgentListSessions
            .call(&context(&recorder), arguments(serde_json::json!({})))
            .await
            .expect_err("missing agent_id");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());
    }

    #[tokio::test]
    async fn an_empty_target_is_refused_rather_than_interpreted_as_local() {
        let recorder = Arc::new(Recording::default());
        let error = NessionAgentListSessions
            .call(
                &context(&recorder),
                arguments(serde_json::json!({ "agent_id": "  " })),
            )
            .await
            .expect_err("empty agent_id");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());
    }

    #[tokio::test]
    async fn an_unexpected_argument_is_refused() {
        let recorder = Arc::new(Recording::default());
        let error = NessionAgentListSessions
            .call(
                &context(&recorder),
                arguments(serde_json::json!({ "agent_id": "a", "force": true })),
            )
            .await
            .expect_err("unexpected argument");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
    }

    #[test]
    fn the_server_projection_keeps_identity_and_confirms_non_association() {
        let session: WebSessionInfo = serde_json::from_value(serde_json::json!({
            "session_id": "agent-a:shell",
            "agent_id": "agent-a",
            "session_name": "shell",
            "status": "detached",
            "window_count": 1,
            "attached_clients": 0,
            "last_activity": "2026-11-18T00:00:00Z"
        }))
        .expect("server session");
        let summary = SessionSummary::from_web_session(&session);
        assert_eq!(summary.session_id, "agent-a:shell");
        assert_eq!(summary.name, "shell");
        assert_eq!(summary.project_id, Some(None));
        let value = serde_json::to_value(&summary).expect("summary json");
        assert_eq!(value["project_id"], Value::Null);
    }

    #[test]
    fn an_agent_projection_derives_identity_and_leaves_project_unresolved() {
        let session: SessionInfo = serde_json::from_value(serde_json::json!({
            "name": "shell",
            "created_at": 0,
            "window_count": 1,
            "attached_clients": 0,
            "width": 80,
            "height": 24,
            "foreground_command": null
        }))
        .expect("agent session");
        let summary = SessionSummary::from_agent_session("agent-a", &session);
        assert_eq!(summary.session_id, "agent-a:shell");
        assert_eq!(summary.project_id, None);
        assert_eq!(
            summary.metadata,
            SessionMetadataAvailability::unavailable(),
            "a legacy Agent's omitted summary is unknown, never confirmed empty"
        );
        let value = serde_json::to_value(&summary).expect("summary json");
        assert!(
            value.get("project_id").is_none(),
            "unresolved metadata must be omitted, not serialized as null"
        );
    }

    #[test]
    fn confirmed_empty_and_unavailable_summaries_stay_distinct() {
        let empty: SessionInfo = serde_json::from_value(serde_json::json!({
            "name": "shell",
            "created_at": 0,
            "window_count": 1,
            "attached_clients": 0,
            "width": 80,
            "height": 24,
            "foreground_command": null,
            "metadata": { "state": "available", "summary": { "revision": 0, "tags": [] } }
        }))
        .expect("agent session");
        let summary = SessionSummary::from_agent_session("agent-a", &empty);
        assert_eq!(
            summary.metadata,
            SessionMetadataAvailability::available(SessionMetadataSummary {
                revision: 0,
                title: None,
                tags: Vec::new(),
            })
        );
        let value = serde_json::to_value(&summary).expect("summary json");
        assert_eq!(value["metadata"]["state"], "available");
        assert_eq!(value["metadata"]["summary"]["revision"], 0);

        let failed: WebSessionInfo = serde_json::from_value(serde_json::json!({
            "session_id": "agent-a:shell",
            "agent_id": "agent-a",
            "session_name": "shell",
            "status": "detached",
            "window_count": 1,
            "attached_clients": 0,
            "last_activity": "2026-11-19T00:00:00Z",
            "metadata": { "state": "unavailable" }
        }))
        .expect("server session");
        let summary = SessionSummary::from_web_session(&failed);
        assert_eq!(summary.metadata, SessionMetadataAvailability::unavailable());
        let value = serde_json::to_value(&summary).expect("summary json");
        assert_eq!(value["metadata"]["state"], "unavailable");
        assert!(
            value["metadata"].get("summary").is_none(),
            "an unavailable lookup must not fabricate an empty summary"
        );
    }

    #[test]
    fn a_summary_never_carries_the_description() {
        let session: SessionInfo = serde_json::from_value(serde_json::json!({
            "name": "shell",
            "created_at": 0,
            "window_count": 1,
            "attached_clients": 0,
            "width": 80,
            "height": 24,
            "foreground_command": null,
            "metadata": {
                "state": "available",
                "summary": { "revision": 3, "title": "Work", "tags": ["one"] }
            }
        }))
        .expect("agent session");
        let value = serde_json::to_value(SessionSummary::from_agent_session("agent-a", &session))
            .expect("summary json");
        let rendered = value.to_string();
        assert!(rendered.contains("\"title\":\"Work\""), "{rendered}");
        assert!(!rendered.contains("description"), "{rendered}");
    }

    #[tokio::test]
    async fn server_metadata_enriches_unresolved_agent_sessions() {
        let recorder = Arc::new(Recording::default());
        recorder.set_node_sessions(&[serde_json::json!({
            "session_id": "agent-a:dev",
            "name": "dev",
            "window_count": 1,
            "attached_clients": 0
        })]);
        recorder.set_server_sessions(&[
            serde_json::json!({
                "session_id": "agent-a:dev",
                "agent_id": "agent-a",
                "session_name": "dev",
                "status": "detached",
                "window_count": 1,
                "attached_clients": 0,
                "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                "last_activity": "2026-11-18T00:00:00Z"
            }),
            serde_json::json!({
                "session_id": "agent-a:shell",
                "agent_id": "agent-a",
                "session_name": "shell",
                "status": "detached",
                "window_count": 1,
                "attached_clients": 0,
                "last_activity": "2026-11-18T00:00:00Z"
            }),
        ]);
        let reply = NessionAgentListSessions
            .call(
                &context(&recorder),
                arguments(serde_json::json!({ "agent_id": "agent-a" })),
            )
            .await
            .expect("reply");
        assert_eq!(
            reply["sessions"][0]["project_id"],
            "project-123e4567-e89b-42d3-a456-426614174000"
        );
        assert_eq!(
            recorder.calls(),
            vec![
                Recorded::ListSessions("agent-a".to_string()),
                Recorded::ListServerSessions(Some("agent-a".to_string()), false)
            ]
        );
    }

    #[tokio::test]
    async fn an_unavailable_server_leaves_metadata_omitted_instead_of_guessing() {
        let recorder = Arc::new(Recording::default());
        recorder.set_node_sessions(&[serde_json::json!({
            "session_id": "agent-a:dev",
            "name": "dev",
            "window_count": 1,
            "attached_clients": 0
        })]);
        // An untypable Server reply is a backend failure; Agent truth survives
        // and the Project field stays unresolved.
        *recorder.server_sessions.lock().expect("server sessions") =
            serde_json::json!({ "unexpected": true });
        let reply = NessionAgentListSessions
            .call(
                &context(&recorder),
                arguments(serde_json::json!({ "agent_id": "agent-a" })),
            )
            .await
            .expect("reply");
        assert_eq!(reply["sessions"][0]["session_id"], "agent-a:dev");
        assert!(
            reply["sessions"][0].get("project_id").is_none(),
            "an unavailable Server must omit the field: {reply}"
        );
    }

    #[test]
    fn its_output_schema_declares_the_identity_and_project_states() {
        let schema = NessionAgentListSessions.output_schema();
        let rendered = serde_json::to_string(&schema).expect("schema json");
        assert!(rendered.contains("\"session_id\""), "{rendered}");
        assert!(rendered.contains("\"project_id\""), "{rendered}");
    }

    #[test]
    fn it_projects_the_declared_parent_with_the_incarnation() {
        let parent = nession_protocol::contracts::session::v1::SessionRef {
            session_id: "b:parent".to_string(),
            instance_id: "11111111-1111-4111-8111-111111111111".to_string(),
        };
        let info = SessionInfo {
            name: "child".to_string(),
            created_at: 1,
            window_count: 1,
            attached_clients: 0,
            width: 80,
            height: 24,
            foreground_command: None,
            working_dir: None,
            instance_id: Some("22222222-2222-4222-8222-222222222222".to_string()),
            metadata: None,
            server_instance_id: None,
            native_session_id: None,
            parent: Some(parent.clone()),
        };
        let summary = SessionSummary::from_agent_session("a1", &info);
        assert_eq!(summary.parent, Some(parent.clone()));
        let web = WebSessionInfo {
            session_id: "a1:child".to_string(),
            agent_id: "a1".to_string(),
            session_name: "child".to_string(),
            status: "detached".to_string(),
            window_count: 1,
            attached_clients: 0,
            foreground_command: None,
            working_dir: None,
            instance_id: info.instance_id,
            metadata: None,
            server_instance_id: None,
            native_session_id: None,
            project_id: None,
            project_revision: Some(0),
            activity: None,
            parent: Some(parent.clone()),
            coding_agent_binding: None,
            worker_provenance: None,
            workspace_binding: None,
            last_activity: "2026-01-01T00:00:00Z".to_string(),
        };
        let from_server = SessionSummary::from_web_session(&web);
        assert_eq!(from_server.parent, Some(parent));
    }

    #[test]
    fn undeclared_mcp_inventory_hides_scoped_external_rows_while_declared_encodes_them() {
        let primary = SessionInfo {
            name: "s1_lookalike_primary".to_string(),
            created_at: 1,
            window_count: 1,
            attached_clients: 0,
            width: 80,
            height: 24,
            foreground_command: None,
            working_dir: None,
            instance_id: Some("11111111-1111-4111-8111-111111111111".to_string()),
            metadata: None,
            server_instance_id: None,
            native_session_id: None,
            parent: None,
        };
        let external = SessionInfo {
            name: "work".to_string(),
            created_at: 2,
            window_count: 1,
            attached_clients: 0,
            width: 80,
            height: 24,
            foreground_command: None,
            working_dir: None,
            instance_id: Some("22222222-2222-4222-8222-222222222222".to_string()),
            metadata: None,
            server_instance_id: Some("srv_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()),
            native_session_id: Some("$1".to_string()),
            parent: None,
        };

        let undeclared = SessionListOutput::from_agent_reply(
            "a1",
            &[primary.clone(), external.clone()],
            Vec::new(),
        );
        assert_eq!(undeclared.sessions.len(), 1);
        assert_eq!(undeclared.sessions[0].session_id, "a1:s1_lookalike_primary");

        let declared = SessionListOutput::from_agent_reply_with_capability(
            "a1",
            &[primary, external],
            Vec::new(),
            true,
        );
        assert_eq!(declared.sessions.len(), 2);
        assert_eq!(declared.sessions[0].session_id, "a1:s1_lookalike_primary");
        assert!(declared.sessions[1].session_id.starts_with("s1_"));
    }
}
