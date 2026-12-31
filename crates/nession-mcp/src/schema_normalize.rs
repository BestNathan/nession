//! Canonical JSON Schema normalization and strict connector compatibility validation (`#5819`).
//!
//! One owner transforms `schemars`-generated Draft 2020-12 schemas into a
//! connector-safe subset accepted uniformly by ChatGPT/OpenAI, Claude, Gemini,
//! Draft 7, and Draft 2020-12 validators:
//!
//! * expands all local `$ref` / `$defs` references inline (removing `$defs`);
//! * collapses string-`const` `oneOf`/`anyOf` unions into `type: "string"` + `enum`;
//! * replaces remaining `const` with single-value `enum`;
//! * converts tagged object `oneOf` into `anyOf` and flattens nested `anyOf`;
//! * normalizes nullable types (`["T", "null"]`) into `anyOf: [{ type: "T", ... }, { type: "null" }]`;
//! * strips non-standard Rust numeric `format` values (`uint64`, `int32`, ...);
//! * enforces explicit `properties`, `required`, and `additionalProperties: false`
//!   on every input object node (root, nested, array item, union branch).

use serde_json::{json, Map, Value};

const MAX_NORMALIZE_DEPTH: usize = 64;

/// Non-standard numeric `format` values emitted by `schemars` for Rust primitives.
const RUST_NUMERIC_FORMATS: &[&str] = &[
    "uint", "uint8", "uint16", "uint32", "uint64", "uint128", "usize", "int", "int8", "int16",
    "int32", "int64", "int128", "isize", "float", "double",
];

/// Annotation-only keywords that stay on an outer nullable wrapper instead of
/// moving inside the non-null `anyOf` branch.
const OUTER_ANNOTATION_KEYS: &[&str] = &[
    "description",
    "title",
    "$comment",
    "default",
    "examples",
    "deprecated",
];

/// Annotation-only keywords ignored during `#4825` semantic compatibility checks.
pub(crate) const ANNOTATION_KEYS: &[&str] =
    &["description", "title", "$schema", "$comment", "examples"];

/// Discriminator property names synthesized by `#[serde(tag = "...")]`.
const DISCRIMINATOR_KEYS: &[&str] = &["kind", "mode", "type", "target_kind", "state", "outcome"];

/// Type-specific validation keywords moved into the non-null branch when
/// rewriting `"type": ["T", "null"]` to `anyOf`.
const TYPE_VALIDATION_KEYS: &[&str] = &[
    "minLength",
    "maxLength",
    "pattern",
    "format",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "enum",
    "items",
    "minItems",
    "maxItems",
    "uniqueItems",
    "properties",
    "required",
    "additionalProperties",
];

/// Normalize an MCP Tool `inputSchema` for strict connector compatibility.
pub fn normalize_input_schema(schema: Map<String, Value>) -> Map<String, Value> {
    normalize_root(schema, true)
}

/// Normalize an MCP Tool `outputSchema` for strict connector compatibility.
pub fn normalize_output_schema(schema: Map<String, Value>) -> Map<String, Value> {
    normalize_root(schema, false)
}

/// Normalize any schema value for semantic compatibility comparison (`#4825`).
///
/// Applies the exact same structural normalization as [`normalize_output_schema`]
/// (expanding `$ref`/`$defs`, collapsing `oneOf`+`const`, flattening `anyOf`,
/// normalizing nullables, stripping Rust numeric formats) and strips
/// annotation-only keys so equivalent raw and normalized schemas compare equal.
pub fn normalize_for_compatibility(schema: &Value) -> Value {
    let normalized = match schema {
        Value::Object(map) => Value::Object(normalize_root(map.clone(), false)),
        other => other.clone(),
    };
    strip_annotations(&normalized)
}

