//! Extension-contributed MCP Tools (`#3778`).
//!
//! A [`McpToolProvider`] is the explicit seam between an Extension and the
//! shared MCP endpoint. The Extension owns the Tool's semantics; its Agent
//! composes the provider and executes the Tool; this crate owns the MCP
//! protocol, the typed schema contract, authentication, deadlines and results.
//!
//! There is no side-effect registration: a contribution reaches the endpoint
//! only because a host constructed the provider and handed it to
//! [`crate::catalog::McpCatalog`]. Providers are not named to a concrete host
//! crate here — `nession-mcp` never depends on `nession-agent`,
//! `nession-server`, `nession-common` or an Extension implementation.
//!
//! Each contributed Tool still satisfies the one-Tool contract: a flat
//! `<tool_name>.rs` in its owning crate implementing
//! [`crate::tool::ToolHandler`] with its name, description, typed input schema,
//! typed output schema and execution.
//!
//! ## Two kinds of provider
//!
//! An **owning** provider (an Agent Extension) executes the Tool and derives
//! the advertised descriptor from the handler, so name/description/schemas and
//! execution have one typed source. A **routing** provider (the Server or a
//! standalone host) does not execute the Tool; it advertises the owning Agent's
//! already validated descriptor and forwards each call to the explicitly named
//! Agent through [`crate::backend::NodeBackend::call_extension_tool`].
//!
//! ## A provider may also own a product Skill
//!
//! [`McpToolProvider::skill`] is the additive `#4579` seam: the same stable
//! owner that contributes Tools may declare **at most one** product Skill, and
//! there is no registration path that is independent of it. The default is
//! `None`, so a provider that owns no Skill is unaffected. Skill semantics —
//! validation, packaging and the wire shape — belong to [`crate::skills`].

use std::sync::Arc;

use async_trait::async_trait;
use nession_protocol::contracts::mcp::v1::{McpToolDescriptor, McpToolRouting};
use nession_protocol::DeprecationNotice;
use serde_json::{Map, Value};

use crate::distributed;
use crate::error::ToolError;
use crate::skills::{McpSkillContribution, SkillPackageError};
use crate::tool::{ToolContext, ToolHandler, ToolReply};

/// One contributed Tool: its advertised contract and the handler that serves
/// it *on this host*.
///
/// For an owning provider the handler is the real Extension implementation. For
/// a routing provider the handler is a [`RoutedTool`], which forwards to the
/// named owning Agent. The catalog rejects a contribution whose handler
/// identity or schemas disagree with the descriptor, so the advertised contract
/// cannot drift from what `tools/call` dispatches.
#[derive(Clone)]
pub struct McpToolContribution {
    /// The contract other hosts must reproduce exactly.
    pub descriptor: McpToolDescriptor,
    /// The handler this host uses when the Tool is called here.
    pub handler: Arc<dyn ToolHandler>,
}

impl McpToolContribution {
    /// Derive the descriptor from the handler that actually executes the Tool.
    pub fn from_handler(handler: Arc<dyn ToolHandler>, provider: &str) -> Self {
        let input_schema = crate::contract_metadata::apply_input_contract_enrichment(
            handler.name(),
            crate::schema_normalize::normalize_input_schema(handler.input_schema()),
        );
        let output_schema =
            crate::schema_normalize::normalize_output_schema(handler.output_schema());
        let descriptor = McpToolDescriptor {
            name: handler.name().to_string(),
            provider: provider.to_string(),
            description: handler.description().to_string(),
            input_schema: Value::Object(input_schema),
            output_schema: Value::Object(output_schema),
            routing: handler.routing(),
            deprecation: handler.deprecation(),
        };
        Self {
            descriptor,
            handler,
        }
    }

