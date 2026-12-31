//! The one-Tool contract (`#3264`, `#3735`).
//!
//! A Tool module owns its name, description, typed argument contract, typed
//! success output contract, emitted JSON Schemas and execution. The registry
//! owns lookup; the MCP service owns protocol lifecycle, transport,
//! authentication, concurrency and deadlines. A Tool never decides which host
//! it runs in — it receives the [`ToolContext`] the host built.
//!
//! `outputSchema` is **mandatory** for every Nession-owned Tool (`#3735`):
//! both schemas are derived from the same Rust types the host validates
//! replies against, so a Tool cannot advertise a shape its owner does not
//! return. The external MCP specification makes `outputSchema` optional;
//! Nession's own Tool contract does not.

use std::sync::Arc;

use async_trait::async_trait;
use rmcp::model::{MetaObject, Tool};
use serde_json::{Map, Value};

use crate::backend::{ClusterBackend, NodeBackend};
use crate::error::ToolError;
use nession_protocol::contracts::mcp::v1::{McpToolContentBlock, McpToolRouting};
use nession_protocol::{DeprecationNotice, ProtocolHint};

/// The semantic backends a Tool may use.
///
/// A Tool uses exactly the seam its semantic owner names: Server-owned
/// discovery reads [`ToolContext::cluster`], Agent-owned Session operations use
/// [`ToolContext::node`]. The same context is supplied by all three hosts;
/// only the backend bindings differ.
pub struct ToolContext {
    /// The Server-owned cluster view.
    pub cluster: Arc<dyn ClusterBackend>,
    /// The Agent-owned Session state for an explicitly named Agent.
    pub node: Arc<dyn NodeBackend>,
}

impl ToolContext {
    /// Build a context from the host's backends.
    pub fn new(cluster: Arc<dyn ClusterBackend>, node: Arc<dyn NodeBackend>) -> Self {
        Self { cluster, node }
    }
}

/// One additional MCP content block a Tool's owner produced.
///
/// Structured output remains JSON; this is for bytes a JSON document cannot
/// legitimately carry — currently the native PNG of a Session capture (#4860).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolContent {
    /// A text block: the Tool's own commentary, not the structured reply.
    Text(String),
    /// A native MCP image block, base64-encoded as the specification requires.
    Image { data: String, mime_type: String },
}

impl From<ToolContent> for McpToolContentBlock {
    fn from(value: ToolContent) -> Self {
        match value {
            ToolContent::Text(text) => Self::Text { text },
            ToolContent::Image { data, mime_type } => Self::Image { data, mime_type },
        }
    }
}

impl From<McpToolContentBlock> for ToolContent {
    fn from(value: McpToolContentBlock) -> Self {
        match value {
            McpToolContentBlock::Text { text } => Self::Text(text),
            McpToolContentBlock::Image { data, mime_type } => Self::Image { data, mime_type },
        }
    }
}

/// A Tool's rendered success or delivered refusal.
///
/// `structured` is the typed owner reply and is the value the Tool's
/// `outputSchema` describes. `content` carries extra blocks for Tools whose
/// success includes bytes (native images); it never replaces the structured
/// reply. `is_error` marks a *delivered* refusal receipt (for example an input
/// batch that was refused or whose delivery is unproven), which the service
/// renders with `isError: true` and without `structuredContent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolReply {
    pub structured: Value,
    pub content: Vec<ToolContent>,
    pub is_error: bool,
    /// Non-business protocol envelope hints carried strictly outside
    /// `structured` (`#5677`).
    pub hints: Vec<ProtocolHint>,
}

impl ToolReply {
    /// Wrap the established value-reply shape, deriving refusal from it.
    pub fn from_value(value: Value) -> Self {
        Self {
            is_error: reply_is_error(&value),
            structured: value,
            content: Vec::new(),
            hints: Vec::new(),
        }
    }

    /// Attach one extra content block.
    pub fn with_content(mut self, content: ToolContent) -> Self {
        self.content.push(content);
        self
    }

    /// Attach a single non-business protocol envelope hint.
    pub fn with_hint(mut self, hint: ProtocolHint) -> Self {
        self.hints.push(hint);
        self
    }

    /// Attach multiple non-business protocol envelope hints.
    pub fn with_hints(mut self, hints: Vec<ProtocolHint>) -> Self {
        self.hints.extend(hints);
        self
    }
}

/// One registered MCP Tool.
#[async_trait]
pub trait ToolHandler: Send + Sync {
    /// The exact MCP Tool name and Rust module stem.
    fn name(&self) -> &str;

    /// What the Tool answers and which owner it belongs to.
    fn description(&self) -> &str;

