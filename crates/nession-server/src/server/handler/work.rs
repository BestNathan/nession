//! Shared reply building for Work V1 units (#2541).
//!
//! Keeps row-to-contract conversions and refusal shapes in one place without
//! defining any `handle_*` methods (enforced by `server-handler-locality`).

use serde_json::{json, Value};

use crate::db::{NativeWorkRow, WorkSessionBindingRow};
use crate::server::handler::{reply_json, HandlerAction};
use nession_protocol::contracts::work::v1::{NativeWork, WorkSessionBinding};

pub(super) fn native_work_from_row(row: &NativeWorkRow) -> NativeWork {
    NativeWork {
        work_id: row.work_id.clone(),
        title: row.title.clone(),
        description: row.description.clone(),
        status: row.status,
        project_id: row.project_id.clone(),
        location_id: row.location_id.clone(),
        checkout_mode: row.checkout_mode,
        created_at: u64::try_from(row.created_at).unwrap_or(0),
        updated_at: u64::try_from(row.updated_at).unwrap_or(0),
    }
}

pub(super) fn native_work_json(row: &NativeWorkRow) -> Value {
    serde_json::to_value(native_work_from_row(row)).unwrap_or(Value::Null)
}

pub(super) fn work_binding_from_row(row: &WorkSessionBindingRow) -> WorkSessionBinding {
    WorkSessionBinding {
        binding_id: row.binding_id.clone(),
        work_ref_kind: row.work_ref_kind,
        work_ref_key: row.work_ref_key.clone(),
        agent_id: row.agent_id.clone(),
        session_id: row.session_id.clone(),
        instance_id: row.instance_id.clone(),
        relation_state: row.relation_state,
        sort_order: row.sort_order,
        dispatch_meta: row.dispatch_meta.clone(),
        bound_at: u64::try_from(row.bound_at).unwrap_or(0),
        updated_at: u64::try_from(row.updated_at).unwrap_or(0),
    }
}

pub(super) fn work_binding_json(row: &WorkSessionBindingRow) -> Value {
    serde_json::to_value(work_binding_from_row(row)).unwrap_or(Value::Null)
}

pub(super) fn work_success_reply(id: &str, wire: &str, row: &NativeWorkRow) -> HandlerAction {
    reply_json(
        id,
        wire,
        json!({ "success": true, "work": native_work_json(row) }),
    )
}

pub(super) fn work_binding_success_reply(
    id: &str,
    wire: &str,
    row: &WorkSessionBindingRow,
) -> HandlerAction {
    reply_json(
        id,
        wire,
        json!({ "success": true, "binding": work_binding_json(row) }),
    )
}

pub(super) fn work_error_reply(id: &str, wire: &str, kind: &str, error: &str) -> HandlerAction {
    reply_json(
        id,
        wire,
        json!({ "success": false, "error": error, "error_kind": kind }),
    )
}

pub(super) fn work_unauthenticated_reply(id: &str, wire: &str) -> HandlerAction {
    work_error_reply(id, wire, "unauthorized", "Not authenticated")
}

pub(super) fn work_unavailable_reply(id: &str, wire: &str, what: &str) -> HandlerAction {
    work_error_reply(id, wire, "unavailable", what)
}

pub(super) fn parse_work_payload<T: serde::de::DeserializeOwned>(
    id: &str,
    wire: &str,
    payload: Value,
) -> Result<T, HandlerAction> {
    serde_json::from_value(payload).map_err(|_| {
        work_error_reply(
            id,
            wire,
            "invalid",
            "Malformed work payload: required fields are missing or have the wrong type",
        )
    })
}
