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

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::env::VarError;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response};
use http_body::Body as HttpBody;
use http_body_util::combinators::BoxBody;
use nession_protocol::contracts::mcp::v1::{McpSkillAnnouncement, McpToolManifest};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tracing::{info, warn};

use crate::auth::{AccessTokenSigner, StaticRootLoginResolver};
use crate::backend::NodeBackend;
use crate::catalog::McpCatalog;
use crate::http::PrefixedStream;
use crate::oauth::{
    oauth_scope_spec, ClientMetadataFetcher, IssuerUri, OAuthConfigError, OAuthServer,
    OAuthServerConfig, OAuthState, OAuthStateConfig, OAuthTelemetry, SsrfSafeCimdFetcher,
};
use crate::protocol;
use crate::remote::{RemoteClusterBackend, RemoteNodeBackend, ServerRoutedNodeBackend};
use crate::service::{allowed_hosts_for_bind, McpService, ServiceConfig};
use crate::skills::{
    valid_announcement, McpSkillContribution, McpSkillPackage, MAX_TRANSFER_BYTES,
};

/// The standalone document.
#[derive(Debug, Clone, Deserialize)]
pub struct StandaloneConfig {
    /// The inbound MCP endpoint.
    pub mcp: StandaloneMcpConfig,
    /// The outbound backends.
    #[serde(default)]
    pub backend: BackendConfig,
    /// Optional shared OpenTelemetry runtime telemetry (`#4505`).
    /// Disabled by default (`enabled = false`): zero background tasks or egress.
    #[serde(default)]
    pub telemetry: nession_telemetry::TelemetryRuntimeConfig,
}

/// Process-owned telemetry handle composed once by standalone `nession-mcp` (`#4505`).
pub struct StandaloneTelemetry {
    telemetry: nession_telemetry::Telemetry,
    shutdown_deadline: Duration,
}

impl StandaloneTelemetry {
    pub fn handle(&self) -> &nession_telemetry::Telemetry {
        &self.telemetry
    }

    pub fn is_enabled(&self) -> bool {
        self.telemetry.is_enabled()
    }

    /// Flush and shut down the telemetry SDK within its configured bounded deadline.
    pub async fn shutdown(self) -> nession_telemetry::ShutdownDisposition {
        self.telemetry.shutdown(self.shutdown_deadline).await
    }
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
    /// Optional embedded OAuth 2.1 Authorization Server configuration (`#5095`).
    /// Disabled by default.
    #[serde(default)]
    pub oauth: StandaloneOAuthConfig,
}

