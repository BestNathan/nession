use serde::{Deserialize, Serialize};

use crate::logging::LoggingConfig;

/// Canonical fixed terminal width (#2487).
///
/// One value is the *product* default for a new Session across Web and App.
/// It is not a per-client viewport: an existing Session keeps the width its
/// tmux pane already has, and the Agent refuses to change it through an
/// ordinary resize. A release embeds the same selected value into the Web
/// bundle and the Server/Agent runtime configuration (see
/// `docs/design/terminal/terminal-sizing.md`).
pub const DEFAULT_TERMINAL_COLS: u16 = 96;

/// The smallest accepted fixed column count. Below this a terminal is no
/// longer a usable text surface (20 columns fits a command name and a path).
pub const MIN_TERMINAL_COLS: u16 = 20;

/// The largest accepted fixed column count. Growth beyond this belongs in a
/// different sizing policy, not a wider release default.
pub const MAX_TERMINAL_COLS: u16 = 400;

/// The Web terminal's default preferred/maximum CSS font size (#2487).
pub const DEFAULT_TERMINAL_WEB_FONT_SIZE: f64 = 14.0;
/// The smallest accepted Web terminal font size, in CSS px.
pub const MIN_TERMINAL_WEB_FONT_SIZE: f64 = 6.0;
/// The largest accepted Web terminal font size, in CSS px.
pub const MAX_TERMINAL_WEB_FONT_SIZE: f64 = 32.0;

/// The Server/Agent runtime process environment variable carrying the fixed
/// column count. The deployment pipeline sets it from the same release-level
/// parameter that builds the Web bundle (#2487 SC-08).
pub const TERMINAL_COLS_ENV: &str = "NESSION_TERMINAL_COLS";
/// The process environment variable mirroring the Web maximum CSS font size.
/// The Server does not use it for PTY sizing; it is configuration
/// introspection, so an operator can compare a running Server with the Web
/// build it serves (#2487).
pub const TERMINAL_WEB_FONT_SIZE_ENV: &str = "NESSION_TERMINAL_WEB_FONT_SIZE";
/// Process environment variable naming the operator-owned Sandbox policy
/// catalog file (`.toml` or `.json`) used to resolve Project
/// `session_defaults.sandbox_policy_ref` (#5559).
pub const SANDBOX_POLICIES_PATH_ENV: &str = "SERVER_SANDBOX_POLICIES_PATH";
/// Process environment variable holding comma-separated authorized OCI pull
/// origin entries (`[image_pull] origins`) (#4887, #5790).
pub const IMAGE_PULL_ORIGINS_ENV: &str = "NESSION_IMAGE_PULL_ORIGINS";
/// Process environment variable holding comma-separated cross-authority blob
/// redirect hosts (`[image_pull] redirect_hosts`) (#4887, #5790).
pub const IMAGE_PULL_REDIRECT_HOSTS_ENV: &str = "NESSION_IMAGE_PULL_REDIRECT_HOSTS";

/// Parse and range-check a fixed column count.
pub fn parse_terminal_cols(raw: &str) -> Result<u16, String> {
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) || raw.is_empty() {
        return Err(format!(
            "{TERMINAL_COLS_ENV} must be a positive integer; got {raw:?}"
        ));
    }
    let cols: u16 = raw.parse().map_err(|_| {
        format!("{TERMINAL_COLS_ENV} is out of range for a terminal width: {raw:?}")
    })?;
    validate_terminal_cols(cols)?;
    Ok(cols)
}

/// Range-check a fixed column count.
pub fn validate_terminal_cols(cols: u16) -> Result<(), String> {
    if (MIN_TERMINAL_COLS..=MAX_TERMINAL_COLS).contains(&cols) {
        Ok(())
    } else {
        Err(format!(
            "{TERMINAL_COLS_ENV} must be in [{MIN_TERMINAL_COLS}, {MAX_TERMINAL_COLS}]; got {cols}"
        ))
    }
}

/// Parse and range-check the Web maximum CSS font size.
pub fn parse_terminal_web_font_size(raw: &str) -> Result<f64, String> {
    let value: f64 = raw.parse().map_err(|_| {
        format!(
            "{TERMINAL_WEB_FONT_SIZE_ENV} must be a number in \
             [{MIN_TERMINAL_WEB_FONT_SIZE}, {MAX_TERMINAL_WEB_FONT_SIZE}] CSS px; got {raw:?}"
        )
    })?;
    validate_terminal_web_font_size(value)?;
    Ok(value)
}

