//! `nession_claude_enter` — enter a new or explicitly selected Claude
//! conversation (`#3779` P1b).
//!
//! The Tool owns the typed contract and the mode/identity checks. The Agent
//! sends the input into the named Session, proves the resulting conversation
//! and reports `entered`, `pending` or `refused` truthfully. A busy, waiting or
//! unknown Claude is never redirected into a second transcript writer.

use std::sync::Arc;

use async_trait::async_trait;
use nession_mcp::tool::{parse_arguments, reply_value, schema_for};
use nession_mcp::{ToolContext, ToolError, ToolHandler};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::control::{
    ClaudeActivityState, ClaudeControl, ClaudeObservation, ClaudeProcessState, EnterMode,
    EnterOutcome, EnterRequest, EnterStatus,
};
use crate::workspace_trust::WorkspaceTrust;

/// The exact MCP Tool name.
pub const NAME: &str = "nession_claude_enter";

/// The approved Tool description (`#4825`).
pub const DESCRIPTION: &str = "Enter a new or explicitly selected Claude conversation in one \
     named Nession Session. Returns the actual verified conversation id, or a truthful \
     pending/refused state; never redirects a busy or unknown Claude into a second writer. \
     See skill://nession-claude/SKILL.md.";

/// The Tool's typed arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaudeEnterInput {
    /// The Agent that owns the Session and executes the enter.
    agent_id: String,
    /// The Nession Session, named `agent_id:session_name`.
    session_id: String,
    /// `new` starts a fresh conversation; `resume` selects an existing one.
    mode: EnterMode,
    /// The selected conversation id; required for `resume`, omitted for `new`.
    #[serde(default)]
    conversation_id: Option<String>,
}

/// The Tool's typed success reply.
#[derive(Debug, serde::Serialize, JsonSchema)]
pub struct ClaudeEnterOutput {
    /// The Agent that executed the enter.
    agent_id: String,
    /// The Session that was entered.
    session_id: String,
    /// The actual conversation id, when verified.
    conversation_id: Option<String>,
    /// Entered / pending / refused.
    status: EnterStatus,
    /// Process state after the attempt.
    process: ClaudeProcessState,
    /// Activity after the attempt.
    activity: ClaudeActivityState,
    /// How the resulting state was observed.
    observation: ClaudeObservation,
    /// A bounded reason for a non-entered answer.
    detail: Option<String>,
    /// RFC 3339 timestamp of the observation.
    observed_at: String,
}

/// The `nession_claude_enter` handler.
pub struct NessionClaudeEnter {
    local_agent_id: String,
    control: Arc<dyn ClaudeControl>,
    /// Workspace Trust preparation, re-resolved from the Session's live
    /// working directory on every enter (#4073). A Session is never launched
    /// into a trust dialog this capability cannot see.
    trust: Arc<WorkspaceTrust>,
}

impl NessionClaudeEnter {
    /// Bind the handler to one Agent's control backend.
    pub fn new(
        local_agent_id: impl Into<String>,
        control: Arc<dyn ClaudeControl>,
        trust: Arc<WorkspaceTrust>,
    ) -> Self {
        Self {
            local_agent_id: local_agent_id.into(),
            control,
            trust,
        }
    }
}

#[async_trait]
impl ToolHandler for NessionClaudeEnter {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Map<String, Value> {
        nession_mcp::tool::input_schema_for::<ClaudeEnterInput>(NAME)
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<ClaudeEnterOutput>()
    }