/// Compare two normalized input schemas under `#4825` compatibility rules with
/// additive input-string tightening support (`#5819`).
///
/// All structural and semantic keywords (`type`, `properties`, `required`,
/// `additionalProperties`, `default`, `enum`, `anyOf`, `items`, numeric bounds,
/// array bounds) must match strictly. The canonical `public` input schema may
/// add `minLength: 1`, `pattern`, or `format` onto a string property that an
/// older release target omitted, without forcing a breaking incompatibility on
/// unchanged tools.
pub(crate) fn input_schemas_compatible(public: &Value, target: &Value) -> bool {
    if public == target {
        return true;
    }
    match (public, target) {
        (Value::Object(pub_map), Value::Object(tgt_map)) => {
            if is_string_constraint_object(pub_map) && is_string_constraint_object(tgt_map) {
                for (key, tgt_val) in tgt_map {
                    let Some(pub_val) = pub_map.get(key) else {
                        return false;
                    };
                    if pub_val != tgt_val {
                        return false;
                    }
                }
                for key in pub_map.keys() {
                    if tgt_map.contains_key(key) {
                        continue;
                    }
                    let allowed_addition = match key.as_str() {
                        "minLength" => pub_map.get("minLength").and_then(Value::as_u64) == Some(1),
                        "pattern" | "format" => true,
                        _ => false,
                    };
                    if !allowed_addition {
                        return false;
                    }
                }
                return true;
            }
            if pub_map.len() != tgt_map.len() {
                return false;
            }
            pub_map.iter().all(|(key, pub_val)| {
                tgt_map
                    .get(key)
                    .is_some_and(|tgt_val| input_schemas_compatible(pub_val, tgt_val))
            })
        }
        (Value::Array(pub_items), Value::Array(tgt_items)) => {
            pub_items.len() == tgt_items.len()
                && pub_items
                    .iter()
                    .zip(tgt_items.iter())
                    .all(|(p, t)| input_schemas_compatible(p, t))
        }
        _ => false,
    }
}

fn is_string_constraint_object(map: &Map<String, Value>) -> bool {
    map.get("type").and_then(Value::as_str) == Some("string")
}

fn strip_annotations(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, val) in map {
                if ANNOTATION_KEYS.contains(&key.as_str()) {
                    continue;
                }
                out.insert(key.clone(), strip_annotations(val));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(strip_annotations).collect()),
        other => other.clone(),
    }
}

