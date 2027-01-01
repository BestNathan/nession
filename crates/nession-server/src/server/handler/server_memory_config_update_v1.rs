//! One versioned Server Protocol Unit (`server.memory.config.update` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::memory::v1::{
    ServerMemoryConfigUpdatePayload, ServerMemoryConfigUpdateResponsePayload,
    ServerMemoryProjectPolicy, SERVER_MEMORY_CONFIG_UPDATE_WIRE,
};

use super::memory::{
    memory_reply, memory_unauth_reply, parse_memory_payload, validate_memory_config_update,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::memory::MemoryPolicyUpsertOutcome;

impl ConnectionHandler {
    pub(super) async fn handle_client_memory_config_update(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(memory_unauth_reply(
                &msg.id,
                SERVER_MEMORY_CONFIG_UPDATE_WIRE,
            ));
        }
        let payload: ServerMemoryConfigUpdatePayload =
            match parse_memory_payload(&msg.id, SERVER_MEMORY_CONFIG_UPDATE_WIRE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        let project_id = payload.project_id.trim().to_string();
        if project_id.is_empty() {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_CONFIG_UPDATE_WIRE,
                &ServerMemoryConfigUpdateResponsePayload {
                    success: false,
                    policy: None,
                    shard_catalog: None,
                    current_revision: None,
                    error_kind: Some("invalid_argument".into()),
                    error: Some("project_id must not be empty".into()),
                },
            ));
        }

        let existing = match self.db.get_project_memory_policy(&project_id).await {
            Ok(row) => row,
            Err(err) => {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_CONFIG_UPDATE_WIRE,
                    &ServerMemoryConfigUpdateResponsePayload {
                        success: false,
                        policy: None,
                        shard_catalog: None,
                        current_revision: None,
                        error_kind: Some("internal".into()),
                        error: Some(format!("failed to load memory policy: {err}")),
                    },
                ));
            }
        };

        let mut merged = existing.as_ref().map_or_else(
            || ServerMemoryProjectPolicy::default_for_project(&project_id),
            |s| s.policy.clone(),
        );
        if let Some(enabled) = payload.enabled {
            merged.enabled = enabled;
        }
        if let Some(ref url) = payload.target_repo_url {
            merged.target_repo_url = Some(url.trim().to_string());
        }
        if let Some(ref b) = payload.main_branch {
            merged.main_branch = b.trim().to_string();
        }
        if let Some(ref b) = payload.staging_branch {
            merged.staging_branch = b.trim().to_string();
        }
        if let Some(ref b) = payload.archive_branch {
            merged.archive_branch = b.trim().to_string();
        }
        if let Some(days) = payload.hot_window_days {
            merged.hot_window_days = days;
        }
        if let Some(interval) = payload.batch_interval_secs {
            merged.batch_interval_secs = interval;
        }
        if let Some(v) = payload.strip_telemetry {
            merged.strip_telemetry = v;
        }
        if let Some(v) = payload.strip_encrypted_content {
            merged.strip_encrypted_content = v;
        }
        merged.updated_at_ms = chrono::Utc::now().timestamp_millis();

        let next_catalog = payload
            .shard_catalog
            .clone()
            .or_else(|| existing.and_then(|s| s.shard_catalog));

        if let Err((kind, message)) =
            validate_memory_config_update(&payload, &merged, next_catalog.as_ref())
        {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_CONFIG_UPDATE_WIRE,
                &ServerMemoryConfigUpdateResponsePayload {
                    success: false,
                    policy: None,
                    shard_catalog: None,
                    current_revision: None,
                    error_kind: Some(kind.into()),
                    error: Some(message),
                },
            ));
        }

        match self
            .db
            .upsert_project_memory_policy(
                payload.expected_revision,
                &merged,
                next_catalog.as_ref(),
            )
            .await
        {
            Ok(MemoryPolicyUpsertOutcome::Applied(stored)) => Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_CONFIG_UPDATE_WIRE,
                &ServerMemoryConfigUpdateResponsePayload {
                    success: true,
                    policy: Some(stored.policy),
                    shard_catalog: stored.shard_catalog,
                    current_revision: None,
                    error_kind: None,
                    error: None,
                },
            )),
            Ok(MemoryPolicyUpsertOutcome::Conflict { current_revision }) => Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_CONFIG_UPDATE_WIRE,
                &ServerMemoryConfigUpdateResponsePayload {
                    success: false,
                    policy: None,
                    shard_catalog: None,
                    current_revision: Some(current_revision),
                    error_kind: Some("conflict".into()),
                    error: Some(format!(
                        "memory policy revision mismatch for project '{project_id}'; current revision is {current_revision}"
                    )),
                },
            )),
            Err(err) => Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_CONFIG_UPDATE_WIRE,
                &ServerMemoryConfigUpdateResponsePayload {
                    success: false,
                    policy: None,
                    shard_catalog: None,
                    current_revision: None,
                    error_kind: Some("internal".into()),
                    error: Some(format!("failed to persist memory policy: {err}")),
                },
            )),
        }
    }
}
