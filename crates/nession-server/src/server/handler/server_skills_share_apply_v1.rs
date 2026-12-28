//! One versioned Server Protocol Unit (`server.skills.share-apply` v1, #3251).

use super::{reply_json, ConnectionHandler, Duration, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::skills::v1::{
    SkillError, SkillErrorKind, SkillsMutationResponse, SkillsShareApplyRequest,
    WIRE_AGENT_SKILLS_SHARE_APPLY, WIRE_SERVER_SKILLS_SHARE_APPLY,
};

const TIMEOUT: Duration = Duration::from_secs(30);

impl ConnectionHandler {
    pub(super) async fn handle_client_skills_share_apply(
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
                WIRE_SERVER_SKILLS_SHARE_APPLY,
                serde_json::to_value(SkillsMutationResponse {
                    session_id: raw_sid.clone(),
                    instance_id: raw_iid.clone(),
                    ok: false,
                    detail: None,
                    affected_locations: Vec::new(),
                    message: None,
                    error: Some(SkillError::new(kind, text)),
                })
                .unwrap_or_default(),
            )
        };
        let Ok(req) = serde_json::from_value::<SkillsShareApplyRequest>(msg.payload) else {
            return Ok(refuse(
                SkillErrorKind::InvalidRequest,
                "Invalid skills.share-apply request".to_string(),
            ));
        };
        let agent_id = match self
            .authorize_ai_session_incarnation(
                &req.session_id,
                &req.expected_instance_id,
                WIRE_AGENT_SKILLS_SHARE_APPLY,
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
            .agent_command_with_timeout(&agent_id, WIRE_AGENT_SKILLS_SHARE_APPLY, payload, TIMEOUT)
            .await
        {
            Ok(resp) => Ok(reply_json(&id, WIRE_SERVER_SKILLS_SHARE_APPLY, resp)),
            Err(err) => Ok(refuse(SkillErrorKind::Timeout, err)),
        }
    }
}
