//! Configuration and composition for the standalone `nession-mcp` program
//! (`#3264`).
//!
//! The document has two halves because the requirement separates them:
//!
//! * `[mcp]` is the **inbound** endpoint — its own listen address and its own
//!   bearer token.
//! * `[backend.server]` / `[backend.agent]` are **outbound** credentials. They
//!   are explicit; nothing is guessed from the host machine, and the inbound
//!   token is never forwarded to a backend.
//!
//! Agent-owned Session tools route through `[backend.server]` by default, so
//! the Server's authorization and routing apply. An operator may configure an
//! explicit direct-Agent mode instead; there is no implicit fallback between
//! them.
//!
//! ```toml
//! [mcp]
//! listen_address = "127.0.0.1:9090"
//! auth_token = "<mcp-inbound-token>"
//! # allow_query_token = true  # Optional, default false; query credentials need HTTPS.
//!
//! [backend.server]
//! endpoint = "wss://nession.example.com/ws"
//! auth_token = "<server-token>"
//!
//! # Optional: bypass Server routing and manage one Agent directly.
//! [backend.agent]
//! endpoint = "ws://127.0.0.1:19091/ws"
//! auth_token = "<agent-operator-token>"
//! agent_id = "agent-..."
//! ```

use std::env::VarError;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use nession_protocol::contracts::mcp::v1::McpToolManifest;
use serde::Deserialize;
use tracing::{info, warn};

use crate::backend::NodeBackend;
use crate::catalog::McpCatalog;
use crate::protocol;
use crate::remote::{RemoteClusterBackend, RemoteNodeBackend, ServerRoutedNodeBackend};
use crate::service::{allowed_hosts_for_bind, McpService, ServiceConfig};
use crate::skills::{McpSkillContribution, McpSkillPackage, MAX_TRANSFER_BYTES};

/// The standalone document.
#[derive(Debug, Clone, Deserialize)]
pub struct StandaloneConfig {
    /// The inbound MCP endpoint.
    pub mcp: StandaloneMcpConfig,
    /// The outbound backends.
    #[serde(default)]
    pub backend: BackendConfig,
}

/// The inbound endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct StandaloneMcpConfig {
    /// Endpoint path; `/mcp` unless configured.
    #[serde(default = "default_path")]
    pub path: String,
    /// The address this program listens on.
    pub listen_address: String,
    /// The inbound MCP token. Normally supplied as Authorization: Bearer,
    /// or via NESSION_MCP_INBOUND_TOKEN.
    #[serde(default)]
    pub auth_token: String,
    /// Allow the same MCP inbound token in the URL query for headerless clients.
    /// Explicitly opt in; default remains Bearer-only.
    #[serde(default)]
    pub allow_query_token: bool,
    /// Optional TLS certificate for the MCP listener.
    #[serde(default)]
    pub tls_cert_path: Option<String>,
    /// Optional TLS private key for the MCP listener.
    #[serde(default)]
    pub tls_key_path: Option<String>,
    /// Tool execution deadline.
    #[serde(default = "default_tool_timeout")]
    pub tool_timeout_secs: u64,
    /// Concurrent tool executions.
    #[serde(default = "default_max_concurrent_calls")]
    pub max_concurrent_calls: usize,
    /// Browser origins allowed to call the endpoint.
    ///
    /// Empty (the default) refuses every request that presents an `Origin`
    /// header. MCP clients do not send one; a browser-based client must be
    /// named explicitly.
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    /// Override the Host allowlist. Defaults to the listener's own host.
    #[serde(default)]
    pub allowed_hosts: Option<Vec<String>>,
}

fn default_path() -> String {
    protocol::DEFAULT_PATH.to_string()
}

fn default_tool_timeout() -> u64 {
    protocol::DEFAULT_TOOL_TIMEOUT_SECS
}

fn default_max_concurrent_calls() -> usize {
    protocol::DEFAULT_MAX_CONCURRENT_CALLS
}

/// The configured backends.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BackendConfig {
    /// The Nession Server every Server-owned tool uses, and the default route
    /// for Agent-owned Session tools.
    #[serde(default)]
    pub server: Option<ServerBackendConfig>,
    /// The one Agent `nession_agent_*` tools manage directly, if configured.
    #[serde(default)]
    pub agent: Option<AgentBackendConfig>,
}

