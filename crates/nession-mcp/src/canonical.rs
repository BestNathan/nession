//! The source-pinned canonical owner-contract catalog (`#4825`).
//!
//! One approved typed contract per (semantic owner, public Tool name) is
//! selected by a **generated, release-bound inventory**, not by registration
//! order, node count, lexicographic order or an Agent's software version. The
//! inventory is derived from each owner's composed `ToolHandler` descriptors
//! and checked in; the file below is the only data source a Server or
//! standalone host reads. It adds no dependency on a concrete capability crate
//! (`nession-server` and `nession-mcp` stay extension-agnostic).
//!
//! ## Compatibility rule
//!
//! A target contribution is compatible with the canonical contract only when
//! the semantic owner, public name and routing agree **and** the input/output
//! schemas are equal after normalization:
//!
//! * JSON object key order is immaterial;
//! * annotation-only keys (`description`, `title`, `$schema`, `$comment`,
//!   `examples`) are ignored;
//! * `default`, `required`, types, enums, constraints, `additionalProperties`
//!   and every other keyword remain semantic.
//!
//! A description-only change is therefore compatible, while a new optional
//! parameter, a changed output or a changed routing is not. Compatibility is
//! never inferred from a name/input alone, a release number, JSON Schema
//! subtyping or a schema union.
//!
//! ## Bounded reply verification
//!
//! The Server cannot link every capability crate, so it verifies a routed
//! success against the canonical output schema with
//! [`validate_instance`]. The verifier implements the JSON Schema subset the
//! repository's `schemars`-generated contracts emit (including `$defs`/`$ref`,
//! object/array/type/enum/const/required/additionalProperties and the common
//! numeric/string bounds). It is deliberately bounded, not a general schema
//! implementation.

use std::collections::{BTreeMap, BTreeSet};

use nession_protocol::contracts::mcp::v1::{McpAgentCapability, McpToolDescriptor, McpToolRouting};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The owner inventory contract version this build reads.
pub const OWNER_CONTRACTS_SCHEMA_VERSION: u32 = 1;

/// The checked-in inventory, generated from each owner's typed provider.
///
/// This is data, not a crate dependency: a Server or standalone build needs no
/// capability crate, filesystem checkout or network source to know the
/// approved public contracts.
pub const OWNER_CONTRACTS_JSON: &str = include_str!("../catalog/mcp-owner-contracts.v1.json");

/// Schema keywords that carry no validation meaning for a Tool contract.
///
/// `default` is deliberately **not** here: it changes absent-argument behavior
/// and therefore stays semantic.
#[cfg(test)]
#[allow(dead_code)]
const ANNOTATION_KEYS: &[&str] = crate::schema_normalize::ANNOTATION_KEYS;

/// The on-disk inventory document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OwnerContractsDocument {
    /// The document contract version.
    pub schema_version: u32,
    /// The explicitly registered capability owners.
    pub owners: Vec<OwnerContractSet>,
}

/// One capability owner's approved contracts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OwnerContractSet {
    /// The stable semantic owner identity, identical to a manifest `provider`.
    pub owner_id: String,
    /// Names the owner has retired. A claim for one is never published or
    /// routed, even when an old Agent still announces it.
    #[serde(default)]
    pub retired_tools: Vec<String>,
    /// The approved public contracts.
    pub tools: Vec<McpToolDescriptor>,
}

/// One approved public Tool and its derived fingerprint.
#[derive(Debug, Clone, PartialEq)]
pub struct CanonicalTool {
    /// The approved descriptor. This, never a target's copy, is what the
    /// public catalog advertises.
    pub descriptor: McpToolDescriptor,
    /// `sha256:<hex>` over the normalized semantic contract.
    pub fingerprint: String,
}

/// The immutable canonical catalog.
#[derive(Debug, Clone)]
pub struct CanonicalOwnerCatalog {
    tools: BTreeMap<String, CanonicalTool>,
    retired: BTreeSet<String>,
}