/// `[mcp.oauth]` configuration for embedded Standalone MCP OAuth (`#5095`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct StandaloneOAuthConfig {
    /// Enable the embedded OAuth Authorization Server and metadata endpoints.
    #[serde(default)]
    pub enabled: bool,
    /// Explicit canonical HTTPS origin-only Authorization Server base URL / issuer
    /// (e.g. `"https://mcp-nession.bestnathan.top"`). Required when `enabled = true`.
    #[serde(default)]
    pub endpoint: Option<String>,
    /// Optional controlled CIMD-only outbound HTTPS CONNECT proxy
    /// (e.g. `"http://192.168.2.98:18443"`). Never sets a global process proxy;
    /// MUST point to a fail-closed CIMD egress dialer that enforces
    /// global-routable IP validation at the actual dialing point.
    #[serde(default)]
    pub client_metadata_proxy: Option<String>,
    /// Optional additional deployment-specific CIDR blocks (e.g. private overlay
    /// networks such as `["15.17.0.0/16", "15.18.0.0/16"]`) denied on direct
    /// CIMD fetches in addition to standard non-global IPv4/IPv6 ranges.
    #[serde(default)]
    pub client_metadata_blocked_cidrs: Vec<String>,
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
        config
            .telemetry
            .apply_env_overrides()
            .map_err(|e| anyhow::anyhow!("invalid telemetry environment override: {e}"))?;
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
        if self.mcp.oauth.enabled {
            self.oauth_server_config()?;
        }
        if let Some(proxy) = &self.mcp.oauth.client_metadata_proxy {
            crate::oauth::validate_cimd_proxy_url(proxy)
                .map_err(|msg| anyhow::anyhow!("[mcp.oauth] {msg}"))?;
        }
        crate::oauth::parse_cimd_blocked_cidrs(&self.mcp.oauth.client_metadata_blocked_cidrs)
            .map_err(|msg| anyhow::anyhow!("[mcp.oauth] {msg}"))?;
        self.telemetry
            .validate(
                nession_telemetry::ServiceRole::Mcp,
                env!("CARGO_PKG_VERSION"),
                &[oauth_scope_spec()],
            )
            .map_err(|e| anyhow::anyhow!("invalid [telemetry] configuration: {e}"))?;
        Ok(())
    }

    /// Initialize the shared native OpenTelemetry SDK once for standalone `nession-mcp`.
    ///
    /// When `[telemetry] enabled = false` (default), creates zero readers,
    /// background tasks, or network clients.
    pub fn init_telemetry(&self) -> anyhow::Result<StandaloneTelemetry> {
        let telemetry = self
            .telemetry
            .build(
                nession_telemetry::ServiceRole::Mcp,
                env!("CARGO_PKG_VERSION"),
                None,
                vec![oauth_scope_spec()],
            )
            .map_err(|e| anyhow::anyhow!("failed to initialize MCP telemetry SDK: {e}"))?;
        Ok(StandaloneTelemetry {
            telemetry,
            shutdown_deadline: self.telemetry.shutdown_deadline(),
        })
    }

    /// Derive the validated OAuth server configuration when `[mcp.oauth].enabled = true`.
    pub fn oauth_server_config(&self) -> Result<Option<OAuthServerConfig>, OAuthConfigError> {
        if !self.mcp.oauth.enabled {
            return Ok(None);
        }
        let endpoint = self
            .mcp
            .oauth
            .endpoint
            .as_deref()
            .ok_or(OAuthConfigError::MissingEndpoint)?;
        let issuer = IssuerUri::parse(endpoint)?;
        let resource = issuer.derive_embedded_resource(&self.mcp.path)?;
        let allowed_hosts = self
            .mcp
            .allowed_hosts
            .clone()
            .unwrap_or_else(|| allowed_hosts_for_bind(&self.mcp.listen_address));
        Ok(Some(OAuthServerConfig::new(
            issuer,
            resource,
            &self.mcp.path,
            allowed_hosts,
            self.mcp.allowed_origins.clone(),
        )))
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
        let bundles = resolve_bundles(&cluster, &manifest, &BTreeMap::new()).await;
        let (catalog, applied_manifest, applied_bundles) =
            match McpCatalog::from_manifest_with_skill_bundles(&manifest, &bundles) {
                Ok(catalog) => (catalog, manifest, bundles),
                Err(error) => {
                    warn!(
                        "the Server's Extension Tool manifest is not usable by this host; \
                         advertising the baseline catalog only: {error}"
                    );
                    (
                        McpCatalog::baseline()?,
                        McpToolManifest::new(Vec::new()),
                        Vec::new(),
                    )
                }
            };
        let catalog = Arc::new(catalog);
        let service = Arc::new(McpService::with_catalog(
            self.service_config(),
            Arc::clone(&cluster) as Arc<dyn crate::ClusterBackend>,
            node,
            catalog,
        )?);
        if let Some(interval) = server.skill_refresh_interval() {
            // The loop starts from the state this host actually applied, so it
            // does not republish an identical generation on its first tick.
            spawn_skill_refresh(
                cluster,
                Arc::downgrade(&service),
                interval,
                (applied_manifest, digests_of(&applied_bundles)),
                verified_by_digest(&applied_bundles),
            );
        }
        Ok(service)
    }

    /// Build the full Standalone HTTP service composing MCP and optional embedded
    /// OAuth (`#5095`).
    pub async fn build_http_service(&self) -> anyhow::Result<Arc<StandaloneHttpService>> {
        self.build_http_service_with_telemetry(None).await
    }

    /// Build the full Standalone HTTP service with an optional process-owned
    /// [`nession_telemetry::Telemetry`] handle (`#4505`).
    pub async fn build_http_service_with_telemetry(
        &self,
        telemetry: Option<&nession_telemetry::Telemetry>,
    ) -> anyhow::Result<Arc<StandaloneHttpService>> {
        let blocked_cidrs =
            crate::oauth::parse_cimd_blocked_cidrs(&self.mcp.oauth.client_metadata_blocked_cidrs)
                .map_err(|msg| anyhow::anyhow!("[mcp.oauth] {msg}"))?;
        let fetcher = match &self.mcp.oauth.client_metadata_proxy {
            Some(raw) => {
                let proxy_url = crate::oauth::validate_cimd_proxy_url(raw)
                    .map_err(|msg| anyhow::anyhow!("[mcp.oauth] {msg}"))?;
                SsrfSafeCimdFetcher::with_proxy(proxy_url).with_blocked_cidrs(blocked_cidrs)
            }
            None => SsrfSafeCimdFetcher::new().with_blocked_cidrs(blocked_cidrs),
        };
        self.build_http_service_with_fetcher_and_telemetry(Arc::new(fetcher), telemetry)
            .await
    }

    /// Build the Standalone HTTP service with an explicit CIMD fetcher (used by tests).
    pub async fn build_http_service_with_fetcher(
        &self,
        fetcher: Arc<dyn ClientMetadataFetcher>,
    ) -> anyhow::Result<Arc<StandaloneHttpService>> {
        self.build_http_service_with_fetcher_and_telemetry(fetcher, None)
            .await
    }

    /// Build the Standalone HTTP service with an explicit CIMD fetcher and
    /// process-owned [`nession_telemetry::Telemetry`] handle (`#4505`).
    pub async fn build_http_service_with_fetcher_and_telemetry(
        &self,
        fetcher: Arc<dyn ClientMetadataFetcher>,
        telemetry: Option<&nession_telemetry::Telemetry>,
    ) -> anyhow::Result<Arc<StandaloneHttpService>> {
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
        let cluster = Arc::new(cluster);
        let bundles = resolve_bundles(&cluster, &manifest, &BTreeMap::new()).await;
        let (catalog, applied_manifest, applied_bundles) =
            match McpCatalog::from_manifest_with_skill_bundles(&manifest, &bundles) {
                Ok(catalog) => (catalog, manifest, bundles),
                Err(error) => {
                    warn!(
                        "the Server's Extension Tool manifest is not usable by this host; \
                         advertising the baseline catalog only: {error}"
                    );
                    (
                        McpCatalog::baseline()?,
                        McpToolManifest::new(Vec::new()),
                        Vec::new(),
                    )
                }
            };
        let catalog = Arc::new(catalog);

        let oauth_telemetry = match telemetry {
            Some(handle) => OAuthTelemetry::from_telemetry(handle)
                .map_err(|e| anyhow::anyhow!("failed to initialize OAuth telemetry: {e}"))?,
            None => OAuthTelemetry::disabled(),
        };
        let service_config = self.service_config();
        let oauth_server = match self.oauth_server_config()? {
            Some(oauth_config) => {
                let signer = AccessTokenSigner::generate_ephemeral()?;
                let resolver = Arc::new(StaticRootLoginResolver::new(
                    service_config.auth_token.clone(),
                ));
                let state = OAuthState::new(OAuthStateConfig::default());
                Some(
                    OAuthServer::new(oauth_config, resolver, fetcher, signer, state)
                        .with_telemetry(oauth_telemetry),
                )
            }
            None => None,
        };
        let resource_authorizer = oauth_server.as_ref().map(OAuthServer::resource_authorizer);
        let mcp = Arc::new(McpService::with_catalog_and_oauth(
            service_config,
            Arc::clone(&cluster) as Arc<dyn crate::ClusterBackend>,
            node,
            catalog,
            resource_authorizer,
        )?);
        if let Some(interval) = server.skill_refresh_interval() {
            spawn_skill_refresh(
                cluster,
                Arc::downgrade(&mcp),
                interval,
                (applied_manifest, digests_of(&applied_bundles)),
                verified_by_digest(&applied_bundles),
            );
        }
        Ok(Arc::new(StandaloneHttpService::new(mcp, oauth_server)))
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

/// Composed Standalone HTTP surface combining [`McpService`] and optional
/// embedded [`OAuthServer`] (`#5095`).
pub struct StandaloneHttpService {
    mcp: Arc<McpService>,
    oauth: Option<OAuthServer>,
}

impl StandaloneHttpService {
    /// Compose an MCP service with an optional embedded OAuth server.
    pub fn new(mcp: Arc<McpService>, oauth: Option<OAuthServer>) -> Self {
        Self { mcp, oauth }
    }

    /// The MCP endpoint path.
    pub fn path(&self) -> &str {
        self.mcp.path()
    }

    /// Whether embedded OAuth is enabled on this host.
    pub fn oauth_enabled(&self) -> bool {
        self.oauth.is_some()
    }

    /// Handle one HTTP request, routing exact allowlisted OAuth/metadata paths
    /// to [`OAuthServer`] and everything else to [`McpService`].
    pub async fn handle<B>(&self, request: Request<B>) -> Response<BoxBody<Bytes, Infallible>>
    where
        B: HttpBody + Send + 'static,
        B::Data: Send + 'static,
        B::Error: std::fmt::Display,
    {
        if let Some(oauth) = &self.oauth {
            if oauth.handles_path(request.uri().path()) {
                return oauth.handle(request).await;
            }
        }
        self.mcp.handle(request).await
    }

    /// Serve one replayed HTTP/1.1 connection.
    pub async fn serve<S>(self: &Arc<Self>, stream: PrefixedStream<S>) -> io::Result<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let service = Arc::clone(self);
        let connection = hyper::server::conn::http1::Builder::new()
            .timer(hyper_util::rt::TokioTimer::new())
            .header_read_timeout(Duration::from_secs(10))
            .serve_connection(
                hyper_util::rt::TokioIo::new(stream),
                hyper::service::service_fn(move |request| {
                    let service = Arc::clone(&service);
                    async move { Ok::<_, Infallible>(service.handle(request).await) }
                }),
            );
        connection.await.map_err(io::Error::other)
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
/// announced bytes is not published from this refresh. A bundle this host
/// already verified for the **same announcement** is kept across a transient
/// failure, so a failed refresh keeps the previous verified state and retries on
/// the next tick instead of unpublishing a capability the Server still
/// advertises. An announcement that is no longer present is a real removal and
/// is not carried.
async fn resolve_bundles(
    cluster: &RemoteClusterBackend,
    manifest: &McpToolManifest,
    previous: &BTreeMap<String, McpSkillContribution>,
) -> Vec<McpSkillContribution> {
    let mut bundles = Vec::with_capacity(manifest.skills.len());
    for announcement in &manifest.skills {
        // An announcement is untrusted input, and a package above the transfer
        // bound cannot arrive in one internal message; asking for it would fail
        // in the transport instead of producing a diagnosis.
        if let Err(reason) = valid_announcement(announcement) {
            warn!(
                skill_root = %announcement.root_name,
                reason = %reason,
                "the Server announced a Skill this host cannot accept"
            );
            continue;
        }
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
                if let Some(carried) = carried_bundle(previous, announcement) {
                    warn!(
                        skill_root = %announcement.root_name,
                        "keeping the previously verified package for the same announcement"
                    );
                    bundles.push(carried);
                }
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
                if let Some(carried) = carried_bundle(previous, announcement) {
                    bundles.push(carried);
                }
                continue;
            }
        };
        match bundle.validate() {
            Ok(package) => match package.satisfies(announcement) {
                Ok(()) => bundles.push(bundle),
                Err(error) => {
                    warn!(
                        skill_root = %announcement.root_name,
                        reason = %error,
                        "the Server's Skill package does not satisfy its announcement"
                    );
                    if let Some(carried) = carried_bundle(previous, announcement) {
                        bundles.push(carried);
                    }
                }
            },
            Err(error) => {
                warn!(
                    skill_root = %announcement.root_name,
                    reason = %error,
                    "the Server's Skill package is not publishable here"
                );
                if let Some(carried) = carried_bundle(previous, announcement) {
                    bundles.push(carried);
                }
            }
        }
    }
    bundles
}

