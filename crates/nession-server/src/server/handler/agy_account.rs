//! Shared non-route helpers for Server AGY account Protocol Units (#5835).
//!
//! Owns no route and no `handle_*` method (per `server-handler-locality`).

use std::time::Duration;

use nession_protocol::contracts::agy_account::v1::{
    AgentAgyAccountHostStatusPayload, AgentAgyAccountHostStatusResponse,
    HostAgyAccountObservationStatus, HostAgyAccountStatus, ServerAgyAccountErrorKind,
    WIRE_AGENT_AGY_ACCOUNT_HOST_STATUS,
};
use nession_protocol::ContractVersion;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::{reply_json, AgentStatus, ConnectionHandler, HandlerAction};

pub(super) const AGY_HOST_STATUS_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const AGY_LOGIN_COMMAND_TIMEOUT: Duration = Duration::from_secs(35);
pub(super) const AGY_EXPORT_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) fn agy_account_reply<T: serde::Serialize>(
    id: &str,
    wire: &str,
    body: &T,
) -> HandlerAction {
    reply_json(
        id,
        wire,
        serde_json::to_value(body).unwrap_or_else(|_| json!({})),
    )
}

pub(super) fn agy_account_error_json(
    id: &str,
    wire: &str,
    kind: ServerAgyAccountErrorKind,
    message: impl Into<String>,
) -> HandlerAction {
    reply_json(
        id,
        wire,
        json!({
            "success": false,
            "error": message.into(),
            "error_kind": kind,
        }),
    )
}

pub(super) fn parse_agy_account_payload<T: DeserializeOwned>(
    id: &str,
    wire: &str,
    payload: Value,
) -> Result<T, HandlerAction> {
    serde_json::from_value(payload).map_err(|e| {
        agy_account_error_json(
            id,
            wire,
            ServerAgyAccountErrorKind::InvalidRequest,
            format!("invalid request payload: {e}"),
        )
    })
}

pub(super) fn agent_supports_wire(agent: &crate::registry::AgentInfo, wire: &str) -> bool {
    agent.protocol_manifest.as_ref().is_some_and(|m| {
        m.unit_for_wire(wire)
            .and_then(|id| m.support(id))
            .is_some_and(|s| s.versions.contains(&ContractVersion::V1))
    })
}

impl ConnectionHandler {
    /// Query one online Agent's internal host status and refine `synced` vs
    /// `drifted` vs `unsynced_local` against the Server DB's stored
    /// `bundle_sha256` without ever exposing hashes to callers.
    pub(super) async fn query_refined_host_status(
        &self,
        agent_id: &str,
        rows: &[crate::db::AgyAccountRow],
    ) -> Option<HostAgyAccountStatus> {
        let agent = self.agent_registry.get(agent_id).await?;
        if agent.status != AgentStatus::Online
            || !agent_supports_wire(&agent, WIRE_AGENT_AGY_ACCOUNT_HOST_STATUS)
        {
            return None;
        }
        let req = AgentAgyAccountHostStatusPayload {
            request_id: uuid::Uuid::new_v4().to_string(),
        };
        let resp = self
            .agent_command_with_timeout(
                agent_id,
                WIRE_AGENT_AGY_ACCOUNT_HOST_STATUS,
                serde_json::to_value(req).unwrap_or_else(|_| json!({})),
                AGY_HOST_STATUS_TIMEOUT,
            )
            .await
            .ok()?;
        let parsed: AgentAgyAccountHostStatusResponse = serde_json::from_value(json!({
            "host_status": resp.get("host_status").cloned()?,
            "observed_bundle_sha256": resp.get("observed_bundle_sha256").cloned(),
        }))
        .ok()?;
        let mut status = parsed.host_status;
        if let Some(obs_sha) = parsed.observed_bundle_sha256.as_deref() {
            if let Some(active_id) = status.active_account_id.as_deref() {
                if let Some(row) = rows.iter().find(|r| r.account_id == active_id) {
                    status.status = if row.bundle_sha256 == obs_sha
                        && Some(row.bundle_generation) == status.active_bundle_generation
                    {
                        HostAgyAccountObservationStatus::Synced
                    } else {
                        HostAgyAccountObservationStatus::Drifted
                    };
                } else {
                    status.status = HostAgyAccountObservationStatus::UnsyncedLocal;
                }
            }
        }
        Some(status)
    }

