//! `server.agent.directory.list` — explicit-Agent, bounded directory navigation
//! (#4869).
//!
//! The Server authenticates the client, resolves the named Agent, verifies that
//! that Agent advertises the directory operation, and relays exactly one
//! request to it. It does not cache a listing, synthesize a host path, consult
//! a Session, or fall back to another Agent.

use super::{
    info, json, reply_json, warn, ConnectionHandler, Duration, HandlerAction, ProtocolMessage,
};
use nession_protocol::contracts::directory::v1::{
    effective_directory_limit, is_absolute_agent_path, ClientDirectoryListPayload,
    DirectoryErrorKind, DirectoryListResponse,
};
use nession_protocol::contracts::file::v1::FileEntry;

const DIRECTORY_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

impl ConnectionHandler {
    pub(super) async fn handle_client_agent_directory_list(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let refusal = |kind: DirectoryErrorKind, message: &str| {
            reply_json(
                &id,
                "server.agent.directory.list",
                serde_json::to_value(DirectoryListResponse::refused(kind, message))
                    .unwrap_or_else(|_| json!({ "success": false, "error": "refused" })),
            )
        };
        if !self.authenticated_client {
            return Ok(refusal(
                DirectoryErrorKind::InvalidRequest,
                "Not authenticated",
            ));
        }
        let Ok(payload) = serde_json::from_value::<ClientDirectoryListPayload>(msg.payload) else {
            return Ok(refusal(
                DirectoryErrorKind::InvalidRequest,
                "agent_id and path are required",
            ));
        };
        let agent_id = payload.agent_id.trim();
        if agent_id.is_empty() {
            return Ok(refusal(
                DirectoryErrorKind::InvalidRequest,
                "agent_id is required",
            ));
        }
        // An empty path asks for the Agent's configured file root. A path that
        // is only whitespace is still just a path; the Agent resolves it and
        // answers, rather than the Server guessing a host spelling.
        let limit = effective_directory_limit(payload.limit);
        match self.agent_registry.get(agent_id).await {
            Some(agent) if agent.status == crate::registry::AgentStatus::Online => {
                match agent.protocol_manifest.as_ref() {
                    Some(manifest) if manifest.carries("agent.directory.list") => {}
                    Some(_) => {
                        return Ok(refusal(
                            DirectoryErrorKind::Unsupported,
                            &format!(
                                "Agent '{agent_id}' does not advertise directory discovery; upgrade it"
                            ),
                        ));
                    }
                    None => {
                        return Ok(refusal(
                            DirectoryErrorKind::Unsupported,
                            &format!(
                                "Agent '{agent_id}' advertised no protocol manifest; upgrade it"
                            ),
                        ));
                    }
                }
            }
            Some(_) => {
                return Ok(refusal(
                    DirectoryErrorKind::Offline,
                    &format!("Agent '{agent_id}' is offline"),
                ));
            }
            None => {
                return Ok(refusal(
                    DirectoryErrorKind::Offline,
                    &format!("Agent '{agent_id}' is not connected to this Server"),
                ));
            }
        }

        info!(
            "Requesting an Agent directory listing: agent_id={agent_id}, path={:?}, limit={limit}",
            payload.path
        );
        match self
            .agent_command_with_timeout(
                agent_id,
                "agent.directory.list",
                json!({ "path": payload.path, "limit": limit }),
                DIRECTORY_COMMAND_TIMEOUT,
            )
            .await
        {
            Ok(response) => Ok(reply_json(
                &id,
                "server.agent.directory.list",
                serde_json::to_value(directory_response_from_agent(&response, limit))
                    .unwrap_or_else(|_| json!({ "success": false, "error": "refused" })),
            )),
            Err(error) => {
                let kind = directory_command_error_kind(&error);
                warn!("Agent directory listing failed: agent_id={agent_id}, error={error}");
                Ok(refusal(kind, &error))
            }
        }
    }
}

