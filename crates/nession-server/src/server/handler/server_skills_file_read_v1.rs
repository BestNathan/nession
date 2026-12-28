//! One versioned Server Protocol Unit (`server.skills.file-read` v1, #3251).

use super::{reply_json, ConnectionHandler, Duration, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::skills::v1::{
    SkillError, SkillErrorKind, SkillsFileReadRequest, SkillsFileReadResponse,
    WIRE_AGENT_SKILLS_FILE_READ, WIRE_SERVER_SKILLS_FILE_READ,
};

const TIMEOUT: Duration = Duration::from_secs(15);

impl ConnectionHandler {
    pub(super) async fn handle_client_skills_file_read(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let raw_sid = msg
            .payload
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let raw_iid = msg
            .payload
            .get("expected_instance_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let refuse = |kind: SkillErrorKind, text: String| {
            reply_json(
                &id,
                WIRE_SERVER_SKILLS_FILE_READ,
                serde_json::to_value(SkillsFileReadResponse {
                    session_id: raw_sid.clone(),
                    instance_id: raw_iid.clone(),
                    ok: false,
                    relative_path: None,
                    content: None,
                    truncated: false,
                    size_bytes: 0,
                    error: Some(SkillError::new(kind, text)),
                })
                .unwrap_or_default(),
            )
        };
        let Ok(req) = serde_json::from_value::<SkillsFileReadRequest>(msg.payload) else {
            return Ok(refuse(
                SkillErrorKind::InvalidRequest,
                "Invalid skills.file-read request".to_string(),
            ));
        };
        let agent_id = match self
            .authorize_ai_session_incarnation(
                &req.session_id,
                &req.expected_instance_id,
                WIRE_AGENT_SKILLS_FILE_READ,
            )
            .await
        {
            Ok(a) => a,
            Err((code, text)) => {
                let kind = match code {
                    "not_found" => SkillErrorKind::SessionNotFound,
                    "incarnation_mismatch" => SkillErrorKind::IncarnationMismatch,
                    "offline" => SkillErrorKind::AgentOffline,
                    "unsupported" => SkillErrorKind::AdapterUnsupported,
                    _ => SkillErrorKind::ContextUnavailable,
                };
                return Ok(refuse(kind, text));
            }
        };
        let payload = serde_json::to_value(&req).unwrap_or_default();
        match self
            .agent_command_with_timeout(&agent_id, WIRE_AGENT_SKILLS_FILE_READ, payload, TIMEOUT)
            .await
        {
            Ok(resp) => Ok(reply_json(&id, WIRE_SERVER_SKILLS_FILE_READ, resp)),
            Err(err) => Ok(refuse(SkillErrorKind::Timeout, err)),
        }
    }
}