/// Why the canonical inventory could not be loaded.
#[derive(Debug, Clone, thiserror::Error)]
pub enum CanonicalError {
    /// The document is not valid JSON or not the expected shape.
    #[error("the canonical owner inventory is not readable: {0}")]
    Document(String),
    /// The document version is not supported.
    #[error("canonical owner inventory version {0} is not supported")]
    UnsupportedVersion(u32),
    /// An owner/tool entry is not publishable.
    #[error("canonical owner inventory entry `{entry}` is invalid: {reason}")]
    Entry {
        /// The owner/tool that failed.
        entry: String,
        /// Why it is invalid.
        reason: String,
    },
}

impl CanonicalOwnerCatalog {
    /// Load the source-pinned inventory embedded in this build.
    pub fn builtin() -> Result<Self, CanonicalError> {
        Self::from_json(OWNER_CONTRACTS_JSON)
    }

    /// Load and validate an inventory document.
    pub fn from_json(document: &str) -> Result<Self, CanonicalError> {
        let document: OwnerContractsDocument = serde_json::from_str(document)
            .map_err(|error| CanonicalError::Document(error.to_string()))?;
        Self::from_document(document)
    }

    /// Validate a parsed inventory document.
    pub fn from_document(document: OwnerContractsDocument) -> Result<Self, CanonicalError> {
        if document.schema_version != OWNER_CONTRACTS_SCHEMA_VERSION {
            return Err(CanonicalError::UnsupportedVersion(document.schema_version));
        }
        let mut tools = BTreeMap::new();
        let mut retired = BTreeSet::new();
        let mut owners = BTreeSet::new();
        for owner in document.owners {
            if owner.owner_id.trim().is_empty() || !owners.insert(owner.owner_id.clone()) {
                return Err(CanonicalError::Entry {
                    entry: owner.owner_id,
                    reason: "owner id is empty or registered twice".to_string(),
                });
            }
            for name in owner.retired_tools {
                if name.trim().is_empty() || !retired.insert(name.clone()) {
                    return Err(CanonicalError::Entry {
                        entry: format!("{}/{}", owner.owner_id, name),
                        reason: "retired Tool name is empty or registered twice".to_string(),
                    });
                }
            }
            for descriptor in owner.tools {
                if descriptor.provider != owner.owner_id {
                    return Err(CanonicalError::Entry {
                        entry: format!("{}/{}", owner.owner_id, descriptor.name),
                        reason: "the descriptor provider does not match its registered owner"
                            .to_string(),
                    });
                }
                if retired.contains(&descriptor.name) {
                    return Err(CanonicalError::Entry {
                        entry: format!("{}/{}", owner.owner_id, descriptor.name),
                        reason: "a Tool is both approved and retired".to_string(),
                    });
                }
                validate_descriptor(&descriptor).map_err(|reason| CanonicalError::Entry {
                    entry: format!("{}/{}", owner.owner_id, descriptor.name),
                    reason,
                })?;
                let fingerprint = contract_fingerprint(&descriptor);
                let name = descriptor.name.clone();
                if tools
                    .insert(
                        name.clone(),
                        CanonicalTool {
                            descriptor,
                            fingerprint,
                        },
                    )
                    .is_some()
                {
                    return Err(CanonicalError::Entry {
                        entry: name,
                        reason: "one public Tool name is approved by more than one owner"
                            .to_string(),
                    });
                }
            }
        }
        Ok(Self { tools, retired })
    }

    /// Approve additional owners on top of this catalog (`#4825`).
    ///
    /// Explicit owner registration adds a capability owner to the source-pinned
    /// built-in inventory; it never replaces or weakens it. A document that
    /// re-approves an existing Tool name, retires an approved or already retired
    /// name, or collides with another additional owner is refused as a whole.
    pub fn with_additional_json(self, document: &str) -> Result<Self, CanonicalError> {
        let document: OwnerContractsDocument = serde_json::from_str(document)
            .map_err(|error| CanonicalError::Document(error.to_string()))?;
        let additional = Self::from_document(document)?;
        self.merge(additional)
    }

