//! The MCP service: protocol/transport adapter, auth, deadlines, tools (`#3264`).
//!
//! One [`McpService`] answers every hosting mode. A host supplies the two
//! semantic backends and the inbound token; nothing else differs.
//!
//! The wire grammar — `2026-07-28`'s stateless per-request metadata and
//! `Mcp-Method`/`Mcp-Name` header validation, plus the legacy `2025-03-26`
//! `initialize`/`Mcp-Session-Id` lifecycle — belongs to the official `rmcp`
//! SDK. This module owns Nession's policy around it:
//!
//! * fail-closed bearer authentication on every request;
//! * the endpoint path;
//! * the flat Tool registry and its per-call concurrency/deadline bounds;
//! * the stable tool-result shape shared by all three hosts.
//!
//! The registry is built **once** at startup; no request rebuilds the catalog.

use std::borrow::Cow;
use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body::Body as HttpBody;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Empty};
use nession_protocol::TokenVerifier;
use rmcp::model::{
    CacheScope, CallToolResponse, CallToolResult, ContentBlock, GetSkillRequestMethod,
    GetSkillRequestParams, GetSkillResult, Implementation, InitializeRequestParams,
    InitializeResult, ListResourcesRequestMethod, ListResourcesResult, ListSkillsRequestMethod,
    ListSkillsResult, ListToolsResult, MetaObject, PaginatedRequestParams, ProtocolVersion,
    ReadResourceRequestMethod, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
    ResourceContents, ServerCapabilities, ServerConfig,
};
use rmcp::service::{Peer, RequestContext};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, Semaphore};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tokio_util::task::{task_tracker::TaskTrackerToken, TaskTracker};
use tower_service::Service;
use tracing::{info, warn};

use crate::auth::{
    AccessAuthOutcome, OAuthResourceAuthorizer, RequestAuthorizer, SessionBindingIdentity,
};
use crate::backend::{ClusterBackend, NodeBackend};
use crate::catalog::McpCatalog;
use crate::error::ToolError;
use crate::http::PrefixedStream;
use crate::protocol;
use crate::provider::McpToolProvider;
use crate::tool::ToolContext;

/// The exact response body type the rmcp Streamable HTTP service produces.
type RmcpBody = BoxBody<Bytes, Infallible>;

/// How the service is configured.
#[derive(Debug, Clone)]
pub struct ServiceConfig {
    /// The endpoint path, normally `/mcp`.
    pub path: String,
    /// The required inbound MCP token, owned by this endpoint.
    pub auth_token: TokenVerifier,
    /// Allow an exact `?token=...` as a credential on this MCP endpoint.
    /// Off by default; the standalone host must explicitly opt in.
    pub allow_query_token: bool,
    /// Bound on one tool execution (and on waiting for a concurrency slot).
    pub tool_timeout: Duration,
    /// Maximum concurrent tool executions.
    pub max_concurrent_calls: usize,
    /// Browser origins allowed to call the endpoint.
    ///
    /// Empty means **no** browser origin is allowed: a request carrying an
    /// `Origin` header is refused. Requests without `Origin` (MCP clients) pass.
    pub allowed_origins: Vec<String>,
    /// Host header authorities accepted by the transport.
    ///
    /// Empty disables Host validation; the host adapter derives a specific
    /// allowlist whenever the listener binds a concrete host.
    pub allowed_hosts: Vec<String>,
    /// How many entries one `skills/list` or `resources/list` page carries.
    ///
    /// Pagination is a protocol obligation, not an optimization: a client must
    /// be able to enumerate a bundle it never saw the size of. Listing is
    /// bounded so no single response grows with the published knowledge.
    pub page_size: usize,
}

impl ServiceConfig {
    /// A config with the protocol defaults and the required token.
    pub fn new(auth_token: impl Into<String>) -> Self {
        Self {
            path: protocol::DEFAULT_PATH.to_string(),
            auth_token: TokenVerifier::new(auth_token),
            allow_query_token: false,
            tool_timeout: Duration::from_secs(protocol::DEFAULT_TOOL_TIMEOUT_SECS),
            max_concurrent_calls: protocol::DEFAULT_MAX_CONCURRENT_CALLS,
            allowed_origins: Vec::new(),
            allowed_hosts: Vec::new(),
            page_size: protocol::DEFAULT_PAGE_SIZE,
        }
    }

    /// Fail closed on a configuration that cannot authenticate or serve.
    pub fn validate(&self) -> Result<(), ServiceConfigError> {
        if !self.auth_token.is_enabled() {
            return Err(ServiceConfigError::EmptyAuthToken);
        }
        if !self.path.starts_with('/') || self.path.len() < 2 {
            return Err(ServiceConfigError::InvalidPath(self.path.clone()));
        }
        if self.tool_timeout.is_zero() {
            return Err(ServiceConfigError::InvalidTimeout);
        }
        if self.max_concurrent_calls == 0 {
            return Err(ServiceConfigError::InvalidConcurrency);
        }
        if self.page_size == 0 {
            return Err(ServiceConfigError::InvalidPageSize);
        }
        Ok(())
    }
}

/// Why a host refused to enable MCP.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ServiceConfigError {
    /// The token is empty: the endpoint would be anonymous.
    #[error(
        "MCP is enabled but its inbound auth token is empty; refusing to expose an anonymous \
         MCP endpoint (fail closed)"
    )]
    EmptyAuthToken,
    /// The path is not an absolute HTTP path.
    #[error("MCP path must be an absolute HTTP path such as `/mcp`; got {0:?}")]
    InvalidPath(String),
    /// The tool deadline is zero.
    #[error("MCP tool_timeout_secs must be greater than zero")]
    InvalidTimeout,
    /// The concurrency bound is zero.
    #[error("MCP max_concurrent_calls must be greater than zero")]
    InvalidConcurrency,
    /// A list page would carry no entries, so it could never be advanced past.
    #[error("MCP page_size must be greater than zero")]
    InvalidPageSize,
    /// The composed Tool catalog did not satisfy the registry contract.
    #[error("MCP Tool registry is invalid: {0}")]
    InvalidRegistry(String),
}

