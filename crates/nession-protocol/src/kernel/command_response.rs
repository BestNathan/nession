//! Canonical `server.agent.command-response` framing and envelope helpers.
//!
//! `nession-agent` produces two distinct payload shapes on
//! `server.agent.command-response`:
//!
//! - [`CommandResponseFraming::CoreFlat`] — core handler fields sit directly at
//!   the top level of `Message.payload` alongside `request_id` and `command`.
//! - [`CommandResponseFraming::ExtensionWrapped`] — `ExtensionRegistry`
//!   handlers wrap the inner contract payload inside
//!   [`ExtensionCommandResponse<T>`] (`{ request_id, command, result }`).
//!
//! Owning both the wire type and its pure encode/decode helpers here keeps
//! `nession-agent` (producer), `nession-server` (consumer), and real-frame test
//! encoders on one single contract definition.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::envelope::Message;

/// Wire name carrying every Agent reply to a Server-initiated command.
pub const SERVER_AGENT_COMMAND_RESPONSE_WIRE: &str = "server.agent.command-response";

/// How an Agent frames a command's reply payload inside
/// [`SERVER_AGENT_COMMAND_RESPONSE_WIRE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandResponseFraming {
    /// Extension-dispatched reply wrapped as `{ request_id, command, result }`.
    ExtensionWrapped,
    /// Core handler reply with business fields flattened beside `request_id` and `command`.
    CoreFlat,
}

/// Canonical `server.agent.command-response` payload emitted for every
/// `ExtensionRegistry`-dispatched command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionCommandResponse<T> {
    pub request_id: String,
    pub command: String,
    pub result: T,
}

impl<T> ExtensionCommandResponse<T> {
    pub fn new(request_id: impl Into<String>, command: impl Into<String>, result: T) -> Self {
        Self {
            request_id: request_id.into(),
            command: command.into(),
            result,
        }
    }
}

/// Canonical error payload placed inside `ExtensionCommandResponse::result`
/// when an extension handler returns `Err`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionHandlerErrorPayload {
    pub error: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Failure decoding or unwrapping a `server.agent.command-response` payload.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandResponseError {
    #[error("{command} refused by agent: {detail}")]
    AgentRefused {
        command: String,
        code: String,
        detail: String,
    },
    #[error("{command} failed: {detail}")]
    ExtensionError {
        command: String,
        code: String,
        detail: String,
    },
    #[error("Malformed {command} command-response envelope: {reason}")]
    MalformedEnvelope { command: String, reason: String },
    #[error("Malformed {command} reply payload: {reason}")]
    DecodePayload { command: String, reason: String },
}

fn format_error_detail(code: &str, message: Option<&str>) -> String {
    match message.filter(|m| !m.is_empty() && *m != code) {
        Some(msg) => format!("{code}: {msg}"),
        None => code.to_string(),
    }
}

/// Construct the canonical `result` payload for a failed extension handler.
pub fn encode_extension_error_result(error: impl Into<String>) -> ExtensionHandlerErrorPayload {
    ExtensionHandlerErrorPayload {
        error: error.into(),
        available: false,
        message: None,
    }
}

/// Serialize an [`ExtensionCommandResponse`] payload into a `serde_json::Value`.
///
/// Reused by production code and tests so test mocks emit the exact real wire
/// framing produced by `nession-agent`.
pub fn encode_extension_command_response<T: Serialize>(
    request_id: impl Into<String>,
    command: impl Into<String>,
    result: T,
) -> Result<Value, serde_json::Error> {
    serde_json::to_value(ExtensionCommandResponse::new(request_id, command, result))
}

/// Wrap an [`ExtensionCommandResponse`] payload in the canonical 4-field
/// [`Message`] envelope for `server.agent.command-response`.
pub fn extension_command_response_message<T>(
    id: impl Into<String>,
    timestamp: u64,
    request_id: impl Into<String>,
    command: impl Into<String>,
    result: T,
) -> Message<ExtensionCommandResponse<T>> {
    Message::new(
        SERVER_AGENT_COMMAND_RESPONSE_WIRE,
        id,
        timestamp,
        ExtensionCommandResponse::new(request_id, command, result),
    )
}

