//! `nession_memory_search` — cross-node offline SQLite FTS5 search over
//! active curated Memory records (`#5894`).

use async_trait::async_trait;
use nession_protocol::contracts::memory::v1::{
    MemoryRecordKind, MemoryRecordScope, MemoryRecordStatus, ServerMemoryAgentCoverageDto,
    ServerMemorySearchHitDto, ServerMemorySearchPayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::memory_schema::{
    connector_safe_memory_schema, map_memory_server_error, set_schema_examples,
};

/// The Tool definition.
pub struct NessionMemorySearch;

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Full-text search query (supports English and Chinese/CJK). Empty returns filtered active records.
    #[serde(default)]
    text: String,
    /// Optional explicit Agent id; omit to fan out across up to 32 registered Agents.
    #[serde(default)]
    agent_id: Option<String>,
    /// Optional Project id filter (`project-<uuid>`). When set, enforces that Project's opt-in Memory policy.
    #[serde(default)]
    project_id: Option<String>,
    /// Optional curated record kind filters.
    #[serde(default)]
    kinds: Vec<MemoryRecordKind>,
    /// Optional authority scope filters.
    #[serde(default)]
    scopes: Vec<MemoryRecordScope>,
    /// Optional lifecycle status filters (defaults strictly to `active`; retracted records are always excluded).
    #[serde(default)]
    statuses: Vec<MemoryRecordStatus>,
    /// Optional RFC 3339 lower bound on `updated_at`.
    #[serde(default)]
    updated_after: Option<String>,
    /// Optional RFC 3339 upper bound on `updated_at`.
    #[serde(default)]
    updated_before: Option<String>,
    /// Maximum hits to return (`1..=100`; defaults to `20`).
    #[serde(default)]
    limit: Option<u32>,
    /// Rebuild local offline FTS5 index from `< 350 KiB` curated `main` files before searching.
    #[serde(default)]
    rebuild_index: bool,
}

/// The success reply of `nession_memory_search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemorySearchOutput {
    /// Ranked active curated Memory hits attributed by `agent_id`.
    pub hits: Vec<ServerMemorySearchHitDto>,
    /// Per-Agent search coverage rows (`searched`, `unavailable`, `disabled`, `unsupported`, `error`).
    pub coverage: Vec<ServerMemoryAgentCoverageDto>,
    /// True only when every candidate Agent returned a complete search answer.
    pub complete: bool,
}

#[async_trait]
impl ToolHandler for NessionMemorySearch {
    fn name(&self) -> &'static str {
        "nession_memory_search"
    }

    fn description(&self) -> &'static str {
        "Search active curated Memory records across Agent nodes via offline SQLite FTS5 \
         (read-only, supports Chinese and English). Retracted records are immediately excluded \
         from search results. Never automatically fetches cold `>7d` raw transcript archives; \
         use `nession_memory_retrieve` with an explicit `cold_fetch` trigger for drill-down."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_memory_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                { "text": "SQLite WAL", "limit": 10 },
                { "text": "中文决策", "agent_id": "agent-1", "kinds": ["technical_decision"] }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_memory_schema::<MemorySearchOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        let reply = context
            .cluster
            .memory_search(ServerMemorySearchPayload {
                agent_id: arguments.agent_id,
                project_id: arguments.project_id,
                text: arguments.text,
                kinds: arguments.kinds,
                scopes: arguments.scopes,
                statuses: arguments.statuses,
                updated_after: arguments.updated_after,
                updated_before: arguments.updated_before,
                limit: arguments.limit,
                rebuild_index: arguments.rebuild_index,
            })
            .await?;
        if !reply.success {
            return Err(map_memory_server_error(
                reply.error_kind.as_deref(),
                reply.error,
                "failed to search Memory",
            ));
        }
        reply_value(&MemorySearchOutput {
            hits: reply.hits,
            coverage: reply.coverage,
            complete: reply.complete,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::project_schema::assert_connector_safe_schema;
    use crate::tools::test_support::{arguments, context, Recorded, Recording};
    use std::sync::Arc;

    #[test]
    fn schemas_conform_to_connector_safe_contract() {
        let input = NessionMemorySearch.input_schema();
        let output = NessionMemorySearch.output_schema();
        assert_connector_safe_schema("nession_memory_search", "inputSchema", &input);
        assert_connector_safe_schema("nession_memory_search", "outputSchema", &output);
        for ex in input["examples"].as_array().unwrap() {
            parse_arguments::<Arguments>(arguments(ex.clone())).expect("valid example");
        }
    }

    #[tokio::test]
    async fn searches_curated_memory() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionMemorySearch
            .call(
                &context(&recorder),
                arguments(json!({ "text": "SQLite WAL", "agent_id": "agent-1" })),
            )
            .await
            .expect("search");
        assert!(reply["complete"].as_bool().unwrap());
        assert_eq!(
            recorder.calls(),
            vec![Recorded::MemorySearch(
                Some("agent-1".into()),
                "SQLite WAL".into()
            )]
        );
    }
}