    /// Collect `(account_id -> active agent_ids, alias_lower -> active agent_ids)`
    /// across online Agents for `in_use` reporting and delete protection.
    pub(super) async fn collect_online_agy_usage(
        &self,
        rows: &[crate::db::AgyAccountRow],
    ) -> (
        std::collections::BTreeMap<String, Vec<String>>,
        Option<std::collections::HashMap<String, HostAgyAccountStatus>>,
    ) {
        let mut usage: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        let mut statuses = std::collections::HashMap::new();
        let agents = self.agent_registry.list().await;
        for agent in agents {
            if agent.status != AgentStatus::Online
                || !agent_supports_wire(&agent, WIRE_AGENT_AGY_ACCOUNT_HOST_STATUS)
            {
                continue;
            }
            if let Some(hs) = self.query_refined_host_status(&agent.agent_id, rows).await {
                if hs.active_agy_process_count > 0 || hs.active_account_id.is_some() {
                    if let Some(ref acct_id) = hs.active_account_id {
                        let entry = usage.entry(acct_id.clone()).or_default();
                        if !entry.contains(&agent.agent_id) {
                            entry.push(agent.agent_id.clone());
                        }
                    } else if let Some(ref alias) = hs.active_alias {
                        if let Some(row) = rows.iter().find(|r| r.alias.eq_ignore_ascii_case(alias))
                        {
                            let entry = usage.entry(row.account_id.clone()).or_default();
                            if !entry.contains(&agent.agent_id) {
                                entry.push(agent.agent_id.clone());
                            }
                        }
                    }
                }
                statuses.insert(agent.agent_id, hs);
            }
        }
        (usage, Some(statuses))
    }

    /// Ensure `alias` is materialized and active on `agent_id` before launching
    /// a Session, Worker, or Timer that declares `NESSION_AGY_ACCOUNT=<alias>`.
    pub(super) async fn ensure_server_agy_account_active_on_agent(
        &self,
        agent_id: &str,
        alias: &str,
    ) -> Result<
        Option<crate::agy_accounts::activation::AgyActivationOutcome>,
        crate::agy_accounts::activation::AgyActivationRefusal,
    > {
        use crate::agy_accounts::activation::{
            build_activate_request_json, AgyActivationOutcome, AgyActivationRefusal,
            AGY_ACTIVATE_TIMEOUT,
        };
        use nession_protocol::contracts::agy_account::v1::{
            AgyAccountHostConflict, ServerAgyAccountStatus, WIRE_AGENT_AGY_ACCOUNT_ACTIVATE,
        };

        let Some(row) =
            self.agy_accounts
                .get_by_alias(alias)
                .await
                .map_err(|e| AgyActivationRefusal {
                    kind: e.kind,
                    message: e.message,
                    conflict: None,
                    host_status: None,
                })?
        else {
            return Ok(None);
        };

        if row.status == ServerAgyAccountStatus::Revoked {
            return Err(AgyActivationRefusal {
                kind: ServerAgyAccountErrorKind::AgyAccountRevoked,
                message: format!("AGY account `{}` is revoked", row.alias),
                conflict: None,
                host_status: None,
            });
        }

        let agent = self.agent_registry.get(agent_id).await;
        if !agent
            .as_ref()
            .is_some_and(|a| agent_supports_wire(a, WIRE_AGENT_AGY_ACCOUNT_ACTIVATE))
        {
            return Err(AgyActivationRefusal {
                kind: ServerAgyAccountErrorKind::Unavailable,
                message: format!(
                    "Agent `{agent_id}` does not advertise `{WIRE_AGENT_AGY_ACCOUNT_ACTIVATE}` v1"
                ),
                conflict: None,
                host_status: None,
            });
        }

        let bundle = self
            .agy_accounts
            .decrypt_row(&row)
            .map_err(|e| AgyActivationRefusal {
                kind: e.kind,
                message: e.message,
                conflict: None,
                host_status: None,
            })?;

        let req = build_activate_request_json(
            &row.account_id,
            &row.alias,
            row.bundle_generation,
            row.display_identity.as_deref(),
            &bundle.unified_token_b64,
            bundle.unified_session_b64.as_deref(),
            false,
        );

        let resp = self
            .agent_command_with_timeout(
                agent_id,
                WIRE_AGENT_AGY_ACCOUNT_ACTIVATE,
                req,
                AGY_ACTIVATE_TIMEOUT,
            )
            .await
            .map_err(|err| AgyActivationRefusal {
                kind: ServerAgyAccountErrorKind::Unavailable,
                message: format!("failed to activate AGY account on Agent `{agent_id}`: {err}"),
                conflict: None,
                host_status: None,
            })?;

        let success = resp
            .get("success")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let host_status = resp
            .get("host_status")
            .cloned()
            .and_then(|v| serde_json::from_value::<HostAgyAccountStatus>(v).ok());
        if success {
            let already_active = resp
                .get("already_active")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let restarted_idle_server = resp
                .get("restarted_idle_server")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            return Ok(Some(AgyActivationOutcome {
                already_active,
                restarted_idle_server,
                host_status,
            }));
        }

        let error_kind = resp
            .get("error_kind")
            .cloned()
            .and_then(|v| serde_json::from_value::<ServerAgyAccountErrorKind>(v).ok())
            .unwrap_or(ServerAgyAccountErrorKind::Internal);
        let conflict = resp
            .get("conflict")
            .cloned()
            .and_then(|v| serde_json::from_value::<AgyAccountHostConflict>(v).ok());
        let message = resp
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("AGY account activation refused by Agent")
            .to_string();
        Err(AgyActivationRefusal {
            kind: error_kind,
            message,
            conflict,
            host_status,
        })
    }
}