/// Derive the Host allowlist for a listener bind address.
///
/// A concrete host is accepted together with loopback. An unspecified bind
/// (`0.0.0.0`/`::`) leaves the transport's Host check disabled: the client
/// chooses whichever interface address it dialled, so an allowlist cannot be
/// derived. Bearer authentication and the Origin policy remain mandatory in
/// that configuration.
pub fn allowed_hosts_for_bind(bind_address: &str) -> Vec<String> {
    let host = match bind_address.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => bind_address
            .rsplit_once(':')
            .map(|(host, _)| host)
            .unwrap_or(bind_address),
    };
    match host {
        "" | "0.0.0.0" | "::" => Vec::new(),
        "localhost" | "127.0.0.1" | "::1" => {
            vec![
                "localhost".to_string(),
                "127.0.0.1".to_string(),
                "::1".to_string(),
            ]
        }
        concrete => vec![
            concrete.to_string(),
            "localhost".to_string(),
            "127.0.0.1".to_string(),
            "::1".to_string(),
        ],
    }
}

/// The shared MCP access layer.
pub struct McpService {
    path: Arc<str>,
    /// The host-owned catalog the endpoint reads. Kept here so a host that
    /// owns the service can explicitly reconfigure it (`#3778`).
    catalog: Arc<McpCatalog>,
    /// The context every local Tool handler receives. Exposed so the same
    /// Agent can execute its contributions through the Server-relayed route
    /// (`#3778`) instead of building a second backend graph.
    context: Arc<ToolContext>,
    /// Catalog-generation changes, broadcast to every legacy session so it can
    /// receive `notifications/tools/list_changed` (`#3778` P2). A stateless
    /// modern request has no channel to notify; it reads the revision from
    /// `tools/list` `_meta` instead.
    catalog_changes: broadcast::Sender<u64>,
    /// The authenticated, path-scoped tower service in front of rmcp.
    endpoint: AuthorizedMcp,
    stop: CancellationToken,
    workers: TaskTracker,
}

impl McpService {
    /// After the host stops admitting HTTP and its requests settle, retire the
    /// legacy MCP transport sessions and wait for their tool handlers to exit.
    pub async fn quiesce(&self) {
        self.stop.cancel();
        self.workers.close();
        self.workers.wait().await;
    }

    /// Build a service with the baseline Tool catalog.
    pub fn new(
        config: ServiceConfig,
        cluster: Arc<dyn ClusterBackend>,
        node: Arc<dyn NodeBackend>,
    ) -> Result<Self, ServiceConfigError> {
        Self::with_providers(config, cluster, node, Vec::new())
    }

    /// Build a service whose catalog also carries the given Extension
    /// contributions (`#3778`).
    ///
    /// The providers are enumerated and validated once, during this call. A
    /// provider that cannot answer, a name claimed by two owners or a Tool
    /// without a typed output contract fails the mount instead of advertising
    /// a partial catalog.
    pub fn with_providers(
        config: ServiceConfig,
        cluster: Arc<dyn ClusterBackend>,
        node: Arc<dyn NodeBackend>,
        tool_providers: Vec<Arc<dyn McpToolProvider>>,
    ) -> Result<Self, ServiceConfigError> {
        let catalog = McpCatalog::with_providers(&tool_providers)
            .map_err(|error| ServiceConfigError::InvalidRegistry(error.to_string()))?;
        Self::with_catalog(config, cluster, node, Arc::new(catalog))
    }

    /// Build a service over a catalog the host already owns.
    ///
    /// The host decides when an explicit [`McpCatalog::reconfigure`] happens;
    /// this endpoint only reads immutable snapshots, so a later swap becomes
    /// visible without rebuilding the transport.
    pub fn with_catalog(
        config: ServiceConfig,
        cluster: Arc<dyn ClusterBackend>,
        node: Arc<dyn NodeBackend>,
        catalog: Arc<McpCatalog>,
    ) -> Result<Self, ServiceConfigError> {
        Self::with_catalog_and_oauth(config, cluster, node, catalog, None)
    }