    /// Advertise an already-validated descriptor and route its calls.
    ///
    /// A per-Agent Tool keeps the pre-#4767 [`RoutedTool`]: an absent
    /// `agent_id` is an argument error. A Tool whose owner declared resource
    /// search or listing gets [`DistributedResourceTool`], which may coordinate
    /// the call across the bounded Agent set.
    pub fn routed(descriptor: McpToolDescriptor) -> Self {
        let handler: Arc<dyn ToolHandler> = match descriptor.routing {
            McpToolRouting::Agent => Arc::new(RoutedTool::new(descriptor.clone())),
            McpToolRouting::ResourceSearch | McpToolRouting::ResourceList => {
                Arc::new(DistributedResourceTool::new(descriptor.clone()))
            }
        };
        Self {
            descriptor,
            handler,
        }
    }
}

/// One explicit source of Extension-contributed MCP Tools.
pub trait McpToolProvider: Send + Sync {
    /// Stable provider identity used in diagnostics and ownership conflicts.
    fn provider_name(&self) -> &str;

    /// The Tools this provider contributes to the host's catalog.
    ///
    /// Called only when a host explicitly builds or reconfigures the catalog —
    /// never by `tools/list` or `tools/call`. An error rejects the whole
    /// candidate generation; the host keeps its previous valid generation.
    fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError>;

    /// The typed contributions of this provider.
    ///
    /// The default derives each descriptor from the handler, which is the
    /// owning-provider shape. A routing provider overrides it to keep the
    /// owning Agent's descriptor verbatim.
    fn contributions(&self) -> Result<Vec<McpToolContribution>, ToolProviderError> {
        Ok(self
            .tools()?
            .into_iter()
            .map(|handler| McpToolContribution::from_handler(handler, self.provider_name()))
            .collect())
    }

    /// The one product Skill this owner publishes (`#4579`).
    ///
    /// Called only when a host explicitly builds or reconfigures the catalog,
    /// exactly like [`Self::contributions`], and never by a request handler. The
    /// owner binds its identity and version to the bytes it approves;
    /// [`crate::skills::compose`] validates them and derives the manifest, so an
    /// advertised digest always comes from the packaged content.
    ///
    /// A provider that owns no Skill returns `Ok(None)` — the common case. An
    /// `Err` rejects the whole candidate generation and the host keeps its
    /// previous valid one.
    fn skill(&self) -> Result<Option<McpSkillContribution>, SkillPackageError> {
        Ok(None)
    }
}

/// A Tool advertised from another Agent's validated manifest.
///
/// It owns no business behavior: the call is forwarded to the Agent the
/// caller explicitly names. The Agent (not this host) validates the arguments
/// and returns the stable reply, so the same Tool means the same semantics in
/// every hosting mode.
pub struct RoutedTool {
    descriptor: McpToolDescriptor,
}

impl RoutedTool {
    /// A routing handler for one advertised descriptor.
    pub fn new(descriptor: McpToolDescriptor) -> Self {
        Self { descriptor }
    }
}

fn schema_object(schema: &Value) -> Map<String, Value> {
    schema.as_object().cloned().unwrap_or_default()
}

#[async_trait]
impl ToolHandler for RoutedTool {
    fn name(&self) -> &str {
        &self.descriptor.name
    }

    fn description(&self) -> &str {
        &self.descriptor.description
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_object(&self.descriptor.input_schema)
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_object(&self.descriptor.output_schema)
    }

    fn deprecation(&self) -> Option<DeprecationNotice> {
        self.descriptor.deprecation.clone().or_else(|| {
            crate::lifecycle::ToolLifecycleLedger::builtin().deprecation_for(&self.descriptor.name)
        })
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
        let agent_id = arguments
            .get("agent_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_default();
        if agent_id.trim().is_empty() {
            return Err(ToolError::invalid_argument(
                "`agent_id` must name the Agent that owns this Tool",
            ));
        }
        context
            .node
            .call_extension_tool_reply(&agent_id, &self.descriptor.name, arguments)
            .await
    }
}

/// A resource-read Tool advertised from another Agent's validated manifest,
/// with the owner's declared distributed routing (#4767).
///
/// Three paths, all explicit:
///
/// 1. a named `agent_id` routes to exactly that Agent — never another;
/// 2. a canonical `agent_id:session_name` routes directly to the prefix Agent
///    (an explicit `agent_id` must agree with it);
/// 3. no Agent and an unqualified Session name or plain resource identity asks
///    the bounded fan-out to find/merge the answer.
///
/// The handler never interprets the owner's semantic reply; it merges only the
/// provider-neutral state/location/coverage envelope.
pub struct DistributedResourceTool {
    descriptor: McpToolDescriptor,
}

impl DistributedResourceTool {
    /// A distributed routing handler for one advertised descriptor.
    pub fn new(descriptor: McpToolDescriptor) -> Self {
        Self { descriptor }
    }

