//! Shared reply building and helpers for the Project units (#3021, #5820).
//!
//! One conversion from the persisted row to the versioned contract, and one
//! refusal shape, so the five Project handlers cannot drift from each other or
//! from the contract. This module owns no route and no `handle_*` method.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::db::ProjectRow;
use crate::registry::AgentStatus;
use crate::server::handler::{reply_json, ConnectionHandler, HandlerAction};
use nession_protocol::contracts::project::v1::{
    LocationKind, Project, ProjectLocation, ProjectSessionDefaults, ProjectValidationError,
};

/// Stable idempotency scope for authenticated Server-level Project/Location
/// creates (#5820). Consistent across reconnects and process restarts.
pub(super) const AUTHENTICATED_IDEMPOTENCY_SCOPE: &str = "server:authenticated";

/// Compute a deterministic SHA-256 hex digest over normalized JSON input.
pub(super) fn normalized_payload_hash<T: Serialize>(value: &T) -> anyhow::Result<String> {
    let bytes = serde_json::to_vec(value)?;
    let digest = Sha256::digest(bytes);
    Ok(format!("sha256:{digest:x}"))
}

/// Validate an optional caller-supplied UUID `request_id`.
pub(super) fn parse_optional_request_id(
    raw: Option<&str>,
) -> Result<Option<String>, (&'static str, &'static str)> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(("invalid_request_id", "request_id must be a valid UUID"));
    }
    let parsed = uuid::Uuid::parse_str(trimmed)
        .map_err(|_| ("invalid_request_id", "request_id must be a valid UUID"))?;
    Ok(Some(parsed.hyphenated().to_string()))
}

/// Map a [`ProjectValidationError`] into `(error_kind, optional_reason)`.
pub(super) fn classify_validation_error(
    error: &ProjectValidationError,
) -> (&'static str, Option<&'static str>) {
    match error {
        ProjectValidationError::InvalidProjectId => ("invalid", Some("invalid_project_id")),
        ProjectValidationError::InvalidLocationId => ("invalid", Some("invalid_location_id")),
        ProjectValidationError::DuplicateLocation { .. } => {
            ("conflict", Some("duplicate_location"))
        }
        _ => ("invalid", None),
    }
}

/// Project as the wire carries it.
pub(super) fn project_from_row(row: &ProjectRow) -> Project {
    Project {
        project_id: row.project_id.clone(),
        revision: u64::try_from(row.revision.max(1)).unwrap_or(1),
        name: row.name.clone(),
        description: row.description.clone(),
        source: row.source.clone(),
        locations: row.locations.clone(),
        session_defaults: row.session_defaults.clone(),
        image_digest: row.image_digest.clone(),
        // Timestamps are minted by `chrono::Utc::now().timestamp()` and are
        // non-negative; a negative stored value is corrupt state, and reporting
        // it as 0 keeps the reply inside the contract rather than failing it.
        created_at: u64::try_from(row.created_at).unwrap_or(0),
        updated_at: u64::try_from(row.updated_at).unwrap_or(0),
    }
}

pub(super) fn project_json(row: &ProjectRow) -> Value {
    serde_json::to_value(project_from_row(row)).unwrap_or(Value::Null)
}

/// A successful read/mutation reply carrying the Project.
pub(super) fn project_success_reply(id: &str, wire: &str, row: &ProjectRow) -> HandlerAction {
    reply_json(
        id,
        wire,
        json!({ "success": true, "project": project_json(row) }),
    )
}

/// A successful mutation reply carrying the Project plus optional non-fatal
/// warnings and idempotency replay flag (#5820).
pub(super) fn project_success_reply_with_meta(
    id: &str,
    wire: &str,
    project: &Project,
    warnings: &[String],
    replayed: Option<bool>,
) -> HandlerAction {
    let mut body = serde_json::Map::new();
    body.insert("success".to_string(), json!(true));
    body.insert(
        "project".to_string(),
        serde_json::to_value(project).unwrap_or(Value::Null),
    );
    if !warnings.is_empty() {
        body.insert("warnings".to_string(), json!(warnings));
    }
    if let Some(replayed) = replayed {
        body.insert("replayed".to_string(), json!(replayed));
    }
    reply_json(id, wire, Value::Object(body))
}

/// A successful reply that only reports the operation outcome.
pub(super) fn project_success_reply_without_project(id: &str, wire: &str) -> HandlerAction {
    reply_json(id, wire, json!({ "success": true }))
}

/// A deterministic refusal. `kind` is `invalid`, `not_found`, `conflict`,
/// `unauthorized` or `unavailable`; `error` is the user-facing detail.
pub(super) fn project_error_reply(id: &str, wire: &str, kind: &str, error: &str) -> HandlerAction {
    project_error_reply_with_details(id, wire, kind, None, None, error)
}