/// A Server endpoint and its outbound credential.
#[derive(Debug, Clone, Deserialize)]
pub struct ServerBackendConfig {
    /// The Server WebSocket URL.
    pub endpoint: String,
    /// The Server auth token (or NESSION_MCP_BACKEND_SERVER_TOKEN).
    #[serde(default)]
    pub auth_token: String,
    /// Optional per-call request deadline.
    #[serde(default)]
    pub request_timeout_secs: Option<u64>,
    /// How often this host re-reads the Server's capability manifest and
    /// reconciles the published Skills (`#4768`).
    ///
    /// `60` seconds unless configured; `0` disables the refresh, which leaves the
    /// host on the packages it verified at startup. A running host must pick up a
    /// capability upgrade, uninstall or re-registration without a restart, and
    /// this bounded refresh is that fallback — the Server keeps no push channel
    /// for package bytes.
    #[serde(default)]
    pub skill_refresh_secs: Option<u64>,
}

impl ServerBackendConfig {
    /// The refresh interval this document asks for, if any.
    ///
    /// Bounded below so a misconfiguration cannot turn into a request storm
    /// against the Server.
    fn skill_refresh_interval(&self) -> Option<Duration> {
        match self.skill_refresh_secs {
            Some(0) => None,
            Some(seconds) => Some(Duration::from_secs(seconds.max(10))),
            None => Some(Duration::from_secs(60)),
        }
    }
}

/// One Agent endpoint and its operator credential.
#[derive(Debug, Clone, Deserialize)]
pub struct AgentBackendConfig {
    /// The Agent WebSocket URL.
    pub endpoint: String,
    /// The Agent operator token (or NESSION_MCP_BACKEND_AGENT_TOKEN).
    #[serde(default)]
    pub auth_token: String,
    /// The Agent id this host is allowed to manage.
    pub agent_id: String,
}

