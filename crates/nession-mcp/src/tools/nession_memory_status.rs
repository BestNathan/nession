//! `nession_memory_status` — read per-Project Memory policy, shard catalog
//! metadata, and Agent Memory runtime statuses (`#5894`).

use async_trait::async_trait;
use nession_protocol::contracts::memory::v1::{
    ServerMemoryAgentStatusDto, ServerMemoryProjectPolicy, ServerMemoryProjectPolicySummary,
    ServerMemoryShardCatalogDto, ServerMemoryStatusPayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::memory_schema::{
    connector_safe_memory_schema, map_memory_server_error, set_schema_examples,
};

/// The Tool definition.
pub struct NessionMemoryStatus;

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Optional Project id (`project-<uuid>`) to inspect its opt-in Memory policy and shard catalog.
    #[serde(default)]
    project_id: Option<String>,
    /// Optional explicit Agent id to inspect its live Memory runtime status.
    #[serde(default)]
    agent_id: Option<String>,
}

/// The success reply of `nession_memory_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryStatusOutput {
    /// Selected Project's opt-in Memory policy (defaults to `enabled: false` when unconfigured).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<ServerMemoryProjectPolicy>,
    /// Selected Project's rolling shard catalog metadata (`catalog/shards.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard_catalog: Option<ServerMemoryShardCatalogDto>,
    /// Summary of all persisted Project Memory policies on the Server.
    pub policies: Vec<ServerMemoryProjectPolicySummary>,
    /// Live Agent Memory runtime observations (online and offline coverage).
    pub agents: Vec<ServerMemoryAgentStatusDto>,
}

#[async_trait]
impl ToolHandler for NessionMemoryStatus {
    fn name(&self) -> &'static str {
        "nession_memory_status"
    }

    fn description(&self) -> &'static str {
        "Inspect per-Project opt-in Memory policy (default `enabled: false`), rolling shard \
         catalog metadata (`catalog/shards.json`), and Agent Memory runtime sync/FTS5 statuses \
         (read-only). Never returns raw credentials or transcript contents."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_memory_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                {},
                { "project_id": "project-123e4567-e89b-42d3-a456-426614174000" },
                { "agent_id": "agent-1" }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_memory_schema::<MemoryStatusOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        let reply = context
            .cluster
            .memory_status(ServerMemoryStatusPayload {
                project_id: arguments.project_id,
                agent_id: arguments.agent_id,
            })
            .await?;
        if !reply.success {
            return Err(map_memory_server_error(
                reply.error_kind.as_deref(),
                reply.error,
                "failed to read Memory status",
            ));
        }
        reply_value(&MemoryStatusOutput {
            policy: reply.policy,
            shard_catalog: reply.shard_catalog,
            policies: reply.policies,
            agents: reply.agents,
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
        let input = NessionMemoryStatus.input_schema();
        let output = NessionMemoryStatus.output_schema();
        assert_connector_safe_schema("nession_memory_status", "inputSchema", &input);
        assert_connector_safe_schema("nession_memory_status", "outputSchema", &output);
        for ex in input["examples"].as_array().unwrap() {
            parse_arguments::<Arguments>(arguments(ex.clone())).expect("valid example");
        }
    }

    #[tokio::test]
    async fn queries_memory_status() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionMemoryStatus
            .call(
                &context(&recorder),
                arguments(json!({ "agent_id": "agent-1" })),
            )
            .await
            .expect("status");
        assert!(reply["agents"].is_array());
        assert_eq!(
            recorder.calls(),
            vec![Recorded::MemoryStatus(None, Some("agent-1".into()))]
        );
    }
}