/// Translate one Agent command-response into the client-facing answer.
///
/// The Agent owns the filesystem truth; the Server checks the shape it promised
/// (absolute canonical path, directories only, bounded count) and refuses an
/// answer that does not hold it. Filtering an invalid entry out would turn an
/// Agent defect into a silently smaller directory.
pub(super) fn directory_response_from_agent(
    response: &serde_json::Value,
    limit: u32,
) -> DirectoryListResponse {
    if response.get("success").and_then(serde_json::Value::as_bool) != Some(true) {
        let kind = response
            .get("error_kind")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or(DirectoryErrorKind::Failed);
        let message = response
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Agent could not list the directory");
        return DirectoryListResponse::refused(kind, message);
    }

    let path = response
        .get("path")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if !is_absolute_agent_path(path) {
        return DirectoryListResponse::refused(
            DirectoryErrorKind::Failed,
            "Agent returned an invalid canonical directory path",
        );
    }
    let entries = match response.get("entries").cloned() {
        Some(value) => match serde_json::from_value::<Vec<FileEntry>>(value) {
            Ok(entries) => entries,
            Err(error) => {
                warn!("Agent returned an unreadable directory listing: {error}");
                return DirectoryListResponse::refused(
                    DirectoryErrorKind::Failed,
                    "Agent returned an unreadable directory listing",
                );
            }
        },
        None => Vec::new(),
    };
    if entries.len() > limit as usize {
        return DirectoryListResponse::refused(
            DirectoryErrorKind::Failed,
            "Agent returned more directories than the requested limit",
        );
    }
    if entries
        .iter()
        .any(|entry| !entry.is_dir || !is_absolute_agent_path(&entry.full_path))
    {
        return DirectoryListResponse::refused(
            DirectoryErrorKind::Failed,
            "Agent returned a non-directory or non-absolute entry",
        );
    }
    DirectoryListResponse {
        repository: None,
        success: true,
        path: Some(path.to_string()),
        entries,
        truncated: response
            .get("truncated")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        error: None,
        error_kind: None,
    }
}

/// Classify a failed Server→Agent command into the vocabulary the UI gates on.
fn directory_command_error_kind(error: &str) -> DirectoryErrorKind {
    let lower = error.to_lowercase();
    if lower.contains("timeout") {
        DirectoryErrorKind::Timeout
    } else if lower.contains("offline")
        || lower.contains("disconnected")
        || lower.contains("no control connection")
        || lower.contains("not connected")
    {
        DirectoryErrorKind::Offline
    } else {
        DirectoryErrorKind::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, full_path: &str, is_dir: bool) -> serde_json::Value {
        serde_json::to_value(FileEntry {
            name: name.to_string(),
            path: name.to_string(),
            full_path: full_path.to_string(),
            is_dir,
            size: 0,
            modified: 0,
            mime_type: if is_dir {
                "inode/directory".to_string()
            } else {
                "text/plain".to_string()
            },
            is_binary: false,
        })
        .unwrap()
    }

    #[test]
    fn a_valid_agent_answer_is_relayed_unchanged() {
        let agent = json!({
            "success": true,
            "path": "/Users/me/code",
            "entries": [entry("nession", "/Users/me/code/nession", true)],
            "truncated": true,
        });
        let response = directory_response_from_agent(&agent, 10);
        assert!(response.success);
        assert_eq!(response.path.as_deref(), Some("/Users/me/code"));
        assert_eq!(response.entries.len(), 1);
        assert!(response.truncated);
    }

    #[test]
    fn an_invalid_agent_answer_is_refused_rather_than_filtered() {
        let non_directory = json!({
            "success": true,
            "path": "/Users/me/code",
            "entries": [entry("a.txt", "/Users/me/code/a.txt", false)],
        });
        assert_eq!(
            directory_response_from_agent(&non_directory, 10).error_kind,
            Some(DirectoryErrorKind::Failed)
        );

        let relative_entry = json!({
            "success": true,
            "path": "/Users/me/code",
            "entries": [entry("code", "code", true)],
        });
        assert_eq!(
            directory_response_from_agent(&relative_entry, 10).error_kind,
            Some(DirectoryErrorKind::Failed)
        );

        let over_limit = json!({
            "success": true,
            "path": "/Users/me/code",
            "entries": [
                entry("a", "/Users/me/code/a", true),
                entry("b", "/Users/me/code/b", true),
            ],
        });
        assert_eq!(
            directory_response_from_agent(&over_limit, 1).error_kind,
            Some(DirectoryErrorKind::Failed)
        );

        let relative_path = json!({
            "success": true,
            "path": "code",
            "entries": [],
        });
        assert_eq!(
            directory_response_from_agent(&relative_path, 10).error_kind,
            Some(DirectoryErrorKind::Failed)
        );
    }

    #[test]
    fn an_agent_refusal_keeps_its_kind_and_message() {
        let agent = json!({
            "success": false,
            "error_kind": "permission_denied",
            "error": "failed to read directory: Permission denied (os error 13)",
        });
        let response = directory_response_from_agent(&agent, 10);
        assert!(!response.success);
        assert_eq!(
            response.error_kind,
            Some(DirectoryErrorKind::PermissionDenied)
        );
        assert!(response.error.unwrap().contains("Permission denied"));
    }

    #[test]
    fn command_failures_are_classified_without_guessing_an_agent_answer() {
        assert_eq!(
            directory_command_error_kind("Timeout waiting for agent response"),
            DirectoryErrorKind::Timeout
        );
        assert_eq!(
            directory_command_error_kind("Agent disconnected"),
            DirectoryErrorKind::Offline
        );
        assert_eq!(
            directory_command_error_kind("the Agent has no control connection"),
            DirectoryErrorKind::Offline
        );
        assert_eq!(
            directory_command_error_kind("something else"),
            DirectoryErrorKind::Failed
        );
    }
}