impl StandaloneConfig {
    /// Load and validate a document.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| anyhow::anyhow!("could not read {}: {error}", path.display()))?;
        let mut config: Self = toml::from_str(&text)
            .map_err(|error| anyhow::anyhow!("could not parse {}: {error}", path.display()))?;
        config.resolve_environment_credentials()?;
        config.validate()?;
        Ok(config)
    }

    /// Resolve only fixed credential sources, never arbitrary TOML interpolation.
    /// Local explicit auth_token fields remain supported; duplicates fail closed.
    fn resolve_environment_credentials(&mut self) -> anyhow::Result<()> {
        resolve_credential(
            &mut self.mcp.auth_token,
            "NESSION_MCP_INBOUND_TOKEN",
            "[mcp].auth_token",
        )?;
        if let Some(server) = &mut self.backend.server {
            resolve_credential(
                &mut server.auth_token,
                "NESSION_MCP_BACKEND_SERVER_TOKEN",
                "[backend.server].auth_token",
            )?;
        }
        if let Some(agent) = &mut self.backend.agent {
            resolve_credential(
                &mut agent.auth_token,
                "NESSION_MCP_BACKEND_AGENT_TOKEN",
                "[backend.agent].auth_token",
            )?;
        }
        Ok(())
    }

    /// Fail closed on a document that cannot authenticate or reach a backend.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.mcp.listen_address.trim().is_empty() {
            anyhow::bail!("[mcp] listen_address is required");
        }
        if self.mcp.auth_token.trim().is_empty() {
            anyhow::bail!(
                "[mcp] auth_token is required: an MCP endpoint with no inbound token is \
                 anonymous, and fail-closed is the requirement"
            );
        }
        if self.mcp.tool_timeout_secs == 0 {
            anyhow::bail!("[mcp] tool_timeout_secs must be greater than zero");
        }
        if self.mcp.max_concurrent_calls == 0 {
            anyhow::bail!("[mcp] max_concurrent_calls must be greater than zero");
        }
        for origin in &self.mcp.allowed_origins {
            if origin != "null" && !origin.starts_with("http://") && !origin.starts_with("https://")
            {
                anyhow::bail!(
                    "[mcp] allowed_origins entries must include a scheme (http:// or https://) or \
                     be \"null\"; got {origin:?}"
                );
            }
        }
        let server = self.backend.server.as_ref().ok_or_else(|| {
            anyhow::anyhow!(
                "[backend.server] is required: Server-owned discovery and the default routed \
                 Agent tools must reach a real Nession Server"
            )
        })?;
        if server.endpoint.trim().is_empty() || server.auth_token.trim().is_empty() {
            anyhow::bail!("[backend.server] endpoint and auth_token are both required");
        }
        if let Some(agent) = &self.backend.agent {
            if agent.endpoint.trim().is_empty()
                || agent.auth_token.trim().is_empty()
                || agent.agent_id.trim().is_empty()
            {
                anyhow::bail!(
                    "[backend.agent] endpoint, auth_token and agent_id are all required when \
                     present"
                );
            }
        }
        self.service_config().validate()?;
        Ok(())
    }

    /// The shared service configuration derived from `[mcp]`.
    pub fn service_config(&self) -> ServiceConfig {
        let allowed_hosts = self
            .mcp
            .allowed_hosts
            .clone()
            .unwrap_or_else(|| allowed_hosts_for_bind(&self.mcp.listen_address));
        ServiceConfig {
            path: self.mcp.path.clone(),
            auth_token: nession_protocol::TokenVerifier::new(self.mcp.auth_token.clone()),
            allow_query_token: self.mcp.allow_query_token,
            tool_timeout: Duration::from_secs(self.mcp.tool_timeout_secs),
            max_concurrent_calls: self.mcp.max_concurrent_calls,
            allowed_origins: self.mcp.allowed_origins.clone(),
            allowed_hosts,
            page_size: crate::protocol::DEFAULT_PAGE_SIZE,
        }
    }

    /// Build the service from explicit backends.
    ///
    /// Before serving, it reads the Server's validated Extension contribution
    /// manifest (`#3778`) so this host advertises the same Tool definitions
    /// the Server does. A Server that cannot answer (offline, or predating the
    /// unit) leaves this host with the baseline catalog: it never invents
    /// contributed Tools, and execution still reports the backend truth.
    pub async fn build_service(&self) -> anyhow::Result<Arc<McpService>> {
        let server = self
            .backend
            .server
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("[backend.server] is required"))?;
        let mut cluster = RemoteClusterBackend::new(&server.endpoint, &server.auth_token);
        if let Some(seconds) = server.request_timeout_secs {
            cluster = cluster.with_request_timeout(Duration::from_secs(seconds));
        }
        let node: Arc<dyn NodeBackend> = match &self.backend.agent {
            Some(agent) => Arc::new(RemoteNodeBackend::new(
                &agent.endpoint,
                &agent.auth_token,
                &agent.agent_id,
            )),
            None => {
                let mut routed = ServerRoutedNodeBackend::new(&server.endpoint, &server.auth_token);
                if let Some(seconds) = server.request_timeout_secs {
                    routed = routed.with_request_timeout(Duration::from_secs(seconds));
                }
                Arc::new(routed)
            }
        };
        let manifest = match cluster.mcp_tool_manifest().await {
            Ok(manifest) => manifest,
            Err(error) => {
                warn!(
                    "the Server did not provide an Extension Tool manifest; advertising the \
                     baseline catalog only: {error}"
                );
                McpToolManifest::new(Vec::new())
            }
        };
        // Publish exactly what the Server verified (`#4768`): the announced
        // packages are fetched by identity and re-checked here, so this host
        // needs neither a source checkout nor a pre-installed capability bundle.
        let cluster = Arc::new(cluster);
        let bundles = resolve_bundles(&cluster, &manifest).await;
        let catalog = match McpCatalog::from_manifest_with_skill_bundles(&manifest, &bundles) {
            Ok(catalog) => catalog,
            Err(error) => {
                warn!(
                    "the Server's Extension Tool manifest is not usable by this host; advertising \
                     the baseline catalog only: {error}"
                );
                McpCatalog::baseline()?
            }
        };
        let catalog = Arc::new(catalog);
        if let Some(interval) = server.skill_refresh_interval() {
            spawn_skill_refresh(Arc::clone(&cluster), Arc::clone(&catalog), interval);
        }
        let service = McpService::with_catalog(self.service_config(), cluster, node, catalog)?;
        Ok(Arc::new(service))
    }

    /// The TLS material, when both halves are configured.
    pub fn tls_material(&self) -> anyhow::Result<Option<(String, String)>> {
        match (&self.mcp.tls_cert_path, &self.mcp.tls_key_path) {
            (Some(cert), Some(key)) if cert.is_empty() && key.is_empty() => Ok(None),
            (Some(cert), Some(key)) if !cert.is_empty() && !key.is_empty() => {
                Ok(Some((cert.clone(), key.clone())))
            }
            (None, None) => Ok(None),
            _ => anyhow::bail!("[mcp] tls_cert_path and tls_key_path must be configured together"),
        }
    }
}