/// The previously verified bundle that still satisfies this announcement.
///
/// A digest names the exact bytes, and the announcement's identity, version and
/// shape are re-checked, so a carried bundle is the same package — not a stale
/// substitute for a newer announcement.
fn carried_bundle(
    previous: &BTreeMap<String, McpSkillContribution>,
    announcement: &McpSkillAnnouncement,
) -> Option<McpSkillContribution> {
    let bundle = previous.get(&announcement.content_digest)?;
    let package = bundle.validate().ok()?;
    package.satisfies(announcement).ok()?;
    Some(bundle.clone())
}

/// The content digests of these bundles, in order.
fn digests_of(bundles: &[McpSkillContribution]) -> Vec<String> {
    bundles
        .iter()
        .filter_map(|bundle| {
            bundle
                .validate()
                .ok()
                .map(|package| package.content_digest())
        })
        .collect()
}

/// The verified bundles keyed by the exact bytes they carry, for carry-over
/// across a transient refresh failure.
fn verified_by_digest(bundles: &[McpSkillContribution]) -> BTreeMap<String, McpSkillContribution> {
    bundles
        .iter()
        .filter_map(|bundle| {
            bundle
                .validate()
                .ok()
                .map(|package| (package.content_digest(), bundle.clone()))
        })
        .collect()
}