    /// Build a service over a catalog with an optional OAuth resource-server
    /// authorizer (used by the Standalone MCP host when `[mcp.oauth].enabled = true`).
    pub fn with_catalog_and_oauth(
        config: ServiceConfig,
        cluster: Arc<dyn ClusterBackend>,
        node: Arc<dyn NodeBackend>,
        catalog: Arc<McpCatalog>,
        oauth: Option<OAuthResourceAuthorizer>,
    ) -> Result<Self, ServiceConfigError> {
        config.validate()?;
        let context = Arc::new(ToolContext::new(cluster, node));
        let (catalog_changes, _) = broadcast::channel(16);
        let handler = RegistryServer {
            catalog: Arc::clone(&catalog),
            context: Arc::clone(&context),
            calls: Arc::new(Semaphore::new(config.max_concurrent_calls)),
            tool_timeout: config.tool_timeout,
            page_size: config.page_size,
            peer: Arc::new(std::sync::RwLock::new(None)),
            _worker: None,
        };

        let stop = CancellationToken::new();
        let workers = TaskTracker::new();
        let mut transport = StreamableHttpServerConfig::default()
            .with_cancellation_token(stop.clone())
            // Dual-era: `initialize` sessions for legacy versions, stateless
            // per-request metadata for `2026-07-28`.
            .with_legacy_session_mode(true)
            .with_json_response(true)
            .with_stateless_protocol_metadata_required(true);
        // An empty allowlist is not "allow everything": a request presenting a
        // browser Origin is refused, which is the DNS-rebinding boundary.
        transport = if config.allowed_origins.is_empty() {
            transport
                .with_allowed_origins(Vec::<String>::new())
                .enforce_origin_validation()
        } else {
            transport.with_allowed_origins(config.allowed_origins.clone())
        };
        transport = if config.allowed_hosts.is_empty() {
            transport.disable_allowed_hosts()
        } else {
            transport.with_allowed_hosts(config.allowed_hosts.clone())
        };

        let inner: StreamableHttpService<RegistryServer, LocalSessionManager> =
            StreamableHttpService::new(
                {
                    let template = handler;
                    let session_changes = catalog_changes.clone();
                    let stop = stop.clone();
                    let workers = workers.clone();
                    move || {
                        let mut session = template.clone();
                        session._worker = Some(workers.token());
                        // One peer slot per MCP session; the template's is
                        // never written. A watcher forwards every explicit
                        // catalog change to that session's legacy peer.
                        session.peer = Arc::new(std::sync::RwLock::new(None));
                        let peer_slot = Arc::clone(&session.peer);
                        let mut changes = session_changes.subscribe();
                        let stop = stop.clone();
                        workers.spawn(async move {
                            let notify = async {
                                while let Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) =
                                    changes.recv().await
                                {
                                    let peer = match peer_slot.read() {
                                        Ok(peer) => peer.clone(),
                                        Err(poisoned) => poisoned.into_inner().clone(),
                                    };
                                    let Some(peer) = peer else { continue };
                                    // A closed session is not a failure worth
                                    // logging: the notification simply has no
                                    // recipient, and a later request carries the
                                    // fresh generation anyway.
                                    if peer.notify_tool_list_changed().await.is_err() {
                                        break;
                                    }
                                }
                            };
                            tokio::select! {
                                _ = stop.cancelled() => {}
                                _ = notify => {}
                            }
                        });
                        Ok(session)
                    }
                },
                Default::default(),
                transport,
            );
        Ok(Self {
            path: Arc::from(config.path.as_str()),
            catalog,
            context,
            catalog_changes,
            stop,
            workers,
            endpoint: AuthorizedMcp {
                inner,
                path: Arc::from(config.path.as_str()),
                authorizer: RequestAuthorizer::new(
                    config.auth_token,
                    config.allow_query_token,
                    oauth,
                ),
                session_bindings: Arc::new(Mutex::new(HashMap::new())),
            },
        })
    }

    /// The catalog this service reads.
    ///
    /// A host that owns the Agent's providers uses this to perform an
    /// explicit reconfiguration; requests pick up the new generation
    /// atomically.
    pub fn catalog(&self) -> Arc<McpCatalog> {
        Arc::clone(&self.catalog)
    }

    /// The context local Tool handlers receive.
    ///
    /// An Agent uses this to execute an Extension contribution through the
    /// Server-relayed route: the same backends, deadlines and owner state its
    /// embedded endpoint uses, not a second graph.
    pub fn tool_context(&self) -> Arc<ToolContext> {
        Arc::clone(&self.context)
    }

    /// Announce that the advertised catalog generation changed (`#3778` P2).
    ///
    /// Connected legacy sessions receive `notifications/tools/list_changed`.
    /// Stateless modern requests have no notification channel; they observe
    /// the new definitions and `_meta.nession/catalogRevision` on their next
    /// `tools/list`. Call this only after an explicit successful
    /// [`McpCatalog::reconfigure`] — never for runtime state such as a Session
    /// appearing or an Extension switching between idle and busy.
    pub fn notify_catalog_changed(&self) {
        // No receivers is the ordinary stateless case, not a failure.
        let _ = self.catalog_changes.send(self.catalog.revision());
    }

    /// The endpoint path this service answers on.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Answer one HTTP request on an embedding host's Axum router (`#3439`).
    ///
    /// The host owns the route and the upgrade/routing decision; the service
    /// still owns its path check, bearer authentication and the rmcp transport
    /// semantics. A request reaching this method has already been parsed by the
    /// host's HTTP stack, so no request head is replayed here.
    pub async fn handle<B>(&self, request: Request<B>) -> Response<RmcpBody>
    where
        B: HttpBody + Send + 'static,
        B::Data: Send + 'static,
        B::Error: std::fmt::Display,
    {
        let mut endpoint = self.endpoint.clone();
        match endpoint.call(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        }
    }

    /// Serve one replayed HTTP connection.
    ///
    /// The standalone MCP host owns its listener and uses this; embedded
    /// Server/Agent hosts mount [`Self::handle`] on their Axum router instead.
    pub async fn serve<S>(&self, stream: PrefixedStream<S>) -> io::Result<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let endpoint = self.endpoint.clone();
        let connection = hyper::server::conn::http1::Builder::new()
            // A configured header timeout needs an explicit timer in hyper 1.x.
            .timer(hyper_util::rt::TokioTimer::new())
            .header_read_timeout(Duration::from_secs(10))
            .serve_connection(
                hyper_util::rt::TokioIo::new(stream),
                hyper::service::service_fn(move |request| {
                    let mut endpoint = endpoint.clone();
                    async move { Service::call(&mut endpoint, request).await }
                }),
            );
        connection.await.map_err(io::Error::other)
    }
}

/// The MCP handler rmcp drives: one catalog snapshot per request, bounded
/// execution, stable result shape.
#[derive(Clone)]
struct RegistryServer {
    catalog: Arc<McpCatalog>,
    context: Arc<ToolContext>,
    calls: Arc<Semaphore>,
    tool_timeout: Duration,
    /// Entries per `skills/list` / `resources/list` page.
    page_size: usize,
    /// The peer of the MCP session this handler serves, recorded on its first
    /// request so catalog-change notifications have a recipient. The factory
    /// installs a fresh slot per session; the template's is never written.
    peer: Arc<std::sync::RwLock<Option<Peer<RoleServer>>>>,
    // rmcp may keep a handler alive after its HTTP response or stream ends.
    _worker: Option<TaskTrackerToken>,
}

impl RegistryServer {
    /// Remember this session's peer so a later explicit catalog change can
    /// notify it (`#3778` P2). A stateless modern request re-records the same
    /// transient peer; sending a notification to it is harmless and it closes
    /// with the response.
    fn remember_peer(&self, context: &RequestContext<RoleServer>) {
        let mut peer = match self.peer.write() {
            Ok(peer) => peer,
            Err(poisoned) => poisoned.into_inner(),
        };
        *peer = Some(context.peer.clone());
    }
}