fn resolve_credential(token: &mut String, env_name: &str, field_name: &str) -> anyhow::Result<()> {
    let value = match std::env::var(env_name) {
        Ok(value) => Some(value),
        Err(VarError::NotPresent) => None,
        Err(VarError::NotUnicode(_)) => anyhow::bail!("{env_name} is not valid Unicode"),
    };
    resolve_credential_value(token, value.as_deref(), env_name, field_name)
}

/// Keep fail-closed cases testable without modifying process-wide environment.
fn resolve_credential_value(
    token: &mut String,
    environment_value: Option<&str>,
    env_name: &str,
    field_name: &str,
) -> anyhow::Result<()> {
    if let Some(value) = environment_value {
        if !token.is_empty() {
            anyhow::bail!("{field_name} and {env_name} cannot both supply a credential");
        }
        if value.trim().is_empty() {
            anyhow::bail!("{env_name} credential is missing or empty");
        }
        *token = value.to_string();
    }
    if token.starts_with(concat!("$", "{")) && token.ends_with('}') {
        anyhow::bail!("{field_name} is an unresolved placeholder: supply the fixed credential environment variable");
    }
    Ok(())
}

/// Fetch and re-verify every package the Server advertises (`#4768`).
///
/// A package that is missing, undecodable, structurally invalid or not the exact
/// announced bytes is simply not published here; the announcement still travels
/// so a later refresh can satisfy it.
async fn resolve_bundles(
    cluster: &RemoteClusterBackend,
    manifest: &McpToolManifest,
) -> Vec<McpSkillContribution> {
    let mut bundles = Vec::with_capacity(manifest.skills.len());
    for announcement in &manifest.skills {
        // A package this large cannot arrive in one internal message; asking
        // for it would fail in the transport instead of producing a diagnosis.
        if announcement.byte_size > MAX_TRANSFER_BYTES {
            warn!(
                skill_root = %announcement.root_name,
                bytes = announcement.byte_size,
                bound = MAX_TRANSFER_BYTES,
                "the advertised capability Skill package is above the internal transfer bound"
            );
            continue;
        }
        let payload = match cluster
            .mcp_skill_package(
                &announcement.owner_id,
                &announcement.root_name,
                &announcement.owner_version,
                &announcement.content_digest,
            )
            .await
        {
            Ok(payload) => payload,
            Err(error) => {
                warn!(
                    skill_root = %announcement.root_name,
                    reason = %error.message,
                    "the Server did not provide this capability Skill package"
                );
                continue;
            }
        };
        let bundle = match McpSkillPackage::from_payload(&payload) {
            Ok(bundle) => bundle,
            Err(error) => {
                warn!(
                    skill_root = %announcement.root_name,
                    reason = %error,
                    "the Server's Skill package could not be decoded"
                );
                continue;
            }
        };
        match bundle.validate() {
            Ok(package) => match package.satisfies(announcement) {
                Ok(()) => bundles.push(bundle),
                Err(error) => warn!(
                    skill_root = %announcement.root_name,
                    reason = %error,
                    "the Server's Skill package does not satisfy its announcement"
                ),
            },
            Err(error) => warn!(
                skill_root = %announcement.root_name,
                reason = %error,
                "the Server's Skill package is not publishable here"
            ),
        }
    }
    bundles
}

