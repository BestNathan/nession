//! Shared helpers for the Server Memory Runtime P2b Protocol Units (`#5894`).
//!
//! Contains validation, policy lookup, bounded Agent fan-out target resolution,
//! error mapping, and reply helpers. Contains zero `async fn handle_*` methods
//! (`server-handler-locality` invariant).

use std::time::Duration;

use nession_protocol::contracts::memory::v1::{
    contains_embedded_url_credentials, is_forbidden_memory_branch, is_forbidden_memory_repo,
    AgentMemoryError, MemoryRecordInputDto, MemoryRecordScope, ServerMemoryConfigUpdatePayload,
    ServerMemoryProjectPolicy, ServerMemoryShardCatalogDto, MEMORY_CURATED_FILE_MAX_BYTES,
    MEMORY_DEFAULT_HOT_WINDOW_DAYS, MEMORY_MAX_BATCH_INTERVAL_SECS, MEMORY_MAX_FANOUT_AGENTS,
    MEMORY_MIN_BATCH_INTERVAL_SECS,
};
use nession_protocol::CommandResponseError;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use super::{reply_json, ConnectionHandler, HandlerAction};
use crate::registry::AgentStatus;
use crate::server::agent_rpc::AgentRpcError;

/// Per-Agent RPC deadline for Memory queries and curated mutations.
pub(super) const MEMORY_AGENT_RPC_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum concurrent cross-node Agent RPC calls during a fan-out read.
pub(super) const MEMORY_FANOUT_CONCURRENCY: usize = 8;

/// Standard unauthenticated refusal reply for `server.memory.*` units.
pub(super) fn memory_unauth_reply(msg_id: &str, wire: &str) -> HandlerAction {
    reply_json(
        msg_id,
        wire,
        json!({
            "success": false,
            "error_kind": "unauthorized",
            "error": "Not authenticated",
        }),
    )
}

/// Deserialize a `server.memory.*` request payload or return an `invalid_argument` reply.
pub(super) fn parse_memory_payload<T: DeserializeOwned>(
    msg_id: &str,
    wire: &str,
    payload: Value,
) -> Result<T, HandlerAction> {
    serde_json::from_value(payload).map_err(|err| {
        reply_json(
            msg_id,
            wire,
            json!({
                "success": false,
                "error_kind": "invalid_argument",
                "error": format!("invalid {wire} payload: {err}"),
            }),
        )
    })
}

/// Serialize a typed `server.memory.*` reply.
pub(super) fn memory_reply<T: Serialize>(msg_id: &str, wire: &str, body: &T) -> HandlerAction {
    let value = serde_json::to_value(body).unwrap_or_else(|err| {
        json!({
            "success": false,
            "error_kind": "internal",
            "error": format!("failed to serialize {wire} response: {err}"),
        })
    });
    reply_json(msg_id, wire, value)
}