    fn merge(mut self, other: Self) -> Result<Self, CanonicalError> {
        for name in &other.retired {
            if self.tools.contains_key(name) || self.retired.contains(name) {
                return Err(CanonicalError::Entry {
                    entry: name.clone(),
                    reason:
                        "an additional owner may not retire an approved or already retired Tool"
                            .to_string(),
                });
            }
        }
        for (name, tool) in other.tools {
            if self.tools.contains_key(&name) || self.retired.contains(&name) {
                return Err(CanonicalError::Entry {
                    entry: name,
                    reason: "an additional owner may not re-approve an existing Tool name"
                        .to_string(),
                });
            }
            self.tools.insert(name, tool);
        }
        self.retired.extend(other.retired);
        Ok(self)
    }

    /// The approved contract for a public Tool name.
    pub fn tool(&self, name: &str) -> Option<&CanonicalTool> {
        self.tools.get(name)
    }

    /// Whether the owner catalog retires this name.
    pub fn is_retired(&self, name: &str) -> bool {
        self.retired.contains(name)
    }

    /// Every approved public Tool, ordered by name.
    pub fn tools(&self) -> impl Iterator<Item = &CanonicalTool> {
        self.tools.values()
    }
}

/// Whether a target contribution is semantically the canonical contract.
///
/// Output schemas must match strictly after structural normalization. Input
/// schemas must match strictly for every structural/semantic keyword and allow
/// additive string tightening (`minLength: 1`, `pattern`, `format`) declared on
/// the canonical server-side schema (`#4825`, `#5819`).
pub fn is_compatible(public: &McpToolDescriptor, target: &McpToolDescriptor) -> bool {
    public.name == target.name
        && public.provider == target.provider
        && public.routing == target.routing
        && crate::schema_normalize::input_schemas_compatible(
            &normalize_schema(&public.input_schema),
            &normalize_schema(&target.input_schema),
        )
        && normalize_schema(&public.output_schema) == normalize_schema(&target.output_schema)
}

/// `sha256:<hex>` over the normalized semantic contract.
pub fn contract_fingerprint(descriptor: &McpToolDescriptor) -> String {
    let normalized = serde_json::json!({
        "provider": descriptor.provider,
        "name": descriptor.name,
        "routing": descriptor.routing,
        "input_schema": normalize_schema(&descriptor.input_schema),
        "output_schema": normalize_schema(&descriptor.output_schema),
    });
    let canonical = canonical_json(&normalized);
    let digest = Sha256::digest(canonical.as_bytes());
    format!("sha256:{digest:x}")
}

/// A stable fingerprint of per-Agent capability facts, excluding liveness.
///
/// The caller passes deterministic rows (agents and Tools sorted by id/name).
/// A change means at least one registration's manifest or contract facts
/// changed; an ordinary offline/reconnect does not alter these rows, so a
/// pagination cursor bound to this fingerprint stays valid across liveness
/// changes (`#4825`).
pub fn capability_revision(capabilities: &[McpAgentCapability]) -> String {
    let canonical = canonical_json(&serde_json::to_value(capabilities).unwrap_or(Value::Null));
    let digest = Sha256::digest(canonical.as_bytes());
    format!("sha256:{digest:x}")
}

/// Structurally normalize, strip annotation-only keywords, and sort object keys.
pub(crate) fn normalize_schema(schema: &Value) -> Value {
    crate::schema_normalize::normalize_for_compatibility(schema)
}

/// One deterministic JSON spelling (object keys sorted recursively).
pub(crate) fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_default());
                out.push(':');
                out.push_str(&canonical_json(map.get(key).unwrap_or(&Value::Null)));
            }
            out.push('}');
            out
        }
        Value::Array(items) => {
            let mut out = String::from("[");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item));
            }
            out.push(']');
            out
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_string()),
    }
}