impl ServerHandler for RegistryServer {
    fn get_info(&self) -> ServerConfig {
        // The Skills extension is declared only when a bundle is actually
        // published (`#4579`). The core bundle ships with this build, so in
        // practice this is always on; a host that withheld every declared bundle
        // would advertise Tools alone, exactly as before.
        let snapshot = self.catalog.snapshot();
        let published = !snapshot.skills().is_empty();
        // The capability builder is type-state: each `enable_*` returns a distinct
        // builder type, so the two shapes are built on their own branches.
        //
        // SEP-2640 builds on the base Resources primitive: a published Skill's
        // files are served by `resources/read`, so declaring the extension without
        // Resources would advertise an unservable promise.
        // `resources/directory/read` is deliberately never declared: the manifests
        // are static and `SKILL.md` routes its references directly.
        let mut capabilities = if published {
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .enable_resources()
                .enable_skills()
                .build()
        } else {
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .build()
        };
        if crate::apps::available() {
            capabilities.resources = Some(Default::default());
        }
        let instructions = build_instructions(published.then_some(snapshot.skills()));
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(
                protocol::SERVER_NAME,
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(instructions)
    }

    /// Answer an `initialize` with the capability set of the revision agreed.
    ///
    /// The Skills extension is a `2026-07-28` era contract, so a `2025-03-26` peer
    /// must not be told this endpoint serves it: its response keeps exactly the
    /// shape it has always had, Tools only. The version itself is still chosen by
    /// the SDK's own `negotiate_initialize` — this only trims what is advertised
    /// for the revision that came out of it.
    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, McpError> {
        context.peer.set_peer_info(request.clone());
        self.remember_peer(&context);
        let mut result = self.negotiate_initialize(&request)?;
        if !serves_knowledge(Some(&result.protocol_version)) {
            result.capabilities.resources = None;
            result.capabilities.extensions = None;
            result.instructions = Some(build_instructions(None));
        }
        if crate::apps::supports(Some(request.capabilities)) {
            result.capabilities.resources = Some(Default::default());
        }
        Ok(result)
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Owned(vec![
            ProtocolVersion::V_2026_07_28,
            ProtocolVersion::V_2025_03_26,
        ])
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        self.remember_peer(&context);
        let snapshot = self.catalog.snapshot();
        let mut tools = snapshot.tools();
        if crate::apps::supports(context.client_capabilities()) {
            crate::apps::attach(&mut tools);
        }
        let mut result = ListToolsResult::with_all_items(tools)
            .with_ttl_ms(protocol::TOOLS_LIST_TTL_MS)
            .with_cache_scope(CacheScope::Private);
        // The generation and content-addressed fingerprint are observable even
        // to a client that did not receive a list-change notification (a
        // stateless modern request has no channel for one). `_meta` is the
        // protocol's extension point for exactly this.
        result.meta = Some(MetaObject(serde_json::Map::from_iter([
            (
                "nession/catalogRevision".to_string(),
                json!(snapshot.revision()),
            ),
            (
                "nession/catalogFingerprint".to_string(),
                json!(snapshot.fingerprint()),
            ),
        ])));
        Ok(result)
    }

    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        self.remember_peer(&context);
        let name = request.name.to_string();
        let arguments = request.arguments;

        let permit = match timeout(self.tool_timeout, Arc::clone(&self.calls).acquire_owned()).await
        {
            Ok(Ok(permit)) => permit,
            Ok(Err(_)) => {
                return Ok(CallToolResponse::Complete(tool_error_result(
                    &ToolError::unavailable("the MCP tool executor is shutting down"),
                )))
            }
            Err(_) => {
                return Ok(CallToolResponse::Complete(tool_error_result(
                    &ToolError::timeout("the MCP tool executor is saturated; retry later"),
                )))
            }
        };

        // One generation per request: the Tool that is looked up and the Tool
        // that executes are the same owner's handler even if a host swaps the
        // catalog while this call is in flight (#3778).
        let snapshot = self.catalog.snapshot();
        let outcome = timeout(
            self.tool_timeout,
            snapshot.call_reply(&self.context, &name, arguments),
        )
        .await;
        drop(permit);

        Ok(CallToolResponse::Complete(match outcome {
            Ok(Ok(reply))
                if name == "nession_chrome_screenshot"
                    && !reply.is_error
                    && !valid_screenshot(&reply) =>
            {
                tool_error_result(&ToolError::backend(
                    "Chrome screenshot did not deliver its declared native PNG",
                ))
            }
            Ok(Ok(reply)) => {
                let is_error = reply.is_error;
                info!(tool = %name, is_error, "MCP tool call completed");
                tool_reply_result(&reply)
            }
            Ok(Err(error)) => {
                warn!(tool = %name, kind = error.kind.as_str(), "MCP tool call failed");
                tool_error_result(&error)
            }
            Err(_) => {
                warn!(tool = %name, "MCP tool call timed out");
                tool_error_result(&execution_timeout(&name))
            }
        }))
    }