    fn direct_arguments(
        &self,
        agent_id: &str,
        arguments: &Map<String, Value>,
    ) -> Map<String, Value> {
        let mut arguments = arguments.clone();
        arguments.insert("agent_id".to_string(), Value::String(agent_id.to_string()));
        // A direct call to one Agent still spells its Session canonically; an
        // unqualified Session name is only meaningful in the fan-out, where the
        // candidate Agent supplies the prefix.
        if let Some(session) = arguments.get("session_id").and_then(Value::as_str) {
            if !session.contains(':') {
                arguments.insert(
                    "session_id".to_string(),
                    Value::String(format!("{agent_id}:{session}")),
                );
            }
        }
        arguments
    }
}

#[async_trait]
impl ToolHandler for DistributedResourceTool {
    fn name(&self) -> &str {
        &self.descriptor.name
    }

    fn description(&self) -> &str {
        &self.descriptor.description
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_object(&self.descriptor.input_schema)
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_object(&self.descriptor.output_schema)
    }

    fn routing(&self) -> McpToolRouting {
        self.descriptor.routing
    }

    fn deprecation(&self) -> Option<DeprecationNotice> {
        self.descriptor.deprecation.clone().or_else(|| {
            crate::lifecycle::ToolLifecycleLedger::builtin().deprecation_for(&self.descriptor.name)
        })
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
        let named_agent = arguments
            .get("agent_id")
            .and_then(Value::as_str)
            .filter(|agent_id| !agent_id.trim().is_empty())
            .map(str::to_owned);
        if let Some(agent_id) = named_agent {
            let arguments = self.direct_arguments(&agent_id, &arguments);
            return context
                .node
                .call_extension_tool_reply(&agent_id, &self.descriptor.name, arguments)
                .await;
        }
        // A canonical Session id is an Agent locator only for a
        // **Session-selector** call. When `conversation_id` is present it is
        // the selector and `session_id` is a deprecated hint; the hint must
        // not decide which Agent answers.
        if let Some(agent_id) = session_agent_for_routing(&arguments) {
            let arguments = self.direct_arguments(agent_id, &arguments);
            return context
                .node
                .call_extension_tool_reply(agent_id, &self.descriptor.name, arguments)
                .await;
        }
        let value = match self.descriptor.routing {
            McpToolRouting::ResourceSearch => {
                validate_resource_search_arguments(&arguments)?;
                distributed::search(context, &self.descriptor.name, arguments, None, None).await?
            }
            McpToolRouting::ResourceList => {
                distributed::list(context, &self.descriptor.name, arguments, None, None).await?
            }
            McpToolRouting::Agent => {
                return Err(ToolError::invalid_argument(
                    "`agent_id` must name the Agent that owns this Tool",
                ));
            }
        };
        Ok(ToolReply::from_value(value))
    }
}

/// The Agent prefix of a canonical Session id, when the caller supplied one
/// **as the selector**.
///
/// A request that also carries `conversation_id` uses that id as the resource
/// selector; the Session id is then only a compatibility hint and must not
/// narrow the search to one Agent.
fn session_agent_for_routing(arguments: &Map<String, Value>) -> Option<&str> {
    let has_conversation = arguments
        .get("conversation_id")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.trim().is_empty());
    if has_conversation {
        return None;
    }
    arguments
        .get("session_id")
        .and_then(Value::as_str)
        .and_then(|session_id| session_id.split_once(':'))
        .map(|(agent_id, _)| agent_id)
        .filter(|agent_id| !agent_id.is_empty())
}