/// Range-check the Web maximum CSS font size.
pub fn validate_terminal_web_font_size(value: f64) -> Result<(), String> {
    if value.is_finite()
        && (MIN_TERMINAL_WEB_FONT_SIZE..=MAX_TERMINAL_WEB_FONT_SIZE).contains(&value)
    {
        Ok(())
    } else {
        Err(format!(
            "{TERMINAL_WEB_FONT_SIZE_ENV} must be a number in \
             [{MIN_TERMINAL_WEB_FONT_SIZE}, {MAX_TERMINAL_WEB_FONT_SIZE}] CSS px; got {value}"
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub listen_address: String,
    pub tls_cert_path: String,
    pub tls_key_path: String,
    pub auth_token: String,
    /// Browser origins allowed to open the Server WebSocket (`#4066`).
    ///
    /// Empty is the default and refuses every upgrade that presents an
    /// `Origin` header. Requests without `Origin` — the CLI, the Agent and
    /// other native clients — pass. An origin is **not** a credential: it only
    /// bounds which browser pages may attempt `server.auth`, never replaces
    /// the Server Token.
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    /// Explicitly accept a non-loopback listener with an empty `auth_token`
    /// (`#4066`).
    ///
    /// Deliberately unsafe: the WebSocket control plane would be reachable
    /// without any credential. Set it only for an intentionally open listener;
    /// a blank token paired with a loopback listener needs no opt-in.
    #[serde(default)]
    pub allow_insecure_remote: bool,
    /// Interval at which agents should send heartbeats, in seconds.
    /// Sent to each agent in the registration response so the cadence is
    /// configured centrally.
    #[serde(default = "default_heartbeat_interval")]
    pub heartbeat_interval_secs: u64,
    #[serde(default = "default_heartbeat_timeout")]
    pub heartbeat_timeout_secs: u64,
    /// Opt-in TTL for automatic reclamation of `Offline` Agent registrations,
    /// in seconds (#5523). `None` (default) preserves offline Agent rows until
    /// explicitly deleted via `server.agent.delete`. When `Some(ttl)` with
    /// `ttl > 0`, a background sweeper removes `Offline` Agents whose
    /// `last_heartbeat` age exceeds `ttl` under the TOCTOU-safe deletion gates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_agent_ttl_secs: Option<u64>,
    #[serde(default = "default_db_path")]
    pub db_path: String,
    /// Content-addressed EROFS blob root (#3022). The Server is its only
    /// writer; Projects only reference digests.
    #[serde(default = "default_image_blob_dir")]
    pub image_blob_dir: String,
    /// Private workspace for Git checkout + `mkfs.erofs` builds (#3022).
    #[serde(default = "default_image_build_dir")]
    pub image_build_dir: String,
    /// The one absolute directory a `local_directory` build source may name
    /// (#3795). Empty disables the local source adapter: a browser cannot
    /// authorize an arbitrary host path. Git and Compose sources are not
    /// affected.
    #[serde(default)]
    pub image_source_root: String,
    /// Optional absolute path to the operator-owned Sandbox policy catalog
    /// file (`.toml` or `.json`) used to resolve Project
    /// `session_defaults.sandbox_policy_ref` (#5559). `None` (default) keeps
    /// an empty catalog so every declared policy reference fails closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_policies_path: Option<String>,
    /// Maximum concurrent EROFS builds. Bounded so a burst of requests cannot
    /// exhaust the host's disk or process table.
    #[serde(default = "default_image_max_concurrent_builds")]
    pub image_max_concurrent_builds: usize,
    /// Interval between bounded image GC sweeps (#3180). `0` disables the
    /// scheduled sweep; an operator can still run one explicit sweep.
    ///
    /// The sweep is bounded by [`Self::image_gc_max_candidates`] and a byte
    /// budget, so the schedule can never turn into an unbounded delete loop.
    #[serde(default = "default_image_gc_interval")]
    pub image_gc_interval_secs: u64,
    /// Maximum image rows one GC sweep may examine (#3180).
    #[serde(default = "default_image_gc_max_candidates")]
    pub image_gc_max_candidates: usize,
    /// Wall-time bound for one Git or `mkfs.erofs` subprocess in a build
    /// (#3334). `0` leaves it unbounded; the default bounds a hung remote.
    #[serde(default = "default_image_build_stage_timeout_secs")]
    pub image_build_stage_timeout_secs: u64,
    /// Maximum bytes retained in one durable build's diagnostic log (#3334).
    #[serde(default = "default_image_build_log_max_bytes")]
    pub image_build_log_max_bytes: u64,
    /// Retention for terminal build directories under the configured build
    /// root (#3334). Published blob bytes and active work are never touched.
    #[serde(default = "default_image_build_retention_secs")]
    pub image_build_retention_secs: u64,
    /// Protected compatibility toggle for the proprietary `/images/blobs/{digest}`
    /// transport route (#4250).
    ///
    /// `true` (the default) keeps the legacy route mounted for the bounded
    /// compatibility window: untagged builds and digest-only legacy rows still
    /// resolve to it, while Tag-reachable catalog images already acquire through
    /// the standard OCI `/v2/` routes. Setting it to `false` is the staged
    /// cutover/removal action — the legacy route is no longer mounted, so a
    /// migrated client that only holds `/v2/` grants is unaffected and a caller
    /// that still asks for `/images/blobs/{digest}` gets a 404. Flipping it back
    /// to `true` is the fail-closed rollback: the supported legacy reader returns
    /// without relaxing the Server Token or digest checks. This is an operator
    /// configuration, never a client-negotiated capability; it deletes no durable
    /// blob and rewrites no Manifest identity.
    #[serde(default = "default_legacy_blob_route")]
    pub legacy_blob_route: bool,
    /// How long a relayed terminal frame may wait for room in a client's
    /// outbound queue before the Server gives up on that client (#961).
    ///
    /// A connection's outbound queue holds its bound before its producers wait,
    /// so this is a floor on the rate a client has to drain to stay attached:
    /// the effective bound divided by this, which for terminal-sized frames is
    /// the frame count rather than the byte budget. It is a policy knob rather
    /// than a tuning one — the arithmetic behind the default is in
    /// `server::outbound`.
    #[serde(default = "default_terminal_stall_grace")]
    pub terminal_stall_grace_secs: u64,
    /// How many queries one client connection may have in flight at once
    /// (#961-C).
    ///
    /// The bound on the connection's query lane: read-only units run on their
    /// own tasks so a query waiting on an agent does not hold the connection's
    /// other frames behind it, and this is what keeps that from being one task
    /// per message. Reaching it stops the connection from being *read* until a
    /// query finishes, so the bound is also the backpressure. See
    /// `nession_server::server::execution`.
    #[serde(default = "default_query_concurrency")]
    pub query_concurrency_per_connection: usize,
    /// Maximum upgraded Server WebSockets that have not authenticated yet
    /// (#3439 W2).
    ///
    /// Separate from the listener's pre-upgrade handshake budget: the
    /// pre-authentication admission slot is returned when the upgrade is
    /// answered, so upgraded-but-unauthenticated sockets need their own bound.
    /// An upgrade beyond it receives `503` before a connection task exists.
    #[serde(default = "default_max_pending_ws_auth")]
    pub max_pending_ws_auth: usize,
    /// Absolute deadline, in seconds, for an upgraded Server WebSocket's first
    /// successful authentication (`server.auth` for a client, or an
    /// authenticated Agent registration) (#3439 W2).
    ///
    /// It starts at the upgrade and is not reset by Pings, malformed frames,
    /// refused authentication or business frames. Once the connection is
    /// authenticated, no such deadline applies.
    #[serde(default = "default_ws_auth_timeout")]
    pub ws_auth_timeout_secs: u64,
    /// The fixed column count a new Session is created at (#2487).
    ///
    /// The Server's runtime value comes from `NESSION_TERMINAL_COLS`, written by
    /// the deployment pipeline from the same release parameter that builds the
    /// Web bundle. It is **not** a live-Session resize policy: an existing
    /// Session's width belongs to its tmux pane and is enforced by the Agent.
    #[serde(default = "default_terminal_cols")]
    pub terminal_cols: u16,
    /// The Web terminal's preferred/maximum CSS font size, mirrored for
    /// configuration introspection (#2487).
    ///
    /// The Server does not apply it to a PTY — the Web bundle owns font
    /// sizing. Exposing the value here is what lets an operator compare a
    /// running Server with the Web build it serves.
    #[serde(default = "default_terminal_web_font_size")]
    pub terminal_web_font_size: f64,
    /// Logging configuration (optional). When omitted, defaults to
    /// `level = "info"`, `rotation = "daily"`, `retention_days = 7`.
    #[serde(default)]
    pub logging: LoggingConfig,
    /// MCP access layer (`#565`). Disabled unless `[mcp] enabled = true`.
    ///
    /// The same section shape is read by the Agent. In an **embedded** host the
    /// inbound token is the host's own token (`auth_token` here, `agent_token`
    /// on the Agent), so `listen_address`, `auth_token` and the TLS fields are
    /// standalone-only and are ignored by an embedding host.
    #[serde(default)]
    pub mcp: McpConfig,
    /// Explicit cooperative handoff mode for a private, shared build root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_handoff: Option<RuntimeHandoffConfig>,
    /// Optional shared OpenTelemetry runtime telemetry (`#4505`).
    /// Disabled by default (`enabled = false`): zero background tasks or egress.
    #[serde(default)]
    pub telemetry: nession_telemetry::TelemetryRuntimeConfig,
    /// Optional declarative OCI pull origin & redirect policy (`#5790`).
    /// Empty by default (fail-closed): no external registry is authorized.
    #[serde(default)]
    pub image_pull: ImagePullConfig,
}

/// Declarative `[image_pull]` section for `server-config.toml` (#5790).
///
/// Matches the `NESSION_IMAGE_PULL_ORIGINS` and `NESSION_IMAGE_PULL_REDIRECT_HOSTS`
/// environment variables. Explicitly set environment variables override the
/// corresponding TOML list (including clearing it to empty/fail-closed when set
/// to an empty or whitespace-only string); unset environment variables preserve
/// the TOML values. Empty defaults fail closed (`OriginDenied`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImagePullConfig {
    /// Authorized external OCI registry origin entries (e.g. `ghcr.io/bestnathan/`
    /// or `http://127.0.0.1:5000/team/`). Empty disables external OCI pulls.
    #[serde(default)]
    pub origins: Vec<String>,
    /// Extra `host` or `host:port` redirect targets allowed for cross-authority
    /// `GET`/`HEAD` blob CDN redirects (e.g. `pkg-containers.githubusercontent.com`).
    #[serde(default)]
    pub redirect_hosts: Vec<String>,
}

impl ImagePullConfig {
    /// Parse comma-separated environment variable entries, trimming whitespace
    /// and dropping empty items.
    pub fn parse_csv_entries(raw: &str) -> Vec<String> {
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// Apply `NESSION_IMAGE_PULL_ORIGINS` and `NESSION_IMAGE_PULL_REDIRECT_HOSTS`
    /// overrides from the provided lookup function.
    ///
    /// An explicitly set env var (`Some`) overrides the corresponding field;
    /// an empty/whitespace-only env var clears that list (fail-closed). An
    /// unset env var (`None`) preserves the TOML field.
    pub fn apply_env_overrides_with(&mut self, get: impl Fn(&str) -> Option<String>) {
        if let Some(raw) = get(IMAGE_PULL_ORIGINS_ENV) {
            self.origins = Self::parse_csv_entries(&raw);
        }
        if let Some(raw) = get(IMAGE_PULL_REDIRECT_HOSTS_ENV) {
            self.redirect_hosts = Self::parse_csv_entries(&raw);
        }
    }

    /// Validate `[image_pull]` entries without echoing any credential-bearing input.
    pub fn validate(&self) -> anyhow::Result<()> {
        for raw in &self.origins {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                anyhow::bail!("[image_pull] origins entries must not be empty");
            }
            if trimmed.chars().any(char::is_control) {
                anyhow::bail!("[image_pull] origins entries must not contain control characters");
            }
            let rest = if let Some(stripped) = trimmed.strip_prefix("http://") {
                stripped
            } else if let Some(stripped) = trimmed.strip_prefix("https://") {
                stripped
            } else if trimmed.contains("://") {
                anyhow::bail!(
                    "[image_pull] origins entries must use http://, https://, or no scheme"
                );
            } else {
                trimmed
            };
            if rest.contains('?') || rest.contains('#') {
                anyhow::bail!(
                    "[image_pull] origins entries must not contain query strings or fragments"
                );
            }
            let authority = rest.split_once('/').map_or(rest, |(host, _)| host);
            if authority.is_empty() {
                anyhow::bail!("[image_pull] origins entries must include a registry authority");
            }
            if authority.contains('@') {
                // Never echo the entry because it may carry embedded credentials.
                anyhow::bail!(
                    "[image_pull] origins must not contain embedded credentials or userinfo"
                );
            }
        }
        for raw in &self.redirect_hosts {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                anyhow::bail!("[image_pull] redirect_hosts entries must not be empty");
            }
            if trimmed.chars().any(char::is_control) || trimmed.chars().any(char::is_whitespace) {
                anyhow::bail!(
                    "[image_pull] redirect_hosts entries must not contain whitespace or control characters"
                );
            }
            if trimmed.contains('@') {
                // Never echo the entry because it may carry embedded credentials.
                anyhow::bail!(
                    "[image_pull] redirect_hosts must not contain embedded credentials or userinfo"
                );
            }
            if trimmed.contains("://")
                || trimmed.contains('/')
                || trimmed.contains('*')
                || trimmed.contains('?')
                || trimmed.contains('#')
            {
                anyhow::bail!(
                    "[image_pull] redirect_hosts entries must be exact host or host:port values"
                );
            }
        }
        Ok(())
    }

    /// Defensively strip any query, fragment, or embedded `userinfo@` from an
    /// origin entry and return its canonical display string.
    ///
    /// Preserves `http://` when plaintext HTTP is configured; omits `https://`
    /// for canonical TLS display. Returns `None` if no authority remains.
    pub fn redact_origin_entry(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let without_frag = trimmed.split_once('#').map_or(trimmed, |(left, _)| left);
        let without_query = without_frag
            .split_once('?')
            .map_or(without_frag, |(left, _)| left);
        let (scheme_prefix, rest) = if let Some(stripped) = without_query.strip_prefix("http://") {
            ("http://", stripped)
        } else if let Some(stripped) = without_query.strip_prefix("https://") {
            ("", stripped)
        } else if let Some((_, after_scheme)) = without_query.split_once("://") {
            ("", after_scheme)
        } else {
            ("", without_query)
        };
        let (authority, prefix) = match rest.split_once('/') {
            Some((host, p)) if !p.is_empty() => (host, Some(p)),
            Some((host, _)) => (host, None),
            None => (rest, None),
        };
        let clean_authority = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host)
            .trim();
        if clean_authority.is_empty() {
            return None;
        }
        match prefix {
            Some(p) => Some(format!("{scheme_prefix}{clean_authority}/{p}")),
            None => Some(format!("{scheme_prefix}{clean_authority}")),
        }
    }

    /// Defensively strip any `userinfo@`, query, or fragment from a redirect host.
    pub fn redact_redirect_host_entry(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let without_q = trimmed
            .split_once(['?', '#'])
            .map_or(trimmed, |(left, _)| left);
        let clean = without_q
            .rsplit_once('@')
            .map_or(without_q, |(_, host)| host)
            .trim();
        (!clean.is_empty()).then(|| clean.to_string())
    }

    /// Inspect process proxy environment variables and return strictly booleans:
    /// `(proxy_configured, https_proxy_configured, no_proxy_configured)`.
    pub fn detect_proxy_presence() -> (bool, bool, bool) {
        Self::detect_proxy_presence_from(|name| std::env::var(name).ok())
    }

    /// Testable half of [`Self::detect_proxy_presence`].
    pub fn detect_proxy_presence_from(get: impl Fn(&str) -> Option<String>) -> (bool, bool, bool) {
        let is_set = |name: &str| get(name).is_some_and(|v| !v.trim().is_empty());
        let https_proxy_configured = is_set("HTTPS_PROXY") || is_set("https_proxy");
        let other_proxy_configured = is_set("HTTP_PROXY")
            || is_set("http_proxy")
            || is_set("ALL_PROXY")
            || is_set("all_proxy");
        let proxy_configured = https_proxy_configured || other_proxy_configured;
        let no_proxy_configured = is_set("NO_PROXY") || is_set("no_proxy");
        (
            proxy_configured,
            https_proxy_configured,
            no_proxy_configured,
        )
    }

    /// Build a redacted, secret-free summary suitable for startup logs,
    /// `--print-config`, and read-only policy inspection (#5790).
    pub fn redacted_summary(
        &self,
    ) -> nession_protocol::contracts::image::v1::ImagePullPolicySummary {
        self.redacted_summary_with(|name| std::env::var(name).ok())
    }

    /// Testable half of [`Self::redacted_summary`].
    pub fn redacted_summary_with(
        &self,
        get: impl Fn(&str) -> Option<String>,
    ) -> nession_protocol::contracts::image::v1::ImagePullPolicySummary {
        let origins: Vec<String> = self
            .origins
            .iter()
            .filter_map(|entry| Self::redact_origin_entry(entry))
            .collect();
        let redirect_hosts: Vec<String> = self
            .redirect_hosts
            .iter()
            .filter_map(|entry| Self::redact_redirect_host_entry(entry))
            .collect();
        let (proxy_configured, https_proxy_configured, no_proxy_configured) =
            Self::detect_proxy_presence_from(get);
        nession_protocol::contracts::image::v1::ImagePullPolicySummary {
            enabled: !origins.is_empty(),
            origins,
            redirect_hosts,
            proxy_configured,
            https_proxy_configured,
            no_proxy_configured,
        }
    }
}