/// Fail-closed validation for `server.memory.config.update`.
///
/// Rejects:
/// - empty `project_id`
/// - `BestNathan/nession` target repo URLs or shard prefixes/names
/// - embedded URL userinfo credentials or known raw token prefixes
/// - `knowledge` (or traversal/whitespace) branches
/// - non-distinct branch names
/// - `hot_window_days` outside `1..=7`
/// - `batch_interval_secs` outside `60..=86400`
/// - shard catalogs violating `0 < soft_warn_bytes < hard_rollover_bytes` or `packed_bytes < hard_rollover_bytes`
pub(super) fn validate_memory_config_update(
    req: &ServerMemoryConfigUpdatePayload,
    merged: &ServerMemoryProjectPolicy,
    shard_catalog: Option<&ServerMemoryShardCatalogDto>,
) -> Result<(), (&'static str, String)> {
    if req.project_id.trim().is_empty() {
        return Err(("invalid_argument", "project_id must not be empty".into()));
    }
    if let Some(ref url) = merged.target_repo_url {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return Err((
                "invalid_argument",
                "target_repo_url must not be empty when set".into(),
            ));
        }
        if contains_embedded_url_credentials(trimmed) {
            return Err((
                "credentials_forbidden",
                "target_repo_url must not contain embedded credentials or raw tokens; Server never stores credentials".into(),
            ));
        }
        if is_forbidden_memory_repo(trimmed) {
            return Err((
                "forbidden_target_repo",
                "Memory policy must never target BestNathan/nession".into(),
            ));
        }
    }

    for (field, branch) in [
        ("main_branch", merged.main_branch.as_str()),
        ("staging_branch", merged.staging_branch.as_str()),
        ("archive_branch", merged.archive_branch.as_str()),
    ] {
        if is_forbidden_memory_branch(branch) {
            return Err((
                "forbidden_branch_knowledge",
                format!(
                    "{field} value '{branch}' is rejected: Memory must never target the isolated public 'knowledge' branch or an invalid ref"
                ),
            ));
        }
    }

    if merged.main_branch == merged.staging_branch
        || merged.main_branch == merged.archive_branch
        || merged.staging_branch == merged.archive_branch
    {
        return Err((
            "invalid_argument",
            "main_branch, staging_branch, and archive_branch must be distinct".into(),
        ));
    }

    if !(1..=MEMORY_DEFAULT_HOT_WINDOW_DAYS).contains(&merged.hot_window_days) {
        return Err((
            "invalid_argument",
            format!("hot_window_days must be 1..={MEMORY_DEFAULT_HOT_WINDOW_DAYS}"),
        ));
    }

    if !(MEMORY_MIN_BATCH_INTERVAL_SECS..=MEMORY_MAX_BATCH_INTERVAL_SECS)
        .contains(&merged.batch_interval_secs)
    {
        return Err((
            "invalid_argument",
            format!(
                "batch_interval_secs must be {MEMORY_MIN_BATCH_INTERVAL_SECS}..={MEMORY_MAX_BATCH_INTERVAL_SECS}"
            ),
        ));
    }

    if let Some(catalog) = shard_catalog {
        if catalog.schema_version != 1 {
            return Err((
                "invalid_argument",
                format!(
                    "unsupported shard catalog schema_version {}",
                    catalog.schema_version
                ),
            ));
        }
        let prefix = catalog.policy.repo_prefix.trim();
        if prefix.is_empty() {
            return Err((
                "invalid_argument",
                "shard_catalog.policy.repo_prefix must not be empty".into(),
            ));
        }
        if is_forbidden_memory_repo(prefix) || contains_embedded_url_credentials(prefix) {
            return Err((
                "forbidden_target_repo",
                "shard_catalog.policy.repo_prefix must not reference BestNathan/nession or contain credentials".into(),
            ));
        }
        if catalog.policy.soft_warn_bytes == 0
            || catalog.policy.hard_rollover_bytes == 0
            || catalog.policy.soft_warn_bytes >= catalog.policy.hard_rollover_bytes
        {
            return Err((
                "invalid_argument",
                "shard_catalog policy requires 0 < soft_warn_bytes < hard_rollover_bytes".into(),
            ));
        }
        for shard in &catalog.shards {
            if is_forbidden_memory_repo(&shard.name)
                || contains_embedded_url_credentials(&shard.name)
            {
                return Err((
                    "forbidden_target_repo",
                    format!(
                        "shard '{}' must not reference BestNathan/nession or contain credentials",
                        shard.name
                    ),
                ));
            }
            if shard.packed_bytes >= catalog.policy.hard_rollover_bytes {
                return Err((
                    "shard_budget_exceeded",
                    format!(
                        "shard '{}' packed_bytes ({}) exceeds hard_rollover_bytes ({})",
                        shard.name, shard.packed_bytes, catalog.policy.hard_rollover_bytes
                    ),
                ));
            }
        }
    }

    Ok(())
}

/// Fail-closed preflight check on curated record payloads before relaying to an Agent.
pub(super) fn validate_curated_record_preflight(
    record: &MemoryRecordInputDto,
    require_provenance: bool,
) -> Result<(), (&'static str, String)> {
    if record.memory_id.trim().is_empty() {
        return Err(("invalid_argument", "memory_id must not be empty".into()));
    }
    if record.claim_key.trim().is_empty() {
        return Err(("invalid_argument", "claim_key must not be empty".into()));
    }
    if record.body_md.len() >= MEMORY_CURATED_FILE_MAX_BYTES {
        return Err((
            "curated_file_too_large",
            format!(
                "body_md ({} bytes) must be strictly < {} bytes (350 KiB)",
                record.body_md.len(),
                MEMORY_CURATED_FILE_MAX_BYTES
            ),
        ));
    }
    match record.scope {
        MemoryRecordScope::Project => {
            if record
                .project_id
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
            {
                return Err((
                    "invalid_argument",
                    "project-scoped Memory record requires non-empty project_id".into(),
                ));
            }
        }
        MemoryRecordScope::Global => {
            if record.project_id.is_some() {
                return Err((
                    "invalid_argument",
                    "global-scoped Memory record must omit project_id".into(),
                ));
            }
        }
        MemoryRecordScope::User => {}
    }
    if require_provenance && record.provenance.is_empty() {
        return Err((
            "missing_provenance",
            "curated record promoted to main requires at least one P0 provenance anchor".into(),
        ));
    }
    Ok(())
}