/// Bounded cold-boot backoff (seconds) used after standalone startup while no
/// extension tool manifest has been observed yet (`#5677`).
const COLD_BOOT_BACKOFF_SECS: &[u64] = &[1, 2, 4, 8];

fn next_refresh_delay(
    steady_interval: Duration,
    cold_boot_attempt: usize,
    has_extension_tools: bool,
) -> Duration {
    if !has_extension_tools {
        if let Some(&secs) = COLD_BOOT_BACKOFF_SECS.get(cold_boot_attempt) {
            return Duration::from_secs(secs).min(steady_interval);
        }
    }
    steady_interval
}

/// Reconcile the published Skills with the Server while this host runs.
///
/// The loop owns the state it actually applied — seeded from startup — so an
/// unchanged Server catalog does not advance the local generation: ordinary
/// traffic and unrelated Sessions must never churn it, and the first tick after
/// startup is not a change either. A failed refresh keeps the previous verified
/// state and retries on the next tick. When no extension tools were present at
/// startup, bounded cold-boot retries (`1s, 2s, 4s, 8s`) converge quickly
/// instead of waiting for the full steady-state interval.
fn spawn_skill_refresh(
    cluster: Arc<RemoteClusterBackend>,
    service: std::sync::Weak<McpService>,
    interval: Duration,
    applied_state: (McpToolManifest, Vec<String>),
    verified: BTreeMap<String, McpSkillContribution>,
) {
    tokio::spawn(async move {
        let mut applied = Some(applied_state);
        let mut verified = verified;
        let mut cold_boot_attempt: usize = 0;
        loop {
            let has_extension_tools = applied
                .as_ref()
                .is_some_and(|(manifest, _)| !manifest.tools.is_empty());
            let delay = next_refresh_delay(interval, cold_boot_attempt, has_extension_tools);
            tokio::time::sleep(delay).await;
            if !has_extension_tools {
                cold_boot_attempt = cold_boot_attempt.saturating_add(1);
            }
            let Some(service) = service.upgrade() else {
                return;
            };
            let catalog = service.catalog();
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
            let bundles = resolve_bundles(&cluster, &manifest, &verified).await;
            // Remember what is verified, and forget bytes the Server no longer
            // announces: the map stays bounded by the current manifest.
            let announced: BTreeSet<&str> = manifest
                .skills
                .iter()
                .map(|announcement| announcement.content_digest.as_str())
                .collect();
            verified.retain(|digest, _| announced.contains(digest.as_str()));
            for (digest, bundle) in verified_by_digest(&bundles) {
                verified.insert(digest, bundle);
            }
            let state = (manifest.clone(), digests_of(&bundles));
            if applied.as_ref() == Some(&state) {
                continue;
            }
            match catalog.reconfigure_from_manifest(&manifest, &bundles) {
                Ok(_) => {
                    service.notify_catalog_changed();
                    info!(
                        skills = bundles.len(),
                        tools = catalog.snapshot().tools().len(),
                        revision = catalog.revision(),
                        "reconciled the published capability catalog with the Server"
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

#[cfg(test)]
mod refresh_tests {
    use super::{carried_bundle, digests_of, verified_by_digest};
    use crate::skills::{McpSkillContribution, McpSkillFile};
    use nession_protocol::contracts::mcp::v1::McpSkillAnnouncement;

    fn bundle() -> McpSkillContribution {
        McpSkillContribution {
            owner_id: "claude-code".to_string(),
            owner_version: "1.1.0".to_string(),
            root_name: "nession-claude".to_string(),
            approved_files: vec![
                McpSkillFile::new(
                    "SKILL.md",
                    b"---\nname: nession-claude\ndescription: Use nession-claude\n---\n\n# Claude\n"
                        .to_vec(),
                ),
                McpSkillFile::new("references/guide.md", b"# Guide\n".to_vec()),
            ],
        }
    }

    fn announcement(bundle: &McpSkillContribution) -> McpSkillAnnouncement {
        let package = bundle.validate().expect("package");
        McpSkillAnnouncement {
            owner_id: package.owner_id().to_string(),
            owner_version: package.owner_version().to_string(),
            root_name: package.root_name().to_string(),
            content_digest: package.content_digest(),
            file_count: u32::try_from(package.file_count()).expect("fits"),
            byte_size: package.byte_size(),
        }
    }

    #[test]
    fn a_transient_failure_keeps_the_verified_bundle_for_the_same_announcement() {
        let bundle = bundle();
        let package = bundle.validate().expect("package");
        let announcement = announcement(&bundle);
        let previous = verified_by_digest(std::slice::from_ref(&bundle));
        let carried = carried_bundle(&previous, &announcement)
            .expect("the same announcement is carried across a failed refresh");
        assert_eq!(carried.owner_id, bundle.owner_id);
        assert_eq!(carried.owner_version, bundle.owner_version);
        assert_eq!(digests_of(&[carried]), vec![package.content_digest()]);

        // A changed digest is a different package, not something old bytes may
        // stand in for.
        let mut newer = announcement.clone();
        newer.content_digest = format!("sha256:{}", "0".repeat(64));
        assert!(carried_bundle(&previous, &newer).is_none());

        // The digest alone does not make another owner's claim this bundle.
        let mut other_owner = announcement;
        other_owner.owner_id = "another-capability".to_string();
        assert!(carried_bundle(&previous, &other_owner).is_none());
    }

    #[test]
    fn cold_boot_refresh_uses_bounded_backoff_until_extension_tools_arrive() {
        use super::next_refresh_delay;
        use std::time::Duration;

        let steady = Duration::from_secs(60);
        assert_eq!(next_refresh_delay(steady, 0, false), Duration::from_secs(1));
        assert_eq!(next_refresh_delay(steady, 1, false), Duration::from_secs(2));
        assert_eq!(next_refresh_delay(steady, 2, false), Duration::from_secs(4));
        assert_eq!(next_refresh_delay(steady, 3, false), Duration::from_secs(8));
        assert_eq!(next_refresh_delay(steady, 4, false), steady);
        assert_eq!(next_refresh_delay(steady, 0, true), steady);
        assert_eq!(
            next_refresh_delay(Duration::from_secs(3), 2, false),
            Duration::from_secs(3)
        );
    }
}
