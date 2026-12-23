//! `nession agent doctor` — read-only MCP & registration capability diagnostics (#5647).
//!
//! Distinguishes:
//! - `disabled_no_manifest`: MCP disabled (`[mcp] enabled = false`) or no MCP Tool manifest published;
//! - `manifest_unreadable_or_incompatible`: manifest published, but unreadable/invalid or with incompatible/zero compatible tools;
//! - `manifest_validated`: manifest published and validated with compatible tools.
//!
//! Never creates tokens, modifies config files, or starts background processes.

use crate::configuration::{self, ConfigSelection, ConfigTarget};
use crate::lifecycle::{discovery, pid_file};
use anyhow::Result;
use nession_agent::config::AgentConfig;
use nession_protocol::contracts::mcp::v1::{
    McpAgentCapability, McpToolCapabilityState, McpToolsListResponse,
};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Canonical classification of an Agent's MCP Tool manifest state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpManifestState {
    /// Embedded MCP is disabled or the Agent published no MCP Tool manifest.
    DisabledNoManifest,
    /// A manifest was published, but failed validation or has incompatible /
    /// zero compatible tools.
    ManifestUnreadableOrIncompatible,
    /// A validated MCP Tool manifest is published with compatible tools.
    ManifestValidated,
    /// Server-side manifest state was not checked (no server URL or unreachable).
    NotChecked,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentDoctorReport {
    pub process_status: String,
    pub pid: Option<u32>,
    pub release_version: Option<String>,
    pub config_source: String,
    pub agent_id: Option<String>,
    pub mcp_enabled: bool,
    pub mcp_path: String,
    pub inbound_token_present: bool,
    pub inbound_token_source: String,
    pub manifest_state: McpManifestState,
    pub manifest_valid: Option<bool>,
    pub total_tools: usize,
    pub compatible_tools: usize,
    pub incompatible_tools: usize,
    pub server_checked: bool,
    pub detail: String,
}

/// Classify a Server `McpToolsListResponse` for `agent_id`, explicitly
/// distinguishing "MCP disabled / no manifest published" from "manifest
/// published but unreadable/incompatible" and "manifest validated".
pub fn classify_server_manifest(
    agent_id: &str,
    mcp_enabled: bool,
    response: &McpToolsListResponse,
) -> (McpManifestState, Option<bool>, usize, usize, usize, String) {
    let capability = response
        .capabilities
        .iter()
        .find(|entry| entry.agent_id == agent_id);
    classify_capability_entry(agent_id, mcp_enabled, capability)
}

pub fn classify_capability_entry(
    agent_id: &str,
    mcp_enabled: bool,
    capability: Option<&McpAgentCapability>,
) -> (McpManifestState, Option<bool>, usize, usize, usize, String) {
    let Some(entry) = capability else {
        let detail = if !mcp_enabled {
            format!(
                "Agent '{agent_id}' has embedded MCP disabled ([mcp] enabled = false); \
                 no MCP Tool manifest is published and Server-routed contributed tools \
                 are unavailable."
            )
        } else {
            format!(
                "Agent '{agent_id}' has published no MCP Tool manifest to the Server \
                 (MCP disabled in live process, not yet registered, or pre-MCP release)."
            )
        };
        return (McpManifestState::DisabledNoManifest, None, 0, 0, 0, detail);
    };

    let total_tools = entry.tools.len();
    let compatible_tools = entry
        .tools
        .iter()
        .filter(|tool| tool.state == McpToolCapabilityState::Compatible)
        .count();
    let incompatible_tools = entry
        .tools
        .iter()
        .filter(|tool| {
            matches!(
                tool.state,
                McpToolCapabilityState::Incompatible
                    | McpToolCapabilityState::Invalid
                    | McpToolCapabilityState::Unapproved
            )
        })
        .count();

    if !entry.manifest_valid {
        return (
            McpManifestState::ManifestUnreadableOrIncompatible,
            Some(false),
            total_tools,
            compatible_tools,
            incompatible_tools,
            format!(
                "Agent '{agent_id}' published an MCP Tool manifest, but the Server could \
                 not validate it (manifest_valid=false, tools={total_tools}, compatible={compatible_tools})."
            ),
        );
    }

    if compatible_tools == 0 || incompatible_tools > 0 {
        return (
            McpManifestState::ManifestUnreadableOrIncompatible,
            Some(true),
            total_tools,
            compatible_tools,
            incompatible_tools,
            format!(
                "Agent '{agent_id}' published a manifest with incompatible or unusable \
                 tools (tools={total_tools}, compatible={compatible_tools}, incompatible={incompatible_tools})."
            ),
        );
    }

    (
        McpManifestState::ManifestValidated,
        Some(true),
        total_tools,
        compatible_tools,
        incompatible_tools,
        format!(
            "Agent '{agent_id}' published a validated MCP Tool manifest \
             (tools={total_tools}, compatible={compatible_tools})."
        ),
    )
}

