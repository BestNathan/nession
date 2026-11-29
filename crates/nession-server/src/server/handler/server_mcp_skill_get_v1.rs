//! `server.mcp.skill.get` — one exact verified Skill package (`#4768`).
//! Route identity, version and policy are owned by `routes.rs`.
//!
//! A standalone host uses this to publish the capabilities its Server already
//! verified, without a capability-crate dependency and without a source
//! checkout. The answer is either the exact package the caller identified or a
//! stable refusal; the Server never substitutes a similar or newer package.

use super::{current_timestamp, ConnectionHandler, HandlerAction, ProtocolMessage, WsFrame};
use nession_protocol::contracts::mcp::v1::{McpSkillGetPayload, McpSkillPackageReply};
use serde_json::{json, Value};

impl ConnectionHandler {
    pub(super) async fn handle_client_mcp_skill_get(
        &mut self,
        msg: ProtocolMessage<Value>,
    ) -> anyhow::Result<HandlerAction> {
        let reply = if !self.authenticated_client {
            McpSkillPackageReply::failure("invalid_argument", "Not authenticated")
        } else {
            match serde_json::from_value::<McpSkillGetPayload>(msg.payload.clone()) {
                Ok(request) => match self.extension_tools.clone() {
                    Some(tools) => tools.skill_package(&request).await,
                    None => McpSkillPackageReply::failure(
                        "unavailable",
                        "this Server does not host capability contributions",
                    ),
                },
                Err(error) => McpSkillPackageReply::failure(
                    "invalid_argument",
                    format!("the request does not match its contract: {error}"),
                ),
            }
        };
        Ok(HandlerAction::Reply(Some(WsFrame::Text(
            json!({
                "msg_type": "server.mcp.skill.get",
                "id": msg.id,
                "timestamp": current_timestamp(),
                "payload": reply,
            })
            .to_string(),
        ))))
    }
}