/// Candidate Agent resolved from the Server's registry for Memory routing.
pub(super) struct TargetAgent {
    pub agent_id: String,
    pub online: bool,
}

impl ConnectionHandler {
    /// Enforce per-Project opt-in (`enabled == true`) when `project_id` is supplied.
    /// Absent rows default strictly to `enabled = false` (fail closed).
    pub(super) async fn ensure_project_memory_enabled(
        &self,
        project_id: Option<&str>,
    ) -> Result<(), (&'static str, String)> {
        let Some(project_id) = project_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let stored = self
            .db
            .get_project_memory_policy(project_id)
            .await
            .map_err(|err| ("internal", format!("failed to load memory policy: {err}")))?;
        let enabled = stored.is_some_and(|row| row.policy.enabled);
        if !enabled {
            return Err((
                "memory_policy_disabled",
                format!(
                    "Memory is disabled for project '{project_id}' (opt-in default is enabled = false)"
                ),
            ));
        }
        Ok(())
    }

    /// Resolve explicit single target or bounded cluster candidate list (`<= 32` Agents).
    /// Never substitutes a different Agent when an explicit `agent_id` is named.
    pub(super) async fn resolve_memory_target_agents(
        &self,
        explicit_agent_id: Option<&str>,
    ) -> Result<Vec<TargetAgent>, (&'static str, String)> {
        if let Some(raw_id) = explicit_agent_id {
            let agent_id = raw_id.trim();
            if agent_id.is_empty() {
                return Err(("invalid_argument", "agent_id must not be empty".into()));
            }
            let Some(info) = self.agent_registry.get(agent_id).await else {
                return Err(("not_found", format!("Agent '{agent_id}' is not registered")));
            };
            return Ok(vec![TargetAgent {
                agent_id: info.agent_id,
                online: info.status == AgentStatus::Online,
            }]);
        }

        let mut agents = self.agent_registry.list().await;
        agents.sort_by(|a, b| {
            let a_online = a.status == AgentStatus::Online;
            let b_online = b.status == AgentStatus::Online;
            b_online
                .cmp(&a_online)
                .then_with(|| a.agent_id.cmp(&b.agent_id))
        });
        if agents.len() > MEMORY_MAX_FANOUT_AGENTS {
            return Err((
                "scope_too_large",
                format!(
                    "Memory fan-out scope ({} Agents) exceeds maximum ({MEMORY_MAX_FANOUT_AGENTS}); specify an explicit agent_id",
                    agents.len()
                ),
            ));
        }
        Ok(agents
            .into_iter()
            .map(|info| TargetAgent {
                agent_id: info.agent_id,
                online: info.status == AgentStatus::Online,
            })
            .collect())
    }
}

/// Map a structured [`AgentMemoryError`] into a canonical Server `error_kind` + message.
pub(super) fn map_agent_memory_error(err: &AgentMemoryError) -> (String, String) {
    let kind = match err.code.as_str() {
        "contested_claim" | "conflict_state" | "concurrency_conflict" => "conflict",
        "redaction_blocked" => "redaction_blocked",
        "curated_file_too_large" => "curated_file_too_large",
        "missing_provenance" => "missing_provenance",
        "branch_policy_violation" => "branch_policy_violation",
        "memory_disabled" => "memory_disabled",
        "not_found" => "not_found",
        "invalid_request" => "invalid_argument",
        "credential_denied" => "credential_denied",
        other => other,
    };
    (kind.to_string(), err.message.clone())
}

/// Map a typed [`AgentRpcError`] into a canonical Server `error_kind` + message.
pub(super) fn map_agent_rpc_error(err: &AgentRpcError) -> (&'static str, String) {
    match err {
        AgentRpcError::SerializeRequest { .. } => ("invalid_argument", err.to_string()),
        AgentRpcError::Transport(_) if err.is_timeout() => ("timeout", err.to_string()),
        AgentRpcError::Transport(_) => ("unavailable", err.to_string()),
        AgentRpcError::Response(CommandResponseError::AgentRefused { code, .. })
            if code == "contract_not_supported" || code == "unknown_message" =>
        {
            ("unsupported", err.to_string())
        }
        AgentRpcError::Response(CommandResponseError::ExtensionError { .. }) => {
            ("backend", err.to_string())
        }
        AgentRpcError::Response(_) => ("backend", err.to_string()),
    }
}
