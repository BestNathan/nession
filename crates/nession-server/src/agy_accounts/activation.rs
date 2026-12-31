//! Pre-start ENV `NESSION_AGY_ACCOUNT=<alias>` parsing and Server -> Agent
//! delivery helper shared by Session create, Worker launch, and Timer triggers
//! (#5835).

use nession_protocol::contracts::agy_account::v1::{
    AgentAgyAccountActivatePayload, AgyAccountHostConflict, AgyMaterializationMode,
    HostAgyAccountStatus, ServerAgyAccountErrorKind,
};
use nession_protocol::contracts::env::v1::EnvSnapshot;
use serde_json::json;

/// Canonical environment key selecting a Server-managed AGY account before start.
pub const NESSION_AGY_ACCOUNT_ENV_KEY: &str = "NESSION_AGY_ACCOUNT";

/// Extract the effective `NESSION_AGY_ACCOUNT` value from resolved ENV snapshots
/// using last-wins semantics (matching `assemble_session_environment`).
pub fn extract_agy_account_alias_from_snapshots(snapshots: &[EnvSnapshot]) -> Option<String> {
    let mut selected: Option<String> = None;
    for snapshot in snapshots {
        for (k, v) in &snapshot.vars {
            if k == NESSION_AGY_ACCOUNT_ENV_KEY {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    selected = None;
                } else {
                    selected = Some(trimmed.to_string());
                }
            }
        }
    }
    selected
}

/// Structured outcome of activating a Server-managed AGY account on a target Agent.
#[derive(Debug, Clone)]
pub struct AgyActivationOutcome {
    pub already_active: bool,
    pub restarted_idle_server: bool,
    pub host_status: Option<HostAgyAccountStatus>,
}

/// Structured refusal from pre-start or manual activation.
#[derive(Debug, Clone)]
pub struct AgyActivationRefusal {
    pub kind: ServerAgyAccountErrorKind,
    pub message: String,
    pub conflict: Option<AgyAccountHostConflict>,
    pub host_status: Option<HostAgyAccountStatus>,
}

impl AgyActivationRefusal {
    pub fn format_error(&self) -> String {
        format!("{}: {}", self.kind.as_code(), self.message)
    }
}

/// Internal delivery timeout for Server -> Agent AGY account activation.
pub const AGY_ACTIVATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Build the internal `agent.agy-account.activate` JSON request payload.
/// Caller must ensure this is only ever sent on the authenticated Server -> Agent channel.
pub fn build_activate_request_json(
    account_id: &str,
    alias: &str,
    bundle_generation: u64,
    display_identity: Option<&str>,
    unified_token_b64: &str,
    unified_session_b64: Option<&str>,
    record_sync_only: bool,
) -> serde_json::Value {
    let payload = AgentAgyAccountActivatePayload {
        request_id: uuid::Uuid::new_v4().to_string(),
        account_id: account_id.to_string(),
        alias: alias.to_string(),
        bundle_generation,
        display_identity: display_identity.map(str::to_string),
        unified_token_b64: unified_token_b64.to_string(),
        unified_session_b64: unified_session_b64.map(str::to_string),
        mode: AgyMaterializationMode::HostHome,
        record_sync_only,
    };
    serde_json::to_value(payload).unwrap_or_else(|_| json!({}))
}
