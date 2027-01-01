//! `nession_server_worker_run` — launch a Session from a Worker template (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::worker::v1::{
    validate_worker_run, WorkerCleanupPolicy, WorkerRunPayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_worker_error, reject_forbidden_env_owned_fields, validate_idempotency_key,
    worker_timer_input_schema, worker_timer_output_schema, WorkerProvenanceView, WorkerWorkRefArg,
    WorkerWorkSessionBindingView,
};

/// The Tool definition.
pub struct NessionServerWorkerRun;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Target Worker identity (from `nession_server_worker_list` or `nession_server_worker_create`).
    worker_id: String,
    /// Optional pure Work reference (`native` with `work-<id>` or `github_issue` with `<owner>/<repo>#<number>`).
    #[serde(default)]
    work_ref: Option<WorkerWorkRefArg>,
    /// Optional additional instructions appended after the Worker's `base_prompt` (<=8192 chars; no raw credentials).
    #[serde(default)]
    extra_prompt: Option<String>,
    /// Optional override for the Worker's `cleanup_policy` (`reclaim_on_success` or `retain_always`).
    #[serde(default)]
    cleanup_policy_override: Option<WorkerCleanupPolicy>,
    /// Optional Session ID (`<agent_id>:<session_name>`) providing live Git context for resolving a `github_issue` Work reference.
    #[serde(default)]
    source_session_id: Option<String>,
    /// Optional caller correlation key (1..=192 chars). Note: `server.worker.run` v1 mints a fresh Session name per call; on timeout, inspect live Sessions before retrying.
    #[serde(default)]
    idempotency_key: Option<String>,
}

/// The success reply of `nession_server_worker_run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkerRunOutput {
    /// Canonical launched Session ID (`<agent_id>:<session_name>`).
    pub session_id: String,
    /// Agent ID hosting the launched Session.
    pub agent_id: String,
    /// Bare tmux Session name.
    pub session_name: String,
    /// Durable tmux incarnation ID for subsequent `nession_agent_*` calls.
    pub instance_id: String,
    /// Associated Project ID when launched for a `project` target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Durable Worker launch provenance recorded for the Session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<WorkerProvenanceView>,
    /// Pure-reference `Work <-> Session` binding receipt when `work_ref` was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_binding: Option<WorkerWorkSessionBindingView>,
    /// Final composed prompt submitted to the coding agent provider (never contains ENV secrets).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composed_prompt: Option<String>,
    /// Whether the configured coding agent provider was entered successfully.
    pub provider_entered: bool,
    /// Whether the composed prompt was submitted to the provider.
    pub prompt_submitted: bool,
    /// Provider submission receipt identifier, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_receipt: Option<String>,
}

#[async_trait]
impl ToolHandler for NessionServerWorkerRun {
    fn name(&self) -> &'static str {
        "nession_server_worker_run"
    }

    fn description(&self) -> &'static str {
        "Launch a live Session from a Server-owned Worker template via `server.worker.run`. \
         Optionally attach a pure `work_ref` (`native` or `github_issue`), `extra_prompt`, \
         `cleanup_policy_override`, `source_session_id`, and caller correlation `idempotency_key`. \
         Returns typed `session_id`, `instance_id`, `provenance`, optional `work_binding`, and \
         `submission_receipt`. Never echoes `#170` ENV secrets. On timeout, inspect live Sessions \
         via `nession_agent_list_sessions` before retrying because each run mints a new Session."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000",
                    "work_ref": {
                        "kind": "github_issue",
                        "ref_key": "BestNathan/nession#5884"
                    },
                    "extra_prompt": "Focus on schema closure and CAS checks.",
                    "cleanup_policy_override": "retain_always",
                    "idempotency_key": "worker-run-example-1"
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<WorkerRunOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        reject_forbidden_env_owned_fields(&arguments)?;
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.worker_id, "worker_id")?;
        if let Some(key) = args.idempotency_key.as_deref() {
            let _ = validate_idempotency_key(key, "idempotency_key")?;
        }
        let payload = WorkerRunPayload {
            worker_id: args.worker_id,
            work_ref: args.work_ref.map(Into::into),
            extra_prompt: args.extra_prompt,
            cleanup_policy_override: args.cleanup_policy_override,
            source_session_id: args.source_session_id,
        };
        validate_worker_run(&payload).map_err(|e| {
            map_worker_error(Some(e.kind), None, Some(e.message), "invalid Worker run")
        })?;
        let reply = context.cluster.worker_run(payload).await?;
        if reply.success {
            let (Some(session_id), Some(agent_id), Some(session_name), Some(instance_id)) = (
                reply.session_id,
                reply.agent_id,
                reply.session_name,
                reply.instance_id,
            ) else {
                return Err(ToolError::backend(
                    "the Server returned a Worker run success without Session identity",
                ));
            };
            return reply_value(&WorkerRunOutput {
                session_id,
                agent_id,
                session_name,
                instance_id,
                project_id: reply.project_id,
                provenance: reply.provenance.map(Into::into),
                work_binding: reply.work_binding.map(Into::into),
                composed_prompt: reply.composed_prompt,
                provider_entered: reply.provider_entered,
                prompt_submitted: reply.prompt_submitted,
                submission_receipt: reply.submission_receipt,
            });
        }
        Err(map_worker_error(
            reply.error_kind,
            None,
            reply.error,
            "the Server refused the Worker run",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::worker_timer_schema::assert_closed_connector_schema;

    #[test]
    fn schemas_are_closed_and_documented() {
        assert_closed_connector_schema(
            "nession_server_worker_run",
            &NessionServerWorkerRun.input_schema(),
            &NessionServerWorkerRun.output_schema(),
        );
    }
}
