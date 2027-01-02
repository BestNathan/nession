//! `nession_memory_retrieve` — tiered Memory retrieval (`<=7d` hot + active
//! curated default) and explicit on-demand cold archive drill-down (`#5894`).

use async_trait::async_trait;
use nession_protocol::contracts::memory::v1::{
    MemoryColdFetchResultDto, MemoryRecordKind, MemoryRecordScope, MemoryRetrievalCoverageDto,
    ServerMemoryAgentCoverageDto, ServerMemoryColdArchivePointerDto, ServerMemoryCuratedRecordDto,
    ServerMemoryHotConversationDto, ServerMemoryRetrievePayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::memory_schema::{
    connector_safe_memory_schema, map_memory_server_error, set_schema_examples, ColdFetchArg,
};

/// The Tool definition.
pub struct NessionMemoryRetrieve;

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Optional explicit Agent id; omit to fan out across up to 32 registered Agents.
    #[serde(default)]
    agent_id: Option<String>,
    /// Optional Project id (`project-<uuid>`). When set, enforces that Project's opt-in Memory policy.
    #[serde(default)]
    project_id: Option<String>,
    /// Optional FTS5 query text to filter active curated records.
    #[serde(default)]
    query_text: Option<String>,
    /// Optional curated record kind filters.
    #[serde(default)]
    kinds: Vec<MemoryRecordKind>,
    /// Optional authority scope filters.
    #[serde(default)]
    scopes: Vec<MemoryRecordScope>,
    /// Optional provider id filter for hot-window conversation slices.
    #[serde(default)]
    provider_id: Option<String>,
    /// Optional storage scope id filter for hot-window conversation slices.
    #[serde(default)]
    storage_scope_id: Option<String>,
    /// Optional conversation id filter for hot-window conversation slices.
    #[serde(default)]
    conversation_id: Option<String>,
    /// Hot-window horizon in days (`0..=7`; defaults to `7`). Cold `>7d` segments require `cold_fetch`.
    #[serde(default)]
    hot_window_days: Option<i64>,
    /// Byte cap for hot/cold relayed transcript slices (`0..=262144`; defaults to `262144`).
    #[serde(default)]
    max_hot_bytes: Option<u64>,
    /// Estimated token cap for hot-window conversation slices (`0..=64000`).
    #[serde(default)]
    max_hot_tokens: Option<u64>,
    /// Maximum active curated records returned (`1..=100`).
    #[serde(default)]
    max_curated_records: Option<u32>,
    /// Explicit authorization trigger to fetch one bounded `>7d` cold segment or provenance slice.
    #[serde(default)]
    cold_fetch: Option<ColdFetchArg>,
}

/// The success reply of `nession_memory_retrieve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryRetrieveOutput {
    /// Active curated Memory records from `main`.
    pub curated_records: Vec<ServerMemoryCuratedRecordDto>,
    /// Bounded `<=7d` hot-window conversation slices.
    pub hot_conversations: Vec<ServerMemoryHotConversationDto>,
    /// Pointers to cold `>7d` archive conversations omitted from default retrieval.
    pub cold_archive_omitted: Vec<ServerMemoryColdArchivePointerDto>,
    /// Bounded slices fetched only when an explicit `cold_fetch` trigger was supplied.
    pub cold_fetch_results: Vec<MemoryColdFetchResultDto>,
    /// Aggregate coverage accounting (including `cold_segments_fetched`).
    pub coverage: MemoryRetrievalCoverageDto,
    /// Per-Agent retrieval coverage rows.
    pub agents: Vec<ServerMemoryAgentCoverageDto>,
    /// True only when every candidate Agent returned a complete retrieval answer.
    pub complete: bool,
}

#[async_trait]
impl ToolHandler for NessionMemoryRetrieve {
    fn name(&self) -> &'static str {
        "nession_memory_retrieve"
    }

    fn description(&self) -> &'static str {
        "Retrieve active curated Memory records plus bounded `<=7d` hot-window conversation \
         context (read-only). Cold `>7d` archive segments are NEVER fetched automatically \
         (`cold_segments_fetched: 0`); pass an explicit `cold_fetch` trigger (`explicit_request` \
         or `provenance_drill_down`) for bounded on-demand drill-down (`<= 256 KiB` relay cap)."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_memory_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                { "query_text": "WAL", "hot_window_days": 7 },
                {
                    "agent_id": "agent-1",
                    "cold_fetch": {
                        "trigger_kind": "provenance_drill_down",
                        "memory_id": "mem-1",
                        "provenance_index": 0
                    }
                }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_memory_schema::<MemoryRetrieveOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        let reply = context
            .cluster
            .memory_retrieve(ServerMemoryRetrievePayload {
                agent_id: arguments.agent_id,
                project_id: arguments.project_id,
                query_text: arguments.query_text,
                kinds: arguments.kinds,
                scopes: arguments.scopes,
                provider_id: arguments.provider_id,
                storage_scope_id: arguments.storage_scope_id,
                conversation_id: arguments.conversation_id,
                hot_window_days: arguments.hot_window_days,
                max_hot_bytes: arguments.max_hot_bytes,
                max_hot_tokens: arguments.max_hot_tokens,
                max_curated_records: arguments.max_curated_records,
                cold_fetch: arguments.cold_fetch.map(Into::into),
            })
            .await?;
        if !reply.success {
            return Err(map_memory_server_error(
                reply.error_kind.as_deref(),
                reply.error,
                "failed to retrieve Memory",
            ));
        }
        reply_value(&MemoryRetrieveOutput {
            curated_records: reply.curated_records,
            hot_conversations: reply.hot_conversations,
            cold_archive_omitted: reply.cold_archive_omitted,
            cold_fetch_results: reply.cold_fetch_results,
            coverage: reply.coverage,
            agents: reply.agents,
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
        let input = NessionMemoryRetrieve.input_schema();
        let output = NessionMemoryRetrieve.output_schema();
        assert_connector_safe_schema("nession_memory_retrieve", "inputSchema", &input);
        assert_connector_safe_schema("nession_memory_retrieve", "outputSchema", &output);
        for ex in input["examples"].as_array().unwrap() {
            parse_arguments::<Arguments>(arguments(ex.clone())).expect("valid example");
        }
    }

    #[tokio::test]
    async fn retrieves_tiered_memory_without_cold_fetch_by_default() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionMemoryRetrieve
            .call(
                &context(&recorder),
                arguments(json!({ "agent_id": "agent-1", "query_text": "WAL" })),
            )
            .await
            .expect("retrieve");
        assert_eq!(reply["coverage"]["cold_segments_fetched"], 0);
        assert_eq!(
            recorder.calls(),
            vec![Recorded::MemoryRetrieve(Some("agent-1".into()), false)]
        );
    }
}