/// Serialize a flat core command-response payload, injecting `request_id` and
/// `command` if absent, matching `nession-agent`'s `core_routes!` framing.
pub fn encode_core_command_response<T: Serialize>(
    request_id: impl Into<String>,
    command: impl Into<String>,
    payload: &T,
) -> Result<Value, serde_json::Error> {
    let mut value = serde_json::to_value(payload)?;
    if let Some(obj) = value.as_object_mut() {
        obj.entry("request_id".to_string())
            .or_insert_with(|| Value::String(request_id.into()));
        obj.entry("command".to_string())
            .or_insert_with(|| Value::String(command.into()));
    }
    Ok(value)
}

/// Wrap a flat core command-response payload in the canonical 4-field
/// [`Message`] envelope for `server.agent.command-response`.
pub fn core_command_response_message(
    id: impl Into<String>,
    timestamp: u64,
    request_id: impl Into<String>,
    command: impl Into<String>,
    mut payload: Value,
) -> Message<Value> {
    if let Some(obj) = payload.as_object_mut() {
        obj.entry("request_id".to_string())
            .or_insert_with(|| Value::String(request_id.into()));
        obj.entry("command".to_string())
            .or_insert_with(|| Value::String(command.into()));
    }
    Message::new(SERVER_AGENT_COMMAND_RESPONSE_WIRE, id, timestamp, payload)
}