/// Cooperative runtime ownership configuration supplied for one instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeHandoffConfig {
    /// UUID unique to this deployed instance.
    pub instance: String,
    /// Permit first use of an unclaimed root.
    #[serde(default)]
    pub bootstrap: bool,
    /// Stable Agent ingress, separate from the runtime's local readiness listener.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_ingress: Option<AgentIngressConfig>,
}

/// Deployment-pinned addresses for a pair of cooperating Server instances.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentIngressConfig {
    pub listen: std::net::SocketAddr,
    pub peer_instance: String,
    /// The serving peer's runtime backend as `host:port`.
    ///
    /// A stable Kubernetes Service name is allowed and resolved once before
    /// the ingress binds; a literal socket address is also accepted. The
    /// Server never guesses this from a load-balanced backend.
    pub peer_backend: String,
}

/// The `[mcp]` section (`#565`).
///
/// `enabled = false` is the default and registers no route at all. Enabling it
/// with an empty inbound token is refused at startup rather than served as an
/// anonymous endpoint: the host's WebSocket may tolerate no-auth deployments,
/// but an MCP management surface with write tools must not inherit that.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpConfig {
    /// Whether this host mounts `/mcp`.
    #[serde(default)]
    pub enabled: bool,
    /// The HTTP path of the endpoint.
    #[serde(default = "default_mcp_path")]
    pub path: String,
    /// Standalone-only listen address. Embedded hosts reuse their listener.
    #[serde(default)]
    pub listen_address: Option<String>,
    /// Standalone-only inbound token. Embedded hosts reuse their native token.
    #[serde(default)]
    pub auth_token: Option<String>,
    /// Standalone-only TLS certificate.
    #[serde(default)]
    pub tls_cert_path: Option<String>,
    /// Standalone-only TLS private key.
    #[serde(default)]
    pub tls_key_path: Option<String>,
    /// Bound on one MCP tool execution, in seconds.
    #[serde(default = "default_mcp_tool_timeout_secs")]
    pub tool_timeout_secs: u64,
    /// Bound on concurrent MCP tool executions.
    #[serde(default = "default_mcp_max_concurrent_calls")]
    pub max_concurrent_calls: usize,
    /// Browser origins allowed to call `/mcp` (`#3264`).
    ///
    /// Empty means no browser origin is accepted: a request presenting an
    /// `Origin` header is refused. MCP clients omit `Origin`, so the default
    /// keeps them working while closing DNS-rebinding through a page.
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    /// Override the Host-header allowlist. Defaults to the listener's own host.
    #[serde(default)]
    pub allowed_hosts: Option<Vec<String>>,
}

fn default_mcp_path() -> String {
    "/mcp".to_string()
}

fn default_mcp_tool_timeout_secs() -> u64 {
    60
}

