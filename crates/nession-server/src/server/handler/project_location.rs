//! Shared helpers for the unified `server.project.location.*` Protocol Units (#5787).
//!
//! Keeps payload parsing, refusal formatting, live worktree binding annotation,
//! and Agent command relay logic in one owner without defining any `handle_*`
//! methods (enforced by `server-handler-locality`).

use std::time::Duration;

use serde_json::{json, Value};

use crate::server::handler::{reply_json, ConnectionHandler, HandlerAction};
use nession_protocol::contracts::project::v1::{
    is_valid_location_id, is_valid_project_id, ObservedWorktree, WorktreeOwnership,
};

pub(super) const LOCATION_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn location_error_reply(id: &str, wire: &str, kind: &str, error: &str) -> HandlerAction {
    location_error_reply_with_details(id, wire, kind, None, None, error)
}

pub(super) fn location_error_reply_with_details(
    id: &str,
    wire: &str,
    kind: &str,
    reason: Option<&str>,
    current_revision: Option<u64>,
    error: &str,
) -> HandlerAction {
    let mut body = serde_json::Map::new();
    body.insert("success".to_string(), json!(false));
    body.insert("error".to_string(), json!(error));
    body.insert("error_kind".to_string(), json!(kind));
    if let Some(reason) = reason {
        body.insert("reason".to_string(), json!(reason));
    }
    if let Some(rev) = current_revision {
        body.insert("current_revision".to_string(), json!(rev));
    }
    reply_json(id, wire, Value::Object(body))
}

pub(super) fn location_unauth_reply(id: &str, wire: &str) -> HandlerAction {
    location_error_reply(id, wire, "unauthorized", "Not authenticated")
}

pub(super) fn parse_location_payload<T: serde::de::DeserializeOwned>(
    id: &str,
    wire: &str,
    payload: Value,
) -> Result<T, HandlerAction> {
    serde_json::from_value(payload).map_err(|_| {
        location_error_reply(
            id,
            wire,
            "invalid",
            "Malformed project location payload: required fields are missing or invalid",
        )
    })
}

pub(super) fn validate_ids(
    id: &str,
    wire: &str,
    project_id: &str,
    location_id: Option<&str>,
) -> Result<(), HandlerAction> {
    if !is_valid_project_id(project_id) {
        return Err(location_error_reply_with_details(
            id,
            wire,
            "invalid",
            Some("invalid_project_id"),
            None,
            "project_id is not a valid Project identity",
        ));
    }
    if let Some(loc_id) = location_id {
        if !is_valid_location_id(loc_id) {
            return Err(location_error_reply_with_details(
                id,
                wire,
                "invalid",
                Some("invalid_location_id"),
                None,
                "location_id is not a valid loc-<uuid> identity",
            ));
        }
    }
    Ok(())
}

/// Normalize a path for comparing worktree bindings (drops trailing slashes).
pub(super) fn normalize_wt_path(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        "/"
    } else {
        trimmed
    }
}

/// Annotate observed worktrees with live `bound_session_ids[]` and promote
/// `external_discovered` worktrees that have Nession bindings to `attached_existing`.
pub(super) async fn annotate_worktree_bindings(
    handler: &ConnectionHandler,
    location_id: &str,
    worktrees: &mut [ObservedWorktree],
) {
    let Ok(bindings) = handler
        .db
        .list_active_bindings_for_location(location_id)
        .await
    else {
        return;
    };
    let mut live_ids = Vec::new();
    for b in bindings {
        if handler.session_registry.get(&b.session_id).await.is_some() {
            live_ids.push(b);
        }
    }
    for wt in worktrees.iter_mut() {
        let wt_norm = normalize_wt_path(&wt.path);
        let mut bound = Vec::new();
        for b in &live_ids {
            if let Some(bound_wt) = &b.worktree {
                if normalize_wt_path(&bound_wt.path) == wt_norm {
                    bound.push(b.session_id.clone());
                }
            }
        }
        if !bound.is_empty() && wt.ownership == WorktreeOwnership::ExternalDiscovered {
            wt.ownership = WorktreeOwnership::AttachedExisting;
        }
        wt.bound_session_ids = bound;
    }
}

/// Count live active sibling Sessions bound to `worktree_path` on `location_id`,
/// optionally excluding `exclude_session_id` (used during Session kill cleanup).
pub(super) async fn active_worktree_session_count(
    handler: &ConnectionHandler,
    location_id: &str,
    worktree_path: &str,
    exclude_session_id: Option<&str>,
) -> Result<u32, String> {
    let bindings = handler
        .db
        .list_active_bindings_for_location(location_id)
        .await
        .map_err(|e| format!("failed to query active location bindings: {e:#}"))?;
    let target = normalize_wt_path(worktree_path);
    let mut count: u32 = 0;
    for b in bindings {
        if exclude_session_id.is_some_and(|ex| ex == b.session_id) {
            continue;
        }
        let matches = b
            .worktree
            .as_ref()
            .is_some_and(|wt| normalize_wt_path(&wt.path) == target);
        if matches && handler.session_registry.get(&b.session_id).await.is_some() {
            count = count.saturating_add(1);
        }
    }
    Ok(count)
}