    /// `skills/list`: one page of the published product Skills.
    ///
    /// Every entry is derived from the packaged bytes in this request's snapshot,
    /// so the digests are the bytes `resources/read` will return. The result is
    /// `CacheScope::Private`: the endpoint is authenticated and one principal's
    /// registered capability set is another principal's information.
    async fn list_skills(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListSkillsResult, McpError> {
        self.remember_peer(&context);
        if !serves_knowledge(context.protocol_version().as_ref()) {
            // Advertised only for the revision that defines it.
            return Err(McpError::method_not_found::<ListSkillsRequestMethod>());
        }
        // One generation per request: the revision, the page and the withheld
        // roots all describe the same snapshot.
        let snapshot = self.catalog.snapshot();
        let revision = snapshot.revision();
        let skills = snapshot.skills().clone();
        let cursor = request.and_then(|params| params.cursor);
        let mut result = skills
            .skill_page(revision, cursor.as_deref(), self.page_size)
            .map_err(|error| {
                warn!(revision, reason = %error, "MCP skills/list refused a cursor");
                McpError::invalid_params(error.to_string(), None)
            })?;
        result = result
            .with_ttl_ms(protocol::KNOWLEDGE_TTL_MS)
            .with_cache_scope(CacheScope::Private);
        let mut meta = serde_json::Map::new();
        meta.insert("nession/catalogRevision".to_string(), json!(revision));
        if let Some(exclusions) = skills.exclusion_meta() {
            // A withheld root is observable, never a silent omission.
            meta.insert("nession/skillExclusions".to_string(), exclusions);
        }
        result.meta = Some(MetaObject(meta));
        info!(
            revision,
            published = result.skills.len(),
            withheld = skills.exclusions().len(),
            "MCP product Skill listing served"
        );
        Ok(result)
    }

    /// `skills/get`: the entry for one published Skill root.
    ///
    /// The same shape `skills/list` returns for it, from the same snapshot.
    async fn get_skill(
        &self,
        request: GetSkillRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetSkillResult, McpError> {
        self.remember_peer(&context);
        if !serves_knowledge(context.protocol_version().as_ref()) {
            return Err(McpError::method_not_found::<GetSkillRequestMethod>());
        }
        let snapshot = self.catalog.snapshot();
        let revision = snapshot.revision();
        let Some(package) = snapshot
            .skills()
            .packages()
            .iter()
            .find(|package| package.entry_uri() == request.uri.as_str())
        else {
            // No filesystem or alternate-owner fallback: this generation either
            // publishes a Skill at that URI or refuses.
            warn!(uri = %request.uri, revision, "MCP skills/get refused: no published Skill");
            return Err(McpError::invalid_params(
                format!("no product Skill is published at {}", request.uri),
                None,
            ));
        };
        let mut result = package.get_result();
        result = result
            .with_ttl_ms(protocol::KNOWLEDGE_TTL_MS)
            .with_cache_scope(CacheScope::Private);
        result.meta = Some(MetaObject(serde_json::Map::from_iter([(
            "nession/catalogRevision".to_string(),
            json!(revision),
        )])));
        Ok(result)
    }

    /// `resources/list`: the base Resources obligation this endpoint took on
    /// when it published Skills (`#4579`).
    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        self.remember_peer(&context);
        let knowledge = serves_knowledge(context.protocol_version().as_ref());
        let apps = crate::apps::supports(context.client_capabilities());
        if !knowledge && !apps {
            return Err(McpError::method_not_found::<ListResourcesRequestMethod>());
        }
        // One generation per request, so a cursor can never mix two of them.
        let snapshot = self.catalog.snapshot();
        let revision = snapshot.revision();
        let skills = snapshot.skills().clone();
        let cursor = request.and_then(|params| params.cursor);
        let mut result = skills
            .resource_page_with(
                revision,
                cursor.as_deref(),
                self.page_size,
                knowledge,
                if apps {
                    crate::apps::resources()
                } else {
                    Vec::new()
                },
            )
            .map_err(|error| {
                warn!(revision, reason = %error, "MCP resources/list refused a cursor");
                McpError::invalid_params(error.to_string(), None)
            })?;
        result = result
            .with_ttl_ms(protocol::KNOWLEDGE_TTL_MS)
            .with_cache_scope(CacheScope::Private);
        Ok(result)
    }

    /// `resources/read`: the exact packaged bytes behind one manifest entry.
    ///
    /// Reads come only from the immutable snapshot this request took, so a
    /// reconfiguration that lands mid-flight cannot return different bytes than
    /// the digest the client already verified.
    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        self.remember_peer(&context);
        if let Some(contents) = crate::apps::read(&request.uri)
            .filter(|_| crate::apps::supports(context.client_capabilities()))
        {
            return Ok(ReadResourceResult::new(vec![contents]).into());
        }
        if !serves_knowledge(context.protocol_version().as_ref()) {
            return Err(McpError::method_not_found::<ReadResourceRequestMethod>());
        }
        let snapshot = self.catalog.snapshot();
        let Some(package) = snapshot.skills().package_for_uri(&request.uri) else {
            warn!(uri = %request.uri, "MCP resources/read refused: not a published file");
            return Err(McpError::resource_not_found(
                format!("{} is not a published Nession knowledge file", request.uri),
                None,
            ));
        };
        let Some(contents) = package.read_result(&request.uri) else {
            // `validate` proved these bytes UTF-8 at packaging time.
            warn!(uri = %request.uri, "MCP resources/read refused: packaged content unreadable");
            return Err(McpError::internal_error(
                "a published knowledge file could not be read as UTF-8 text".to_string(),
                None,
            ));
        };
        info!(uri = %request.uri, owner = package.owner_id(), bytes = contents_len(&contents), "MCP knowledge file served");
        Ok(ReadResourceResult::new(contents)
            .with_ttl_ms(protocol::KNOWLEDGE_TTL_MS)
            .with_cache_scope(CacheScope::Private)
            .into())
    }
}

const BASE_INSTRUCTIONS: &str =
    "Nession MCP: `nession_server_list_agents` answers from the Nession Server's cluster \
     registry; `nession_agent_*` tools act on the explicitly named Agent node and never \
     fall back to the host running MCP. Resolve the Nession Project with Project List \
     or Project Get, then use `nession_session_create` with project scope. Reuse the \
     same attempt_id on retry. Confirm the returned Session and instance in \
     `nession_server_project_session_list` before native dispatch. Choose standalone \
     scope only for explicitly independent work. Never fall back after a failed create.";

/// Build `initialize.instructions` from the negotiated surface.
///
/// `2026-07-28`-era peers with published Skills are pointed to standard MCP
/// `resources/list` and `resources/read` (`skill://...`) and given the active
/// entry URIs from this snapshot (`#5700`). `2025-03-26` peers pass `None` and
/// stay strictly Tools-only.
fn build_instructions(skills: Option<&crate::skills::McpSkillCatalog>) -> String {
    let mut instructions = String::from(BASE_INSTRUCTIONS);
    if let Some(catalog) = skills.filter(|catalog| !catalog.is_empty()) {
        let mut entry_uris: Vec<&str> = catalog
            .packages()
            .iter()
            .map(crate::skills::McpSkillPackage::entry_uri)
            .collect();
        entry_uris.sort_unstable();
        instructions.push_str(&format!(
            " This endpoint publishes first-party product Skills as standard MCP resources: \
             use `resources/list` and `resources/read` (`skill://...`) to read the relevant \
             Skill before relying on a Tool you have not used (clients supporting the MCP \
             Skills extension may also use `skills/list`). Active Skill entry URIs: {}.",
            entry_uris.join(", ")
        ));
    }
    instructions
}

/// Whether this revision carries the published-knowledge surface (`#4579`).
///
/// ISO dates compare lexically the same as chronologically, which is how the
/// SDK itself orders revisions. An unknown version is treated as legacy: a
/// client that has not declared a revision gets the surface it was advertised,
/// which is Tools alone.
fn serves_knowledge(version: Option<&ProtocolVersion>) -> bool {
    version.is_some_and(|version| version.as_str() >= ProtocolVersion::V_2026_07_28.as_str())
}

/// The byte count of one served knowledge file, for the access log only.
fn contents_len(contents: &[ResourceContents]) -> usize {
    contents
        .iter()
        .map(|content| match content {
            ResourceContents::TextResourceContents { text, .. } => text.len(),
            ResourceContents::BlobResourceContents { blob, .. } => blob.len(),
            _ => 0,
        })
        .sum()
}

fn execution_timeout(name: &str) -> ToolError {
    ToolError::timeout(format!(
        "tool `{name}` timed out before returning a result. A write may already have started or completed; inspect the affected state before retrying. The timeout does not imply rollback"
    ))
}