fn default_mcp_max_concurrent_calls() -> usize {
    16
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            path: default_mcp_path(),
            listen_address: None,
            auth_token: None,
            tls_cert_path: None,
            tls_key_path: None,
            tool_timeout_secs: default_mcp_tool_timeout_secs(),
            max_concurrent_calls: default_mcp_max_concurrent_calls(),
            allowed_origins: Vec::new(),
            allowed_hosts: None,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Deserialization shadow for hosts where embedded MCP defaults to enabled
/// (`AgentConfig`, `#5647`): omitting `[mcp]` or omitting `enabled` under
/// `[mcp]` produces `enabled = true`, while an explicit `enabled = false` is
/// preserved.
#[derive(Deserialize)]
struct McpConfigDefaultEnabled {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_mcp_path")]
    path: String,
    #[serde(default)]
    listen_address: Option<String>,
    #[serde(default)]
    auth_token: Option<String>,
    #[serde(default)]
    tls_cert_path: Option<String>,
    #[serde(default)]
    tls_key_path: Option<String>,
    #[serde(default = "default_mcp_tool_timeout_secs")]
    tool_timeout_secs: u64,
    #[serde(default = "default_mcp_max_concurrent_calls")]
    max_concurrent_calls: usize,
    #[serde(default)]
    allowed_origins: Vec<String>,
    #[serde(default)]
    allowed_hosts: Option<Vec<String>>,
}

impl McpConfig {
    /// Default MCP configuration for hosts where embedded MCP is enabled by
    /// default (`AgentConfig`, `#5647`), matching OCI image defaults while
    /// keeping `ServerConfig` opt-in.
    pub fn default_enabled() -> Self {
        Self {
            enabled: true,
            ..Self::default()
        }
    }

    /// Deserialize an `[mcp]` table whose omitted `enabled` field defaults to
    /// `true`, while preserving an explicit `enabled = false` (`#5647`).
    pub fn deserialize_default_enabled<'de, D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = McpConfigDefaultEnabled::deserialize(deserializer)?;
        Ok(Self {
            enabled: raw.enabled,
            path: raw.path,
            listen_address: raw.listen_address,
            auth_token: raw.auth_token,
            tls_cert_path: raw.tls_cert_path,
            tls_key_path: raw.tls_key_path,
            tool_timeout_secs: raw.tool_timeout_secs,
            max_concurrent_calls: raw.max_concurrent_calls,
            allowed_origins: raw.allowed_origins,
            allowed_hosts: raw.allowed_hosts,
        })
    }

    /// Refuse a configuration that would expose an unauthenticated endpoint.
    ///
    /// `host_token` is the token the host's existing auth uses; `token_name`
    /// is the config key a user must fill in, named in the error so the fix is
    /// mechanical.
    pub fn validate_for_host(&self, host_token: &str, token_name: &str) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        if !self.path.starts_with('/') || self.path.len() < 2 {
            anyhow::bail!(
                "[mcp] path must be an absolute HTTP path such as `/mcp`; got {:?}",
                self.path
            );
        }
        // `/probe` is reserved for the credential-free reachability probe both
        // runtimes serve (#4618; canonical owner `nession_runtime::probe`).
        // Claiming it for MCP would shadow the probe route, so refuse the
        // configuration rather than let the listener mount a collision.
        if self.path.trim_end_matches('/') == "/probe" {
            anyhow::bail!(
                "[mcp] path {:?} is reserved for the reachability probe (#4618); \
                 choose another absolute HTTP path such as `/mcp`",
                self.path
            );
        }
        if host_token.trim().is_empty() {
            anyhow::bail!(
                "[mcp] enabled = true requires `{token_name}`: the MCP endpoint carries write \
                 tools and must not be anonymous, so this start is refused (fail closed)"
            );
        }
        if self.tool_timeout_secs == 0 {
            anyhow::bail!("[mcp] tool_timeout_secs must be greater than zero");
        }
        if self.max_concurrent_calls == 0 {
            anyhow::bail!("[mcp] max_concurrent_calls must be greater than zero");
        }
        validate_origin_allowlist(&self.allowed_origins, "[mcp] allowed_origins")?;
        Ok(())
    }
}

/// HTTP readiness on the Server's Rust API listener.
pub const SERVER_READINESS_PATH: &str = "/api/ready";

impl ServerConfig {
    /// Apply the runtime environment overrides owned by the deployment
    /// pipeline (#2487 SC-08).
    ///
    /// The entrypoint writes these values into `config.toml`; reading the same
    /// environment here makes a directly started Server (and a Compose/k8s
    /// environment that already supplies them) agree with that file instead of
    /// silently ignoring it. An explicitly set environment value wins over the
    /// file, because it is the release-level parameter and the file is its
    /// projection.
    pub fn apply_env_overrides(&mut self) -> anyhow::Result<()> {
        self.apply_env_overrides_from(|name| std::env::var(name).ok())
    }

    /// The testable half of [`Self::apply_env_overrides`].
    pub fn apply_env_overrides_from(
        &mut self,
        get: impl Fn(&str) -> Option<String>,
    ) -> anyhow::Result<()> {
        if let Some(raw) = get(TERMINAL_COLS_ENV) {
            self.terminal_cols = parse_terminal_cols(&raw).map_err(anyhow::Error::msg)?;
        }
        if let Some(raw) = get(TERMINAL_WEB_FONT_SIZE_ENV) {
            self.terminal_web_font_size =
                parse_terminal_web_font_size(&raw).map_err(anyhow::Error::msg)?;
        }
        if let Some(raw) = get(SANDBOX_POLICIES_PATH_ENV) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                self.sandbox_policies_path = None;
            } else {
                self.sandbox_policies_path = Some(trimmed.to_string());
            }
        }
        self.telemetry
            .apply_env_overrides_with(&get)
            .map_err(|e| anyhow::anyhow!("invalid telemetry environment override: {e}"))?;
        self.image_pull.apply_env_overrides_with(&get);
        Ok(())
    }

    /// Validate the effective configuration before the runtime starts.
    pub fn validate(&self) -> anyhow::Result<()> {
        validate_terminal_cols(self.terminal_cols).map_err(anyhow::Error::msg)?;
        validate_terminal_web_font_size(self.terminal_web_font_size).map_err(anyhow::Error::msg)?;
        if self.image_blob_dir.trim().is_empty() || self.image_build_dir.trim().is_empty() {
            anyhow::bail!("image_blob_dir and image_build_dir must not be empty");
        }
        if !self.image_source_root.trim().is_empty()
            && !std::path::Path::new(self.image_source_root.trim()).is_absolute()
        {
            anyhow::bail!("image_source_root must be an absolute path when set");
        }
        if let Some(raw) = &self.sandbox_policies_path {
            if raw.trim().is_empty() {
                anyhow::bail!("sandbox_policies_path must not be blank when set");
            }
            if raw.chars().any(char::is_control) {
                anyhow::bail!("sandbox_policies_path must not contain control characters");
            }
            let path = std::path::Path::new(raw);
            if !path.is_absolute() {
                anyhow::bail!("sandbox_policies_path must be an absolute path when set");
            }
            let ext = path
                .extension()
                .and_then(|value| value.to_str())
                .map(str::to_ascii_lowercase);
            if !matches!(ext.as_deref(), Some("toml" | "json")) {
                anyhow::bail!("sandbox_policies_path must point to a .toml or .json file");
            }
        }
        if !(1..=8).contains(&self.image_max_concurrent_builds) {
            anyhow::bail!("image_max_concurrent_builds must be in [1, 8]");
        }
        if self.image_build_stage_timeout_secs != 0
            && !(30..=86_400).contains(&self.image_build_stage_timeout_secs)
        {
            anyhow::bail!("image_build_stage_timeout_secs must be 0 or in [30, 86400]");
        }
        if !(4096..=16 * 1024 * 1024).contains(&self.image_build_log_max_bytes) {
            anyhow::bail!("image_build_log_max_bytes must be in [4096, 16777216]");
        }
        if !(60..=31_536_000).contains(&self.image_build_retention_secs) {
            anyhow::bail!("image_build_retention_secs must be in [60, 31536000]");
        }
        if self.image_gc_interval_secs != 0
            && !(60..=7 * 24 * 60 * 60).contains(&self.image_gc_interval_secs)
        {
            anyhow::bail!("image_gc_interval_secs must be 0 (disabled) or in [60, 604800]");
        }
        if !(1..=1024).contains(&self.image_gc_max_candidates) {
            anyhow::bail!("image_gc_max_candidates must be in [1, 1024]");
        }
        self.validate_exposure()?;
        validate_origin_allowlist(&self.allowed_origins, "allowed_origins")?;
        self.mcp.validate_for_host(&self.auth_token, "auth_token")?;
        if self.mcp.enabled && self.mcp.path.trim_end_matches('/') == SERVER_READINESS_PATH {
            anyhow::bail!("[mcp] path is reserved for Server readiness: {SERVER_READINESS_PATH}");
        }
        self.telemetry
            .validate(
                nession_telemetry::ServiceRole::Server,
                env!("CARGO_PKG_VERSION"),
                &[],
            )
            .map_err(|e| anyhow::anyhow!("invalid [telemetry] configuration: {e}"))?;
        self.image_pull.validate()?;
        Ok(())
    }

    /// Refuse a listener that would expose the control plane without a
    /// credential, unless the operator explicitly accepted that exposure.
    ///
    /// The check runs before any socket binds: the runtime entrypoint and the
    /// listener constructor both call [`Self::validate`]. A loopback listener
    /// keeps its documented no-auth mode; a remote listener must carry a token
    /// or set [`Self::allow_insecure_remote`].
    fn validate_exposure(&self) -> anyhow::Result<()> {
        if !self.auth_token.is_empty()
            || self.allow_insecure_remote
            || listen_address_is_loopback(&self.listen_address)
        {
            return Ok(());
        }
        anyhow::bail!(
            "listen_address {:?} is not a loopback address and auth_token is empty: the \
             WebSocket control plane would accept unauthenticated remote connections. Set \
             auth_token, bind a loopback address, or set `allow_insecure_remote = true` to \
             deliberately run an unauthenticated remote listener.",
            self.listen_address
        );
    }
}