    /// The JSON Schema emitted for its typed argument contract.
    fn input_schema(&self) -> Map<String, Value>;

    /// The JSON Schema emitted for its typed success output contract.
    ///
    /// Required, with no default: a Tool without a real output contract cannot
    /// register (`#3735`). The schema must describe an object with named
    /// fields; the registry rejects an empty placeholder at startup.
    fn output_schema(&self) -> Map<String, Value>;

    /// How a routing host may address this Tool when the caller omits
    /// `agent_id` (#4767).
    ///
    /// The default keeps the pre-#4767 contract: exactly one explicitly named
    /// Agent, no fallback. A resource read that deliberately supports a
    /// bounded Agent search or merged listing overrides this; the Agent still
    /// owns validation and access enforcement in every hosting mode.
    fn routing(&self) -> McpToolRouting {
        McpToolRouting::Agent
    }

    /// Structured deprecation metadata when this Tool is retained in a
    /// compatibility window (`#5677`).
    fn deprecation(&self) -> Option<DeprecationNotice> {
        crate::lifecycle::ToolLifecycleLedger::builtin().deprecation_for(self.name())
    }

    /// Validate the arguments, execute the business operation and return the
    /// owner's reply.
    ///
    /// Invalid arguments are [`ToolError::InvalidArgument`]; they are a tool
    /// result, not a JSON-RPC transport failure, so the caller sees the same
    /// structured error in every hosting mode.
    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError>;