fn normalize_root(mut schema: Map<String, Value>, is_input: bool) -> Map<String, Value> {
    let defs = schema
        .remove("$defs")
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    schema.remove("$schema");
    schema.remove("title");

    let mut stack = Vec::new();
    let normalized = normalize_node(&defs, Value::Object(schema), is_input, &mut stack, 0);
    match normalized {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn normalize_node(
    defs: &Map<String, Value>,
    node: Value,
    is_input: bool,
    stack: &mut Vec<String>,
    depth: usize,
) -> Value {
    if depth > MAX_NORMALIZE_DEPTH {
        return node;
    }
    let Value::Object(mut map) = node else {
        return node;
    };

    // Strip nested document keys that carry no validation meaning.
    map.remove("$schema");

    // Step 1: Inline local `$ref` (`#/$defs/<Name>`).
    if let Some(reference) = map.get("$ref").and_then(Value::as_str).map(str::to_owned) {
        if let Some(def_name) = extract_def_name(&reference) {
            if !stack.contains(&def_name) {
                if let Some(target) = defs.get(&def_name) {
                    map.remove("$ref");
                    let siblings = map;
                    stack.push(def_name);
                    let resolved = normalize_node(defs, target.clone(), is_input, stack, depth + 1);
                    stack.pop();
                    if let Value::Object(mut resolved_map) = resolved {
                        for (key, value) in siblings {
                            resolved_map.insert(key, value);
                        }
                        map = resolved_map;
                    } else {
                        return resolved;
                    }
                }
            }
        }
    }

    // Step 2: Strip non-standard Rust numeric `format` values.
    if let Some(fmt) = map.get("format").and_then(Value::as_str) {
        if RUST_NUMERIC_FORMATS.contains(&fmt) {
            map.remove("format");
        }
    }

    // Step 3: Collapse string-const `oneOf`/`anyOf` into `type: "string"` + `enum`.
    for union_key in ["oneOf", "anyOf"] {
        if let Some(Value::Array(branches)) = map.get(union_key) {
            if let Some((enum_values, variant_docs)) = try_collapse_string_const_union(branches) {
                map.remove(union_key);
                map.insert("type".to_string(), Value::String("string".to_string()));
                map.insert("enum".to_string(), Value::Array(enum_values));
                merge_variant_docs(&mut map, &variant_docs);
            }
        }
    }

    // Step 4: Replace remaining `const` with single-value `enum`.
    if let Some(constant) = map.remove("const") {
        if !map.contains_key("type") {
            if let Some(inferred) = infer_json_type(&constant) {
                map.insert("type".to_string(), Value::String(inferred.to_string()));
            }
        }
        map.entry("enum".to_string())
            .or_insert_with(|| Value::Array(vec![constant]));
    }

    // Step 5: Convert remaining `oneOf` to `anyOf`.
    if let Some(Value::Array(one_of_branches)) = map.remove("oneOf") {
        match map.get_mut("anyOf") {
            Some(Value::Array(existing)) => existing.extend(one_of_branches),
            _ => {
                map.insert("anyOf".to_string(), Value::Array(one_of_branches));
            }
        }
    }

    // Step 6: Recursively normalize `properties`, `items`, `additionalProperties`.
    if let Some(Value::Object(properties)) = map.remove("properties") {
        let mut normalized_props = Map::new();
        for (prop_name, prop_schema) in properties {
            let mut prop = normalize_node(defs, prop_schema, is_input, stack, depth + 1);
            if DISCRIMINATOR_KEYS.contains(&prop_name.as_str()) {
                synthesize_discriminator_description(&mut prop);
            }
            normalized_props.insert(prop_name, prop);
        }
        map.insert("properties".to_string(), Value::Object(normalized_props));
    }
    if let Some(items) = map.remove("items") {
        let normalized_items = match items {
            Value::Array(list) => Value::Array(
                list.into_iter()
                    .map(|item| normalize_node(defs, item, is_input, stack, depth + 1))
                    .collect(),
            ),
            other => normalize_node(defs, other, is_input, stack, depth + 1),
        };
        map.insert("items".to_string(), normalized_items);
    }
    if let Some(Value::Object(additional)) = map.get("additionalProperties").cloned() {
        let normalized_additional =
            normalize_node(defs, Value::Object(additional), is_input, stack, depth + 1);
        map.insert("additionalProperties".to_string(), normalized_additional);
    }

    // Step 7: Normalize array-typed `type` (e.g. `["string", "null"]` -> `anyOf`).
    if let Some(Value::Array(types)) = map.get("type").cloned() {
        let type_names: Vec<String> = types
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let has_null = type_names.iter().any(|t| t == "null");
        let non_null: Vec<String> = type_names.into_iter().filter(|t| t != "null").collect();
        if !non_null.is_empty() && (has_null || non_null.len() > 1) {
            map.remove("type");
            let mut validation = Map::new();
            for key in TYPE_VALIDATION_KEYS {
                if let Some(value) = map.remove(*key) {
                    validation.insert((*key).to_string(), value);
                }
            }
            let mut branches = Vec::new();
            for ty in non_null {
                let mut branch = Map::new();
                branch.insert("type".to_string(), Value::String(ty));
                for (key, value) in &validation {
                    branch.insert(key.clone(), value.clone());
                }
                branches.push(Value::Object(branch));
            }
            if has_null {
                branches.push(json!({ "type": "null" }));
            }
            match map.get_mut("anyOf") {
                Some(Value::Array(existing)) => existing.extend(branches),
                _ => {
                    map.insert("anyOf".to_string(), Value::Array(branches));
                }
            }
        }
    }

    // Step 8: Normalize, flatten, and deduplicate `anyOf`.
    if let Some(Value::Array(raw_branches)) = map.remove("anyOf") {
        let mut flat = Vec::new();
        let mut saw_null = false;
        for raw_branch in raw_branches {
            let branch = normalize_node(defs, raw_branch, is_input, stack, depth + 1);
            if is_null_schema(&branch) {
                saw_null = true;
                continue;
            }
            if let Some(inner_branches) = take_pure_any_of(&branch) {
                for inner in inner_branches {
                    if is_null_schema(&inner) {
                        saw_null = true;
                    } else {
                        flat.push(inner);
                    }
                }
                continue;
            }
            flat.push(branch);
        }
        if saw_null {
            flat.push(json!({ "type": "null" }));
        }
        if flat.len() == 1 {
            if let Some(Value::Object(only)) = flat.into_iter().next() {
                for (key, value) in only {
                    if key == "description" && map.contains_key("description") {
                        continue;
                    }
                    map.insert(key, value);
                }
            }
        } else if !flat.is_empty() {
            // If outer wrapper lacks a description and there is a single non-null branch with one,
            // hoist it so connectors always see the field description on the property node.
            if !map.contains_key("description") {
                let non_null_count = flat.iter().filter(|b| !is_null_schema(b)).count();
                if non_null_count == 1 {
                    if let Some(desc) = flat
                        .iter()
                        .find(|b| !is_null_schema(b))
                        .and_then(|b| b.get("description"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                    {
                        map.insert("description".to_string(), Value::String(desc));
                    }
                }
            }
            map.insert("anyOf".to_string(), Value::Array(flat));
        }
    }

    // Step 9: Strict object completeness.
    let is_object =
        map.get("type").and_then(Value::as_str) == Some("object") || map.contains_key("properties");
    if is_object {
        map.entry("type".to_string())
            .or_insert_with(|| Value::String("object".to_string()));
        map.entry("properties".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        map.entry("required".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if is_input {
            map.entry("additionalProperties".to_string())
                .or_insert(Value::Bool(false));
        }
    }

    Value::Object(map)
}

fn extract_def_name(reference: &str) -> Option<String> {
    let raw = reference.strip_prefix("#/$defs/")?;
    Some(raw.replace("~1", "/").replace("~0", "~"))
}

fn infer_json_type(value: &Value) -> Option<&'static str> {
    match value {
        Value::String(_) => Some("string"),
        Value::Bool(_) => Some("boolean"),
        Value::Null => Some("null"),
        Value::Number(n) if n.is_i64() || n.is_u64() => Some("integer"),
        Value::Number(_) => Some("number"),
        Value::Array(_) => Some("array"),
        Value::Object(_) => Some("object"),
    }
}

fn is_null_schema(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.get("type").and_then(Value::as_str) == Some("null"))
}

fn take_pure_any_of(value: &Value) -> Option<Vec<Value>> {
    let map = value.as_object()?;
    let branches = map.get("anyOf")?.as_array()?;
    let only_annotations_and_any_of = map
        .keys()
        .all(|key| key == "anyOf" || OUTER_ANNOTATION_KEYS.contains(&key.as_str()));
    only_annotations_and_any_of.then(|| branches.clone())
}

fn try_collapse_string_const_union(branches: &[Value]) -> Option<(Vec<Value>, Vec<String>)> {
    if branches.is_empty() {
        return None;
    }
    let mut values = Vec::with_capacity(branches.len());
    let mut docs = Vec::new();
    for branch in branches {
        let obj = branch.as_object()?;
        let Value::String(text) = obj.get("const")? else {
            return None;
        };
        if let Some(ty) = obj.get("type").and_then(Value::as_str) {
            if ty != "string" {
                return None;
            }
        }
        values.push(Value::String(text.clone()));
        if let Some(desc) = obj
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            docs.push(format!("`{text}`: {desc}"));
        }
    }
    Some((values, docs))
}

fn merge_variant_docs(map: &mut Map<String, Value>, variant_docs: &[String]) {
    if variant_docs.is_empty() {
        return;
    }
    let joined = variant_docs.join(" ");
    match map.get("description").and_then(Value::as_str) {
        None => {
            map.insert("description".to_string(), Value::String(joined));
        }
        Some(existing) if existing.trim().is_empty() => {
            map.insert("description".to_string(), Value::String(joined));
        }
        Some(existing) => {
            let missing = variant_docs
                .iter()
                .any(|entry| !existing.contains(entry.as_str()));
            if missing && !existing.contains("Allowed values:") {
                let updated = format!("{} Allowed values: {}", existing.trim_end(), joined);
                map.insert("description".to_string(), Value::String(updated));
            }
        }
    }
}

fn synthesize_discriminator_description(prop: &mut Value) {
    let Some(map) = prop.as_object_mut() else {
        return;
    };
    let has_desc = map
        .get("description")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if has_desc {
        return;
    }
    let Some(values) = map.get("enum").and_then(Value::as_array) else {
        return;
    };
    if values.len() == 1 {
        if let Some(tag) = values.first().and_then(Value::as_str) {
            map.insert(
                "description".to_string(),
                Value::String(format!("Discriminator tag; must be `{tag}`.")),
            );
        }
    }
}

/// Validate a normalized `inputSchema` against strict connector profiles
/// (OpenAI/ChatGPT, Claude, Gemini, JSON Schema Draft 7 / 2020-12).
///
/// Returns an empty list when compliant, or human-readable violation strings.
pub fn validate_connector_input_schema(tool_name: &str, schema: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    let Some(root) = schema.as_object() else {
        errors.push(format!("{tool_name}: inputSchema must be a JSON object"));
        return errors;
    };
    if root.get("type").and_then(Value::as_str) != Some("object") {
        errors.push(format!(
            "{tool_name}: root inputSchema must have type=\"object\""
        ));
    }
    if root.contains_key("$defs") {
        errors.push(format!("{tool_name}: inputSchema must not contain $defs"));
    }
    validate_connector_node(tool_name, schema, "", false, &mut errors);
    errors.extend(validate_documented_schema(tool_name, "inputSchema", schema));
    errors
}

fn validate_connector_node(
    tool_name: &str,
    node: &Value,
    path: &str,
    inside_any_of: bool,
    errors: &mut Vec<String>,
) {
    let Some(map) = node.as_object() else {
        return;
    };
    let loc = if path.is_empty() { "<root>" } else { path };

    if map.contains_key("$ref") {
        errors.push(format!("{tool_name}:{loc}: unexpanded $ref"));
    }
    if map.contains_key("$defs") {
        errors.push(format!("{tool_name}:{loc}: forbidden $defs"));
    }
    if map.contains_key("const") {
        errors.push(format!(
            "{tool_name}:{loc}: forbidden const keyword (use single-value enum)"
        ));
    }
    if map.contains_key("oneOf") {
        errors.push(format!(
            "{tool_name}:{loc}: forbidden oneOf keyword (use enum or anyOf)"
        ));
    }
    if let Some(ty) = map.get("type") {
        if ty.is_array() {
            errors.push(format!(
                "{tool_name}:{loc}: array-typed `type` is forbidden (use anyOf with null)"
            ));
        }
    }
    if let Some(fmt) = map.get("format").and_then(Value::as_str) {
        if RUST_NUMERIC_FORMATS.contains(&fmt) {
            errors.push(format!(
                "{tool_name}:{loc}: non-standard numeric format `{fmt}`"
            ));
        }
    }
    if map.get("type").and_then(Value::as_str) == Some("object") {
        if map.get("additionalProperties").and_then(Value::as_bool) != Some(false) {
            errors.push(format!(
                "{tool_name}:{loc}: object input node must declare additionalProperties: false"
            ));
        }
        let props = map.get("properties").and_then(Value::as_object);
        if props.is_none() {
            errors.push(format!(
                "{tool_name}:{loc}: object input node must declare properties object"
            ));
        }
        match map.get("required").and_then(Value::as_array) {
            None => errors.push(format!(
                "{tool_name}:{loc}: object input node must declare required array"
            )),
            Some(required) => {
                for entry in required {
                    if let Some(name) = entry.as_str() {
                        if props.is_some_and(|p| !p.contains_key(name)) {
                            errors.push(format!(
                                "{tool_name}:{loc}: required field `{name}` is missing from properties"
                            ));
                        }
                    }
                }
            }
        }
    }
    if let Some(Value::Object(properties)) = map.get("properties") {
        for (prop_name, prop_schema) in properties {
            let next = if path.is_empty() {
                prop_name.clone()
            } else {
                format!("{path}.{prop_name}")
            };
            if prop_name == "agent_id" && !agent_id_has_min_length(prop_schema) {
                errors.push(format!(
                    "{tool_name}:{next}: `agent_id` must declare minLength >= 1"
                ));
            }
            validate_connector_node(tool_name, prop_schema, &next, false, errors);
        }
    }
    if let Some(items) = map.get("items") {
        let next = format!("{path}[]");
        validate_connector_node(tool_name, items, &next, false, errors);
    }
    if let Some(Value::Array(branches)) = map.get("anyOf") {
        if inside_any_of {
            errors.push(format!(
                "{tool_name}:{loc}: nested anyOf inside anyOf is forbidden"
            ));
        }
        for (index, branch) in branches.iter().enumerate() {
            let next = format!("{loc}|anyOf[{index}]");
            validate_connector_node(tool_name, branch, &next, true, errors);
        }
    }
}

fn agent_id_has_min_length(schema: &Value) -> bool {
    let Some(map) = schema.as_object() else {
        return false;
    };
    if map.get("type").and_then(Value::as_str) == Some("string") {
        return map.get("minLength").and_then(Value::as_u64).unwrap_or(0) >= 1;
    }
    if let Some(Value::Array(branches)) = map.get("anyOf") {
        return branches.iter().any(|branch| {
            branch
                .as_object()
                .is_some_and(|b| b.get("type").and_then(Value::as_str) == Some("string"))
                && branch.get("minLength").and_then(Value::as_u64).unwrap_or(0) >= 1
        });
    }
    false
}

/// Validate that every property in an input or output schema has a non-empty
/// `description`, recursively across nested objects, array items, and unions.
pub fn validate_documented_schema(tool_name: &str, role: &str, schema: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    if let Some(map) = schema.as_object() {
        if map.contains_key("$defs") {
            errors.push(format!("{tool_name} ({role}): contains unexpanded $defs"));
        }
    }
    check_documented_node(tool_name, role, schema, "", &mut errors);
    errors
}

fn check_documented_node(
    tool_name: &str,
    role: &str,
    node: &Value,
    path: &str,
    errors: &mut Vec<String>,
) {
    let Some(map) = node.as_object() else {
        return;
    };
    if map.contains_key("$ref") {
        let loc = if path.is_empty() { "<root>" } else { path };
        errors.push(format!(
            "{tool_name} ({role}):{loc}: contains unexpanded $ref"
        ));
    }
    if let Some(Value::Object(properties)) = map.get("properties") {
        for (prop_name, prop_schema) in properties {
            let next = if path.is_empty() {
                prop_name.clone()
            } else {
                format!("{path}.{prop_name}")
            };
            let description = prop_schema
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if description.is_empty() {
                errors.push(format!(
                    "{tool_name} ({role}): property `{next}` is missing description"
                ));
            }
            check_documented_node(tool_name, role, prop_schema, &next, errors);
        }
    }
    if let Some(items) = map.get("items") {
        check_documented_node(tool_name, role, items, &format!("{path}[]"), errors);
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(branches)) = map.get(key) {
            for branch in branches {
                check_documented_node(tool_name, role, branch, path, errors);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_defs_refs_const_oneof_nested_anyof_and_nullables() {
        let raw = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Root",
            "type": "object",
            "properties": {
                "agent_id": { "type": "string", "minLength": 1, "description": "Target Agent." },
                "scope": { "$ref": "#/$defs/Scope", "description": "Scope selector." },
                "target": {
                    "description": "Optional target.",
                    "anyOf": [
                        { "$ref": "#/$defs/Target" },
                        { "type": "null" }
                    ]
                },
                "limit": {
                    "description": "Optional limit.",
                    "type": ["integer", "null"],
                    "format": "uint32",
                    "minimum": 1
                },
                "mode": { "$ref": "#/$defs/Mode" }
            },
            "required": ["agent_id", "scope", "mode"],
            "$defs": {
                "Scope": {
                    "oneOf": [
                        {
                            "type": "object",
                            "properties": {
                                "kind": { "type": "string", "const": "project" },
                                "project_id": { "type": "string", "description": "Project id." }
                            },
                            "required": ["kind", "project_id"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "kind": { "type": "string", "const": "standalone" },
                                "reason": { "type": "string", "description": "Standalone reason." }
                            },
                            "required": ["kind", "reason"],
                            "additionalProperties": false
                        }
                    ]
                },
                "Target": {
                    "anyOf": [
                        {
                            "type": "object",
                            "properties": {
                                "kind": { "type": "string", "const": "existing" },
                                "working_dir": { "type": "string", "description": "Working dir." }
                            },
                            "required": ["kind", "working_dir"]
                        },
                        {
                            "type": "object",
                            "properties": {
                                "kind": { "type": "string", "const": "managed" },
                                "base_digest": { "type": "string", "description": "Base digest." }
                            },
                            "required": ["kind", "base_digest"]
                        }
                    ]
                },
                "Mode": {
                    "description": "Run mode.",
                    "oneOf": [
                        { "type": "string", "const": "fast", "description": "Fast path." },
                        { "type": "string", "const": "safe", "description": "Safe path." }
                    ]
                }
            }
        });

        let normalized = Value::Object(normalize_input_schema(
            raw.as_object().cloned().unwrap_or_default(),
        ));
        let errors = validate_connector_input_schema("fixture_tool", &normalized);
        assert!(errors.is_empty(), "unexpected violations: {errors:?}");
        assert_eq!(normalized["properties"]["mode"]["type"], "string");
        assert_eq!(
            normalized["properties"]["mode"]["enum"],
            json!(["fast", "safe"])
        );
        assert_eq!(
            normalized["properties"]["limit"]["anyOf"],
            json!([
                { "type": "integer", "minimum": 1 },
                { "type": "null" }
            ])
        );
        assert_eq!(
            normalized["properties"]["target"]["anyOf"]
                .as_array()
                .map(Vec::len),
            Some(3),
            "nested anyOf must be flattened to [existing, managed, null]"
        );
    }

    #[test]
    fn input_schemas_compatible_allows_additive_string_tightening_only() {
        let older = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["agent_id"],
            "properties": {
                "agent_id": { "type": "string" }
            }
        });
        let tightened = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["agent_id"],
            "properties": {
                "agent_id": { "type": "string", "minLength": 1, "pattern": "^agent-" }
            }
        });
        assert!(input_schemas_compatible(&tightened, &older));
        assert!(!input_schemas_compatible(&older, &tightened));

        let extra_field = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["agent_id"],
            "properties": {
                "agent_id": { "type": "string", "minLength": 1 },
                "extra": { "type": "string" }
            }
        });
        assert!(!input_schemas_compatible(&extra_field, &older));
    }
}