/// Check the complete MCP result before exposing metadata-only replies from older peers.
fn valid_screenshot(reply: &crate::tool::ToolReply) -> bool {
    use base64::Engine as _;
    use nession_protocol::contracts::mcp::v1::MAX_TOOL_IMAGE_BASE64_BYTES;
    let [crate::tool::ToolContent::Image { data, mime_type }] = reply.content.as_slice() else {
        return false;
    };
    if mime_type != "image/png"
        || reply
            .structured
            .get("mime_type")
            .and_then(serde_json::Value::as_str)
            != Some("image/png")
        || data.len() > MAX_TOOL_IMAGE_BASE64_BYTES
    {
        return false;
    }
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        return false;
    };
    let dimension = |offset: usize| {
        bytes
            .get(offset..offset + 4)
            .and_then(|field| <[u8; 4]>::try_from(field).ok())
            .map(u32::from_be_bytes)
            .filter(|n| *n > 0)
            .map(u64::from)
    };
    bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        && bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82")
        && reply
            .structured
            .get("byte_length")
            .and_then(serde_json::Value::as_u64)
            == Some(bytes.len() as u64)
        && dimension(16).is_some_and(|w| {
            Some(w)
                == reply
                    .structured
                    .get("width_px")
                    .and_then(serde_json::Value::as_u64)
        })
        && dimension(20).is_some_and(|h| {
            Some(h)
                == reply
                    .structured
                    .get("height_px")
                    .and_then(serde_json::Value::as_u64)
        })
}

/// The stable `tools/call` result shape.
///
/// The owner's reply is rendered as pretty JSON in a text block; a delivered
/// refusal sets `isError`. A **successful** reply also carries the same value
/// as MCP `structuredContent`, which is the shape the Tool's mandatory
/// `outputSchema` describes (`#3735`). An error or refusal never carries
/// `structuredContent`: the output schema describes success only, and an error
/// must not masquerade as a conforming success result. This is the same shape
/// in every hosting mode.
#[cfg(test)]
fn tool_result(value: &serde_json::Value) -> CallToolResult {
    tool_reply_result(&crate::tool::ToolReply::from_value(value.clone()))
}

/// The stable `tools/call` result for a full owner reply.
///
/// The structured reply is rendered as pretty JSON in the first text block. A
/// Tool that produced native content (a Session capture image) appends it as
/// the MCP content block it is, never embedded in the JSON. A delivered
/// refusal sets `isError` and carries no `structuredContent`; a success carries
/// the exact structured value its `outputSchema` describes.
fn tool_reply_result(reply: &crate::tool::ToolReply) -> CallToolResult {
    let text = serde_json::to_string_pretty(&reply.structured)
        .unwrap_or_else(|_| reply.structured.to_string());
    let mut content = vec![ContentBlock::text(text)];
    for extra in &reply.content {
        match extra {
            crate::tool::ToolContent::Text(text) => content.push(ContentBlock::text(text.clone())),
            crate::tool::ToolContent::Image { data, mime_type } => {
                content.push(ContentBlock::image(data.clone(), mime_type.clone()));
            }
        }
    }
    let mut result = if reply.is_error {
        CallToolResult::error(content)
    } else {
        let mut result = CallToolResult::success(content);
        result.structured_content = Some(reply.structured.clone());
        result
    };
    attach_hints_meta(&mut result, &reply.hints);
    result
}

/// The stable structured error shape for a tool-level failure (`#5819`).
fn tool_error_result(error: &ToolError) -> CallToolResult {
    let mut error_payload = serde_json::Map::from_iter([
        ("kind".to_owned(), json!(error.kind.as_str())),
        ("reason".to_owned(), json!(error.effective_reason())),
        ("message".to_owned(), json!(error.message)),
    ]);
    if !error.candidate_project_ids.is_empty() {
        error_payload.insert(
            "candidate_project_ids".to_owned(),
            json!(error.candidate_project_ids),
        );
    }
    if let Some(current_revision) = error.current_revision {
        error_payload.insert("current_revision".to_owned(), json!(current_revision));
    }
    if let Some(ref field) = error.field {
        error_payload.insert("field".to_owned(), json!(field));
    }
    if let Some(ref condition) = error.condition {
        error_payload.insert("condition".to_owned(), json!(condition));
    }
    if let Some(retryable) = error.retryable {
        error_payload.insert("retryable".to_owned(), json!(retryable));
    }
    if let Some(ref remediation) = error.remediation {
        error_payload.insert("remediation".to_owned(), json!(remediation));
    }
    let payload = json!({ "error": error_payload });
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| error.message.clone());
    let mut result = CallToolResult::error(vec![ContentBlock::text(text)]);
    attach_hints_meta(&mut result, &error.hints);
    result
}

/// Attach non-business protocol envelope hints to `result._meta["nession/hints"]`
/// without altering `structuredContent` or top-level JSON-RPC fields (`#5677`).
fn attach_hints_meta(result: &mut CallToolResult, hints: &[nession_protocol::ProtocolHint]) {
    if hints.is_empty() {
        return;
    }
    if let Ok(value) = serde_json::to_value(hints) {
        result
            .meta
            .get_or_insert_with(MetaObject::new)
            .0
            .insert("nession/hints".to_string(), value);
    }
}

/// Maximum tracked legacy MCP session identity bindings.
const MAX_SESSION_BINDINGS: usize = 4096;
/// Legacy MCP session header name.
const MCP_SESSION_ID_HEADER: &str = "mcp-session-id";

/// The bearer/OAuth/path/session-binding gate in front of the rmcp service.
#[derive(Clone)]
struct AuthorizedMcp {
    inner: StreamableHttpService<RegistryServer, LocalSessionManager>,
    path: Arc<str>,
    authorizer: RequestAuthorizer,
    /// Maps legacy `Mcp-Session-Id` -> verified caller identity so a session ID
    /// never substitutes for authentication or crosses principal/client/grant boundaries.
    session_bindings: Arc<Mutex<HashMap<String, SessionBindingIdentity>>>,
}

impl AuthorizedMcp {
    fn unauthorized(challenge: &str) -> Response<RmcpBody> {
        Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header("WWW-Authenticate", challenge)
            .body(empty_body())
            .unwrap_or_else(|_| Response::new(empty_body()))
    }

    fn forbidden(challenge: Option<&str>) -> Response<RmcpBody> {
        let mut builder = Response::builder().status(StatusCode::FORBIDDEN);
        if let Some(challenge) = challenge {
            builder = builder.header("WWW-Authenticate", challenge);
        }
        builder
            .body(empty_body())
            .unwrap_or_else(|_| Response::new(empty_body()))
    }

    fn not_found() -> Response<RmcpBody> {
        Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(empty_body())
            .unwrap_or_else(|_| Response::new(empty_body()))
    }
}