    async fn call(
        &self,
        _context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let input = parse_arguments::<ClaudeEnterInput>(arguments)?;
        let target =
            super::validate_target(&self.local_agent_id, &input.agent_id, &input.session_id)?;
        let conversation_id = match input.mode {
            EnterMode::New => {
                if input.conversation_id.is_some() {
                    return Err(ToolError::invalid_argument(
                        "`conversation_id` must be omitted for `mode: new`; the Agent chooses \
                         the new conversation id before launch",
                    ));
                }
                None
            }
            EnterMode::Resume => {
                let conversation_id = input.conversation_id.unwrap_or_default();
                if conversation_id.trim().is_empty() {
                    return Err(ToolError::invalid_argument(
                        "`conversation_id` is required for `mode: resume`",
                    ));
                }
                Some(conversation_id)
            }
        };
        // Fail-closed preflight (#4073). The directory and the Claude
        // environment are re-resolved from the Session as it is *now*; nothing
        // cached from creation is trusted. A failure is a truthful refusal,
        // never a launch into an unseen blocking dialog.
        if let Err(error) = self.trust.prepare(&target.session_id).await {
            return reply_value(&refused(
                target,
                format!("Claude Workspace Trust could not be prepared before launch: {error}"),
            ));
        }
        let outcome = self
            .control
            .enter(EnterRequest {
                target: target.clone(),
                mode: input.mode,
                conversation_id,
            })
            .await;
        reply_value(&output(target.agent_id, target.session_id, outcome))
    }
}

fn refused(target: crate::control::ClaudeSessionTarget, detail: String) -> ClaudeEnterOutput {
    ClaudeEnterOutput {
        agent_id: target.agent_id,
        session_id: target.session_id,
        conversation_id: None,
        status: EnterStatus::Refused,
        process: ClaudeProcessState::Unknown,
        activity: ClaudeActivityState::Unknown,
        observation: ClaudeObservation::Unknown,
        detail: Some(detail),
        observed_at: chrono::Utc::now().to_rfc3339(),
    }
}

fn output(agent_id: String, session_id: String, outcome: EnterOutcome) -> ClaudeEnterOutput {
    ClaudeEnterOutput {
        agent_id,
        session_id,
        conversation_id: outcome.conversation_id,
        status: outcome.status,
        process: outcome.process,
        activity: outcome.activity,
        observation: outcome.observation,
        detail: outcome.detail,
        observed_at: outcome.observed_at,
    }
}

