//! `nession_memory_curate` — stage, promote, or resolve curated Memory records
//! with fail-closed `RedactionGate`, `<350 KiB` cap, mandatory P0 provenance on
//! `main`, and non-destructive `contested` conflict handling (`#5894`).

use async_trait::async_trait;
use nession_protocol::contracts::memory::v1::{
    MemoryCuratedRecordDto, MemoryRecordInputDto, MemoryRecordKind, MemoryRecordMutationOutcome,
    MemoryRecordScope, ServerMemoryRecordPromotePayload, ServerMemoryRecordResolvePayload,
    ServerMemoryRecordStagePayload, MEMORY_CURATED_FILE_MAX_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::{ToolError, ToolErrorKind};
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::memory_schema::{
    connector_safe_memory_schema, map_memory_server_error, set_schema_examples, MemoryProvenanceArg,
};

/// Action executed by `nession_memory_curate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CurateAction {
    /// Stage a candidate record onto `staging` (never returned by default search).
    Stage,
    /// Promote a record onto `main` (requires P0 `provenance[]`; never silently overwrites contested claims).
    Promote,
    /// Explicitly resolve a contested/active claim into a new `version = max + 1` active record.
    Resolve,
}

/// The Tool definition.
pub struct NessionMemoryCurate;

fn default_version_one() -> u64 {
    1
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Curated Memory mutation action (`stage`, `promote`, or `resolve`).
    action: CurateAction,
    /// Target Agent id owning the curated Memory branch store.
    agent_id: String,
    /// Unique record identifier (used as `new_memory_id` for `resolve`).
    memory_id: String,
    /// Curated Memory record kind.
    kind: MemoryRecordKind,
    /// Authority scope (`project`, `user`, or `global`).
    scope: MemoryRecordScope,
    /// Optional Project id (`project-<uuid>`); required for `project` scope, forbidden for `global`.
    #[serde(default)]
    project_id: Option<String>,
    /// Canonical claim key used for conflict detection across `(claim_key, scope, project_id)`.
    claim_key: String,
    /// Monotonic version for `stage`/`promote` (ignored on `resolve`, which computes `max + 1`).
    #[serde(default = "default_version_one")]
    version: u64,
    /// Optional human-readable record title.
    #[serde(default)]
    title: Option<String>,
    /// Optional categorization tags.
    #[serde(default)]
    tags: Vec<String>,
    /// P0 provenance anchors (mandatory and non-empty for `promote` and `resolve`).
    #[serde(default)]
    provenance: Vec<MemoryProvenanceArg>,
    /// Markdown body content (strictly `< 358400` bytes / 350 KiB; scanned fail-closed by `RedactionGate`).
    body_md: String,
    /// When `action` is `promote`, verify each provenance anchor exists with matching SHA-256 in P0 storage.
    #[serde(default)]
    verify_provenance: bool,
}

/// The success reply of `nession_memory_curate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryCurateOutput {
    /// Agent id where the mutation ran.
    pub agent_id: String,
    /// Outcome (`staged`, `activated`, `unchanged`, or `resolved`).
    pub outcome: MemoryRecordMutationOutcome,
    /// Persisted curated record summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<MemoryCuratedRecordDto>,
    /// Prior record ids archived and marked `superseded` during `resolve`.
    pub superseded_ids: Vec<String>,
    /// True when the Agent rebuilt its offline SQLite FTS5 index after the mutation.
    pub fts_rebuilt: bool,
}