fn empty_body() -> RmcpBody {
    Empty::<Bytes>::new().boxed()
}

impl<B> Service<Request<B>> for AuthorizedMcp
where
    B: HttpBody + Send + 'static,
    B::Data: Send + 'static,
    B::Error: std::fmt::Display,
{
    type Response = Response<RmcpBody>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn call(&mut self, request: Request<B>) -> Self::Future {
        if request.uri().path() != &*self.path {
            return Box::pin(async { Ok(Self::not_found()) });
        }
        let auth_context = match self.authorizer.authorize(&request) {
            AccessAuthOutcome::Authorized(context) => context,
            AccessAuthOutcome::Unauthorized(challenge) => {
                // Do not log the request target: it may contain the query credential.
                warn!("MCP request refused: no valid credential");
                return Box::pin(async move { Ok(Self::unauthorized(challenge.as_str())) });
            }
            AccessAuthOutcome::Forbidden(challenge) => {
                warn!("MCP request refused: insufficient OAuth scope");
                return Box::pin(async move { Ok(Self::forbidden(Some(challenge.as_str()))) });
            }
        };

        let caller_identity = auth_context.session_binding_identity();
        let request_session_id = request
            .headers()
            .get(MCP_SESSION_ID_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string);
        let is_delete = request.method() == http::Method::DELETE;

        if let Some(session_id) = &request_session_id {
            let guard = match self.session_bindings.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(bound_identity) = guard.get(session_id) {
                if bound_identity != &caller_identity {
                    warn!("MCP legacy session rejected: caller identity mismatch");
                    return Box::pin(async { Ok(Self::forbidden(None)) });
                }
            }
        }

        // The MCP protocol uses the path, not URL query parameters. Strip the
        // credential-bearing query before forwarding to rmcp's transport.
        let mut request = request;
        let Ok(path_only) = request.uri().path().parse::<http::Uri>() else {
            return Box::pin(async { Ok(Self::unauthorized("Bearer")) });
        };
        *request.uri_mut() = path_only;
        let mut inner = self.inner.clone();
        let session_bindings = Arc::clone(&self.session_bindings);
        Box::pin(async move {
            let response = match inner.call(request).await {
                Ok(response) => response,
                Err(never) => match never {},
            };
            if is_delete {
                if let Some(session_id) = request_session_id {
                    let mut guard = match session_bindings.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    guard.remove(&session_id);
                }
            } else if response.status().is_success() {
                if let Some(new_session_id) = response
                    .headers()
                    .get(MCP_SESSION_ID_HEADER)
                    .and_then(|value| value.to_str().ok())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    let mut guard = match session_bindings.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    if !guard.contains_key(new_session_id) && guard.len() >= MAX_SESSION_BINDINGS {
                        if let Some(evict_key) = guard.keys().next().cloned() {
                            guard.remove(&evict_key);
                        }
                    }
                    guard
                        .entry(new_session_id.to_string())
                        .or_insert(caller_identity);
                }
            }
            Ok(response)
        })
    }

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
fn query_token(query: Option<&str>) -> Result<Option<String>, ()> {
    crate::auth::verifier::query_token(query)
}

