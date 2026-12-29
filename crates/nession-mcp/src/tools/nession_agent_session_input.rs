//! `nession_agent_session_input` — Agent-owned literal terminal input (#4860).
//!
//! The Agent validates the whole ordered batch, encodes the closed key
//! allowlist against the pane's terminal modes, establishes the canonical
//! ControlLease, and writes only through the Session runtime's authoritative
//! writer. There is no `send-keys` path and no implicit Enter.
//!
//! The reply is a delivery receipt. `applied` means the bytes reached the
//! existing PTY — never that a command ran or succeeded. A refused or
//! unproven delivery is returned as an error result with the receipt in the
//! text, and never carries `structuredContent` that could be mistaken for a
//! conforming success.

use async_trait::async_trait;
use nession_protocol::contracts::session::v1::{
    validate_session_input_actions, SessionInputAction, SessionInputDelivery, SessionInputPayload,
    SessionInputResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ToolError;
use crate::tool::{
    non_empty, parse_arguments, reply_value, schema_for, ToolContext, ToolHandler, ToolReply,
};

/// The Tool definition.
pub struct NessionAgentSessionInput;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// The Agent node that owns the Session.
    agent_id: String,
    /// The Session (tmux session) name.
    name: String,
    /// The durable instance the caller last observed (from create/list/get).
    expected_instance_id: String,
    /// Ordered actions validated in full before any write.
    actions: Vec<SessionInputAction>,
    /// Take the ControlLease through the canonical acquisition path when
    /// another participant holds it. Without this, a held lease is a refusal.
    #[serde(default)]
    take_control: bool,
}

/// The success `structuredContent` this Tool returns.
///
/// The Agent's delivery receipt plus the explicitly named `agent_id`; every
/// field states what reached the PTY, never what a program did.
#[derive(Debug, Serialize, schemars::JsonSchema)]
struct InputOutput {
    /// The Agent node that owns the Session.
    agent_id: String,
    /// The Session's display name, as the caller addressed it.
    name: String,
    /// The durable tmux incarnation the batch was checked against.
    instance_id: String,
    /// Opaque identity of this input batch.
    operation_id: String,
    /// How much of the batch reached the existing PTY.
    delivery: SessionInputDelivery,
    /// Actions whose write returned as applied to the PTY.
    applied_actions: u32,
    /// Bytes proven written to the PTY for the applied prefix.
    applied_bytes: u64,
    /// The ControlLease generation this batch used, when one was established.
    #[serde(skip_serializing_if = "Option::is_none")]
    control_generation: Option<u64>,
    /// Why the delivery was not fully applied, when it was not.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// The stable machine-readable classification of `error`.
    #[serde(skip_serializing_if = "Option::is_none")]
    error_kind: Option<String>,
}

impl InputOutput {
    fn new(agent_id: &str, receipt: SessionInputResponse) -> Self {
        Self {
            agent_id: agent_id.to_string(),
            name: receipt.name,
            instance_id: receipt.instance_id,
            operation_id: receipt.operation_id,
            delivery: receipt.delivery,
            applied_actions: receipt.applied_actions,
            applied_bytes: receipt.applied_bytes,
            control_generation: receipt.control_generation,
            error: receipt.error,
            error_kind: receipt.error_kind,
        }
    }
}

