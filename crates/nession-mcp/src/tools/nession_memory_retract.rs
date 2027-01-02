//! `nession_memory_retract` — logically retract a curated Memory record and
//! immediately exclude it from default FTS5 search while preserving audit
//! tombstone metadata (`#5894`).

use async_trait::async_trait;
use nession_protocol::contracts::memory::v1::{
    MemoryRecordStatus, ServerMemoryRecordRetractPayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::memory_schema::{
    connector_safe_memory_schema, map_memory_server_error, set_schema_examples,
};

fn default_true() -> bool {
    true
}

/// The Tool definition.
pub struct NessionMemoryRetract;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Target Agent id owning the curated Memory store.
    agent_id: String,
    /// Optional Project id (`project-<uuid>`) to enforce that Project's opt-in Memory policy.
    #[serde(default)]
    project_id: Option<String>,
    /// Identifier of the curated Memory record to retract.
    memory_id: String,
    /// Non-empty audit reason for retraction.
    reason: String,
    /// Identifier of the operator or workflow performing the retraction.
    retracted_by: String,
    /// Optional RFC 3339 timestamp when physical purge is scheduled.
    #[serde(default)]
    purge_scheduled_at: Option<String>,
    /// Whether to scrub `body_md` content in the tombstone record (defaults to `true`).
    #[serde(default = "default_true")]
    scrub_body: bool,
}

/// The success reply of `nession_memory_retract`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryRetractOutput {
    /// Agent id where retraction was applied.
    pub agent_id: String,
    /// Retracted record id.
    pub memory_id: String,
    /// Resulting lifecycle status (`retracted`).
    pub status: MemoryRecordStatus,
    /// RFC 3339 timestamp when the retraction tombstone was committed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retracted_at: Option<String>,
    /// Actor recorded on the retraction tombstone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retracted_by: Option<String>,
    /// Audit reason recorded on the retraction tombstone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// True when the record was immediately removed from the Agent's local SQLite FTS5 index.
    pub fts_removed: bool,
}

#[async_trait]
impl ToolHandler for NessionMemoryRetract {
    fn name(&self) -> &'static str {
        "nession_memory_retract"
    }

    fn description(&self) -> &'static str {
        "Logically retract a curated Memory record by writing a tombstone on `main` and \
         `archive` (destructive write). Immediately excludes the retracted record from default \
         search/FTS5 queries while preserving non-sensitive audit tombstone metadata. Optionally \
         scrubs `body_md` (default `true`)."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_memory_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                {
                    "agent_id": "agent-1",
                    "memory_id": "mem-wal-1",
                    "reason": "superseded by policy update",
                    "retracted_by": "operator",
                    "scrub_body": true
                }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_memory_schema::<MemoryRetractOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        let reply = context
            .cluster
            .memory_record_retract(ServerMemoryRecordRetractPayload {
                agent_id: arguments.agent_id,
                project_id: arguments.project_id,
                memory_id: arguments.memory_id,
                reason: arguments.reason,
                retracted_by: arguments.retracted_by,
                purge_scheduled_at: arguments.purge_scheduled_at,
                scrub_body: arguments.scrub_body,
            })
            .await?;
        if !reply.success {
            return Err(map_memory_server_error(
                reply.error_kind.as_deref(),
                reply.error,
                "failed to retract Memory record",
            ));
        }
        let memory_id = reply
            .memory_id
            .ok_or_else(|| ToolError::backend("retract reply omitted memory_id"))?;
        let status = reply.status.unwrap_or(MemoryRecordStatus::Retracted);
        reply_value(&MemoryRetractOutput {
            agent_id: reply.agent_id,
            memory_id,
            status,
            retracted_at: reply.retracted_at,
            retracted_by: reply.retracted_by,
            reason: reply.reason,
            fts_removed: reply.fts_removed,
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
        let input = NessionMemoryRetract.input_schema();
        let output = NessionMemoryRetract.output_schema();
        assert_connector_safe_schema("nession_memory_retract", "inputSchema", &input);
        assert_connector_safe_schema("nession_memory_retract", "outputSchema", &output);
        for ex in input["examples"].as_array().unwrap() {
            parse_arguments::<Arguments>(arguments(ex.clone())).expect("valid example");
        }
    }

    #[tokio::test]
    async fn retracts_curated_record() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionMemoryRetract
            .call(
                &context(&recorder),
                arguments(json!({
                    "agent_id": "agent-1",
                    "memory_id": "mem-1",
                    "reason": "obsolete",
                    "retracted_by": "operator"
                })),
            )
            .await
            .expect("retract");
        assert_eq!(reply["status"], "retracted");
        assert_eq!(reply["fts_removed"], true);
        assert_eq!(
            recorder.calls(),
            vec![Recorded::MemoryRetract("agent-1".into(), "mem-1".into())]
        );
    }
}
