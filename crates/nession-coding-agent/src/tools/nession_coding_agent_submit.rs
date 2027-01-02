use std::sync::Arc;

use nession_mcp::{
    tool::{ToolHandler, ToolReply},
    ToolContext, ToolError, ToolErrorKind,
};
use nession_protocol::contracts::mcp::v1::McpToolDescriptor;
use serde_json::{Map, Value};

use crate::protocol::submit::v1::SubmitArguments;
use crate::{Endpoint, SubmitOutcome};

const NAME: &str = "nession_coding_agent_submit";
const DESCRIPTION: &str = "Preferred prompt submission to an idle Coding Agent runtime in a Session (<session_name> or <agent_id>:<session_name> matching agent_id). On fresh unbound (`pre_first_turn`) `managed_pty` runtimes, omit `expected_conversation_ref` or pass `null` to send the first turn and bind the authoritative `conversation_ref`; on bound runtimes pass the exact `conversation_ref` from `nession_coding_agent_status`. Multiline prompts with `\\n`, `\\r\\n`, and `\\t` are delivered atomically via validated bracketed paste on `managed_pty` (NUL, ESC, bare CR, DEL, other C0/C1 controls, and payloads exceeding the 16384-byte encoded budget fail closed before send with `field: \"prompt\"`). Refusals return backward-compatible `error.{kind, reason, message}` plus structured `field`, `condition`, `retryable`, and `remediation` with zero prompt, secret, or `storage_scope_id` leakage. Read the addressed conversation to confirm a new matching user message or correlated progress; replay the exact `operation_request_id` verbatim when reconciling an uncertain outcome.";

const KNOWN_FIELDS: &[&str] = &[
    "agent_id",
    "session",
    "expected_session_instance_id",
    "provider_id",
    "runtime_instance_id",
    "expected_conversation_ref",
    "operation_request_id",
    "prompt",
];

const REQUIRED_NON_EMPTY_STRING_FIELDS: &[(&str, &str)] = &[
    (
        "agent_id",
        "Pass the owning `agent_id` from `nession_server_list_agents`.",
    ),
    (
        "session",
        "Pass `<session_name>` or matching `<agent_id>:<session_name>` from `nession_agent_list_sessions`.",
    ),
    (
        "expected_session_instance_id",
        "Pass the durable `instance_id` from `nession_agent_list_sessions` or `nession_session_create`.",
    ),
    (
        "provider_id",
        "Pass a registered `provider_id` from `nession_coding_agent_list_providers`.",
    ),
    (
        "runtime_instance_id",
        "Pass the live `runtime_instance_id` from `nession_coding_agent_status` or `nession_coding_agent_enter`.",
    ),
    (
        "operation_request_id",
        "Supply a unique non-empty idempotency key (<= 128 bytes) and retain it for reconciliation.",
    ),
    (
        "prompt",
        "Provide a non-empty UTF-8 prompt (printable UTF-8 plus `\\n`, `\\r\\n`, or `\\t` on `managed_pty`).",
    ),
];

pub(super) struct Tool(pub Arc<dyn Endpoint>);

pub(super) fn descriptor() -> McpToolDescriptor {
    super::descriptor::<SubmitArguments, SubmitOutcome>(NAME, DESCRIPTION)
}

fn invalid_field(field: &str, condition: &str, message: String, remediation: &str) -> ToolError {
    ToolError::with_reason(
        ToolErrorKind::InvalidArgument,
        format!("{field}_{condition}"),
        message,
    )
    .with_diagnostic(
        Some(field.to_string()),
        Some(condition.to_string()),
        Some(false),
        Some(remediation.to_string()),
    )
}

/// Pre-validate raw JSON arguments before serde deserialization so every
/// missing, wrong-type, empty, malformed, or unknown field produces a
/// sanitized field-level diagnostic with zero raw value leakage (`#5898`).
fn validate_submit_arguments(arguments: &Map<String, Value>) -> Result<(), ToolError> {
    if let Some(unknown) = arguments
        .keys()
        .find(|key| !KNOWN_FIELDS.contains(&key.as_str()))
    {
        return Err(invalid_field(
            unknown,
            "unknown_field",
            format!("Unexpected field supplied to `{NAME}`."),
            "Remove unrecognized fields; inspect `tools/list` for the canonical `nession_coding_agent_submit` schema.",
        ));
    }

    for &(field, remediation) in REQUIRED_NON_EMPTY_STRING_FIELDS {
        let Some(value) = arguments.get(field) else {
            return Err(invalid_field(
                field,
                "missing",
                format!("Required field `{field}` is missing."),
                remediation,
            ));
        };
        let Some(text) = value.as_str() else {
            return Err(invalid_field(
                field,
                "invalid_type",
                format!("Field `{field}` must be a string."),
                remediation,
            ));
        };
        if text.is_empty() {
            return Err(invalid_field(
                field,
                "empty",
                format!("Field `{field}` must be a non-empty string."),
                remediation,
            ));
        }
        if field == "operation_request_id" && text.len() > 128 {
            return Err(invalid_field(
                field,
                "exceeds_max_length",
                "Field `operation_request_id` exceeds the 128-byte maximum length.".to_string(),
                "Shorten `operation_request_id` to 1..=128 bytes (for example a UUID).",
            ));
        }
    }

    if let Some(conv_val) = arguments.get("expected_conversation_ref") {
        validate_expected_conversation_ref(conv_val)?;
    }
    Ok(())
}