#[cfg(test)]
fn authorized_by<B>(request: &Request<B>, verifier: &TokenVerifier, allow_query: bool) -> bool {
    let authorizer = RequestAuthorizer::new(verifier.clone(), allow_query, None);
    matches!(
        authorizer.authorize(request),
        AccessAuthOutcome::Authorized(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{UnavailableClusterBackend, UnavailableNodeBackend};
    use crate::provider::ToolProviderError;
    use crate::tool::ToolHandler;

    struct OfflineProvider;

    impl McpToolProvider for OfflineProvider {
        fn provider_name(&self) -> &str {
            "offline-extension"
        }

        fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
            Err(ToolProviderError::new("the Extension is not installed"))
        }
    }

    #[test]
    fn a_failing_extension_provider_fails_the_mount() {
        let cluster: Arc<dyn ClusterBackend> =
            Arc::new(UnavailableClusterBackend::new("no server"));
        let node: Arc<dyn NodeBackend> = Arc::new(UnavailableNodeBackend::new("no agent"));
        let error = match McpService::with_providers(
            ServiceConfig::new("token"),
            cluster,
            node,
            vec![Arc::new(OfflineProvider)],
        ) {
            Ok(_) => panic!("a failing provider must fail the mount"),
            Err(error) => error,
        };
        assert!(
            matches!(&error, ServiceConfigError::InvalidRegistry(message) if message.contains("offline-extension")),
            "{error}"
        );
    }

    #[test]
    fn execution_timeout_does_not_report_a_confirmed_failed_mutation() {
        let error = execution_timeout("nession_session_create");
        assert_eq!(error.kind, crate::error::ToolErrorKind::Timeout);
        assert!(error
            .message
            .contains("inspect the affected state before retrying"));
        assert!(error.message.contains("does not imply rollback"));
        let reply = tool_error_result(&error);
        assert_eq!(reply.is_error, Some(true));
    }

    #[test]
    fn tokens_compare_by_content_and_length() {
        let verifier = TokenVerifier::new("abc");
        assert!(verifier.verify("abc"));
        assert!(!verifier.verify("abd"));
        assert!(!verifier.verify("ab"));
        assert!(!verifier.verify(""));
    }

    #[test]
    fn query_credentials_require_opt_in_and_do_not_override_bearer() {
        fn allowed(uri: &str, headers: &[&str], allow_query: bool) -> bool {
            let mut request = Request::builder().uri(uri);
            for header in headers {
                request = request.header(http::header::AUTHORIZATION, *header);
            }
            let request = request.body(()).expect("test request");
            authorized_by(
                &request,
                &TokenVerifier::new("value+with/slash"),
                allow_query,
            )
        }

        assert!(!allowed("/mcp?token=value%2Bwith%2Fslash", &[], false));
        assert!(allowed("/mcp", &["Bearer value+with/slash"], false));
        assert!(allowed("/mcp?token=value%2Bwith%2Fslash", &[], true));
        assert!(allowed(
            "/mcp?irrelevant=a&token=value%2Bwith%2Fslash",
            &[],
            true
        ));
        assert!(allowed(
            "/mcp?token=value%2Bwith%2Fslash",
            &["Bearer value+with/slash"],
            true
        ));
        assert!(!allowed(
            "/mcp?token=value%2Bwith%2Fslash",
            &["Bearer wrong"],
            true
        ));
        assert!(!allowed(
            "/mcp?token=wrong",
            &["Bearer value+with/slash"],
            true
        ));
        assert!(!allowed(
            "/mcp?token=value%2Bwith%2Fslash",
            &["Basic wrong"],
            true
        ));
        assert!(!allowed(
            "/mcp?token=value%2Bwith%2Fslash",
            &["Bearer"],
            true
        ));
        assert!(!allowed(
            "/mcp?token=value%2Bwith%2Fslash",
            &["Bearer value+with/slash", "Bearer value+with/slash"],
            true
        ));
        for target in [
            "/mcp",
            "/mcp?token=",
            "/mcp?token=wrong",
            "/mcp?token=value+with%2Fslash",
            "/mcp?token=value%2Bwith%2Fslash&token=value%2Bwith%2Fslash",
            "/mcp?token=value%",
            "/mcp?token=value%2",
            "/mcp?token=value%ZZ",
            "/mcp?%74oken=wrong",
        ] {
            assert!(
                !allowed(target, &[], true),
                "unexpected authorization: {target}"
            );
        }
    }

    #[test]
    fn query_token_decoding_rejects_invalid_encoding_and_duplicate_keys() {
        assert_eq!(query_token(None), Ok(None));
        assert_eq!(
            query_token(Some("token=a%2Bb%26c")),
            Ok(Some("a+b&c".into()))
        );
        assert_eq!(query_token(Some("%74oken=value")), Ok(Some("value".into())));
        assert_eq!(query_token(Some("foo=bar")), Ok(None));
        assert_eq!(query_token(Some("token=%")), Err(()));
        assert_eq!(query_token(Some("token=%FF")), Err(()));
        assert_eq!(query_token(Some("token=x&%74oken=x")), Err(()));
    }

    #[test]
    fn a_successful_reply_is_structured_but_a_refusal_is_not() {
        let success = tool_result(&json!({ "agents": [] }));
        assert_eq!(success.is_error, Some(false));
        assert_eq!(success.structured_content, Some(json!({ "agents": [] })));
        let text = match success.content.first().expect("text") {
            ContentBlock::Text(text) => text.text.clone(),
            other => panic!("unexpected content {other:?}"),
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).expect("text is the same JSON"),
            json!({ "agents": [] })
        );

        for refusal in [
            json!({ "success": false, "error": "no" }),
            json!({ "status": "error", "message": "no" }),
            json!({ "error": "no" }),
        ] {
            let result = tool_result(&refusal);
            assert_eq!(result.is_error, Some(true), "{refusal}");
            assert_eq!(result.structured_content, None, "{refusal}");
        }
    }

    #[test]
    fn native_image_and_text_blocks_ride_after_the_structured_text() {
        let reply = crate::tool::ToolReply {
            structured: json!({ "screen": "ok", "agent_id": "a" }),
            content: vec![
                crate::tool::ToolContent::Text("ok".to_string()),
                crate::tool::ToolContent::Image {
                    data: "iVBORw==".to_string(),
                    mime_type: "image/png".to_string(),
                },
            ],
            is_error: false,
            hints: Vec::new(),
        };
        let result = tool_reply_result(&reply);
        assert_eq!(result.is_error, Some(false));
        assert_eq!(
            result.structured_content,
            Some(json!({ "screen": "ok", "agent_id": "a" }))
        );
        assert_eq!(result.content.len(), 3, "JSON text, readable text, image");
        match &result.content[2] {
            ContentBlock::Image(image) => {
                assert_eq!(image.data, "iVBORw==");
                assert_eq!(image.mime_type, "image/png");
            }
            other => panic!("unexpected content {other:?}"),
        }
        // A delivered refusal keeps the JSON text but never structuredContent.
        let refusal = crate::tool::ToolReply {
            structured: json!({ "delivery": "refused" }),
            content: Vec::new(),
            is_error: true,
            hints: Vec::new(),
        };
        let result = tool_reply_result(&refusal);
        assert_eq!(result.is_error, Some(true));
        assert_eq!(result.structured_content, None);
    }

    #[test]
    fn tool_error_result_preserves_legacy_shape_and_emits_optional_diagnostics() {
        let legacy = ToolError::with_reason(
            crate::error::ToolErrorKind::InvalidArgument,
            "invalid_argument",
            "legacy message",
        );
        let legacy_res = tool_error_result(&legacy);
        assert_eq!(legacy_res.is_error, Some(true));
        let legacy_text = match legacy_res.content.first().expect("text") {
            ContentBlock::Text(t) => t.text.as_str(),
            other => panic!("unexpected content {other:?}"),
        };
        let legacy_json: serde_json::Value = serde_json::from_str(legacy_text).expect("json");
        let legacy_obj = legacy_json["error"].as_object().expect("error");
        assert_eq!(legacy_obj["kind"], "invalid_argument");
        assert_eq!(legacy_obj["reason"], "invalid_argument");
        assert_eq!(legacy_obj["message"], "legacy message");
        assert!(!legacy_obj.contains_key("field"));
        assert!(!legacy_obj.contains_key("condition"));
        assert!(!legacy_obj.contains_key("retryable"));
        assert!(!legacy_obj.contains_key("remediation"));

        let diagnosed = ToolError::with_reason(
            crate::error::ToolErrorKind::InvalidArgument,
            "prompt_disallowed_control_char",
            "Field `prompt` contains disallowed control character U+001B.",
        )
        .with_diagnostic(
            Some("prompt".to_string()),
            Some("disallowed_control_char".to_string()),
            Some(false),
            Some("Remove ESC before retrying.".to_string()),
        );
        let diag_res = tool_error_result(&diagnosed);
        let diag_text = match diag_res.content.first().expect("text") {
            ContentBlock::Text(t) => t.text.as_str(),
            other => panic!("unexpected content {other:?}"),
        };
        let diag_json: serde_json::Value = serde_json::from_str(diag_text).expect("json");
        assert_eq!(diag_json["error"]["kind"], "invalid_argument");
        assert_eq!(
            diag_json["error"]["reason"],
            "prompt_disallowed_control_char"
        );
        assert_eq!(diag_json["error"]["field"], "prompt");
        assert_eq!(diag_json["error"]["condition"], "disallowed_control_char");
        assert_eq!(diag_json["error"]["retryable"], false);
        assert_eq!(
            diag_json["error"]["remediation"],
            "Remove ESC before retrying."
        );
    }
}