#[async_trait]
impl ToolHandler for NessionMemoryCurate {
    fn name(&self) -> &'static str {
        "nession_memory_curate"
    }

    fn description(&self) -> &'static str {
        "Stage, promote, or explicitly resolve a curated Memory record on an Agent node \
         (non-destructive write). Enforces fail-closed `RedactionGate` secret scanning, strict \
         `< 350 KiB` Markdown file cap, and mandatory P0 `provenance[]` on `main` (`promote` \
         and `resolve`). Refuses silent overwrite of competing claims: conflicting `promote` \
         calls transition records to `contested`, write a review proposal to `staging/conflicts/`, \
         and return a conflict error requiring explicit `action: \"resolve\"`."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_memory_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                {
                    "action": "stage",
                    "agent_id": "agent-1",
                    "memory_id": "mem-wal-1",
                    "kind": "technical_decision",
                    "scope": "global",
                    "claim_key": "memory.sqlite.journal_mode",
                    "title": "Use SQLite WAL mode",
                    "tags": ["sqlite"],
                    "body_md": "Checkpoints use SQLite WAL with synchronous FULL."
                },
                {
                    "action": "promote",
                    "agent_id": "agent-1",
                    "memory_id": "mem-wal-1",
                    "kind": "technical_decision",
                    "scope": "global",
                    "claim_key": "memory.sqlite.journal_mode",
                    "title": "Use SQLite WAL mode",
                    "provenance": [{
                        "provider_id": "codex",
                        "storage_scope_id": "local",
                        "conversation_id": "conv-1",
                        "source_generation": 1,
                        "segment_seq": 0,
                        "start_line": 1,
                        "end_line": 3,
                        "source_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                        "extracted_at": "2027-01-01T00:00:00Z",
                        "extractor_version": "manual-v1",
                        "confidence": 0.95
                    }],
                    "body_md": "Checkpoints use SQLite WAL with synchronous FULL."
                }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_memory_schema::<MemoryCurateOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        if arguments.body_md.len() >= MEMORY_CURATED_FILE_MAX_BYTES {
            return Err(ToolError::with_reason(
                ToolErrorKind::InvalidArgument,
                "curated_file_too_large",
                format!(
                    "body_md ({} bytes) must be strictly < {} bytes (350 KiB)",
                    arguments.body_md.len(),
                    MEMORY_CURATED_FILE_MAX_BYTES
                ),
            ));
        }
        if matches!(
            arguments.action,
            CurateAction::Promote | CurateAction::Resolve
        ) && arguments.provenance.is_empty()
        {
            return Err(ToolError::with_reason(
                ToolErrorKind::InvalidArgument,
                "missing_provenance",
                "curated records promoted or resolved on `main` require at least one P0 provenance anchor",
            ));
        }
        let provenance: Vec<_> = arguments.provenance.into_iter().map(Into::into).collect();

        let reply = match arguments.action {
            CurateAction::Stage => {
                context
                    .cluster
                    .memory_record_stage(ServerMemoryRecordStagePayload {
                        agent_id: arguments.agent_id,
                        record: MemoryRecordInputDto {
                            memory_id: arguments.memory_id,
                            kind: arguments.kind,
                            scope: arguments.scope,
                            project_id: arguments.project_id,
                            claim_key: arguments.claim_key,
                            version: arguments.version,
                            title: arguments.title,
                            tags: arguments.tags,
                            provenance,
                            body_md: arguments.body_md,
                        },
                    })
                    .await?
            }
            CurateAction::Promote => {
                context
                    .cluster
                    .memory_record_promote(ServerMemoryRecordPromotePayload {
                        agent_id: arguments.agent_id,
                        record: MemoryRecordInputDto {
                            memory_id: arguments.memory_id,
                            kind: arguments.kind,
                            scope: arguments.scope,
                            project_id: arguments.project_id,
                            claim_key: arguments.claim_key,
                            version: arguments.version,
                            title: arguments.title,
                            tags: arguments.tags,
                            provenance,
                            body_md: arguments.body_md,
                        },
                        verify_provenance: arguments.verify_provenance,
                    })
                    .await?
            }
            CurateAction::Resolve => {
                context
                    .cluster
                    .memory_record_resolve(ServerMemoryRecordResolvePayload {
                        agent_id: arguments.agent_id,
                        claim_key: arguments.claim_key,
                        scope: arguments.scope,
                        project_id: arguments.project_id,
                        new_memory_id: arguments.memory_id,
                        kind: arguments.kind,
                        title: arguments.title,
                        tags: arguments.tags,
                        provenance,
                        body_md: arguments.body_md,
                    })
                    .await?
            }
        };

        if !reply.success {
            return Err(map_memory_server_error(
                reply.error_kind.as_deref(),
                reply.error,
                "failed to curate Memory record",
            ));
        }
        let outcome = reply
            .outcome
            .ok_or_else(|| ToolError::backend("curate reply omitted required mutation outcome"))?;
        reply_value(&MemoryCurateOutput {
            agent_id: reply.agent_id,
            outcome,
            record: reply.record,
            superseded_ids: reply.superseded_ids,
            fts_rebuilt: reply.fts_rebuilt,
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
        let input = NessionMemoryCurate.input_schema();
        let output = NessionMemoryCurate.output_schema();
        assert_connector_safe_schema("nession_memory_curate", "inputSchema", &input);
        assert_connector_safe_schema("nession_memory_curate", "outputSchema", &output);
        for ex in input["examples"].as_array().unwrap() {
            parse_arguments::<Arguments>(arguments(ex.clone())).expect("valid example");
        }
    }

    #[tokio::test]
    async fn promote_rejects_missing_provenance_and_oversized_body() {
        let recorder = Arc::new(Recording::default());
        let err = NessionMemoryCurate
            .call(
                &context(&recorder),
                arguments(json!({
                    "action": "promote",
                    "agent_id": "agent-1",
                    "memory_id": "mem-1",
                    "kind": "fact",
                    "scope": "global",
                    "claim_key": "k",
                    "body_md": "no provenance"
                })),
            )
            .await
            .expect_err("must reject missing provenance");
        assert_eq!(err.reason.as_deref(), Some("missing_provenance"));

        let oversized = "x".repeat(MEMORY_CURATED_FILE_MAX_BYTES);
        let err = NessionMemoryCurate
            .call(
                &context(&recorder),
                arguments(json!({
                    "action": "stage",
                    "agent_id": "agent-1",
                    "memory_id": "mem-big",
                    "kind": "fact",
                    "scope": "global",
                    "claim_key": "k",
                    "body_md": oversized
                })),
            )
            .await
            .expect_err("must reject >= 350 KiB body");
        assert_eq!(err.reason.as_deref(), Some("curated_file_too_large"));
        assert!(recorder.calls().is_empty());
    }

    #[tokio::test]
    async fn stages_candidate_record() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionMemoryCurate
            .call(
                &context(&recorder),
                arguments(json!({
                    "action": "stage",
                    "agent_id": "agent-1",
                    "memory_id": "mem-1",
                    "kind": "fact",
                    "scope": "global",
                    "claim_key": "k",
                    "body_md": "candidate fact"
                })),
            )
            .await
            .expect("stage");
        assert_eq!(reply["outcome"], "staged");
        assert_eq!(
            recorder.calls(),
            vec![Recorded::MemoryStage("agent-1".into(), "mem-1".into())]
        );
    }
}