fn inspect_inbound_token_readonly(config_path: &Path, configured: &str) -> (bool, String) {
    if !configured.trim().is_empty() {
        return (true, "config".to_string());
    }
    let token_file = nession_agent::token::token_path(config_path);
    match std::fs::read_to_string(&token_file) {
        Ok(content) if !content.trim().is_empty() => {
            (true, format!("persisted ({})", token_file.display()))
        }
        Ok(_) => (false, format!("empty ({})", token_file.display())),
        Err(_) => (false, format!("missing ({})", token_file.display())),
    }
}

fn resolve_agent_id_readonly(config: &AgentConfig) -> Option<String> {
    if !config.agent_id.trim().is_empty() {
        return Some(config.agent_id.trim().to_string());
    }
    let path = nession_common::paths::agent_identity_path().ok()?;
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub async fn run(pid_file_path: Option<String>, config: Option<String>, json: bool) -> Result<()> {
    let state = pid_file::StateFiles::from_cli(pid_file_path, pid_file::Component::Agent)?;
    let observed = discovery::observe(&state, pid_file::Component::Agent);

    let (process_status, pid, release_version, recorded_config, live_mcp_enabled, live_mcp_path) =
        match observed {
            Ok(discovery::Observation::Running(running)) => {
                let id = &running.identity;
                let status = if id.attempt.is_some() && !id.serving {
                    "starting"
                } else {
                    "running"
                };
                let cfg = match &id.config_source {
                    pid_file::ConfigRecord::File(path) => Some(PathBuf::from(path)),
                    _ => None,
                };
                (
                    status.to_string(),
                    Some(id.pid),
                    id.release_version.clone(),
                    cfg,
                    id.mcp_enabled,
                    id.mcp_path.clone(),
                )
            }
            Ok(discovery::Observation::Stopped) => {
                ("stopped".to_string(), None, None, None, None, None)
            }
            Err(_) => ("unknown".to_string(), None, None, None, None, None),
        };

    let explicit_config = config.or_else(|| {
        recorded_config
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
    });
    let selection = ConfigSelection::resolve(ConfigTarget::Agent, explicit_config)?;
    let loaded = configuration::load_agent(&selection, &None, &None)?;
    let agent_config = loaded.config;
    let config_source = configuration::describe_origin(&selection.path, loaded.from_file);
    let mcp_enabled = live_mcp_enabled.unwrap_or(agent_config.mcp.enabled);
    let mcp_path = live_mcp_path.unwrap_or_else(|| agent_config.mcp.path.clone());
    let (inbound_token_present, inbound_token_source) =
        inspect_inbound_token_readonly(&selection.path, &agent_config.agent_token);
    let agent_id = resolve_agent_id_readonly(&agent_config);

    let mut report = AgentDoctorReport {
        process_status,
        pid,
        release_version,
        config_source,
        agent_id: agent_id.clone(),
        mcp_enabled,
        mcp_path,
        inbound_token_present,
        inbound_token_source,
        manifest_state: if !mcp_enabled {
            McpManifestState::DisabledNoManifest
        } else {
            McpManifestState::NotChecked
        },
        manifest_valid: None,
        total_tools: 0,
        compatible_tools: 0,
        incompatible_tools: 0,
        server_checked: false,
        detail: if !mcp_enabled {
            "Embedded MCP is disabled ([mcp] enabled = false); no MCP Tool manifest will be \
             published and Server-routed contributed tools will be unavailable."
                .to_string()
        } else if !inbound_token_present {
            "Embedded MCP is enabled, but no inbound agent_token is configured or persisted \
             yet (runtime will provision a durable token on start, or fail closed if empty)."
                .to_string()
        } else {
            "Embedded MCP is enabled with a configured/persisted inbound token.".to_string()
        },
    };

    if !agent_config.server_url.trim().is_empty() {
        if let Some(ref id) = agent_id {
            match crate::connection::connect(&agent_config.server_url, &agent_config.auth_token)
                .await
            {
                Ok(mut client) => {
                    let result = client.list_mcp_tools().await;
                    let _ = client.close().await;
                    match result {
                        Ok(response) => {
                            let (
                                manifest_state,
                                manifest_valid,
                                total_tools,
                                compatible_tools,
                                incompatible_tools,
                                detail,
                            ) = classify_server_manifest(id, mcp_enabled, &response);
                            report.manifest_state = manifest_state;
                            report.manifest_valid = manifest_valid;
                            report.total_tools = total_tools;
                            report.compatible_tools = compatible_tools;
                            report.incompatible_tools = incompatible_tools;
                            report.server_checked = true;
                            report.detail = detail;
                        }
                        Err(error) => {
                            report.detail = format!(
                                "{} (Server MCP capability query failed: {error})",
                                report.detail
                            );
                        }
                    }
                }
                Err(error) => {
                    report.detail = format!(
                        "{} (Server '{}' unreachable: {error})",
                        report.detail, agent_config.server_url
                    );
                }
            }
        }
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("Process: {}", report.process_status);
        if let Some(pid) = report.pid {
            println!("PID: {pid}");
        }
        println!(
            "Release: {}",
            report.release_version.as_deref().unwrap_or("unknown")
        );
        println!("Config: {}", report.config_source);
        if let Some(ref id) = report.agent_id {
            println!("Agent ID: {id}");
        }
        println!(
            "MCP: {} (path: {})",
            if report.mcp_enabled {
                "enabled"
            } else {
                "disabled"
            },
            report.mcp_path
        );
        println!(
            "Inbound token: {} ({})",
            if report.inbound_token_present {
                "present"
            } else {
                "absent"
            },
            report.inbound_token_source
        );
        println!(
            "MCP manifest state: {}",
            match report.manifest_state {
                McpManifestState::DisabledNoManifest => "disabled_no_manifest",
                McpManifestState::ManifestUnreadableOrIncompatible =>
                    "manifest_unreadable_or_incompatible",
                McpManifestState::ManifestValidated => "manifest_validated",
                McpManifestState::NotChecked => "not_checked",
            }
        );
        if report.server_checked {
            println!(
                "Manifest tools: total={}, compatible={}, incompatible={}",
                report.total_tools, report.compatible_tools, report.incompatible_tools
            );
        }
        println!("Detail: {}", report.detail);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_protocol::contracts::mcp::v1::{McpToolCapability, McpToolManifest};

    fn empty_response(capabilities: Vec<McpAgentCapability>) -> McpToolsListResponse {
        McpToolsListResponse {
            manifest: McpToolManifest::new(Vec::new()),
            capabilities,
            capability_revision: None,
        }
    }

    #[test]
    fn classifies_disabled_or_missing_manifest_separately_from_incompatible() {
        let response = empty_response(Vec::new());
        let (state, valid, total, compat, incompat, detail) =
            classify_server_manifest("agent-1", false, &response);
        assert_eq!(state, McpManifestState::DisabledNoManifest);
        assert_eq!(valid, None);
        assert_eq!((total, compat, incompat), (0, 0, 0));
        assert!(detail.contains("disabled"), "{detail}");
    }

    #[test]
    fn classifies_unreadable_manifest_separately_from_disabled() {
        let response = empty_response(vec![McpAgentCapability {
            agent_id: "agent-1".to_string(),
            manifest_valid: false,
            software_version: Some("1.5.1".to_string()),
            tools: Vec::new(),
        }]);
        let (state, valid, _total, _compat, _incompat, detail) =
            classify_server_manifest("agent-1", true, &response);
        assert_eq!(state, McpManifestState::ManifestUnreadableOrIncompatible);
        assert_eq!(valid, Some(false));
        assert!(detail.contains("manifest_valid=false"), "{detail}");
    }

    #[test]
    fn classifies_incompatible_tools_as_unreadable_or_incompatible() {
        let response = empty_response(vec![McpAgentCapability {
            agent_id: "agent-1".to_string(),
            manifest_valid: true,
            software_version: Some("1.5.1".to_string()),
            tools: vec![
                McpToolCapability {
                    name: "nession_claude_status".to_string(),
                    state: McpToolCapabilityState::Compatible,
                    reason: None,
                    contract: None,
                },
                McpToolCapability {
                    name: "nession_claude_get_conversation".to_string(),
                    state: McpToolCapabilityState::Incompatible,
                    reason: Some("tool_contract_incompatible".to_string()),
                    contract: None,
                },
            ],
        }]);
        let (state, valid, total, compat, incompat, detail) =
            classify_server_manifest("agent-1", true, &response);
        assert_eq!(state, McpManifestState::ManifestUnreadableOrIncompatible);
        assert_eq!(valid, Some(true));
        assert_eq!((total, compat, incompat), (2, 1, 1));
        assert!(detail.contains("incompatible=1"), "{detail}");
    }

    #[test]
    fn classifies_validated_manifest_with_compatible_tools() {
        let response = empty_response(vec![McpAgentCapability {
            agent_id: "agent-1".to_string(),
            manifest_valid: true,
            software_version: Some("1.5.1".to_string()),
            tools: vec![McpToolCapability {
                name: "nession_claude_status".to_string(),
                state: McpToolCapabilityState::Compatible,
                reason: None,
                contract: None,
            }],
        }]);
        let (state, valid, total, compat, incompat, detail) =
            classify_server_manifest("agent-1", true, &response);
        assert_eq!(state, McpManifestState::ManifestValidated);
        assert_eq!(valid, Some(true));
        assert_eq!((total, compat, incompat), (1, 1, 0));
        assert!(detail.contains("validated"), "{detail}");
    }
}
