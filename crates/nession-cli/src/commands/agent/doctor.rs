//! `nession agent doctor` — read-only MCP & registration capability diagnostics (#5647).
//!
//! Distinguishes:
//! - `disabled_no_manifest`: MCP disabled (`[mcp] enabled = false`) or no MCP Tool manifest published;
//! - `manifest_unreadable_or_incompatible`: manifest published, but unreadable/invalid or with incompatible/zero compatible tools;
//! - `manifest_validated`: manifest published and validated with compatible tools.
//!
//! Never creates tokens, modifies config files, or starts background processes.

use crate::commands::chrome::managed::{
    inspect_default_managed_chrome_extension, ChromeExtensionCompatStatus,
    ChromeExtensionDiagnostics,
};
use crate::configuration::{self, ConfigSelection, ConfigTarget};
use crate::lifecycle::{discovery, pid_file};
use anyhow::Result;
use nession_agent::config::AgentConfig;
use nession_agent::erofs_readiness::{
    inspect_erofs_cache_readonly, inspect_host_readonly, probe_default_erofs_fuse,
    ErofsCacheDiagnostics, ErofsCacheStatus, ErofsFuseDiagnostics, HostDiagnostics,
};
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
    pub host: HostDiagnostics,
    pub erofs_fuse: ErofsFuseDiagnostics,
    pub erofs_cache: ErofsCacheDiagnostics,
    pub chrome_extension: ChromeExtensionDiagnostics,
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
    let host = inspect_host_readonly();
    let erofs_fuse = probe_default_erofs_fuse();
    let erofs_cache = inspect_erofs_cache_readonly(&agent_config);
    let expected_chrome_version = release_version
        .as_deref()
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let chrome_extension = inspect_default_managed_chrome_extension(expected_chrome_version);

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
        host,
        erofs_fuse,
        erofs_cache,
        chrome_extension,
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
        print!("{}", format_doctor_text(&report));
    }

    Ok(())
}

fn cache_status_label(status: ErofsCacheStatus) -> &'static str {
    match status {
        ErofsCacheStatus::Ready => "ready",
        ErofsCacheStatus::NotCreatedCreatable => "not_created_creatable",
        ErofsCacheStatus::NotCreatedUnwritable => "not_created_unwritable",
        ErofsCacheStatus::NotWritable => "not_writable",
        ErofsCacheStatus::WrongOwner => "wrong_owner",
        ErofsCacheStatus::EphemeralFilesystem => "ephemeral_filesystem",
        ErofsCacheStatus::InvalidPath => "invalid_path",
        ErofsCacheStatus::Unresolved => "unresolved",
    }
}