/// Whether a configured listen address is provably loopback.
///
/// An IP literal is classified by address family: `127.0.0.0/8` and `::1`
/// (including IPv4-mapped IPv6) are loopback; wildcards (`0.0.0.0`, `::`) and
/// every other literal are not. A hostname is not proof of a loopback
/// interface — `localhost` is the name RFC 6761 reserves for loopback, while
/// any other name may resolve anywhere — so a name stays on the fail-closed
/// side unless it is that reserved name.
fn listen_address_is_loopback(listen_address: &str) -> bool {
    let address = listen_address.trim();
    if let Ok(socket) = address.parse::<std::net::SocketAddr>() {
        return ip_is_loopback(socket.ip());
    }
    let host = address
        .rsplit_once(':')
        .map_or(address, |(host, _port)| host);
    host.trim_matches('[')
        .trim_matches(']')
        .trim_end_matches('.')
        .eq_ignore_ascii_case("localhost")
}

fn ip_is_loopback(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback(),
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// Reject a browser-origin allowance that can never match an `Origin` header.
///
/// RFC 6454 origins are `scheme://host[:port]`, plus the literal `null` for an
/// opaque origin. The WebSocket allowance and the MCP endpoint share this one
/// rule so the two browser-facing surfaces cannot drift apart.
fn validate_origin_allowlist(origins: &[String], key: &str) -> anyhow::Result<()> {
    for origin in origins {
        if origin != "null" && !origin.starts_with("http://") && !origin.starts_with("https://") {
            anyhow::bail!(
                "{key} entries must include a scheme (http:// or https://) or be \"null\"; \
                 got {origin:?}"
            );
        }
    }
    Ok(())
}

/// The default for [`ServerConfig::terminal_stall_grace_secs`], published so the
/// outbound queue's own default cannot drift from the config's.
pub const DEFAULT_TERMINAL_STALL_GRACE_SECS: u64 = 15;

/// The default for [`ServerConfig::query_concurrency_per_connection`], published
/// for the same reason: the query lane's own default is this number.
///
/// Eight is a policy number, not a tuned one. A connection's queries are the
/// read-only units a browser asks for — a session list, a capture preview, an
/// env read — and they are mostly *waiting* on an agent, so the lane is about
/// how many of those may be outstanding before the Server would rather stop
/// reading the connection than open another task for it. Large enough that a
/// UI asking for several things at once is never the reason it stalls, small
/// enough that a connection which never gets answered costs eight tasks and not
/// the machine.
pub const DEFAULT_QUERY_CONCURRENCY_PER_CONNECTION: usize = 8;

/// How many upgraded Server WebSockets may await authentication at once
/// (#3439 W2).
///
/// The same policy reasoning as the pre-upgrade budget: an upgraded socket
/// costs a task, a bounded outbound queue and a writer, and a peer that never
/// authenticates must not grow that without bound. Sixty-four is far beyond a
/// browser tab burst and small enough that the wait is bounded by the absolute
/// auth deadline.
pub const DEFAULT_MAX_PENDING_WS_AUTH: usize = 64;

/// The absolute deadline, in seconds, for an upgraded Server WebSocket's first
/// authentication (#3439 W2). Ten matches the Agent's `P2P_AUTH_FRAME_TIMEOUT`.
pub const DEFAULT_WS_AUTH_TIMEOUT_SECS: u64 = 10;

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen_address: "0.0.0.0:19090".to_string(),
            tls_cert_path: String::new(),
            tls_key_path: String::new(),
            auth_token: String::new(),
            allowed_origins: Vec::new(),
            allow_insecure_remote: false,
            heartbeat_interval_secs: default_heartbeat_interval(),
            heartbeat_timeout_secs: default_heartbeat_timeout(),
            offline_agent_ttl_secs: None,
            db_path: default_db_path(),
            image_blob_dir: default_image_blob_dir(),
            image_build_dir: default_image_build_dir(),
            image_source_root: String::new(),
            sandbox_policies_path: None,
            image_max_concurrent_builds: default_image_max_concurrent_builds(),
            image_gc_interval_secs: default_image_gc_interval(),
            image_gc_max_candidates: default_image_gc_max_candidates(),
            image_build_stage_timeout_secs: default_image_build_stage_timeout_secs(),
            image_build_log_max_bytes: default_image_build_log_max_bytes(),
            image_build_retention_secs: default_image_build_retention_secs(),
            legacy_blob_route: default_legacy_blob_route(),
            terminal_stall_grace_secs: default_terminal_stall_grace(),
            query_concurrency_per_connection: default_query_concurrency(),
            max_pending_ws_auth: default_max_pending_ws_auth(),
            ws_auth_timeout_secs: default_ws_auth_timeout(),
            terminal_cols: default_terminal_cols(),
            terminal_web_font_size: default_terminal_web_font_size(),
            logging: LoggingConfig::default(),
            mcp: McpConfig::default(),
            runtime_handoff: None,
            telemetry: nession_telemetry::TelemetryRuntimeConfig::default(),
            image_pull: ImagePullConfig::default(),
        }
    }
}

fn default_terminal_cols() -> u16 {
    DEFAULT_TERMINAL_COLS
}

fn default_terminal_web_font_size() -> f64 {
    DEFAULT_TERMINAL_WEB_FONT_SIZE
}

fn default_terminal_stall_grace() -> u64 {
    DEFAULT_TERMINAL_STALL_GRACE_SECS
}

fn default_query_concurrency() -> usize {
    DEFAULT_QUERY_CONCURRENCY_PER_CONNECTION
}

fn default_max_pending_ws_auth() -> usize {
    DEFAULT_MAX_PENDING_WS_AUTH
}

fn default_ws_auth_timeout() -> u64 {
    DEFAULT_WS_AUTH_TIMEOUT_SECS
}

fn default_heartbeat_interval() -> u64 {
    10
}

fn default_heartbeat_timeout() -> u64 {
    30
}

fn default_image_blob_dir() -> String {
    crate::paths::server_image_blob_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "images/blobs".to_string())
}

fn default_image_build_dir() -> String {
    crate::paths::server_image_build_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "images/build".to_string())
}

fn default_image_max_concurrent_builds() -> usize {
    2
}

fn default_image_gc_interval() -> u64 {
    6 * 60 * 60
}

fn default_image_gc_max_candidates() -> usize {
    64
}

fn default_image_build_stage_timeout_secs() -> u64 {
    30 * 60
}

fn default_image_build_log_max_bytes() -> u64 {
    1024 * 1024
}

fn default_image_build_retention_secs() -> u64 {
    7 * 24 * 60 * 60
}

/// The bounded compatibility window keeps the legacy route mounted (#4250).
fn default_legacy_blob_route() -> bool {
    true
}