/// Reject malformed arguments before the bounded fan-out.
///
/// The owning Tool remains the authority; this only refuses the shapes the
/// current routing envelope can already prove invalid (wrong types, an empty
/// Agent id, no resource selector), so a caller error does not become up to 32
/// cross-Agent calls. The exact selector grammar beyond "one non-empty string"
/// stays with the owner.
fn validate_resource_search_arguments(arguments: &Map<String, Value>) -> Result<(), ToolError> {
    if let Some(agent_id) = arguments.get("agent_id") {
        match agent_id {
            Value::Null => {}
            Value::String(agent_id) if !agent_id.trim().is_empty() => {}
            Value::String(_) => {
                return Err(ToolError::invalid_argument(
                    "`agent_id` must be a non-empty string",
                ))
            }
            _ => return Err(ToolError::invalid_argument("`agent_id` must be a string")),
        }
    }
    let selector = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
    };
    if !selector("conversation_id") && !selector("session_id") {
        return Err(ToolError::invalid_argument(
            "exactly one of `conversation_id` and `session_id` is required",
        ));
    }
    for key in ["conversation_id", "session_id", "cursor", "cwd"] {
        if let Some(value) = arguments.get(key) {
            if !value.is_null() && !value.is_string() {
                return Err(ToolError::invalid_argument(format!(
                    "`{key}` must be a string"
                )));
            }
        }
    }
    if let Some(limit) = arguments.get("limit") {
        if !limit.is_null() && limit.as_u64().is_none() {
            return Err(ToolError::invalid_argument(
                "`limit` must be a non-negative integer",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().cloned().expect("object")
    }

    #[test]
    fn malformed_resource_search_arguments_are_refused_before_any_fanout() {
        for value in [
            json!({}),
            json!({"conversation_id": " "}),
            json!({"session_id": 7}),
            json!({"agent_id": 7, "conversation_id": "c1"}),
            json!({"agent_id": " ", "conversation_id": "c1"}),
            json!({"conversation_id": "c1", "cursor": 3}),
            json!({"conversation_id": "c1", "limit": -1}),
        ] {
            let error = validate_resource_search_arguments(&map(value.clone()))
                .expect_err("malformed arguments must be refused");
            assert_eq!(error.kind, crate::ToolErrorKind::InvalidArgument, "{value}");
        }
        for value in [
            json!({"conversation_id": "c1"}),
            json!({"session_id": "agent-a:dev"}),
            json!({"conversation_id": "c1", "session_id": "agent-a:dev"}),
            json!({"agent_id": "agent-a", "session_id": "dev"}),
        ] {
            validate_resource_search_arguments(&map(value.clone()))
                .expect("valid arguments must pass");
        }
    }

    #[test]
    fn a_legacy_both_id_call_is_not_routed_by_the_session_hint() {
        assert_eq!(
            session_agent_for_routing(&map(json!({
                "session_id": "agent-a:dev",
                "conversation_id": "conv-on-b"
            }))),
            None,
            "the conversation selector must win over the Session hint"
        );
        assert_eq!(
            session_agent_for_routing(&map(json!({"session_id": "agent-a:dev"}))),
            Some("agent-a"),
            "a Session-only selector still routes directly"
        );
    }
}

/// Why a provider could not enumerate its contributions.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ToolProviderError {
    message: String,
}

impl ToolProviderError {
    /// A provider that cannot currently answer for its Tools.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// A host-local, already-verified Skill bundle carried through the catalog seam.
///
/// A host that fetched and verified a package (or built one into itself) has no
/// Tools to add for it: the routed Tool descriptors come from the manifest. This
/// provider exists only to hand that immutable bundle to
/// [`crate::catalog::McpCatalog`], bound to the owner identity that announced it.
pub struct SkillBundleProvider {
    contribution: McpSkillContribution,
}

impl SkillBundleProvider {
    /// Carry one verified bundle.
    pub fn new(contribution: McpSkillContribution) -> Self {
        Self { contribution }
    }
}

impl McpToolProvider for SkillBundleProvider {
    fn provider_name(&self) -> &str {
        &self.contribution.owner_id
    }

    fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
        Ok(Vec::new())
    }

    fn skill(&self) -> Result<Option<McpSkillContribution>, SkillPackageError> {
        Ok(Some(self.contribution.clone()))
    }
}
