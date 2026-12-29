//! Shared helpers for the Server Worker V1 Protocol Units (#5770).
//!
//! Owns payload parsing (including fail-closed rejection of duplicate
//! `model`/`account_ref` fields owned by `#170` ENV), `WorkerService`
//! construction, batch provenance lookup, and uniform error replies. Owns no
//! route and no `handle_*` method.

use std::collections::HashMap;
use std::sync::Arc;

use nession_protocol::contracts::worker::v1::{
    reject_forbidden_worker_fields, SessionWorkerProvenance, WorkerErrorKind,
};
use serde_json::{json, Value};

use super::{ConnectionHandler, HandlerAction};
use crate::db::Database;
use crate::registry::{AgentRegistry, SessionInfo, SessionRegistry};
use crate::sandbox_policy::SandboxPolicyCatalog;
use crate::server::command_broker::CommandBroker;
use crate::worker::service::{WorkerService, WorkerServiceError};

impl ConnectionHandler {
    pub(crate) fn worker_service(&self) -> WorkerService {
        WorkerService::new(Arc::clone(&self.db))
    }

    pub(crate) fn db_arc(&self) -> Arc<Database> {
        Arc::clone(&self.db)
    }

    pub(crate) fn agent_registry_arc(&self) -> Arc<AgentRegistry> {
        Arc::clone(&self.agent_registry)
    }

    pub(crate) fn session_registry_arc(&self) -> Arc<SessionRegistry> {
        Arc::clone(&self.session_registry)
    }

    pub(crate) fn command_broker_arc(&self) -> Arc<CommandBroker> {
        Arc::clone(&self.command_broker)
    }

    pub(crate) fn sandbox_policies_arc(&self) -> Arc<SandboxPolicyCatalog> {
        Arc::clone(&self.sandbox_policies)
    }

    pub(crate) async fn broadcast_sessions_snapshot(&self) {
        self.broadcast_sessions().await;
    }

    pub(super) async fn batch_worker_provenance(
        &self,
        sessions: &[SessionInfo],
    ) -> HashMap<(String, String), SessionWorkerProvenance> {
        let pairs: Vec<(String, String)> = sessions
            .iter()
            .filter_map(|s| {
                s.instance_id
                    .as_deref()
                    .map(|iid| (s.session_id.clone(), iid.to_string()))
            })
            .collect();
        if pairs.is_empty() {
            return HashMap::new();
        }
        self.db
            .get_worker_session_provenance_batch(&pairs)
            .await
            .unwrap_or_default()
    }
}

pub(super) fn parse_worker_payload<T: serde::de::DeserializeOwned>(
    id: &str,
    wire: &str,
    payload: Value,
) -> Result<T, HandlerAction> {
    if let Err(err) = reject_forbidden_worker_fields(&payload) {
        return Err(worker_error_reply(id, wire, err.kind, &err.message, None));
    }
    serde_json::from_value(payload).map_err(|err| {
        worker_error_reply(
            id,
            wire,
            WorkerErrorKind::Invalid,
            &format!("Malformed worker payload: {err}"),
            None,
        )
    })
}

pub(super) fn worker_error_reply(
    id: &str,
    wire: &str,
    kind: WorkerErrorKind,
    error: &str,
    current_revision: Option<u64>,
) -> HandlerAction {
    let mut body = json!({
        "success": false,
        "error": error,
        "error_kind": kind.as_str(),
    });
    if let (Some(rev), Some(map)) = (current_revision, body.as_object_mut()) {
        map.insert("current_revision".to_string(), json!(rev));
    }
    super::reply_json(id, wire, body)
}

pub(super) fn worker_service_error_reply(
    id: &str,
    wire: &str,
    err: &WorkerServiceError,
) -> HandlerAction {
    worker_error_reply(id, wire, err.kind, &err.message, err.current_revision)
}

pub(super) fn worker_unauthenticated_reply(id: &str, wire: &str) -> HandlerAction {
    worker_error_reply(
        id,
        wire,
        WorkerErrorKind::Unauthorized,
        "Not authenticated",
        None,
    )
}

pub(super) fn worker_reply<T: serde::Serialize>(id: &str, wire: &str, body: &T) -> HandlerAction {
    super::reply_json(
        id,
        wire,
        serde_json::to_value(body).unwrap_or_else(|_| json!({ "success": false })),
    )
}