/// Unwrap an `ExtensionWrapped` `server.agent.command-response` payload into
/// its inner `result` [`Value`], classifying top-level agent refusals and
/// string extension errors before deserializing the concrete contract type.
///
/// Structured error objects inside `result.error` (for example
/// `CodingAgentError`) are intentionally preserved so typed contract decoding
/// returns them intact.
pub fn unwrap_extension_command_response_value(
    command: &str,
    raw_payload: Value,
) -> Result<Value, CommandResponseError> {
    if raw_payload.get("success").and_then(Value::as_bool) == Some(false) {
        let code = raw_payload
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| {
                raw_payload
                    .get("result")
                    .and_then(|r| r.get("error"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("command refused")
            .to_string();
        let message = raw_payload.get("message").and_then(Value::as_str);
        let detail = format_error_detail(&code, message);
        return Err(CommandResponseError::AgentRefused {
            command: command.to_string(),
            code,
            detail,
        });
    }

    if let Some(code) = raw_payload.get("error").and_then(Value::as_str) {
        let message = raw_payload.get("message").and_then(Value::as_str);
        let detail = format_error_detail(code, message);
        return Err(CommandResponseError::AgentRefused {
            command: command.to_string(),
            code: code.to_string(),
            detail,
        });
    }

    let envelope: ExtensionCommandResponse<Value> =
        serde_json::from_value(raw_payload).map_err(|err| {
            CommandResponseError::MalformedEnvelope {
                command: command.to_string(),
                reason: err.to_string(),
            }
        })?;

    if let Some(code) = envelope.result.get("error").and_then(Value::as_str) {
        let message = envelope.result.get("message").and_then(Value::as_str);
        let detail = format_error_detail(code, message);
        return Err(CommandResponseError::ExtensionError {
            command: command.to_string(),
            code: code.to_string(),
            detail,
        });
    }

    Ok(envelope.result)
}

/// Unwrap and deserialize an `ExtensionWrapped` command-response payload.
pub fn decode_extension_command_response<T: DeserializeOwned>(
    command: &str,
    raw_payload: Value,
) -> Result<T, CommandResponseError> {
    let inner = unwrap_extension_command_response_value(command, raw_payload)?;
    serde_json::from_value(inner).map_err(|err| CommandResponseError::DecodePayload {
        command: command.to_string(),
        reason: err.to_string(),
    })
}

/// Deserialize a `CoreFlat` command-response payload directly.
pub fn decode_core_command_response<T: DeserializeOwned>(
    command: &str,
    raw_payload: Value,
) -> Result<T, CommandResponseError> {
    serde_json::from_value(raw_payload).map_err(|err| CommandResponseError::DecodePayload {
        command: command.to_string(),
        reason: err.to_string(),
    })
}

/// Decode a command-response payload according to its declared [`CommandResponseFraming`].
pub fn decode_command_response<T: DeserializeOwned>(
    command: &str,
    framing: CommandResponseFraming,
    raw_payload: Value,
) -> Result<T, CommandResponseError> {
    match framing {
        CommandResponseFraming::ExtensionWrapped => {
            decode_extension_command_response(command, raw_payload)
        }
        CommandResponseFraming::CoreFlat => decode_core_command_response(command, raw_payload),
    }
}

/// Unwrap a relayed `server.agent.command-response` payload without needing
/// knowledge of the concrete extension DTO.
///
/// Canonical [`ExtensionCommandResponse`] envelopes yield their `result`.
/// Legacy/flat payloads lacking the full envelope shape fall back to an
/// existing `"result"` property or the raw payload itself.
pub fn unwrap_relayed_command_response(raw_payload: Value) -> Value {
    if let Ok(env) = serde_json::from_value::<ExtensionCommandResponse<Value>>(raw_payload.clone())
    {
        env.result
    } else {
        raw_payload.get("result").cloned().unwrap_or(raw_payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SampleContractReply {
        contract_version: u32,
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<SampleStructuredError>,
    }

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SampleStructuredError {
        code: String,
        message: String,
    }

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct SampleCoreReply {
        success: bool,
        session_name: String,
    }

    #[test]
    fn extension_envelope_keeps_exact_three_field_wire_shape() {
        let encoded = encode_extension_command_response(
            "req-1",
            "agent.coding-agent.enter",
            json!({ "ok": true }),
        )
        .unwrap();
        let obj = encoded.as_object().unwrap();
        assert_eq!(obj.len(), 3);
        assert_eq!(obj["request_id"], "req-1");
        assert_eq!(obj["command"], "agent.coding-agent.enter");
        assert_eq!(obj["result"], json!({ "ok": true }));
    }

    #[test]
    fn extension_message_keeps_four_field_message_envelope() {
        let msg = extension_command_response_message(
            "msg-9",
            1_789_000_000_000,
            "req-9",
            "git.status",
            json!({ "clean": true }),
        );
        let value = serde_json::to_value(&msg).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 4);
        assert_eq!(value["msg_type"], SERVER_AGENT_COMMAND_RESPONSE_WIRE);
        assert_eq!(value["id"], "msg-9");
        assert_eq!(value["timestamp"], 1_789_000_000_000u64);
        assert_eq!(
            value["payload"],
            json!({
                "request_id": "req-9",
                "command": "git.status",
                "result": { "clean": true }
            })
        );
    }

    #[test]
    fn decode_extension_command_response_unwraps_strict_contract_reply() {
        let reply = SampleContractReply {
            contract_version: 2,
            value: "admitted".into(),
            error: None,
        };
        let wire =
            encode_extension_command_response("req-2", "agent.coding-agent.enter", &reply).unwrap();
        let decoded: SampleContractReply =
            decode_extension_command_response("agent.coding-agent.enter", wire).unwrap();
        assert_eq!(decoded, reply);
    }

    #[test]
    fn structured_contract_error_object_inside_result_is_preserved() {
        let reply = SampleContractReply {
            contract_version: 2,
            value: "rejected".into(),
            error: Some(SampleStructuredError {
                code: "stale_instance".into(),
                message: "incarnation changed".into(),
            }),
        };
        let wire =
            encode_extension_command_response("req-3", "agent.coding-agent.enter", &reply).unwrap();
        let decoded: SampleContractReply =
            decode_extension_command_response("agent.coding-agent.enter", wire).unwrap();
        assert_eq!(decoded, reply);
    }

    #[test]
    fn string_extension_error_inside_result_maps_to_extension_error() {
        let err_payload = encode_extension_error_result("unknown coding agent unit");
        let wire =
            encode_extension_command_response("req-4", "agent.coding-agent.enter", err_payload)
                .unwrap();
        let err = decode_extension_command_response::<SampleContractReply>(
            "agent.coding-agent.enter",
            wire,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            CommandResponseError::ExtensionError { ref code, .. }
            if code == "unknown coding agent unit"
        ));
    }

    #[test]
    fn string_extension_error_with_message_formats_detail() {
        let wire = encode_extension_command_response(
            "req-4b",
            "git.status",
            json!({ "error": "unavailable", "available": false, "message": "repo missing" }),
        )
        .unwrap();
        let err = decode_extension_command_response::<SampleContractReply>("git.status", wire)
            .unwrap_err();
        assert!(matches!(
            err,
            CommandResponseError::ExtensionError { ref code, ref detail, .. }
            if code == "unavailable" && detail == "unavailable: repo missing"
        ));
    }

    #[test]
    fn top_level_agent_refusals_map_to_agent_refused() {
        let refused_bool = json!({
            "request_id": "req-5",
            "command": "agent.coding-agent.enter",
            "success": false,
            "error": "contract_not_supported",
            "message": "missing v2",
        });
        let err = decode_extension_command_response::<SampleContractReply>(
            "agent.coding-agent.enter",
            refused_bool,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            CommandResponseError::AgentRefused { ref code, ref detail, .. }
            if code == "contract_not_supported" && detail == "contract_not_supported: missing v2"
        ));

        let refused_err_only = json!({
            "request_id": "req-6",
            "command": "agent.coding-agent.submit",
            "error": "agent_disconnected",
        });
        let err = decode_extension_command_response::<SampleContractReply>(
            "agent.coding-agent.submit",
            refused_err_only,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            CommandResponseError::AgentRefused { ref code, .. }
            if code == "agent_disconnected"
        ));

        let refused_nested_err = json!({
            "success": false,
            "result": { "error": "denied" },
        });
        let err = decode_extension_command_response::<SampleContractReply>(
            "agent.coding-agent.submit",
            refused_nested_err,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            CommandResponseError::AgentRefused { ref code, .. }
            if code == "denied"
        ));
    }

    #[test]
    fn missing_result_or_bare_payload_maps_to_malformed_envelope() {
        let bare = json!({
            "contract_version": 2,
            "value": "admitted",
        });
        let err = decode_extension_command_response::<SampleContractReply>(
            "agent.coding-agent.enter",
            bare,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            CommandResponseError::MalformedEnvelope { ref command, .. }
            if command == "agent.coding-agent.enter"
        ));
    }

    #[test]
    fn core_flat_encode_and_decode_round_trips() {
        let reply = SampleCoreReply {
            success: true,
            session_name: "wrk-1".into(),
        };
        let wire = encode_core_command_response("req-7", "agent.session.create", &reply).unwrap();
        assert_eq!(wire["request_id"], "req-7");
        assert_eq!(wire["command"], "agent.session.create");
        assert_eq!(wire["success"], true);
        let decoded: SampleCoreReply = decode_command_response(
            "agent.session.create",
            CommandResponseFraming::CoreFlat,
            wire,
        )
        .unwrap();
        assert_eq!(decoded, reply);
    }

    #[test]
    fn core_command_response_message_injects_routing_fields() {
        let msg = core_command_response_message(
            "msg-1",
            42,
            "req-8",
            "agent.session.create",
            json!({ "success": true }),
        );
        let value = serde_json::to_value(&msg).unwrap();
        assert_eq!(value["msg_type"], SERVER_AGENT_COMMAND_RESPONSE_WIRE);
        assert_eq!(value["payload"]["request_id"], "req-8");
        assert_eq!(value["payload"]["command"], "agent.session.create");
        assert_eq!(value["payload"]["success"], true);
    }

    #[test]
    fn unwrap_relayed_command_response_handles_wrapped_and_flat_payloads() {
        let wrapped =
            encode_extension_command_response("req-9", "git.status", json!({ "branch": "main" }))
                .unwrap();
        assert_eq!(
            unwrap_relayed_command_response(wrapped),
            json!({ "branch": "main" })
        );

        let flat = json!({ "success": true, "items": [1, 2] });
        assert_eq!(unwrap_relayed_command_response(flat.clone()), flat);

        let partial_result = json!({ "result": { "ok": true } });
        assert_eq!(
            unwrap_relayed_command_response(partial_result),
            json!({ "ok": true })
        );
    }
}