#[async_trait]
impl ToolHandler for NessionAgentSessionInput {
    fn name(&self) -> &'static str {
        "nession_agent_session_input"
    }

    fn description(&self) -> &'static str {
        "Type one validated, ordered batch into a tmux Session's active pane on an explicitly \
         named Agent node. `agent_id`, `name`, `expected_instance_id` and `actions` are \
         required. An action is exactly `{type: \"text\", text}` (literal UTF-8, no control \
         characters, no implicit Enter) or `{type: \"key\", key}` from the closed allowlist \
         (enter, escape, tab, backspace, delete, arrow_up/down/left/right, home, end, page_up, \
         page_down, ctrl_c, ctrl_l, ctrl_d). The whole batch is validated before the first \
         byte; 64 actions and 16 KiB maximum. Input is written through the Session runtime \
         under the canonical ControlLease: a lease held by a Web controller refuses the batch \
         unless `take_control` is true. The receipt reports delivery applied/partial/refused/\
         unknown; `applied` proves PTY delivery only, not submission or execution. Capture the same \
         Session before input and after every state-changing batch. Prefer native Coding Agent \
         submit and conversation read-back when supported. Verify the composer, submission or \
         queue against the baseline; never blindly resend text or Enter or bypass a refusal. \
         See skill://nession/references/session.md."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<Arguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<InputOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        self.call_reply(context, arguments)
            .await
            .map(|reply| reply.structured)
    }

    async fn call_reply(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<ToolReply, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        non_empty(&arguments.agent_id, "agent_id")?;
        non_empty(&arguments.name, "name")?;
        crate::tool::reject_undeclared_scoped_session_id(&arguments.name)?;
        non_empty(&arguments.expected_instance_id, "expected_instance_id")?;
        validate_session_input_actions(&arguments.actions).map_err(ToolError::invalid_argument)?;
        let agent_id = arguments.agent_id;
        let receipt = context
            .node
            .input_session(
                &agent_id,
                SessionInputPayload {
                    name: arguments.name,
                    expected_instance_id: arguments.expected_instance_id,
                    actions: arguments.actions,
                    take_control: arguments.take_control,
                },
            )
            .await?;
        Ok(ToolReply::from_value(reply_value(&InputOutput::new(
            &agent_id, receipt,
        ))?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_support::{arguments, context, Recorded, Recording};
    use std::sync::Arc;

    #[tokio::test]
    async fn it_sends_the_ordered_batch_to_the_named_agent() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionAgentSessionInput
            .call_reply(
                &context(&recorder),
                arguments(serde_json::json!({
                    "agent_id": "agent-1",
                    "name": "work",
                    "expected_instance_id": "instance-a",
                    "actions": [
                        { "type": "text", "text": "cargo test" },
                        { "type": "key", "key": "enter" }
                    ]
                })),
            )
            .await
            .expect("reply");
        assert!(!reply.is_error);
        assert_eq!(reply.structured["delivery"], "applied");
        assert_eq!(
            recorder.calls(),
            vec![Recorded::InputSession(
                "agent-1".to_string(),
                "work".to_string(),
                "instance-a".to_string(),
                vec![
                    SessionInputAction::Text {
                        text: "cargo test".to_string()
                    },
                    SessionInputAction::Key {
                        key: nession_protocol::contracts::session::v1::SessionInputKey::Enter
                    }
                ],
                false
            )]
        );
    }

    #[tokio::test]
    async fn control_characters_in_literal_text_are_refused_before_dispatch() {
        let recorder = Arc::new(Recording::default());
        let error = NessionAgentSessionInput
            .call_reply(
                &context(&recorder),
                arguments(serde_json::json!({
                    "agent_id": "agent-1",
                    "name": "work",
                    "expected_instance_id": "instance-a",
                    "actions": [{ "type": "text", "text": "rm -rf /\n" }]
                })),
            )
            .await
            .expect_err("raw newline");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(error.message.contains("control character"));
        assert!(recorder.calls().is_empty());
    }

    #[tokio::test]
    async fn a_refused_delivery_is_an_error_result_with_the_receipt() {
        let recorder = Arc::new(Recording::default());
        recorder.set_input_reply(serde_json::json!({
            "name": "work",
            "instance_id": "instance-a",
            "operation_id": "op-1",
            "delivery": "refused",
            "applied_actions": 0,
            "applied_bytes": 0,
            "error": "the Session's ControlLease is held by another participant",
            "error_kind": "conflict"
        }));
        let reply = NessionAgentSessionInput
            .call_reply(
                &context(&recorder),
                arguments(serde_json::json!({
                    "agent_id": "agent-1",
                    "name": "work",
                    "expected_instance_id": "instance-a",
                    "actions": [{ "type": "text", "text": "x" }]
                })),
            )
            .await
            .expect("delivered refusal");
        assert!(reply.is_error);
        assert_eq!(reply.structured["delivery"], "refused");
    }

    #[test]
    fn its_schema_requires_the_binding_and_a_typed_action_list() {
        let schema = NessionAgentSessionInput.input_schema();
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(
            schema["required"],
            serde_json::json!(["agent_id", "name", "expected_instance_id", "actions"])
        );
        assert!(schema["properties"].get("take_control").is_some());
    }
}