/// A deterministic refusal carrying an optional bounded `reason` and
/// `current_revision` for optimistic-concurrency recovery (#5820).
pub(super) fn project_error_reply_with_details(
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

/// The standard unauthenticated refusal for a Project unit.
pub(super) fn project_unauthenticated_reply(id: &str, wire: &str) -> HandlerAction {
    project_error_reply(id, wire, "unauthorized", "Not authenticated")
}

/// Parse a Project payload, or return the deterministic invalid refusal.
pub(super) fn parse_project_payload<T: serde::de::DeserializeOwned>(
    id: &str,
    wire: &str,
    payload: Value,
) -> Result<T, HandlerAction> {
    serde_json::from_value(payload).map_err(|_| {
        project_error_reply(
            id,
            wire,
            "invalid",
            "Malformed project payload: required fields are missing or have the wrong type",
        )
    })
}

/// A stored-read or stored-write failure: log the cause, never leak it.
pub(super) fn project_unavailable_reply(id: &str, wire: &str, what: &str) -> HandlerAction {
    project_error_reply(id, wire, "unavailable", what)
}

/// Collect non-fatal advisory warnings for referenced Agents, ENV profile
/// names, and EROFS image digests (#5820).
///
/// Read-only and secret-safe: checks existence only and NEVER reads, logs, or
/// returns ENV file contents, and never fails offline-Agent declarations.
pub(super) async fn collect_project_reference_warnings(
    handler: &ConnectionHandler,
    locations: &[ProjectLocation],
    session_defaults: Option<&ProjectSessionDefaults>,
    image_digest: Option<&str>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut checked_agents = BTreeSet::new();
    let mut checked_digests = BTreeSet::new();

    if let Some(digest) = image_digest {
        checked_digests.insert(digest.to_owned());
    }

    for loc in locations {
        if checked_agents.insert(loc.agent_id().to_owned()) {
            let status = handler
                .agent_registry
                .get(loc.agent_id())
                .await
                .map(|a| a.status);
            match status {
                Some(AgentStatus::Online) => {}
                Some(_) => warnings.push(format!(
                    "Referenced Agent `{}` is currently offline; declaration was saved without live verification.",
                    loc.agent_id()
                )),
                None => warnings.push(format!(
                    "Referenced Agent `{}` is not currently registered; declaration was saved without live verification.",
                    loc.agent_id()
                )),
            }
        }
        if let LocationKind::Managed {
            base_digest,
            lower_digests,
            toolchains,
            ..
        } = &loc.kind
        {
            if let Some(d) = base_digest {
                checked_digests.insert(d.clone());
            }
            for d in lower_digests {
                checked_digests.insert(d.clone());
            }
            for tc in toolchains {
                checked_digests.insert(tc.digest.clone());
            }
        }
    }

    if let Some(defaults) = session_defaults {
        for env_name in &defaults.env_profile_ids {
            match handler.db.get_env_file(env_name).await {
                Ok(Some(_)) => {}
                Ok(None) => warnings.push(format!(
                    "Referenced Server ENV profile `{env_name}` does not currently exist; create it via `nession_server_env_write` before launching Sessions."
                )),
                Err(_) => warnings.push(format!(
                    "Could not verify existence of Server ENV profile `{env_name}`."
                )),
            }
        }
    }

    for digest in checked_digests {
        match handler.db.get_image_by_digest(&digest).await {
            Ok(Some(_)) => {}
            Ok(None) => warnings.push(format!(
                "Referenced EROFS image digest `{digest}` is not currently present in the Server image catalog."
            )),
            Err(_) => warnings.push(format!(
                "Could not verify existence of EROFS image digest `{digest}` in the Server image catalog."
            )),
        }
    }

    warnings
}

/// Convert validated [`NormalizedProjectLocation`] drafts into persisted
/// [`ProjectLocation`] rows owned by `project_id` (#5787).
pub(super) fn materialize_project_locations(
    project_id: &str,
    drafts: Vec<nession_protocol::contracts::project::v1::NormalizedProjectLocation>,
    now: u64,
) -> Vec<nession_protocol::contracts::project::v1::ProjectLocation> {
    use nession_protocol::contracts::project::v1::{
        deterministic_legacy_location_id, LocationKind, ProjectLocation, LOCATION_ID_PREFIX,
    };
    drafts
        .into_iter()
        .map(|draft| {
            let location_id = draft.location_id.unwrap_or_else(|| match &draft.kind {
                LocationKind::Existing { agent_id, path } => {
                    deterministic_legacy_location_id(project_id, agent_id, path)
                }
                LocationKind::Managed { .. } => {
                    format!("{LOCATION_ID_PREFIX}{}", uuid::Uuid::new_v4())
                }
            });
            ProjectLocation {
                location_id,
                project_id: project_id.to_string(),
                name: draft.name,
                is_default: draft.is_default,
                kind: draft.kind,
                checkout_policy: draft.checkout_policy,
                created_at: now,
                updated_at: now,
            }
        })
        .collect()
}