/// Format an `AgentDoctorReport` into deterministic operator-readable text.
pub fn format_doctor_text(report: &AgentDoctorReport) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "Process: {}", report.process_status);
    if let Some(pid) = report.pid {
        let _ = writeln!(out, "PID: {pid}");
    }
    let _ = writeln!(
        out,
        "Release: {}",
        report.release_version.as_deref().unwrap_or("unknown")
    );
    let _ = writeln!(out, "Config: {}", report.config_source);
    if let Some(ref id) = report.agent_id {
        let _ = writeln!(out, "Agent ID: {id}");
    }
    let _ = writeln!(
        out,
        "Host: {}/{} (tmux: {})",
        report.host.os,
        report.host.arch,
        match report.host.tmux_path.as_deref() {
            Some(path) => format!("available ({path})"),
            None => "missing".to_string(),
        }
    );
    if let Some(ref home) = report.host.nession_home {
        let _ = writeln!(out, "NESSION_HOME: {home}");
    }
    let _ = writeln!(
        out,
        "MCP: {} (path: {})",
        if report.mcp_enabled {
            "enabled"
        } else {
            "disabled"
        },
        report.mcp_path
    );
    let _ = writeln!(
        out,
        "Inbound token: {} ({})",
        if report.inbound_token_present {
            "present"
        } else {
            "absent"
        },
        report.inbound_token_source
    );
    let _ = writeln!(
        out,
        "MCP manifest state: {}",
        match report.manifest_state {
            McpManifestState::DisabledNoManifest => "disabled_no_manifest",
            McpManifestState::ManifestUnreadableOrIncompatible => {
                "manifest_unreadable_or_incompatible"
            }
            McpManifestState::ManifestValidated => "manifest_validated",
            McpManifestState::NotChecked => "not_checked",
        }
    );
    if report.server_checked {
        let _ = writeln!(
            out,
            "Manifest tools: total={}, compatible={}, incompatible={}",
            report.total_tools, report.compatible_tools, report.incompatible_tools
        );
    }
    let _ = writeln!(out, "Detail: {}", report.detail);

    let fuse = &report.erofs_fuse;
    let _ = writeln!(
        out,
        "EROFS FUSE: {}",
        if !fuse.platform_supported {
            "unsupported_platform"
        } else if fuse.mount_runtime_ready {
            "ready"
        } else {
            "unavailable"
        }
    );
    if fuse.platform_supported {
        let _ = writeln!(
            out,
            "  erofsfuse: {} ({})",
            if fuse.erofsfuse_available {
                "executable"
            } else {
                "missing"
            },
            fuse.erofsfuse_path
        );
        let _ = writeln!(
            out,
            "  fusermount: {} ({})",
            if fuse.fusermount_available {
                "executable"
            } else {
                "missing"
            },
            fuse.fusermount_path
        );
        let _ = writeln!(
            out,
            "  /dev/fuse: {} ({})",
            if fuse.dev_fuse_accessible {
                "read/write"
            } else {
                "unavailable"
            },
            fuse.dev_fuse_path
        );
        if let Some(ref err) = fuse.dev_fuse_error {
            let _ = writeln!(out, "  /dev/fuse error: {err}");
        }
    }
    if let Some(ref reason) = fuse.mount_runtime_reason {
        let _ = writeln!(out, "  reason: {reason}");
    }
    if !fuse.missing_prerequisites.is_empty() {
        let _ = writeln!(out, "  missing: {}", fuse.missing_prerequisites.join(", "));
    }
    if let Some(ref remediation) = fuse.remediation {
        let _ = writeln!(out, "  remediation: {remediation}");
    }

    let cache = &report.erofs_cache;
    let _ = writeln!(
        out,
        "EROFS cache: {} (path: {}, explicit: {}, exists: {}, writable: {})",
        cache_status_label(cache.status),
        cache.path.as_deref().unwrap_or("unresolved"),
        cache.explicit,
        cache.exists,
        cache.writable
    );
    if let Some(creatable) = cache.creatable {
        let _ = writeln!(out, "  creatable: {creatable}");
    }
    if let Some(ref fs_type) = cache.filesystem_type {
        let _ = writeln!(out, "  filesystem: {fs_type}");
    }
    let _ = writeln!(out, "  detail: {}", cache.detail);
    if let Some(ref remediation) = cache.remediation {
        let _ = writeln!(out, "  remediation: {remediation}");
    }
    let chrome = &report.chrome_extension;
    let _ = writeln!(
        out,
        "Chrome extension: {}",
        match chrome.status {
            ChromeExtensionCompatStatus::NotInstalled => "not installed".to_string(),
            ChromeExtensionCompatStatus::Compatible => format!(
                "compatible (ext {}, Nession {})",
                chrome.extension_version.as_deref().unwrap_or("unknown"),
                chrome.compatible_nession.as_deref().unwrap_or("unknown")
            ),
            ChromeExtensionCompatStatus::Mismatch => format!(
                "mismatch (ext {}, requires Nession {}, current {})",
                chrome.extension_version.as_deref().unwrap_or("unknown"),
                chrome.compatible_nession.as_deref().unwrap_or("unknown"),
                chrome.expected_nession_version
            ),
            ChromeExtensionCompatStatus::Unreadable => "unreadable".to_string(),
        }
    );
    if matches!(
        chrome.status,
        ChromeExtensionCompatStatus::Mismatch | ChromeExtensionCompatStatus::Unreadable
    ) {
        let _ = writeln!(out, "  Warning: {}", chrome.detail);
        if let Some(ref remediation) = chrome.remediation {
            let _ = writeln!(out, "  Remediation: {remediation}");
        }
    }
    out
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

    fn base_report(
        erofs_fuse: ErofsFuseDiagnostics,
        erofs_cache: ErofsCacheDiagnostics,
    ) -> AgentDoctorReport {
        AgentDoctorReport {
            process_status: "stopped".to_string(),
            pid: None,
            release_version: Some("1.6.0".to_string()),
            config_source: "built-in defaults".to_string(),
            agent_id: Some("agent-1".to_string()),
            mcp_enabled: true,
            mcp_path: "/mcp".to_string(),
            inbound_token_present: true,
            inbound_token_source: "config".to_string(),
            manifest_state: McpManifestState::NotChecked,
            manifest_valid: None,
            total_tools: 0,
            compatible_tools: 0,
            incompatible_tools: 0,
            server_checked: false,
            detail: "ok".to_string(),
            host: HostDiagnostics {
                os: "linux".to_string(),
                arch: "x86_64".to_string(),
                nession_home: Some("/var/lib/nession".to_string()),
                tmux_available: true,
                tmux_path: Some("/usr/bin/tmux".to_string()),
            },
            erofs_fuse,
            erofs_cache,
            chrome_extension: ChromeExtensionDiagnostics {
                status: ChromeExtensionCompatStatus::NotInstalled,
                expected_nession_version: "1.6.0".to_string(),
                extension_version: None,
                compatible_nession: None,
                load_path: None,
                detail: "Managed Chrome extension is not installed.".to_string(),
                remediation: None,
            },
        }
    }

    fn ready_cache() -> ErofsCacheDiagnostics {
        ErofsCacheDiagnostics {
            path: Some("/var/lib/nession/erofs".to_string()),
            explicit: false,
            exists: true,
            writable: true,
            creatable: None,
            filesystem_type: Some("ext4".to_string()),
            status: ErofsCacheStatus::Ready,
            detail: "EROFS cache directory exists and is writable".to_string(),
            remediation: None,
        }
    }

    #[test]
    fn doctor_text_and_json_report_missing_erofsfuse_remediation() {
        let fuse = ErofsFuseDiagnostics::from_linux_probe(
            false,
            Some("erofsfuse is not executable".to_string()),
            vec!["erofsfuse".to_string()],
            "erofsfuse".to_string(),
            false,
            "fusermount3".to_string(),
            true,
            "/dev/fuse".to_string(),
            true,
            None,
        );
        let report = base_report(fuse, ready_cache());
        let text = format_doctor_text(&report);
        assert!(
            text.contains("Host: linux/x86_64 (tmux: available (/usr/bin/tmux))"),
            "{text}"
        );
        assert!(text.contains("EROFS FUSE: unavailable"), "{text}");
        assert!(text.contains("erofsfuse: missing (erofsfuse)"), "{text}");
        assert!(
            text.contains("fusermount: executable (fusermount3)"),
            "{text}"
        );
        assert!(text.contains("/dev/fuse: read/write (/dev/fuse)"), "{text}");
        assert!(text.contains("deploy/build-erofs-utils.sh"), "{text}");
        assert!(text.contains("EROFS cache: ready"), "{text}");

        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["erofs_fuse"]["mount_runtime_ready"], false);
        assert_eq!(
            json["erofs_fuse"]["missing_prerequisites"],
            serde_json::json!(["erofsfuse"])
        );
        assert!(json["erofs_fuse"]["remediation"]
            .as_str()
            .unwrap()
            .contains("deploy/build-erofs-utils.sh"));
        assert_eq!(json["erofs_cache"]["status"], "ready");
        assert_eq!(json["host"]["tmux_available"], true);
    }

    #[test]
    fn doctor_text_reports_ready_linux_host_and_non_linux_honestly() {
        let ready = base_report(
            ErofsFuseDiagnostics::from_linux_probe(
                true,
                None,
                Vec::new(),
                "/usr/local/bin/erofsfuse".to_string(),
                true,
                "fusermount3".to_string(),
                true,
                "/dev/fuse".to_string(),
                true,
                None,
            ),
            ready_cache(),
        );
        let text = format_doctor_text(&ready);
        assert!(text.contains("EROFS FUSE: ready"), "{text}");
        assert!(!text.contains("deploy/build-erofs-utils.sh"), "{text}");

        let mut mac = base_report(
            ErofsFuseDiagnostics::unsupported_platform("macos"),
            ready_cache(),
        );
        mac.host.os = "macos".to_string();
        let mac_text = format_doctor_text(&mac);
        assert!(
            mac_text.contains("EROFS FUSE: unsupported_platform"),
            "{mac_text}"
        );
        assert!(mac_text.contains("macos"), "{mac_text}");
    }

    #[test]
    fn doctor_text_reports_missing_fusermount_and_dev_fuse() {
        let report = base_report(
            ErofsFuseDiagnostics::from_linux_probe(
                false,
                Some(
                    "fusermount3 is not executable; /dev/fuse is not readable and writable: denied"
                        .to_string(),
                ),
                vec!["fusermount3".to_string(), "/dev/fuse".to_string()],
                "erofsfuse".to_string(),
                true,
                "fusermount3".to_string(),
                false,
                "/dev/fuse".to_string(),
                false,
                Some("denied".to_string()),
            ),
            ready_cache(),
        );
        let text = format_doctor_text(&report);
        assert!(text.contains("fusermount: missing (fusermount3)"), "{text}");
        assert!(
            text.contains("/dev/fuse: unavailable (/dev/fuse)"),
            "{text}"
        );
        assert!(text.contains("/dev/fuse error: denied"), "{text}");
        assert!(text.contains("missing: fusermount3, /dev/fuse"), "{text}");
    }

    #[test]
    fn doctor_readonly_cache_check_has_zero_side_effects() {
        let temp = tempfile::tempdir().unwrap();
        let cache_dir = temp.path().join("nested/erofs");
        let mut cfg = AgentConfig::default();
        cfg.erofs.storage_dir = Some(cache_dir.display().to_string());
        let diag = nession_agent::erofs_readiness::inspect_erofs_cache_readonly(&cfg);
        assert!(!cache_dir.exists());
        assert!(!temp.path().join("nested").exists());
        assert!(!diag.exists);
        assert_eq!(diag.status, ErofsCacheStatus::NotCreatedCreatable);
    }

    #[test]
    fn doctor_text_and_json_report_chrome_extension_mismatch_warning_5818() {
        let mut report = base_report(
            ErofsFuseDiagnostics::unsupported_platform("macos"),
            ready_cache(),
        );
        assert!(format_doctor_text(&report).contains("Chrome extension: not installed"));

        report.chrome_extension = ChromeExtensionDiagnostics {
            status: ChromeExtensionCompatStatus::Compatible,
            expected_nession_version: "1.9.0".to_string(),
            extension_version: Some("1.9.0".to_string()),
            compatible_nession: Some("1.9.0".to_string()),
            load_path: Some("/tmp/chrome/current".to_string()),
            detail: "Managed Chrome extension 1.9.0 targets Nession 1.9.0.".to_string(),
            remediation: None,
        };
        let ok_text = format_doctor_text(&report);
        assert!(
            ok_text.contains("Chrome extension: compatible (ext 1.9.0, Nession 1.9.0)"),
            "{ok_text}"
        );
        assert!(!ok_text.contains("nession chrome upgrade"), "{ok_text}");

        report.chrome_extension = ChromeExtensionDiagnostics {
            status: ChromeExtensionCompatStatus::Mismatch,
            expected_nession_version: "1.9.0".to_string(),
            extension_version: Some("1.8.0".to_string()),
            compatible_nession: Some("1.8.0".to_string()),
            load_path: Some("/tmp/chrome/current".to_string()),
            detail: "Managed Chrome extension 1.8.0 requires Nession 1.8.0, but current CLI/Agent is 1.9.0.".to_string(),
            remediation: Some(
                crate::commands::chrome::managed::CHROME_UPGRADE_REMEDIATION.to_string(),
            ),
        };
        let mismatch_text = format_doctor_text(&report);
        assert!(
            mismatch_text.contains("Chrome extension: mismatch"),
            "{mismatch_text}"
        );
        assert!(
            mismatch_text.contains("nession chrome upgrade"),
            "{mismatch_text}"
        );
        assert!(
            mismatch_text.contains("chrome://extensions"),
            "{mismatch_text}"
        );
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["chrome_extension"]["status"], "mismatch");
        assert_eq!(json["chrome_extension"]["compatible_nession"], "1.8.0");
        assert_eq!(
            json["chrome_extension"]["expected_nession_version"],
            "1.9.0"
        );
    }
}