fn default_db_path() -> String {
    crate::paths::server_db_path()
        .unwrap_or_else(|_| std::path::PathBuf::from("nession.db"))
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parse a partial Server config, supplying the required TLS fields every
    /// config file used to spell out.
    fn parse_server(body: &str) -> ServerConfig {
        toml::from_str(&format!(
            "tls_cert_path = \"\"\ntls_key_path = \"\"\n{body}"
        ))
        .expect("parse server config")
    }

    #[test]
    fn embedded_server_mcp_cannot_claim_the_readiness_route() {
        for path in [
            SERVER_READINESS_PATH.to_string(),
            format!("{SERVER_READINESS_PATH}/"),
        ] {
            let config = parse_server(&format!(
                "listen_address = \"127.0.0.1:0\"\nauth_token = \"test-token\"\n[mcp]\nenabled = true\npath = {path:?}\n"
            ));
            let error = config.validate().unwrap_err();
            assert!(error.to_string().contains("reserved for Server readiness"));
        }
    }

    #[test]
    fn test_server_config_default() {
        let config = ServerConfig::default();
        assert_eq!(config.listen_address, "0.0.0.0:19090");
        assert_eq!(config.tls_cert_path, "");
        assert_eq!(config.tls_key_path, "");
        assert_eq!(config.auth_token, "");
        assert_eq!(config.heartbeat_interval_secs, 10);
        assert_eq!(config.heartbeat_timeout_secs, 30);
        assert!(!config.db_path.is_empty());
        assert!(config.allowed_origins.is_empty());
        assert!(!config.allow_insecure_remote);
    }

    /// #4066 SC-01: an unauthenticated remote control plane needs an explicit
    /// operator opt-in; the built-in wildcard/blank-token pairing is not a
    /// startable configuration.
    #[test]
    fn non_loopback_listener_without_a_token_is_refused() {
        assert!(
            ServerConfig::default().validate().is_err(),
            "the default wildcard listener with a blank token must fail closed"
        );

        for listen in ["0.0.0.0:19090", "[::]:19090", "example.com:19090"] {
            let config = parse_server(&format!("listen_address = {listen:?}\nauth_token = \"\"\n"));
            let error = config
                .validate()
                .expect_err("an unauthenticated non-loopback listener must be refused");
            assert!(
                error.to_string().contains("allow_insecure_remote"),
                "{listen}: {error}"
            );
        }
    }

    /// The safe halves of the exposure rule still start: loopback no-auth and
    /// any authenticated listener.
    #[test]
    fn loopback_no_auth_and_authenticated_remote_configurations_start() {
        for listen in [
            "127.0.0.1:19090",
            "127.8.9.10:19090",
            "[::1]:19090",
            "localhost:19090",
        ] {
            let config = parse_server(&format!("listen_address = {listen:?}\nauth_token = \"\"\n"));
            config
                .validate()
                .unwrap_or_else(|error| panic!("{listen}: {error}"));
        }
        for listen in ["0.0.0.0:19090", "[::]:19090", "example.com:19090"] {
            let config = parse_server(&format!(
                "listen_address = {listen:?}\nauth_token = \"secret\"\n"
            ));
            config
                .validate()
                .unwrap_or_else(|error| panic!("{listen}: {error}"));
        }
    }

    #[test]
    fn an_explicit_unsafe_remote_opt_in_accepts_a_blank_token() {
        let config = parse_server(
            "listen_address = \"0.0.0.0:19090\"\n\
             auth_token = \"\"\n\
             allow_insecure_remote = true\n",
        );
        config
            .validate()
            .expect("the documented opt-in makes the listener startable");
    }

    #[test]
    fn ws_allowed_origins_use_the_browser_origin_rule() {
        let config = parse_server(
            "listen_address = \"127.0.0.1:19090\"\n\
             auth_token = \"\"\n\
             allowed_origins = [\"http://localhost:13000\", \"null\"]\n",
        );
        config
            .validate()
            .expect("scheme-qualified origins are valid");

        let config = parse_server(
            "listen_address = \"127.0.0.1:19090\"\n\
             auth_token = \"\"\n\
             allowed_origins = [\"localhost:13000\"]\n",
        );
        let error = config
            .validate()
            .expect_err("an Origin allowance without a scheme must be refused");
        assert!(error.to_string().contains("allowed_origins"), "{error}");
    }

    /// Explicit paths are the operator's declaration (#3179 SC-01): the
    /// environment projection must not rewrite them.
    #[test]
    fn explicit_image_and_db_paths_are_not_rewritten() {
        let mut config = ServerConfig {
            db_path: "/srv/nession/server.db".to_string(),
            image_blob_dir: "/srv/nession/blobs".to_string(),
            image_build_dir: "/srv/nession/build".to_string(),
            ..Default::default()
        };
        config.apply_env_overrides_from(|_| None).unwrap();
        assert_eq!(config.db_path, "/srv/nession/server.db");
        assert_eq!(config.image_blob_dir, "/srv/nession/blobs");
        assert_eq!(config.image_build_dir, "/srv/nession/build");
    }

    /// MCP is off unless asked for, and disabling it never demands a token.
    #[test]
    fn mcp_is_disabled_by_default() {
        let config = parse_server("listen_address = \"127.0.0.1:19090\"\nauth_token = \"\"\n");
        assert!(!config.mcp.enabled);
        assert_eq!(config.mcp.path, "/mcp");
        config
            .validate()
            .expect("a disabled MCP section imposes no auth requirement");
    }

    /// Enabling the endpoint with an empty host token must fail closed rather
    /// than inherit the WebSocket's no-auth mode.
    #[test]
    fn mcp_enabled_requires_the_host_token() {
        let mut config = parse_server(
            "listen_address = \"127.0.0.1:19090\"\n\
             auth_token = \"\"\n\
             [mcp]\n\
             enabled = true\n",
        );
        let error = config
            .validate()
            .expect_err("an empty auth_token must refuse to start MCP");
        assert!(error.to_string().contains("auth_token"), "{error}");

        config.auth_token = "secret".to_string();
        config
            .validate()
            .expect("a configured token makes MCP startable");
    }

    /// `#4618` SC-01: `/probe` is reserved for the credential-free reachability
    /// probe. An MCP path that claims it (with or without a trailing slash) is
    /// refused so the probe route can never be shadowed by a configured MCP
    /// endpoint.
    #[test]
    fn mcp_path_must_not_claim_the_reserved_probe_path() {
        for path in ["/probe", "/probe/"] {
            let config = parse_server(&format!(
                "listen_address = \"127.0.0.1:19090\"\n\
                 auth_token = \"secret\"\n\
                 [mcp]\n\
                 enabled = true\n\
                 path = {path:?}\n"
            ));
            let error = config
                .validate()
                .expect_err("a reserved probe path must refuse to start MCP");
            assert!(error.to_string().contains("reserved"), "{path}: {error}");
        }

        let config = parse_server(
            "listen_address = \"127.0.0.1:19090\"\n\
             auth_token = \"secret\"\n\
             [mcp]\n\
             enabled = true\n\
             path = \"/mcp\"\n",
        );
        config
            .validate()
            .expect("an ordinary MCP path stays startable");
    }

    /// The section's names are the documented ones.
    #[test]
    fn mcp_section_parses_from_toml() {
        let config: ServerConfig = toml::from_str(
            "listen_address = \"127.0.0.1:1\"\n\
             tls_cert_path = \"\"\n\
             tls_key_path = \"\"\n\
             auth_token = \"t\"\n\
             [mcp]\n\
             enabled = true\n\
             tool_timeout_secs = 30\n",
        )
        .expect("parse");
        assert!(config.mcp.enabled);
        assert_eq!(config.mcp.path, "/mcp");
        assert_eq!(config.mcp.tool_timeout_secs, 30);
    }

    #[test]
    fn test_server_config_serde() {
        let config = ServerConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: ServerConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.listen_address, "0.0.0.0:19090");
        assert_eq!(deserialized.heartbeat_interval_secs, 10);
    }

    #[test]
    fn test_server_config_custom_values() {
        let config = ServerConfig {
            listen_address: "127.0.0.1:9090".to_string(),
            tls_cert_path: "/path/to/cert".to_string(),
            tls_key_path: "/path/to/key".to_string(),
            auth_token: "secret".to_string(),
            heartbeat_interval_secs: 20,
            heartbeat_timeout_secs: 60,
            db_path: "/tmp/test.db".to_string(),
            ..Default::default()
        };
        assert_eq!(config.listen_address, "127.0.0.1:9090");
        assert_eq!(config.heartbeat_interval_secs, 20);
    }

    #[test]
    fn test_default_functions() {
        assert_eq!(default_heartbeat_interval(), 10);
        assert_eq!(default_heartbeat_timeout(), 30);
        assert!(!default_db_path().is_empty());
    }

    /// The local source adapter is opt-in and must name an absolute root
    /// (#3795); an empty value disables it rather than authorizing `/`.
    #[test]
    fn image_source_root_is_empty_by_default_and_must_be_absolute() {
        let default = ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            ..Default::default()
        };
        assert!(default.image_source_root.is_empty());
        default
            .validate()
            .expect("the default disables the adapter");

        let mut config = ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            image_source_root: "relative/sources".to_string(),
            ..Default::default()
        };
        let error = config
            .validate()
            .expect_err("a relative root is not a Server-authorized root");
        assert!(error.to_string().contains("image_source_root"), "{error}");

        config.image_source_root = "/srv/nession/sources".to_string();
        config.validate().expect("an absolute root is accepted");
    }

    #[test]
    fn test_server_config_parsing() {
        let toml_str = r#"
            listen_address = "0.0.0.0:8443"
            tls_cert_path = "/path/to/cert.pem"
            tls_key_path = "/path/to/key.pem"
            auth_token = "secret_token_123"
            heartbeat_timeout_secs = 30
            db_path = "./nession-server.db"
        "#;

        let config: ServerConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.listen_address, "0.0.0.0:8443");
        assert_eq!(config.heartbeat_timeout_secs, 30);
        assert_eq!(config.db_path, "./nession-server.db");
    }

    /// The protected compatibility toggle (#4250) defaults to keeping the bounded
    /// compatibility window open, and an operator can explicitly disable it (the
    /// staged removal) or re-enable it (the fail-closed rollback). A config file
    /// written before the toggle existed still defaults rather than failing.
    #[test]
    fn legacy_blob_route_defaults_true_and_parses_operator_override() {
        assert!(default_legacy_blob_route());
        assert!(ServerConfig::default().legacy_blob_route);

        let absent: ServerConfig = toml::from_str(
            r#"
            listen_address = "127.0.0.1:0"
            tls_cert_path = ""
            tls_key_path = ""
            auth_token = "secret"
        "#,
        )
        .unwrap();
        assert!(
            absent.legacy_blob_route,
            "an older config keeps the window open"
        );

        let removed: ServerConfig = toml::from_str(
            r#"
            listen_address = "127.0.0.1:0"
            tls_cert_path = ""
            tls_key_path = ""
            auth_token = "secret"
            legacy_blob_route = false
        "#,
        )
        .unwrap();
        assert!(
            !removed.legacy_blob_route,
            "the operator can stage the removal"
        );

        let rollback: ServerConfig = toml::from_str(
            r#"
            listen_address = "127.0.0.1:0"
            tls_cert_path = ""
            tls_key_path = ""
            auth_token = "secret"
            legacy_blob_route = true
        "#,
        )
        .unwrap();
        assert!(rollback.legacy_blob_route, "the operator can roll back");
    }

    #[test]
    fn test_server_config_defaults() {
        let toml_str = r#"
            listen_address = "0.0.0.0:8443"
            tls_cert_path = "/path/to/cert.pem"
            tls_key_path = "/path/to/key.pem"
            auth_token = "secret_token_123"
        "#;

        let config: ServerConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.heartbeat_timeout_secs, 30); // default
        assert_eq!(
            config.db_path,
            crate::paths::server_db_path()
                .expect("home dir required for test")
                .to_string_lossy()
                .into_owned()
        ); // default

        // A config file written before the query lane existed still describes a
        // connection that runs one (#961-C): the field has to default, not fail.
        assert_eq!(
            config.query_concurrency_per_connection,
            DEFAULT_QUERY_CONCURRENCY_PER_CONNECTION
        );

        // #3180: a config written before scheduled image GC existed must get a
        // bounded sweep, never "disabled" or "unbounded".
        assert_eq!(config.image_gc_interval_secs, 6 * 60 * 60);
        assert_eq!(config.image_gc_max_candidates, 64);
        config
            .validate()
            .expect("the default scheduled image GC bounds are valid");
    }

    /// #3180: the GC schedule is either disabled or within the documented
    /// bounded range, and the candidate bound is never zero.
    #[test]
    fn scheduled_image_gc_bounds_are_validated() {
        for (interval, candidates) in [(0_u64, 1_usize), (60, 1), (604800, 1024)] {
            let config = ServerConfig {
                listen_address: "127.0.0.1:0".to_string(),
                image_gc_interval_secs: interval,
                image_gc_max_candidates: candidates,
                ..Default::default()
            };
            config.validate().expect("a documented GC bound is valid");
        }
        for (interval, candidates) in [
            (1_u64, 64_usize),
            (59, 64),
            (604801, 64),
            (3600, 0),
            (3600, 1025),
        ] {
            let config = ServerConfig {
                listen_address: "127.0.0.1:0".to_string(),
                image_gc_interval_secs: interval,
                image_gc_max_candidates: candidates,
                ..Default::default()
            };
            assert!(
                config.validate().is_err(),
                "interval {interval} / candidates {candidates} must be refused"
            );
        }
    }

    #[test]
    fn terminal_sizing_defaults_and_toml_round_trip() {
        assert_eq!(DEFAULT_TERMINAL_COLS, 96);
        let default = ServerConfig::default();
        assert_eq!(default.terminal_cols, DEFAULT_TERMINAL_COLS);
        assert_eq!(
            default.terminal_web_font_size,
            DEFAULT_TERMINAL_WEB_FONT_SIZE
        );

        // A config written before #2487 has neither field; both must default.
        let config: ServerConfig = toml::from_str(
            r#"
            listen_address = "0.0.0.0:8443"
            tls_cert_path = "/path/to/cert.pem"
            tls_key_path = "/path/to/key.pem"
            auth_token = "secret"
            "#,
        )
        .unwrap();
        assert_eq!(config.terminal_cols, DEFAULT_TERMINAL_COLS);
        assert_eq!(
            config.terminal_web_font_size,
            DEFAULT_TERMINAL_WEB_FONT_SIZE
        );

        let explicit: ServerConfig = toml::from_str(
            r#"
            listen_address = "0.0.0.0:8443"
            tls_cert_path = ""
            tls_key_path = ""
            auth_token = ""
            terminal_cols = 96
            terminal_web_font_size = 13.5
            "#,
        )
        .unwrap();
        assert_eq!(explicit.terminal_cols, 96);
        assert_eq!(explicit.terminal_web_font_size, 13.5);
    }

    #[test]
    fn terminal_cols_parser_rejects_out_of_range_and_non_numeric() {
        assert_eq!(parse_terminal_cols("88").unwrap(), 88);
        assert_eq!(parse_terminal_cols("20").unwrap(), 20);
        assert_eq!(parse_terminal_cols("400").unwrap(), 400);
        for raw in ["", "0", "19", "401", "88.5", "-1", "eighty", " 88"] {
            assert!(parse_terminal_cols(raw).is_err(), "{raw:?} must be refused");
        }
    }

    #[test]
    fn terminal_font_parser_rejects_units_and_out_of_range() {
        assert_eq!(parse_terminal_web_font_size("14").unwrap(), 14.0);
        assert_eq!(parse_terminal_web_font_size("6.5").unwrap(), 6.5);
        assert_eq!(parse_terminal_web_font_size("32").unwrap(), 32.0);
        for raw in ["", "0", "5.9", "32.1", "14px", "NaN", "inf"] {
            assert!(
                parse_terminal_web_font_size(raw).is_err(),
                "{raw:?} must be refused"
            );
        }
    }

    #[test]
    fn env_overrides_win_over_the_file_and_fail_fast() {
        let mut config = ServerConfig {
            terminal_cols: 80,
            terminal_web_font_size: 13.0,
            ..Default::default()
        };
        config
            .apply_env_overrides_from(|name| match name {
                TERMINAL_COLS_ENV => Some("96".to_string()),
                TERMINAL_WEB_FONT_SIZE_ENV => Some("14.5".to_string()),
                _ => None,
            })
            .unwrap();
        assert_eq!(config.terminal_cols, 96);
        assert_eq!(config.terminal_web_font_size, 14.5);

        let mut invalid = ServerConfig::default();
        assert!(invalid
            .apply_env_overrides_from(|name| (name == TERMINAL_COLS_ENV).then(|| "80x".to_string()))
            .is_err());
        assert!(invalid
            .apply_env_overrides_from(|name| {
                (name == TERMINAL_WEB_FONT_SIZE_ENV).then(|| "huge".to_string())
            })
            .is_err());
    }

    #[test]
    fn validate_rejects_values_that_bypass_the_parsers() {
        let below = ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            terminal_cols: MIN_TERMINAL_COLS - 1,
            ..Default::default()
        };
        assert!(below.validate().is_err());

        let above = ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            terminal_cols: MAX_TERMINAL_COLS + 1,
            ..Default::default()
        };
        assert!(above.validate().is_err());

        let not_a_number = ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            terminal_web_font_size: f64::NAN,
            ..Default::default()
        };
        assert!(not_a_number.validate().is_err());

        let too_large = ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            terminal_web_font_size: MAX_TERMINAL_WEB_FONT_SIZE + 1.0,
            ..Default::default()
        };
        assert!(too_large.validate().is_err());
    }

    #[test]
    fn server_config_offline_agent_ttl_defaults_none_and_deserializes() {
        assert_eq!(ServerConfig::default().offline_agent_ttl_secs, None);
        let toml_str = r#"
listen_address = "127.0.0.1:18080"
tls_cert_path = ""
tls_key_path = ""
auth_token = "tok"
offline_agent_ttl_secs = 86400
"#;
        let config: ServerConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.offline_agent_ttl_secs, Some(86400));
    }

    #[test]
    fn server_config_sandbox_policies_path_env_and_validation() {
        assert_eq!(ServerConfig::default().sandbox_policies_path, None);

        let toml_str = r#"
listen_address = "127.0.0.1:18080"
tls_cert_path = ""
tls_key_path = ""
auth_token = "tok"
sandbox_policies_path = "/etc/nession/sandbox_policies.toml"
"#;
        let mut config: ServerConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(
            config.sandbox_policies_path.as_deref(),
            Some("/etc/nession/sandbox_policies.toml")
        );
        config.validate().unwrap();

        config
            .apply_env_overrides_from(|name| {
                (name == SANDBOX_POLICIES_PATH_ENV)
                    .then(|| "  /etc/nession/sandbox_policies.json  ".to_string())
            })
            .unwrap();
        assert_eq!(
            config.sandbox_policies_path.as_deref(),
            Some("/etc/nession/sandbox_policies.json")
        );
        config.validate().unwrap();

        config
            .apply_env_overrides_from(|name| (name == SANDBOX_POLICIES_PATH_ENV).then(String::new))
            .unwrap();
        assert_eq!(config.sandbox_policies_path, None);

        for invalid in [
            "",
            "   ",
            "relative/sandbox_policies.toml",
            "/etc/nession/sandbox_policies.yaml",
            "/etc/nession/sandbox_policies",
            "/etc/nession/bad\nname.toml",
        ] {
            let bad = ServerConfig {
                listen_address: "127.0.0.1:0".to_string(),
                sandbox_policies_path: Some(invalid.to_string()),
                ..Default::default()
            };
            assert!(
                bad.validate().is_err(),
                "expected sandbox_policies_path={invalid:?} to be rejected"
            );
        }
    }

    #[test]
    fn image_pull_defaults_empty_and_fails_closed() {
        let config = parse_server("listen_address = \"127.0.0.1:0\"\nauth_token = \"\"\n");
        assert!(config.image_pull.origins.is_empty());
        assert!(config.image_pull.redirect_hosts.is_empty());
        config.validate().expect("empty image_pull is valid");
        let summary = config.image_pull.redacted_summary_with(|_| None);
        assert!(!summary.enabled);
        assert!(summary.origins.is_empty());
        assert!(summary.redirect_hosts.is_empty());
        assert!(!summary.proxy_configured);
        assert!(!summary.https_proxy_configured);
        assert!(!summary.no_proxy_configured);
    }

    #[test]
    fn image_pull_toml_and_env_precedence_are_deterministic() {
        let base = parse_server(
            "listen_address = \"127.0.0.1:0\"\n\
             auth_token = \"tok\"\n\
             [image_pull]\n\
             origins = [\"ghcr.io/bestnathan/\", \"http://127.0.0.1:5000/team/\"]\n\
             redirect_hosts = [\"pkg-containers.githubusercontent.com\"]\n",
        );
        base.validate().expect("valid [image_pull]");
        assert_eq!(
            base.image_pull.origins,
            vec![
                "ghcr.io/bestnathan/".to_string(),
                "http://127.0.0.1:5000/team/".to_string()
            ]
        );
        assert_eq!(
            base.image_pull.redirect_hosts,
            vec!["pkg-containers.githubusercontent.com".to_string()]
        );

        // Unset env preserves TOML.
        let mut toml_only = base.clone();
        toml_only.apply_env_overrides_from(|_| None).unwrap();
        assert_eq!(toml_only.image_pull, base.image_pull);

        // Partial env override replaces only the specified key.
        let mut partial = base.clone();
        partial
            .apply_env_overrides_from(|name| {
                (name == IMAGE_PULL_ORIGINS_ENV)
                    .then(|| " ghcr.io/other/ , , https://reg.example.com/team/ ".to_string())
            })
            .unwrap();
        assert_eq!(
            partial.image_pull.origins,
            vec![
                "ghcr.io/other/".to_string(),
                "https://reg.example.com/team/".to_string()
            ]
        );
        assert_eq!(
            partial.image_pull.redirect_hosts,
            vec!["pkg-containers.githubusercontent.com".to_string()]
        );

        // Explicit empty env clears TOML value (fail-closed override).
        let mut cleared = base;
        cleared
            .apply_env_overrides_from(|name| match name {
                IMAGE_PULL_ORIGINS_ENV => Some("   ".to_string()),
                IMAGE_PULL_REDIRECT_HOSTS_ENV => Some(String::new()),
                _ => None,
            })
            .unwrap();
        assert!(cleared.image_pull.origins.is_empty());
        assert!(cleared.image_pull.redirect_hosts.is_empty());
        assert!(!cleared.image_pull.redacted_summary_with(|_| None).enabled);

        // Env-only overrides empty TOML.
        let mut env_only = ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            ..Default::default()
        };
        env_only
            .apply_env_overrides_from(|name| match name {
                IMAGE_PULL_ORIGINS_ENV => Some("ghcr.io/bestnathan/nession-toolchain".to_string()),
                IMAGE_PULL_REDIRECT_HOSTS_ENV => {
                    Some("pkg-containers.githubusercontent.com, cdn.example.com:443".to_string())
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(
            env_only.image_pull.origins,
            vec!["ghcr.io/bestnathan/nession-toolchain".to_string()]
        );
        assert_eq!(
            env_only.image_pull.redirect_hosts,
            vec![
                "pkg-containers.githubusercontent.com".to_string(),
                "cdn.example.com:443".to_string()
            ]
        );
    }

    #[test]
    fn image_pull_validation_rejects_userinfo_and_malformed_entries_without_leaking_secrets() {
        let with_userinfo = ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            image_pull: ImagePullConfig {
                origins: vec!["https://alice:supersecret@ghcr.io/bestnathan/".to_string()],
                redirect_hosts: Vec::new(),
            },
            ..Default::default()
        };
        let err = with_userinfo
            .validate()
            .expect_err("userinfo in origins must be refused");
        assert!(!err.to_string().contains("alice"));
        assert!(!err.to_string().contains("supersecret"));

        for bad_origin in [
            "",
            "   ",
            "ftp://ghcr.io/org/",
            "https://ghcr.io/org/?token=secret",
            "https://ghcr.io/org/#frag",
            "https:///org/",
            "ghcr.io/org\nline",
        ] {
            let cfg = ServerConfig {
                listen_address: "127.0.0.1:0".to_string(),
                image_pull: ImagePullConfig {
                    origins: vec![bad_origin.to_string()],
                    redirect_hosts: Vec::new(),
                },
                ..Default::default()
            };
            assert!(
                cfg.validate().is_err(),
                "expected origin {bad_origin:?} to be rejected"
            );
        }

        for bad_redirect in [
            "",
            "https://pkg-containers.githubusercontent.com",
            "*.githubusercontent.com",
            "cdn.example.com/path",
            "user:topsecret@cdn.example.com",
            "cdn.example.com?a=1",
            "cdn.example.com#x",
            "cdn example.com",
        ] {
            let cfg = ServerConfig {
                listen_address: "127.0.0.1:0".to_string(),
                image_pull: ImagePullConfig {
                    origins: Vec::new(),
                    redirect_hosts: vec![bad_redirect.to_string()],
                },
                ..Default::default()
            };
            let err = cfg.validate().expect_err(&format!(
                "expected redirect {bad_redirect:?} to be rejected"
            ));
            assert!(!err.to_string().contains("topsecret"));
        }

        // Unknown fields in [image_pull] must be refused.
        let unknown: Result<ServerConfig, _> = toml::from_str(
            "listen_address = \"127.0.0.1:0\"\n\
             tls_cert_path = \"\"\n\
             tls_key_path = \"\"\n\
             auth_token = \"\"\n\
             [image_pull]\n\
             token = \"should-fail\"\n",
        );
        assert!(unknown.is_err());
    }

    #[test]
    fn image_pull_redacted_summary_strips_credentials_and_proxy_values() {
        assert_eq!(
            ImagePullConfig::redact_origin_entry("https://u:p@ghcr.io/org/repo?x=1"),
            Some("ghcr.io/org/repo".to_string())
        );
        assert_eq!(
            ImagePullConfig::redact_origin_entry("http://u:p@127.0.0.1:5000/team/#f"),
            Some("http://127.0.0.1:5000/team/".to_string())
        );
        assert_eq!(
            ImagePullConfig::redact_origin_entry("ghcr.io/bestnathan/"),
            Some("ghcr.io/bestnathan/".to_string())
        );

        let cfg = ImagePullConfig {
            origins: vec!["https://u:p@ghcr.io/org/repo?x=1".to_string()],
            redirect_hosts: vec!["pkg-containers.githubusercontent.com".to_string()],
        };
        let summary = cfg.redacted_summary_with(|name| match name {
            "HTTPS_PROXY" => Some("http://alice:supersecret@10.0.0.1:7895".to_string()),
            "NO_PROXY" => Some("localhost,.svc".to_string()),
            _ => None,
        });
        assert!(summary.enabled);
        assert_eq!(summary.origins, vec!["ghcr.io/org/repo".to_string()]);
        assert_eq!(
            summary.redirect_hosts,
            vec!["pkg-containers.githubusercontent.com".to_string()]
        );
        assert!(summary.proxy_configured);
        assert!(summary.https_proxy_configured);
        assert!(summary.no_proxy_configured);

        let serialized = serde_json::to_string(&summary).unwrap();
        for forbidden in ["alice", "supersecret", "10.0.0.1", "7895", "u:p", "x=1"] {
            assert!(
                !serialized.contains(forbidden),
                "redacted summary leaked {forbidden:?}: {serialized}"
            );
        }
    }
}