/// The first routing-envelope field a resource-routed descriptor cannot carry.
///
/// The routing merge constructs/embeds these provider-neutral fields; an
/// output schema that closes `additionalProperties` without declaring them
/// would make the merge violate the Tool's own advertised contract.
pub(crate) fn missing_routing_envelope(
    schema: &Value,
    routing: McpToolRouting,
) -> Option<&'static str> {
    if routing == McpToolRouting::Agent {
        return None;
    }
    let properties = schema.get("properties").and_then(Value::as_object);
    let closed = schema.get("additionalProperties").and_then(Value::as_bool) == Some(false);
    let declares =
        |field: &str| properties.is_some_and(|properties| properties.get(field).is_some());
    if !declares("state") {
        return Some("state");
    }
    if !closed {
        return None;
    }
    let required: &[&'static str] = match routing {
        McpToolRouting::Agent => return None,
        McpToolRouting::ResourceSearch => &["candidates", "coverage"],
        McpToolRouting::ResourceList => &["items", "next_cursor", "has_more", "coverage"],
    };
    required.iter().copied().find(|field| !declares(field))
}

/// Whether a contributed Tool's argument schema can carry an owning Agent.
///
/// The Server and every standalone host route a contributed call by an
/// explicit `agent_id`; a Tool whose schema has no such field could be
/// advertised but never routed. A per-Agent Tool (#4767 default) additionally
/// requires it, because omitting it has no defined meaning; a resource-search
/// or resource-list Tool declares it optionally, and the routing host injects
/// one candidate Agent per call.
pub(crate) fn declares_agent_id(schema: &Value, required: bool) -> bool {
    let is_string_branch = |node: &Value| {
        node.as_object()
            .and_then(|property| property.get("type"))
            .is_some_and(|ty| match ty {
                Value::String(name) => name == "string",
                Value::Array(names) => names.iter().any(|name| name.as_str() == Some("string")),
                _ => false,
            })
    };
    let typed = schema
        .get("properties")
        .and_then(Value::as_object)
        .and_then(|properties| properties.get("agent_id"))
        .is_some_and(|property| {
            is_string_branch(property)
                || property
                    .get("anyOf")
                    .and_then(Value::as_array)
                    .is_some_and(|branches| branches.iter().any(is_string_branch))
        });
    if !typed {
        return false;
    }
    if !required {
        return true;
    }
    schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| required.iter().any(|field| field == "agent_id"))
}

/// Validate one contributed/approved descriptor structurally.
///
/// Envelope/ownership validity is separate from canonical compatibility: a
/// well-formed but changed target contract is retained as evidence, while a
/// malformed entry is isolated and never published or routed.
pub fn validate_descriptor(descriptor: &McpToolDescriptor) -> Result<(), String> {
    if descriptor.name.trim().is_empty() || descriptor.name.len() > 128 {
        return Err("Tool name is empty or longer than 128 bytes".to_string());
    }
    if descriptor.provider.trim().is_empty() || descriptor.provider.len() > 128 {
        return Err("provider identity is empty or longer than 128 bytes".to_string());
    }
    if !descriptor.input_schema.is_object() {
        return Err("inputSchema is not an object".to_string());
    }
    let output = descriptor
        .output_schema
        .as_object()
        .ok_or_else(|| "outputSchema is not an object".to_string())?;
    if crate::registry::output_schema_problem(output).is_some() {
        return Err("outputSchema is empty or a placeholder".to_string());
    }
    if !declares_agent_id(
        &descriptor.input_schema,
        descriptor.routing == McpToolRouting::Agent,
    ) {
        return Err("the input schema does not declare a routable `agent_id` string".to_string());
    }
    if let Some(field) = missing_routing_envelope(&descriptor.output_schema, descriptor.routing) {
        return Err(format!(
            "the output schema cannot carry the routing envelope field `{field}`"
        ));
    }
    Ok(())
}

/// Verify one instance against the bounded JSON Schema subset the canonical
/// contracts use.
pub fn validate_instance(schema: &Value, instance: &Value) -> Result<(), String> {
    validate_at(schema, schema, instance, 0)
}

const MAX_SCHEMA_DEPTH: usize = 64;