    /// Execute the Tool and keep any non-JSON content its owner produced.
    ///
    /// Every pre-#4860 Tool answers with a JSON value only; the default keeps
    /// that contract identical. A Tool whose result includes bytes (a native
    /// image block) overrides this and keeps [`Self::call`] as the JSON
    /// projection for non-MCP consumers.
    async fn call_reply(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<ToolReply, ToolError> {
        Ok(ToolReply::from_value(self.call(context, arguments).await?))
    }

    /// The `tools/list` definition.
    ///
    /// Both schemas ride on the same definition, so `tools/list`, the
    /// source-pinned exporter and the runtime handler cannot disagree.
    fn definition(&self) -> Tool {
        let deprecation = self.deprecation();
        let description = match deprecation.as_ref() {
            Some(notice) => notice.format_description(self.description()),
            None => self.description().to_string(),
        };
        let input_schema = crate::contract_metadata::apply_input_contract_enrichment(
            self.name(),
            crate::schema_normalize::normalize_input_schema(self.input_schema()),
        );
        let output_schema = crate::schema_normalize::normalize_output_schema(self.output_schema());
        let mut tool = Tool::new(self.name().to_string(), description, input_schema)
            .with_raw_output_schema(Arc::new(output_schema))
            .with_annotations(crate::annotations::for_tool(self.name()));
        if let Some(notice) = deprecation {
            if let Ok(value) = serde_json::to_value(&notice) {
                tool.meta
                    .get_or_insert_with(MetaObject::new)
                    .0
                    .insert("nession/deprecation".to_string(), value);
            }
        }
        tool
    }
}

/// Serialize a Tool's typed success reply into the value the service returns.
///
/// The reply type is the one [`ToolHandler::output_schema`] describes, so the
/// structured output and its declared contract cannot drift. A serialization
/// failure is a backend failure, never a successful empty reply.
pub fn reply_value<T: serde::Serialize>(reply: &T) -> Result<Value, ToolError> {
    serde_json::to_value(reply).map_err(|error| {
        ToolError::backend(format!(
            "the owner's success reply could not be serialized: {error}"
        ))
    })
}

/// Turn a typed contract into a connector-safe normalized output schema.
///
/// Used for output contracts (and baseline helpers). For tool input schemas
/// prefer [`input_schema_for`] or [`ToolHandler::definition`], which also
/// enforces `additionalProperties: false` on every object node and applies
/// cross-family parameter constraints (`#5819`).
pub fn schema_for<T: schemars::JsonSchema>() -> Map<String, Value> {
    let schema = schemars::schema_for!(T);
    // A `schemars::Schema` has no value shape that fails JSON serialization;
    // the empty-object fallback keeps the function total, and the contract
    // tests assert the emitted schema on a real typed fixture.
    let value = serde_json::to_value(schema).unwrap_or(Value::Null);
    let map = match value {
        Value::Object(map) => map,
        _ => return Map::new(),
    };
    crate::schema_normalize::normalize_output_schema(map)
}

/// Turn a typed argument contract into a connector-safe, enriched `inputSchema`.
pub fn input_schema_for<T: schemars::JsonSchema>(tool_name: &str) -> Map<String, Value> {
    let schema = schemars::schema_for!(T);
    let value = serde_json::to_value(schema).unwrap_or(Value::Null);
    let map = match value {
        Value::Object(map) => map,
        _ => return Map::new(),
    };
    crate::contract_metadata::apply_input_contract_enrichment(
        tool_name,
        crate::schema_normalize::normalize_input_schema(map),
    )
}

/// Deserialize typed arguments, reporting the same kind of failure the schema
/// would reject.
pub fn parse_arguments<T>(arguments: Map<String, Value>) -> Result<T, ToolError>
where
    T: serde::de::DeserializeOwned,
{
    serde_json::from_value(Value::Object(arguments))
        .map_err(|error| ToolError::invalid_argument(error.to_string()))
}

/// Whether a delivered business reply represents a refusal.
///
/// Three established reply conventions exist in this tree (`status: error`,
/// `success: false`, and a top-level `error`). The check is intentionally
/// shape-based: it classifies a refusal from any existing owner without every
/// host adapter inventing its own mapping.
pub fn reply_is_error(value: &Value) -> bool {
    if value.get("success").and_then(Value::as_bool) == Some(false) {
        return true;
    }
    if value.get("status").and_then(Value::as_str) == Some("error") {
        return true;
    }
    match value.get("error") {
        Some(Value::Null) | None => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// Refuse an empty identity string.
///
/// JSON Schema cannot state "non-empty" portably, and an empty `agent_id` must
/// never be interpreted as "the local host" — so every identity string is
/// checked here, next to the typed contract.
pub fn non_empty(value: &str, field: &str) -> Result<(), ToolError> {
    if value.trim().is_empty() {
        return Err(ToolError::invalid_argument(format!(
            "`{field}` must be a non-empty string"
        )));
    }
    Ok(())
}

/// Refuse an opaque `s1_…` scoped external Session id on undeclared MCP paths (#4832).
///
/// Discriminates through the canonical protocol codec (`decode_session_id`), so
/// a legacy primary tmux Session name that happens to start with `s1_` passes
/// through unchanged.
pub fn reject_undeclared_scoped_session_id(value: &str) -> Result<(), ToolError> {
    use nession_protocol::contracts::session::v1::{
        decode_session_id, scoped_session_capability_refusal_message, DecodedSessionId,
        SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
    };
    if matches!(decode_session_id(value), Ok(DecodedSessionId::Scoped(_))) {
        return Err(ToolError::with_reason(
            crate::error::ToolErrorKind::Unsupported,
            SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
            scoped_session_capability_refusal_message(value),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct Fixture {
        name: String,
        #[serde(default)]
        working_dir: Option<String>,
    }

    #[test]
    fn the_emitted_schema_and_the_typed_parser_agree() {
        let schema = schema_for::<Fixture>();
        assert_eq!(schema.get("type"), Some(&Value::String("object".into())));
        assert_eq!(
            schema.get("additionalProperties"),
            Some(&Value::Bool(false)),
            "deny_unknown_fields must reach the emitted schema"
        );
        let required = schema
            .get("required")
            .and_then(Value::as_array)
            .expect("required");
        assert_eq!(required, &vec![Value::String("name".into())]);

        let valid = serde_json::json!({ "name": "work" });
        let parsed = parse_arguments::<Fixture>(valid.as_object().unwrap().clone())
            .expect("valid arguments");
        assert_eq!(parsed.name, "work");
        assert!(parsed.working_dir.is_none());

        let unknown = serde_json::json!({ "name": "work", "extra": true });
        let error = parse_arguments::<Fixture>(unknown.as_object().unwrap().clone())
            .expect_err("an unexpected key must be refused");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
    }

    #[test]
    fn reject_undeclared_scoped_session_id_refuses_scoped_and_allows_lookalike() {
        let scoped_id = nession_protocol::contracts::session::v1::encode_session_id(
            &nession_protocol::contracts::session::v1::SessionRoute::scoped(
                "agent-1",
                "work",
                "srv_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "$1",
                Some("11111111-1111-4111-8111-111111111111".to_string()),
            ),
        )
        .expect("scoped id");
        let err = reject_undeclared_scoped_session_id(&scoped_id).expect_err("scoped id refused");
        assert_eq!(err.kind, crate::error::ToolErrorKind::Unsupported);
        assert_eq!(
            err.reason.as_deref(),
            Some(nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE)
        );
        assert!(reject_undeclared_scoped_session_id("s1_lookalike_primary").is_ok());
        assert!(reject_undeclared_scoped_session_id("agent-1:s1_lookalike_primary").is_ok());
    }
}