/// Reconcile the published Skills with the Server while this host runs.
///
/// The loop owns the last state it applied, so an unchanged Server catalog does
/// not advance the local generation — ordinary traffic and unrelated Sessions
/// must never churn it. A failed refresh keeps the previous verified state and
/// retries on the next tick.
fn spawn_skill_refresh(
    cluster: Arc<RemoteClusterBackend>,
    catalog: Arc<McpCatalog>,
    interval: Duration,
) {
    tokio::spawn(async move {
        let weak = Arc::downgrade(&catalog);
        drop(catalog);
        let mut applied: Option<(McpToolManifest, Vec<String>)> = None;
        loop {
            tokio::time::sleep(interval).await;
            let Some(catalog) = weak.upgrade() else {
                return;
            };
            let manifest = match cluster.mcp_tool_manifest().await {
                Ok(manifest) => manifest,
                Err(error) => {
                    warn!(
                        reason = %error.message,
                        "could not re-read the Server's capability manifest"
                    );
                    continue;
                }
            };
            let bundles = resolve_bundles(&cluster, &manifest).await;
            let digests: Vec<String> = bundles
                .iter()
                .filter_map(|bundle| {
                    bundle
                        .validate()
                        .ok()
                        .map(|package| package.content_digest())
                })
                .collect();
            let state = (manifest.clone(), digests);
            if applied.as_ref() == Some(&state) {
                continue;
            }
            match catalog.reconfigure_from_manifest(&manifest, &bundles) {
                Ok(_) => {
                    info!(
                        skills = bundles.len(),
                        "reconciled the published capability Skills with the Server"
                    );
                    applied = Some(state);
                }
                Err(error) => warn!(
                    reason = %error,
                    "could not publish the Server's capability Skills"
                ),
            }
        }
    });
}

#[cfg(test)]
mod credential_tests {
    use super::resolve_credential_value;

    #[test]
    fn env_token_loads_when_toml_token_absent() {
        let mut token = String::new();
        resolve_credential_value(
            &mut token,
            Some("real-token"),
            "NESSION_MCP_INBOUND_TOKEN",
            "[mcp].auth_token",
        )
        .unwrap();
        assert_eq!(token, "real-token");
    }

    #[test]
    fn local_explicit_token_remains_supported() {
        let mut token = "local-token".to_string();
        resolve_credential_value(
            &mut token,
            None,
            "NESSION_MCP_INBOUND_TOKEN",
            "[mcp].auth_token",
        )
        .unwrap();
        assert_eq!(token, "local-token");
    }

    #[test]
    fn duplicate_sources_and_empty_environment_fail_closed() {
        let mut configured = "literal".to_string();
        assert!(resolve_credential_value(
            &mut configured,
            Some("env"),
            "NESSION_MCP_INBOUND_TOKEN",
            "[mcp].auth_token"
        )
        .is_err());
        assert_eq!(configured, "literal");

        let mut missing = String::new();
        assert!(resolve_credential_value(
            &mut missing,
            Some("   "),
            "NESSION_MCP_INBOUND_TOKEN",
            "[mcp].auth_token"
        )
        .is_err());
    }

    #[test]
    fn unresolved_placeholder_is_not_a_valid_bearer_token() {
        let mut token = concat!("$", "{NESSION_MCP_INBOUND_TOKEN}").to_string();
        assert!(resolve_credential_value(
            &mut token,
            None,
            "NESSION_MCP_INBOUND_TOKEN",
            "[mcp].auth_token"
        )
        .is_err());

        let mut another = String::new();
        assert!(resolve_credential_value(
            &mut another,
            Some(concat!("$", "{MISSING}")),
            "NESSION_MCP_INBOUND_TOKEN",
            "[mcp].auth_token"
        )
        .is_err());
    }

    #[test]
    fn credential_free_toml_deserializes_before_injection() {
        let config = "[mcp]\nlisten_address = \"0.0.0.0:9090\"\n[backend.server]\nendpoint = \"ws://server:18080\"\n";
        let parsed: super::StandaloneConfig = toml::from_str(config).unwrap();
        assert!(parsed.mcp.auth_token.is_empty());
        assert!(parsed.backend.server.unwrap().auth_token.is_empty());
    }
}