fn validate_at(root: &Value, schema: &Value, instance: &Value, depth: usize) -> Result<(), String> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err("schema nesting exceeds the verifier bound".to_string());
    }
    match schema {
        Value::Bool(true) => return Ok(()),
        Value::Bool(false) => return Err("the schema rejects every value".to_string()),
        Value::Object(_) => {}
        _ => return Err("a schema node is not an object or boolean".to_string()),
    }
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let resolved = resolve_ref(root, reference)?;
        return validate_at(root, resolved, instance, depth + 1);
    }
    if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
        for subschema in all {
            validate_at(root, subschema, instance, depth + 1)?;
        }
    }
    if let Some(any) = schema.get("anyOf").and_then(Value::as_array) {
        let mut last = None;
        if !any.iter().any(
            |subschema| match validate_at(root, subschema, instance, depth + 1) {
                Ok(()) => true,
                Err(error) => {
                    last = Some(error);
                    false
                }
            },
        ) {
            return Err(format!(
                "the value matches none of the allowed schemas: {}",
                last.unwrap_or_default()
            ));
        }
    }
    if let Some(one) = schema.get("oneOf").and_then(Value::as_array) {
        let matches = one
            .iter()
            .filter(|subschema| validate_at(root, subschema, instance, depth + 1).is_ok())
            .count();
        if matches != 1 {
            return Err(format!(
                "the value matches {matches} oneOf branches; exactly one is required"
            ));
        }
    }
    if let Some(enumerated) = schema.get("enum").and_then(Value::as_array) {
        if !enumerated.iter().any(|allowed| allowed == instance) {
            return Err("the value is not one of the declared enum values".to_string());
        }
    }
    if let Some(constant) = schema.get("const") {
        if constant != instance {
            return Err("the value does not equal the declared const".to_string());
        }
    }
    if let Some(types) = schema.get("type") {
        let allowed: Vec<&str> = match types {
            Value::String(name) => vec![name.as_str()],
            Value::Array(names) => names.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !allowed.is_empty() && !allowed.iter().any(|name| instance_has_type(instance, name)) {
            return Err(format!(
                "the value is not of the declared type ({})",
                allowed.join("|")
            ));
        }
    }
    if let Some(Value::Object(properties)) = schema.get("properties") {
        if let Value::Object(object) = instance {
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for field in required.iter().filter_map(Value::as_str) {
                    if !object.contains_key(field) {
                        return Err(format!("the required field `{field}` is missing"));
                    }
                }
            }
            for (key, value) in object {
                if let Some(subschema) = properties.get(key) {
                    validate_at(root, subschema, value, depth + 1)?;
                } else if schema.get("additionalProperties").and_then(Value::as_bool) == Some(false)
                {
                    return Err(format!("the field `{key}` is not declared"));
                }
            }
        }
    }
    if let Some(additional) = schema.get("additionalProperties") {
        if additional.is_object() {
            if let Value::Object(object) = instance {
                let declared = schema.get("properties").and_then(Value::as_object);
                for (key, value) in object {
                    if declared.is_some_and(|properties| properties.contains_key(key)) {
                        continue;
                    }
                    validate_at(root, additional, value, depth + 1)?;
                }
            }
        }
    }
    if let Value::Array(items) = instance {
        if let Some(subschema) = schema.get("items") {
            for item in items {
                validate_at(root, subschema, item, depth + 1)?;
            }
        }
        if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
            if (items.len() as u64) < min {
                return Err(format!("the array has fewer than {min} items"));
            }
        }
        if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
            if (items.len() as u64) > max {
                return Err(format!("the array has more than {max} items"));
            }
        }
    }
    if let Value::String(text) = instance {
        if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
            if (text.chars().count() as u64) < min {
                return Err(format!("the string is shorter than {min} characters"));
            }
        }
        if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
            if (text.chars().count() as u64) > max {
                return Err(format!("the string is longer than {max} characters"));
            }
        }
        if let Some(pattern) = schema.get("pattern").and_then(Value::as_str) {
            let compiled = regex::Regex::new(pattern)
                .map_err(|error| format!("invalid schema pattern `{pattern}`: {error}"))?;
            if !compiled.is_match(text) {
                return Err(format!("the string does not match pattern `{pattern}`"));
            }
        }
        if schema.get("format").and_then(Value::as_str) == Some("uuid")
            && uuid::Uuid::parse_str(text).is_err()
        {
            return Err("the string is not a valid UUID".to_string());
        }
    }
    if let Some(number) = instance.as_f64() {
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
            if number < min {
                return Err(format!("the number is below the minimum {min}"));
            }
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
            if number > max {
                return Err(format!("the number is above the maximum {max}"));
            }
        }
    }
    Ok(())
}

