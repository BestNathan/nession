//! `nession_server_worker_create` — create a reusable Worker definition (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::worker::v1::{
    validate_worker_create, WorkerCleanupPolicy, WorkerCreatePayload, WorkerLaunchMode,
    WorkerPermissionScope, WorkerProviderId, WORKER_DEFAULT_TIMEOUT_SECONDS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_worker_error, reject_forbidden_env_owned_fields, worker_timer_input_schema,
    worker_timer_output_schema, WorkerEnvSelectionArg, WorkerTargetArg, WorkerView,
};

/// The Tool definition.
pub struct NessionServerWorkerCreate;

fn default_timeout_seconds() -> u64 {
    WORKER_DEFAULT_TIMEOUT_SECONDS
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Human-readable Worker name (1..=120 chars, no control chars).
    name: String,
    /// Optional free-text description (<=2000 chars; must not contain raw credentials).
    #[serde(default)]
    description: String,
    /// Execution target: `project` (with `project_id`, optional `location_id` / `checkout_mode`) or `direct` (with `agent_id`, `working_dir`).
    target: WorkerTargetArg,
    /// `#170` ENV profile filename selection (`inherit_project` only for `project` targets, or `replace` with explicit `env_files[]`). Rejects `model` and `account_ref` fail-closed.
    env_selection: WorkerEnvSelectionArg,
    /// Coding agent provider launched by this Worker (`claude-code`, `codex`, or `agy`).
    provider_id: WorkerProviderId,
    /// Provider launch mode (`managed_acp` or `interactive_tui`; defaults to `managed_acp`).
    #[serde(default)]
    launch_mode: WorkerLaunchMode,
    /// Permission scope enforced for launched Sessions (`read_only` or `workspace_write`; defaults to `read_only`).
    #[serde(default)]
    permission_scope: WorkerPermissionScope,
    /// Session retention policy (`reclaim_on_success` or `retain_always`; defaults to `reclaim_on_success`).
    #[serde(default)]
    cleanup_policy: WorkerCleanupPolicy,
    /// Default execution timeout in seconds (30..=86400; defaults to 900).
    #[serde(default = "default_timeout_seconds")]
    default_timeout_seconds: u64,
    /// Reusable base prompt template (1..=16384 chars; supports `{{work}}` placeholder; must not contain raw credentials).
    base_prompt: String,
    /// Optional Sandbox policy profile reference.
    #[serde(default)]
    sandbox_profile: Option<String>,
}

/// The success reply of `nession_server_worker_create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkerCreateOutput {
    /// Persisted Worker definition with Server-minted `worker_id` and `revision: 1`.
    pub worker: WorkerView,
}

#[async_trait]
impl ToolHandler for NessionServerWorkerCreate {
    fn name(&self) -> &'static str {
        "nession_server_worker_create"
    }

    fn description(&self) -> &'static str {
        "Create a Server-owned reusable Worker template (non-destructive). Supports `project` \
         targets (discover `project_id` and `location_id` via `nession_server_project_get`) and \
         `direct` targets (discover `agent_id` via `nession_server_list_agents`). ENV profiles are \
         referenced by filename only via `env_selection` (discover via `nession_server_env_list`). \
         Rejects `model` and `account_ref` fail-closed because `#170` ENV owns model, account, and \
         credentials. Phase 1 intentionally excludes destructive Worker deletion (Web UI only)."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "name": "PR Reviewer",
                    "description": "Reviews pull requests inside the project workspace",
                    "target": {
                        "kind": "project",
                        "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                        "location_id": "loc-00000000-0000-4000-8000-000000000001",
                        "checkout_mode": "worktree"
                    },
                    "env_selection": { "kind": "inherit_project" },
                    "provider_id": "claude-code",
                    "launch_mode": "managed_acp",
                    "permission_scope": "read_only",
                    "cleanup_policy": "reclaim_on_success",
                    "default_timeout_seconds": 900,
                    "base_prompt": "Inspect the change and report findings.\n{{work}}"
                },
                {
                    "name": "Direct Helper",
                    "target": {
                        "kind": "direct",
                        "agent_id": "agent-1",
                        "working_dir": "/srv/app"
                    },
                    "env_selection": {
                        "kind": "replace",
                        "env_files": ["base.env"]
                    },
                    "provider_id": "codex",
                    "base_prompt": "Check repository status."
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<WorkerCreateOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        reject_forbidden_env_owned_fields(&arguments)?;
        let args: Arguments = parse_arguments(arguments)?;
        let payload = WorkerCreatePayload {
            worker_id: None,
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
        validate_worker_create(&payload)
            .map_err(|e| map_worker_error(Some(e.kind), None, Some(e.message), "invalid Worker"))?;
        let reply = context.cluster.worker_create(payload).await?;
        if reply.success {
            if let Some(worker) = reply.worker {
                return reply_value(&WorkerCreateOutput {
                    worker: worker.into(),
                });
            }
        }
        Err(map_worker_error(
            reply.error_kind,
            reply.current_revision,
            reply.error,
            "the Server returned no created Worker",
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
            "nession_server_worker_create",
            &NessionServerWorkerCreate.input_schema(),
            &NessionServerWorkerCreate.output_schema(),
        );
    }

    #[tokio::test]
    async fn rejects_model_and_account_ref_fail_closed() {
        let recorder = Arc::new(Recording::default());
        for field in ["model", "account_ref"] {
            let mut payload = json!({
                "name": "Bad Worker",
                "target": { "kind": "direct", "agent_id": "agent-1", "working_dir": "/srv/app" },
                "env_selection": { "kind": "replace", "env_files": [] },
                "provider_id": "claude-code",
                "base_prompt": "Run."
            });
            payload[field] = json!("forbidden-value");
            let err = NessionServerWorkerCreate
                .call(&context(&recorder), arguments(payload))
                .await
                .expect_err("must reject forbidden field");
            assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
            assert_eq!(err.reason.as_deref(), Some("forbidden_field"));
        }
    }
}