fn validate_expected_conversation_ref(value: &Value) -> Result<(), ToolError> {
    if value.is_null() {
        return Ok(());
    }
    let remediation = "Pass the exact `conversation_ref` object from `nession_coding_agent_status`, or omit / pass `null` on a fresh unbound (`pre_first_turn`) runtime.";
    let Some(obj) = value.as_object() else {
        return Err(invalid_field(
            "expected_conversation_ref",
            "invalid_type",
            "Field `expected_conversation_ref` must be an object or `null`.".to_string(),
            remediation,
        ));
    };
    if obj
        .keys()
        .any(|k| k != "scope" && k != "provider_conversation_id")
    {
        return Err(invalid_field(
            "expected_conversation_ref",
            "malformed",
            "Field `expected_conversation_ref` contains unexpected keys.".to_string(),
            remediation,
        ));
    }
    let Some(conv_id_val) = obj.get("provider_conversation_id") else {
        return Err(invalid_field(
            "expected_conversation_ref",
            "malformed",
            "Field `expected_conversation_ref` is missing `provider_conversation_id`.".to_string(),
            remediation,
        ));
    };
    let Some(conv_id) = conv_id_val.as_str() else {
        return Err(invalid_field(
            "expected_conversation_ref",
            "invalid_type",
            "Field `expected_conversation_ref.provider_conversation_id` must be a string."
                .to_string(),
            remediation,
        ));
    };
    if conv_id.trim().is_empty() {
        return Err(invalid_field(
            "expected_conversation_ref",
            "empty",
            "Field `expected_conversation_ref.provider_conversation_id` must be non-empty."
                .to_string(),
            remediation,
        ));
    }
    let Some(scope_val) = obj.get("scope") else {
        return Err(invalid_field(
            "expected_conversation_ref",
            "malformed",
            "Field `expected_conversation_ref` is missing `scope`.".to_string(),
            remediation,
        ));
    };
    let Some(scope) = scope_val.as_object() else {
        return Err(invalid_field(
            "expected_conversation_ref",
            "invalid_type",
            "Field `expected_conversation_ref.scope` must be an object.".to_string(),
            remediation,
        ));
    };
    if scope
        .keys()
        .any(|k| k != "agent_id" && k != "provider_id" && k != "storage_scope_id")
    {
        return Err(invalid_field(
            "expected_conversation_ref",
            "malformed",
            "Field `expected_conversation_ref.scope` contains unexpected keys.".to_string(),
            remediation,
        ));
    }
    for key in ["agent_id", "provider_id", "storage_scope_id"] {
        let Some(field_val) = scope.get(key) else {
            return Err(invalid_field(
                "expected_conversation_ref",
                "malformed",
                format!("Field `expected_conversation_ref.scope` is missing `{key}`."),
                remediation,
            ));
        };
        let Some(text) = field_val.as_str() else {
            return Err(invalid_field(
                "expected_conversation_ref",
                "invalid_type",
                format!("Field `expected_conversation_ref.scope.{key}` must be a string."),
                remediation,
            ));
        };
        if text.trim().is_empty() {
            return Err(invalid_field(
                "expected_conversation_ref",
                "empty",
                format!("Field `expected_conversation_ref.scope.{key}` must be non-empty."),
                remediation,
            ));
        }
    }
    Ok(())
}

#[async_trait::async_trait]
impl ToolHandler for Tool {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Map<String, Value> {
        nession_mcp::tool::input_schema_for::<SubmitArguments>(NAME)
    }

    fn output_schema(&self) -> Map<String, Value> {
        nession_mcp::tool::schema_for::<super::ToolOutput<SubmitOutcome>>()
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
        _: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<ToolReply, ToolError> {
        let (arguments, hints) = super::normalize_mcp_aliases(arguments, NAME)?;
        validate_submit_arguments(&arguments)?;
        let arguments: SubmitArguments = serde_json::from_value(Value::Object(arguments))
            .map_err(|_| {
                invalid_field(
                    "arguments",
                    "malformed",
                    format!("Arguments for `{NAME}` did not conform to the expected schema."),
                    "Inspect `tools/list` for `nession_coding_agent_submit` and supply valid field types.",
                )
            })?;
        let result = self
            .0
            .submit_diagnosed(arguments)
            .await
            .map_err(|diag| super::map_diagnostic_for(NAME, diag))?;
        Ok(
            ToolReply::from_value(nession_mcp::tool::reply_value(&super::ToolOutput {
                result,
            })?)
            .with_hints(hints),
        )
    }
}