fn resolve_ref<'a>(root: &'a Value, reference: &str) -> Result<&'a Value, String> {
    let pointer = reference
        .strip_prefix('#')
        .ok_or_else(|| format!("only local schema references are supported: {reference}"))?;
    root.pointer(pointer)
        .ok_or_else(|| format!("the schema reference does not resolve: {reference}"))
}

fn instance_has_type(instance: &Value, name: &str) -> bool {
    match name {
        "object" => instance.is_object(),
        "array" => instance.is_array(),
        "string" => instance.is_string(),
        "integer" => instance.as_i64().is_some() || instance.as_u64().is_some(),
        "number" => instance.is_number(),
        "boolean" => instance.is_boolean(),
        "null" => instance.is_null(),
        _ => false,
    }
}

/// Build the single-source canonical catalog document covering all 64
/// advertised baseline and extension MCP tools plus retired tombstones (`#5819`).
pub fn build_canonical_catalog_document() -> Result<Value, String> {
    let baseline = crate::tools::baseline_handlers();
    let canonical = CanonicalOwnerCatalog::builtin().map_err(|e| e.to_string())?;
    let ledger = crate::lifecycle::ToolLifecycleLedger::builtin();

    let mut providers_by_owner: BTreeMap<String, Vec<McpToolDescriptor>> = BTreeMap::new();
    for entry in canonical.tools() {
        providers_by_owner
            .entry(entry.descriptor.provider.clone())
            .or_default()
            .push(entry.descriptor.clone());
    }
    let mut routed_tools: Vec<std::sync::Arc<dyn crate::tool::ToolHandler>> = baseline;
    for descriptors in providers_by_owner.into_values() {
        for descriptor in descriptors {
            routed_tools.push(crate::provider::McpToolContribution::routed(descriptor).handler);
        }
    }
    let registry = crate::registry::ToolRegistry::build(routed_tools).map_err(|e| e.to_string())?;
    let fingerprint = crate::catalog::catalog_fingerprint(&registry);

    let mut tool_rows = Vec::with_capacity(registry.len());
    for tool in registry.list() {
        let name = tool.name.to_string();
        let owner = canonical
            .tool(&name)
            .map_or_else(|| "baseline".to_string(), |c| c.descriptor.provider.clone());
        let routing = canonical
            .tool(&name)
            .map_or(McpToolRouting::Agent, |c| c.descriptor.routing);
        let lifecycle = ledger
            .entry(&name)
            .cloned()
            .ok_or_else(|| format!("tool `{name}` is missing from mcp-tool-lifecycle.v1.json"))?;
        let meta = crate::contract_metadata::metadata_for_tool(&name).ok_or_else(|| {
            format!("tool `{name}` is missing from contract_metadata::metadata_for_tool")
        })?;
        let input_schema = Value::Object((*tool.input_schema).clone());
        let output_schema = tool
            .output_schema
            .as_ref()
            .map(|s| Value::Object((**s).clone()))
            .unwrap_or(Value::Null);
        let annotations = tool
            .annotations
            .as_ref()
            .and_then(|a| serde_json::to_value(a).ok())
            .unwrap_or(Value::Null);
        tool_rows.push(serde_json::json!({
            "name": name,
            "owner": owner,
            "routing": routing,
            "lifecycle": lifecycle,
            "description": tool.description.unwrap_or_default(),
            "annotations": annotations,
            "prerequisites": meta.prerequisites,
            "examples": meta.examples,
            "inputSchema": input_schema,
            "outputSchema": output_schema,
        }));
    }

    let retired_tools: Vec<_> = ledger
        .entries()
        .filter(|entry| entry.status == crate::lifecycle::ToolLifecycleStatus::Retired)
        .cloned()
        .collect();

    Ok(serde_json::json!({
        "schema_version": 1,
        "workspace_version": env!("CARGO_PKG_VERSION"),
        "protocol_versions": crate::protocol::SUPPORTED_PROTOCOL_VERSIONS,
        "catalog_fingerprint": fingerprint,
        "tool_count": tool_rows.len(),
        "tools": tool_rows,
        "retired_tools": retired_tools,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn descriptor(name: &str) -> McpToolDescriptor {
        McpToolDescriptor {
            name: name.to_string(),
            provider: "claude-code".to_string(),
            description: "read a resource".to_string(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["agent_id"],
                "properties": {
                    "agent_id": { "type": "string" },
                    "conversation_id": { "type": "string" }
                }
            }),
            output_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["state"],
                "properties": {
                    "state": { "type": "string" },
                    "candidates": { "type": "array", "items": { "type": "object" } },
                    "coverage": { "type": "object" }
                }
            }),
            routing: McpToolRouting::ResourceSearch,
            deprecation: None,
        }
    }

    #[test]
    fn schema_comparison_ignores_key_order_and_annotations() {
        let mut left = descriptor("read");
        let mut right = descriptor("read");
        right.description = "a changed explanation".to_string();
        right.input_schema["properties"]["conversation_id"]["description"] =
            json!("changed annotation");
        // Reordering object keys in the right schema is immaterial.
        let mut reordered = right.input_schema.as_object().expect("object").clone();
        let properties = reordered.remove("properties").expect("properties");
        reordered.insert("properties".to_string(), properties);
        right.input_schema = Value::Object(reordered);
        assert!(is_compatible(&left, &right));
        assert_eq!(contract_fingerprint(&left), contract_fingerprint(&right));

        left.input_schema["properties"]["new_optional"] = json!({ "type": "string" });
        assert!(!is_compatible(&left, &right), "a new field is semantic");
        let mut changed = descriptor("read");
        changed.routing = McpToolRouting::Agent;
        assert!(
            !is_compatible(&descriptor("read"), &changed),
            "changed routing is incompatible"
        );
        let mut other_owner = descriptor("read");
        other_owner.provider = "other-extension".to_string();
        assert!(!is_compatible(&descriptor("read"), &other_owner));
    }

    #[test]
    fn a_changed_default_is_semantic() {
        let mut left = descriptor("read");
        left.input_schema["properties"]["limit"] = json!({ "type": "integer", "default": 20 });
        let mut right = left.clone();
        right.input_schema["properties"]["limit"] = json!({ "type": "integer", "default": 50 });
        assert!(!is_compatible(&left, &right));
        assert_ne!(contract_fingerprint(&left), contract_fingerprint(&right));
    }

    #[test]
    fn the_inventory_is_unique_owned_and_retirement_is_exclusive() {
        let document = OwnerContractsDocument {
            schema_version: OWNER_CONTRACTS_SCHEMA_VERSION,
            owners: vec![OwnerContractSet {
                owner_id: "claude-code".to_string(),
                retired_tools: vec!["nession_claude_get_transcript".to_string()],
                tools: vec![descriptor("nession_claude_get_conversation")],
            }],
        };
        let catalog = CanonicalOwnerCatalog::from_document(document).expect("catalog");
        assert!(catalog.is_retired("nession_claude_get_transcript"));
        assert!(catalog.tool("nession_claude_get_conversation").is_some());

        let duplicate = OwnerContractsDocument {
            schema_version: OWNER_CONTRACTS_SCHEMA_VERSION,
            owners: vec![
                OwnerContractSet {
                    owner_id: "claude-code".to_string(),
                    retired_tools: Vec::new(),
                    tools: vec![descriptor("read")],
                },
                OwnerContractSet {
                    owner_id: "other".to_string(),
                    retired_tools: Vec::new(),
                    tools: vec![{
                        let mut tool = descriptor("read");
                        tool.provider = "other".to_string();
                        tool
                    }],
                },
            ],
        };
        assert!(matches!(
            CanonicalOwnerCatalog::from_document(duplicate),
            Err(CanonicalError::Entry { .. })
        ));
    }

    #[test]
    fn the_bounded_verifier_accepts_a_typed_reply_and_rejects_a_drifted_one() {
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["state", "items"],
            "properties": {
                "state": { "enum": ["ready", "not_found"] },
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["agent_id"],
                        "properties": { "agent_id": { "type": "string" } }
                    }
                }
            },
            "$defs": {}
        });
        validate_instance(
            &schema,
            &json!({"state": "ready", "items": [{"agent_id": "a"}]}),
        )
        .expect("valid");
        assert!(validate_instance(&schema, &json!({"state": "ready", "items": [{}]})).is_err());
        assert!(
            validate_instance(&schema, &json!({"state": "ready", "items": [], "x": 1})).is_err()
        );
        assert!(validate_instance(&schema, &json!({"state": "other", "items": []})).is_err());
    }

    #[test]
    fn the_verifier_resolves_local_defs() {
        let schema = json!({
            "type": "object",
            "properties": {
                "item": { "$ref": "#/$defs/Item" }
            },
            "$defs": {
                "Item": {
                    "type": "object",
                    "required": ["id"],
                    "properties": { "id": { "type": "string" } }
                }
            }
        });
        validate_instance(&schema, &json!({"item": {"id": "x"}})).expect("valid");
        assert!(validate_instance(&schema, &json!({"item": {}})).is_err());
    }

    #[test]
    fn the_checked_in_inventory_validates() {
        let catalog = CanonicalOwnerCatalog::builtin().expect("embedded inventory");
        assert!(
            catalog.tools().next().is_some(),
            "the checked-in inventory must register at least the shipped capability owners"
        );
    }

    #[test]
    fn the_checked_in_canonical_catalog_matches_live_export_and_passes_connector_checks() {
        let checked_in: Value =
            serde_json::from_str(include_str!("../catalog/mcp-canonical-catalog.v1.json"))
                .expect("parse checked-in mcp-canonical-catalog.v1.json");
        let rendered = build_canonical_catalog_document().expect("build canonical catalog");
        assert_eq!(
            checked_in, rendered,
            "mcp-canonical-catalog.v1.json drifted from live SSOT exporter"
        );

        let tools = rendered["tools"].as_array().expect("tools array");
        assert_eq!(
            tools.len(),
            100,
            "expected 100 live tools (60 baseline + 40 extension)"
        );
        let retired = rendered["retired_tools"]
            .as_array()
            .expect("retired_tools array");
        assert_eq!(retired.len(), 11, "expected 11 retired tombstones");

        for tool in tools {
            let name = tool["name"].as_str().expect("tool name");
            let input_schema = &tool["inputSchema"];
            let output_schema = &tool["outputSchema"];

            let input_issues =
                crate::schema_normalize::validate_connector_input_schema(name, input_schema);
            assert!(
                input_issues.is_empty(),
                "{name} inputSchema failed connector validation: {input_issues:?}"
            );
            let input_doc_issues =
                crate::schema_normalize::validate_documented_schema(name, "input", input_schema);
            assert!(
                input_doc_issues.is_empty(),
                "{name} inputSchema has undocumented fields: {input_doc_issues:?}"
            );
            let output_doc_issues =
                crate::schema_normalize::validate_documented_schema(name, "output", output_schema);
            assert!(
                output_doc_issues.is_empty(),
                "{name} outputSchema has undocumented fields: {output_doc_issues:?}"
            );

            let examples = tool["examples"].as_array().expect("examples array");
            assert!(
                !examples.is_empty(),
                "{name} must have at least one example"
            );
            for ex in examples {
                let label = ex["label"].as_str().unwrap_or("?");
                validate_instance(input_schema, &ex["arguments"]).unwrap_or_else(|error| {
                    panic!("{name} example `{label}` failed schema validation: {error}")
                });
            }
        }
    }
}
