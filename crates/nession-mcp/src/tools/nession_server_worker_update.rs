//! `nession_server_worker_update` — CAS-guarded Worker definition update (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::worker::v1::{
    validate_worker_update, WorkerCleanupPolicy, WorkerLaunchMode, WorkerPermissionScope,
    WorkerProviderId, WorkerUpdatePayload, WORKER_DEFAULT_TIMEOUT_SECONDS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_worker_error, reject_forbidden_env_owned_fields, worker_timer_input_schema,
    worker_timer_output_schema, WorkerEnvSelectionArg, WorkerTargetArg, WorkerView,
};

/// The Tool definition.
pub struct NessionServerWorkerUpdate;

fn default_timeout_seconds() -> u64 {
    WORKER_DEFAULT_TIMEOUT_SECONDS
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Target Worker identity (from `nession_server_worker_list` or `nession_server_worker_get`).
    worker_id: String,
    /// Optimistic-concurrency revision last read from `nession_server_worker_get` (required, >= 1). Stale values fail with `conflict` / `revision_conflict` and `current_revision`.
    expected_revision: u64,
    /// Replacement Worker name (1..=120 chars, no control chars).
    name: String,
    /// Optional replacement description (<=2000 chars; no raw credentials).
    #[serde(default)]
    description: String,
    /// Replacement execution target (`project` or `direct`).
    target: WorkerTargetArg,
    /// Replacement `#170` ENV profile filename selection (`inherit_project` or `replace`). Rejects `model` and `account_ref` fail-closed.
    env_selection: WorkerEnvSelectionArg,
    /// Replacement coding agent provider (`claude-code`, `codex`, or `agy`).
    provider_id: WorkerProviderId,
    /// Provider launch mode (`managed_acp` or `interactive_tui`; defaults to `managed_acp`).
    #[serde(default)]
    launch_mode: WorkerLaunchMode,
    /// Permission scope (`read_only` or `workspace_write`; defaults to `read_only`).
    #[serde(default)]
    permission_scope: WorkerPermissionScope,
    /// Session retention policy (`reclaim_on_success` or `retain_always`; defaults to `reclaim_on_success`).
    #[serde(default)]
    cleanup_policy: WorkerCleanupPolicy,
    /// Default execution timeout in seconds (30..=86400; defaults to 900).
    #[serde(default = "default_timeout_seconds")]
    default_timeout_seconds: u64,
    /// Replacement reusable base prompt template (1..=16384 chars; no raw credentials).
    base_prompt: String,
    /// Optional Sandbox policy profile reference.
    #[serde(default)]
    sandbox_profile: Option<String>,
}

/// The success reply of `nession_server_worker_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkerUpdateOutput {
    /// Updated Worker definition with incremented `revision`.
    pub worker: WorkerView,
}

#[async_trait]
impl ToolHandler for NessionServerWorkerUpdate {
    fn name(&self) -> &'static str {
        "nession_server_worker_update"
    }

    fn description(&self) -> &'static str {
        "Replace a Server-owned Worker definition using optimistic-concurrency CAS (non-destructive). \
         Requires `worker_id` and `expected_revision` read from `nession_server_worker_get`. Stale \
         revisions fail closed with `conflict` / `revision_conflict` and `current_revision` without \
         mutating state. Rejects `model` and `account_ref` fail-closed because `#170` ENV owns them. \
         Any `follow_latest` Timers referencing this Worker are automatically re-materialized."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000",
                    "expected_revision": 1,
                    "name": "PR Reviewer v2",
                    "description": "Updated review instructions",
                    "target": {
                        "kind": "project",
                        "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                        "location_id": "loc-00000000-0000-4000-8000-000000000001"
                    },
                    "env_selection": { "kind": "inherit_project" },
                    "provider_id": "claude-code",
                    "launch_mode": "managed_acp",
                    "permission_scope": "read_only",
                    "cleanup_policy": "reclaim_on_success",
                    "default_timeout_seconds": 900,
                    "base_prompt": "Perform a thorough review.\n{{work}}"
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<WorkerUpdateOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        reject_forbidden_env_owned_fields(&arguments)?;
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.worker_id, "worker_id")?;
        if args.expected_revision < 1 {
            return Err(ToolError::invalid_argument(
                "`expected_revision` must be >= 1; read it from `nession_server_worker_get`",
            ));
        }
        let payload = WorkerUpdatePayload {
            worker_id: args.worker_id,
            expected_revision: args.expected_revision,
            name: args.name,
            description: args.description,
            target: args.target.into(),
            env_selection: args.env_selection.into(),
            sandbox_profile: args.sandbox_profile,
            permission_scope: args.permission_scope,
            provider_id: args.provider_id,
            launch_mode: args.launch_mode,
            base_prompt: args.base_prompt,
            cleanup_policy: args.cleanup_policy,
            default_timeout_seconds: args.default_timeout_seconds,
        };
        validate_worker_update(&payload)
            .map_err(|e| map_worker_error(Some(e.kind), None, Some(e.message), "invalid Worker"))?;
        let reply = context.cluster.worker_update(payload).await?;
        if reply.success {
            if let Some(worker) = reply.worker {
                return reply_value(&WorkerUpdateOutput {
                    worker: worker.into(),
                });
            }
        }
        Err(map_worker_error(
            reply.error_kind,
            reply.current_revision,
            reply.error,
            "the Server returned no updated Worker",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ToolErrorKind;
    use crate::tools::test_support::{arguments, context, Recording};
    use crate::tools::worker_timer_schema::assert_closed_connector_schema;
    use std::sync::Arc;

    #[test]
    fn schemas_are_closed_and_documented() {
        assert_closed_connector_schema(
            "nession_server_worker_update",
            &NessionServerWorkerUpdate.input_schema(),
            &NessionServerWorkerUpdate.output_schema(),
        );
    }

    #[tokio::test]
    async fn rejects_zero_revision_and_forbidden_fields() {
        let recorder = Arc::new(Recording::default());
        let err = NessionServerWorkerUpdate
            .call(
                &context(&recorder),
                arguments(json!({
                    "worker_id": "worker-1",
                    "expected_revision": 0,
                    "name": "W",
                    "target": { "kind": "direct", "agent_id": "agent-1", "working_dir": "/srv/app" },
                    "env_selection": { "kind": "replace", "env_files": [] },
                    "provider_id": "claude-code",
                    "base_prompt": "Run."
                })),
            )
            .await
            .expect_err("zero revision rejected");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);

        let err = NessionServerWorkerUpdate
            .call(
                &context(&recorder),
                arguments(json!({
                    "worker_id": "worker-1",
                    "expected_revision": 1,
                    "name": "W",
                    "target": { "kind": "direct", "agent_id": "agent-1", "working_dir": "/srv/app" },
                    "env_selection": { "kind": "replace", "env_files": [] },
                    "provider_id": "claude-code",
                    "base_prompt": "Run.",
                    "account_ref": "acct-1"
                })),
            )
            .await
            .expect_err("account_ref rejected");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("forbidden_field"));
    }
}