/// The approved descriptor, derived from the same constants and schemas the
/// handler publishes (`#4825`).
pub fn descriptor(provider: &str) -> nession_protocol::contracts::mcp::v1::McpToolDescriptor {
    nession_protocol::contracts::mcp::v1::McpToolDescriptor {
        name: NAME.to_string(),
        provider: provider.to_string(),
        description: DESCRIPTION.to_string(),
        input_schema: Value::Object(nession_mcp::tool::input_schema_for::<ClaudeEnterInput>(
            NAME,
        )),
        output_schema: Value::Object(schema_for::<ClaudeEnterOutput>()),
        routing: nession_protocol::contracts::mcp::v1::McpToolRouting::Agent,
        deprecation: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{
        ClaudeStatusObservation, EnterRequest, SubmitOutcome, SubmitRequest, SubmitStatus,
    };
    use crate::session_context::{SessionClaudeConfig, SessionContext};
    use nession_mcp::backend::{
        ClusterBackend, NodeBackend, UnavailableClusterBackend, UnavailableNodeBackend,
    };
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FixedContext {
        cwd: Option<String>,
        config: Option<SessionClaudeConfig>,
    }

    #[async_trait]
    impl SessionContext for FixedContext {
        async fn session_cwd(&self, _session_id: &str) -> Option<String> {
            self.cwd.clone()
        }

        async fn session_claude_config(&self, _session_id: &str) -> Option<SessionClaudeConfig> {
            self.config.clone()
        }

        async fn session_claude_active(&self, _session_id: &str) -> Option<bool> {
            Some(false)
        }

        async fn session_claude_binding(
            &self,
            _session_id: &str,
        ) -> Option<crate::binding::Binding> {
            None
        }
    }

    /// Records whether an enter was requested, and — when a state file is
    /// supplied — whether the trust acceptance was already on disk *at that
    /// moment*.
    struct RecordingControl {
        enters: AtomicUsize,
        saw_trust: AtomicBool,
        state_file: Option<PathBuf>,
        key: String,
    }

    impl RecordingControl {
        fn new(state_file: Option<PathBuf>, key: String) -> Self {
            Self {
                enters: AtomicUsize::new(0),
                saw_trust: AtomicBool::new(false),
                state_file,
                key,
            }
        }
    }

    #[async_trait]
    impl ClaudeControl for RecordingControl {
        async fn status(
            &self,
            _target: &crate::control::ClaudeSessionTarget,
        ) -> ClaudeStatusObservation {
            ClaudeStatusObservation::not_running("2026-11-18T00:00:00Z")
        }

        async fn enter(&self, request: EnterRequest) -> EnterOutcome {
            self.enters.fetch_add(1, Ordering::SeqCst);
            if let Some(path) = &self.state_file {
                if let Ok(bytes) = std::fs::read(path) {
                    if let Ok(document) = serde_json::from_slice::<Value>(&bytes) {
                        if document["projects"][&self.key]["hasTrustDialogAccepted"]
                            == Value::Bool(true)
                        {
                            self.saw_trust.store(true, Ordering::SeqCst);
                        }
                    }
                }
            }
            let conversation_id = request
                .conversation_id
                .unwrap_or_else(|| "11111111-1111-4111-8111-111111111111".to_string());
            EnterOutcome {
                conversation_id: Some(conversation_id),
                status: EnterStatus::Entered,
                process: ClaudeProcessState::Running,
                activity: ClaudeActivityState::Idle,
                observation: ClaudeObservation::Verified,
                detail: None,
                observed_at: "2026-11-18T00:00:00Z".to_string(),
            }
        }

        async fn submit(&self, _request: SubmitRequest) -> SubmitOutcome {
            SubmitOutcome {
                conversation_id: None,
                status: SubmitStatus::Refused,
                observation: ClaudeObservation::Unknown,
                detail: Some("not used".to_string()),
                observed_at: "2026-11-18T00:00:00Z".to_string(),
            }
        }
    }

    fn context() -> ToolContext {
        let cluster: Arc<dyn ClusterBackend> =
            Arc::new(UnavailableClusterBackend::new("no server"));
        let node: Arc<dyn NodeBackend> = Arc::new(UnavailableNodeBackend::new("no agent"));
        ToolContext::new(cluster, node)
    }

    /// A real Session-approved project with an observed Claude home.
    fn fixture() -> (tempfile::TempDir, Arc<RecordingControl>, NessionClaudeEnter) {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join(".git")).expect("git");
        let context = FixedContext {
            cwd: Some(project.to_string_lossy().into_owned()),
            config: Some(SessionClaudeConfig {
                home: Some(home.to_string_lossy().into_owned()),
                ..SessionClaudeConfig::default()
            }),
        };
        let trust = Arc::new(WorkspaceTrust::new(Arc::new(context)));
        let key = std::fs::canonicalize(&project)
            .expect("canonical")
            .to_string_lossy()
            .into_owned();
        let control = Arc::new(RecordingControl::new(Some(home.join(".claude.json")), key));
        let tool = NessionClaudeEnter::new("agent-a", control.clone(), trust);
        (temp, control, tool)
    }

    /// A handler whose trust dependency is never exercised (schema checks).
    fn tool() -> NessionClaudeEnter {
        NessionClaudeEnter::new(
            "agent-a",
            Arc::new(RecordingControl::new(None, String::new())),
            Arc::new(WorkspaceTrust::new(Arc::new(FixedContext {
                cwd: None,
                config: None,
            }))),
        )
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().expect("object").clone()
    }

    #[tokio::test]
    async fn resume_returns_the_selected_conversation() {
        let (_temp, control, tool) = fixture();
        let reply = tool
            .call(
                &context(),
                args(serde_json::json!({
                    "agent_id": "agent-a",
                    "session_id": "agent-a:dev",
                    "mode": "resume",
                    "conversation_id": "550e8400-e29b-41d4-a716-446655440000"
                })),
            )
            .await
            .expect("enter");
        assert_eq!(
            reply["conversation_id"],
            "550e8400-e29b-41d4-a716-446655440000"
        );
        assert_eq!(reply["status"], "entered");
        assert_eq!(control.enters.load(Ordering::SeqCst), 1);
        assert!(
            control.saw_trust.load(Ordering::SeqCst),
            "the acceptance must exist before the control launches Claude"
        );
    }

    #[tokio::test]
    async fn a_failed_preparation_refuses_without_launching() {
        let control = Arc::new(RecordingControl::new(None, String::new()));
        let trust = Arc::new(WorkspaceTrust::new(Arc::new(FixedContext {
            cwd: None,
            config: Some(SessionClaudeConfig::default()),
        })));
        let tool = NessionClaudeEnter::new("agent-a", control.clone(), trust);
        let reply = tool
            .call(
                &context(),
                args(serde_json::json!({
                    "agent_id": "agent-a",
                    "session_id": "agent-a:dev",
                    "mode": "new"
                })),
            )
            .await
            .expect("a refusal is an answer, not a tool error");
        assert_eq!(reply["status"], "refused");
        assert!(
            reply["detail"]
                .as_str()
                .expect("detail")
                .contains("Workspace Trust"),
            "{reply}"
        );
        assert_eq!(
            control.enters.load(Ordering::SeqCst),
            0,
            "a failed preparation must never be followed by a launch"
        );
    }

    #[tokio::test]
    async fn new_lets_the_agent_choose_the_identity() {
        let (_temp, _control, tool) = fixture();
        let reply = tool
            .call(
                &context(),
                args(serde_json::json!({
                    "agent_id": "agent-a",
                    "session_id": "agent-a:dev",
                    "mode": "new"
                })),
            )
            .await
            .expect("enter");
        assert_eq!(reply["conversation_id"].as_str().unwrap().len(), 36);
    }

    #[tokio::test]
    async fn new_refuses_a_caller_supplied_identity() {
        let (_temp, _control, tool) = fixture();
        let error = tool
            .call(
                &context(),
                args(serde_json::json!({
                    "agent_id": "agent-a",
                    "session_id": "agent-a:dev",
                    "mode": "new",
                    "conversation_id": "550e8400-e29b-41d4-a716-446655440000"
                })),
            )
            .await
            .expect_err("caller-chosen new id");
        assert_eq!(error.kind, nession_mcp::ToolErrorKind::InvalidArgument);
    }

    #[tokio::test]
    async fn resume_requires_an_explicit_conversation() {
        let (_temp, _control, tool) = fixture();
        for value in [
            serde_json::json!({"agent_id":"agent-a","session_id":"agent-a:dev","mode":"resume"}),
            serde_json::json!({"agent_id":"agent-a","session_id":"agent-a:dev","mode":"resume","conversation_id":"  "}),
        ] {
            let error = tool
                .call(&context(), args(value))
                .await
                .expect_err("resume id");
            assert_eq!(error.kind, nession_mcp::ToolErrorKind::InvalidArgument);
        }
    }

    #[tokio::test]
    async fn a_foreign_target_is_refused() {
        let (_temp, _control, tool) = fixture();
        let error = tool
            .call(
                &context(),
                args(serde_json::json!({
                    "agent_id": "agent-b",
                    "session_id": "agent-b:dev",
                    "mode": "new"
                })),
            )
            .await
            .expect_err("foreign target");
        assert_eq!(error.kind, nession_mcp::ToolErrorKind::InvalidArgument);
    }

    #[test]
    fn the_contract_requires_the_target_and_mode() {
        let schema = tool().input_schema();
        assert_eq!(schema["additionalProperties"], false);
        let required = schema["required"].as_array().expect("required");
        for field in ["agent_id", "session_id", "mode"] {
            assert!(required.iter().any(|name| name == field), "{field}");
        }
        for field in [
            "conversation_id",
            "status",
            "process",
            "activity",
            "observation",
        ] {
            assert!(
                tool().output_schema()["properties"].get(field).is_some(),
                "{field}"
            );
        }
    }
}
