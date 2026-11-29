---
name: nession
description: How to deploy Nession - supported topologies (single Agent, Server+Agent, standalone MCP host), configuration files and environment variables, real Docker Compose services and ports, TLS and authentication prerequisites, Kubernetes/GitOps scope, and the read-only container constraints.
---

# Deployment

Read this to put Nession on a host or cluster and make it reachable. Read `configuration.md` for
key-by-key config semantics and `upgrade.md` to change the version of something already deployed.

Everything below is shipped and present in the repository, except Kubernetes/GitOps desired state, which is
not on the source branch (see that section). Nession's 1.x generation is still "In development; target, not
a released product claim", so a deployed build's advertised Tools and CLI command tree remain authoritative.

## Topologies

| Topology | What runs | Evidence |
|---|---|---|
| **Single Agent, no Server** | one `nession-agent` with `server_url` empty | Compose `agent` sets `AGENT_SERVER_URL: ""` |
| **Server + Agent(s)** | `nession-server` plus Agents reporting to it | Compose `server` + `agent-remote` with `AGENT_SERVER_URL: "ws://server:18080"` |
| **Standalone MCP host** | `nession-mcp` only, pointing at a remote Server | `deploy/docker-compose.mcp.yml`, `Dockerfile.mcp.prebuilt` |
| **Embedded MCP** | `/mcp` mounted on an existing Server or Agent listener | `deploy/render-mcp-config.sh`, `deploy/nginx.conf.template` |

An Agent with no Server keeps its local Tools working; the Server-owned discovery Tool stays listed and
returns a structured "standalone Agent has no Server backend" error — the supported Server-offline path.

## Configuration files

Native defaults, all under `$NESSION_HOME` (default `~/.nession`):

```text
agent-config.toml    # `nession agent start --config` default
server-config.toml   # `nession server start --config` default
client-config.toml   # CLI connection profiles (installation-owned, never archived)
```

Process state (PID files, readiness markers) is deliberately **not** under `NESSION_HOME`: it lives in the
OS runtime directory, overridable only by an absolute `NESSION_RUNTIME_DIR`. Linux non-root without a valid
`XDG_RUNTIME_DIR` is an error, never a `/tmp` fallback. Generate and edit configs with the CLI, so
validation is the real parser's:

```bash
nession config server init
nession config agent init
nession config agent show
nession config agent set server_url ws://127.0.0.1:19090
nession config server set listen_address 0.0.0.0:19090
nession config server set auth_token <token>
```

A fresh `config server init` is a **local no-auth** file: loopback `127.0.0.1:8080`, empty `auth_token` —
safe only on that machine. Accepting clients from other machines is an explicit opt-in: set a credential
and a reachable listener together. `init --force` rewrites that same safe default and never restores an
all-interface listener with a blank token. Written files are private (`0600`); `show` masks the tokens. The
standalone `nession-server` binary takes an optional positional config path (default `./config.toml`) and
falls back to `127.0.0.1:8080` with no auth when it is absent.

## Environment variables

| Variable | Consumed by | Effect |
|---|---|---|
| `NESSION_SERVER_URL` | CLI | remote Server target (`ws://`/`wss://`) |
| `NESSION_AUTH_TOKEN` | CLI | remote credential for `agents`/`sessions` |
| `NESSION_PROFILE` | CLI | select a stored connection profile |
| `NENSION_SERVER_URL`, `NENSION_AUTH_TOKEN` | CLI | legacy aliases; canonical `NESSION_*` wins |
| `NESSION_HOME` | Server, Agent, CLI | durable data root |
| `NESSION_RUNTIME_DIR` | CLI/daemons | absolute override for PID/readiness state |
| `NESSION_VERSION` | CLI | select an archived release for one command |
| `GITHUB_TOKEN` | installer | avoid GitHub API rate limits |

Remote commands resolve exactly one target/credential pair, in this order: `--server-url`, `--profile`,
`NESSION_SERVER_URL`, the legacy `NENSION_SERVER_URL` alias, `NESSION_PROFILE`, the persisted current
profile, a one-time Agent endpoint bootstrap, then `ws://127.0.0.1:8080` with an empty token.
`--server-url` and `--profile` together are rejected as ambiguous. Daemon lifecycle commands
(`agent start`/`restart`) never run profile resolution, and commands that do not consume a flag **reject**
it rather than ignoring it.

## Ports

Defaults the shipped artifacts actually use; Rust listener ports and external service ports are
configuration, not fixed constants. Images `EXPOSE`: Server `10080 18080`, Agent `10080 19090`, MCP `9090`, UI `80`.

```text
127.0.0.1:8080   Server with no config file; CLI default remote target
0.0.0.0:8080     Agent default listen_address (P2P + embedded MCP)
:19090           Agent WebSocket; Server listener in the Compose samples
:18080           in-container Server listener (SERVER_LISTEN); published host port for `server`
:13000           Vite dev server; published host port for the standalone `agent` service
:4173            Vite preview origin
:10080           nginx in the Server/Agent images (Web UI, /health, /ws, /api, /mcp, /probe)
:9090            standalone MCP listener
```

## Docker Compose

`deploy/docker-compose.yml` wires Server + Agent + UI for local runs; services are gated by profiles:

```bash
docker compose --profile agent up     # Agent + WebUI, standalone, no Server
docker compose --profile server up    # Server + WebUI
docker compose --profile full up      # server + agent + an Agent reporting to it

docker build -f Dockerfile.server -t nession-server .   # build the images from source
docker build -f Dockerfile.agent  -t nession-agent .
```

Services: `agent` (host `${AGENT_HTTP_PORT:-13000}` → container `10080`), `server` (host
`${SERVER_HTTP_PORT:-18080}` → `10080`), `agent-remote` (joins `server` via `ws://server:18080`, waiting on
`service_healthy`). Volumes `agent-data`, `server-data`, `agent-remote-data` each mount `/data` with
`NESSION_HOME=/data`. Published images follow
`ghcr.io/<owner>/nession:{server,agent,mcp}-<version>` and `…:ui-<web-version>`.

Variables the image entrypoints project into TOML:

- **Server:** `SERVER_LISTEN`, `SERVER_AUTH_TOKEN`, `SERVER_ALLOWED_ORIGINS`, `SERVER_ALLOW_INSECURE_REMOTE`, `SERVER_HEARTBEAT_INTERVAL`, `SERVER_HEARTBEAT_TIMEOUT`, `TLS_CERT_PATH`, `TLS_KEY_PATH`, `LISTEN_PORT`, `SERVER_BACKEND`, `NESSION_HOME`, `NESSION_TERMINAL_COLS`, `NESSION_TERMINAL_WEB_FONT_SIZE`, `NESSION_MCP_ENABLED`.
- **Agent:** `AGENT_ID`, `AGENT_LISTEN`, `AGENT_SERVER_URL`, `AGENT_AUTH_TOKEN` (outbound), `AGENT_TOKEN` (inbound, optional override), `AGENT_CONNECT_URL`, `AGENT_ADVERTISE_URLS`, `AGENT_TMUX_SOCKET`, `AGENT_EROFS_STORAGE_DIR`, `AGENT_TERMINAL_COLS`, `AGENT_SANDBOX_ENABLED`, `AGENT_SANDBOX_BUBBLEWRAP_PATH`, `AGENT_SANDBOX_CGROUP_ROOT`, `AGENT_SANDBOX_STATE_DIR`, `LISTEN_PORT`, `SERVER_BACKEND`, `NESSION_HOME`, `NESSION_MCP_ENABLED`.

Entrypoints render the file then exec the binary; the canonical Rust readers validate, so an out-of-range
value fails the process at startup rather than being regex-screened in shell. `NESSION_MCP_ENABLED` accepts
only literal `true`/`false`. `SERVER_AUTH_TOKEN` empty with MCP enabled is an intentional fail-closed
startup; `AGENT_TOKEN` empty is not — the Agent provisions a durable inbound token on `/data` first.
Compose ships **no** published default bearer token, and `SERVER_DB_PATH` is not a supported override (the
Server resolves `db_path` from `NESSION_HOME`).

## Standalone MCP host

```bash
NESSION_MCP_IMAGE=ghcr.io/<owner>/nession:mcp-<version> \
NESSION_MCP_CONFIG_FILE=$PWD/mcp.toml \
  docker compose -f deploy/docker-compose.mcp.yml --profile mcp up -d
```

This service is intentionally **not** part of `deploy/docker-compose.yml`: it has its own lifecycle, and `docker compose up` never installs it with Server/Agent. It publishes `${MCP_HTTP_PORT:-9090}:9090`.

`nession-mcp` reads its config from `--config <path>`, else `NESSION_MCP_CONFIG`, else `mcp.toml` in the
working directory. Start from `deploy/mcp.example.toml`: `[mcp] listen_address`, `[mcp] auth_token` and
`[backend.server]` `endpoint` + `auth_token` are required, and the example leaves credentials empty so an
unedited document fails closed before serving. `[backend.agent]` is optional and only narrows the Agent
target; there is no implicit fallback between direct and routed mode. Credentials may instead come from
`NESSION_MCP_INBOUND_TOKEN`, `NESSION_MCP_BACKEND_SERVER_TOKEN` or `NESSION_MCP_BACKEND_AGENT_TOKEN` — then
omit the `auth_token` keys entirely. Setting a literal token *and* its env var is an error; TOML is never
interpolated, so never embed `${PLACEHOLDER}` strings. The image ships no config, credential or default token.

Inside a container bind `0.0.0.0:9090`. An unspecified bind disables the Host allowlist, so a public
ingress **must** state `[mcp] allowed_hosts` explicitly. Keep `allowed_origins` empty unless a browser
client must be named by exact scheme/host/port; MCP clients send no `Origin`. `allow_query_token`
(default false, standalone-only) permits `?token=…` for headerless clients — that leaks through ingress
logs, history and copied links, so use HTTPS and configure every proxy to redact query strings. Prefer a
TLS-terminating proxy, or set `[mcp] tls_cert_path`/`tls_key_path` (both, readable by uid `10001`). The
image healthcheck only asks the listener for an HTTP response, so a `401` counts: it proves the process is
alive, not that a backend is reachable — a Server outage surfaces as `tools/call` errors.

## Authentication and TLS prerequisites

- Every MCP request must carry `Authorization: Bearer <token>` unless standalone `allow_query_token` was
  explicitly opted into. Authentication is fail-closed: MCP enabled with an empty token refuses to start.
- The inbound MCP token, the Server token and the Agent token are **separate secrets**. The Server's MCP
  endpoint refuses an Agent Token and the Agent's refuses a Server Token; the inbound token is never forwarded.
- Browser clients present an `Origin`; the Server refuses a WebSocket upgrade until that page's exact
  origin is in `allowed_origins`. The generated local Server profile already lists the Vite dev (`:13000`)
  and preview (`:4173`) origins. CLI and Agent clients send no `Origin` and need no entry.
- `allow_insecure_remote` is deliberately unsafe: a non-loopback listener with no credential. Public
  exposure needs TLS or a trusted TLS-terminating proxy. With both `TLS_CERT_PATH` and `TLS_KEY_PATH` set,
  the Server entrypoint adds an HTTP→HTTPS redirect and a `443 ssl` block (TLSv1.2/1.3). The nginx template
  keeps `/mcp` out of the SPA fallback and forwards `Authorization`, `MCP-Protocol-Version`,
  `Mcp-Session-Id` and `Origin` with SSE buffering disabled. It also keeps the reserved browser probe
  `GET`/`OPTIONS /probe` out of the SPA fallback and forwards the `Origin` and `Access-Control-Request-*`
  preflight headers to the Rust probe owner, which alone owns the `204`/marker/CORS response; the generated
  `443 ssl` block carries the same location.
- CLI `--auth-token` is visible in shell history and process listings; prefer
  `nession profile credential set <name> --stdin` (prompt or stdin, never argv) or `NESSION_AUTH_TOKEN`.

## Container constraints: state, tmux, read-only

The Agent requires a `tmux` binary on its host; the Agent images install a pinned tmux. Its socket defaults
to a writable path under `/tmp/nession-<uid>/` — do **not** point `AGENT_TMUX_SOCKET` at a PVC mount, since
binding a unix socket on NFS is not reliable. `AGENT_EROFS_STORAGE_DIR` must be absolute and name a durable
mount; the Agent fails closed on an explicitly declared but ephemeral cache root. An OCI `VOLUME` is not a
PVC: without an explicit durable volume, `/data` disappears with the container.

The standalone MCP image runs as uid/gid `10001` (home `/nonexistent`, shell `nologin`), ships only the
architecture-matched `nession-mcp` binary plus CA certificates and a `curl` probe — no Server/Agent binary,
nginx, Web bundle, tmux, EROFS helper, Sandbox launcher or Node/Claude toolchain — and fails the build on a
missing or wrong-architecture binary. Its Compose sample enforces `read_only: true`, a read-only bind for
the config at `/etc/nession/mcp.toml`, `cap_drop: [ALL]` and `security_opt: no-new-privileges:true`.
Server/Agent images are the opposite shape: writable durable `/data` plus an nginx layer, and the Agent also
needs FUSE/EROFS helpers and bubblewrap for sandboxed Sessions (`AGENT_SANDBOX_ENABLED=false` refuses every
explicit policy request but leaves native Sessions unaffected).

## Kubernetes and GitOps

The source branch carries application code only. The Kustomize base, per-environment overlays and the ArgoCD
app-of-apps live on the **`gitops` orphan branch**, and desired state there is written only by Nession's own
release automation — not by an operator applying manifests from `main`.
`docs/deployment-optimization-summary.md` is an explicitly historical record whose commands "will not work";
do not follow it. What is verifiable here: the deployment nginx listener serves the UI and `/health` on
container port `10080`, proxying `/ws` to the configured Rust listener, and CI promotes versioned image tags
through the GitOps workflow. Changing a managed production deployment is a maintainer operation outside this
bundle's scope — report the boundary rather than apply manifests you cannot verify.

## Verifying a deployment

```bash
nession agent status && nession server status
nession agents list && nession sessions list
nession profile test
curl -f http://127.0.0.1:18080/health        # Server image: published port -> nginx :10080
```

For MCP, initialize over `POST /mcp`, call `tools/list`, and confirm an unauthorized call returns `401`. No Server/Agent image ships the `nession` CLI, so run the CLI checks above from a host with a native install; a registered Agent is proven by it appearing in `nession agents list`.

## Provenance and version scope

Verified against Nession `v1.1.0` (workspace version `1.1.0`, latest published GitHub release `v1.1.0`), read from:

- `README.md` — quick start, config defaults, ports, Docker/Kubernetes sections
- `deploy/docker-compose.yml`, `deploy/docker-compose.mcp.yml`, `deploy/mcp.example.toml` — services, profiles, ports, volumes, security options, required MCP keys
- `deploy/entrypoint-agent.sh`, `deploy/entrypoint-server.sh`, `deploy/render-server-config.sh`, `deploy/render-mcp-config.sh`, `deploy/nginx.conf.template` — deployment-variable → TOML projection, fail-closed checks, routing
- `Dockerfile.server`, `Dockerfile.agent`, `Dockerfile.server.prebuilt`, `Dockerfile.agent.prebuilt`, `Dockerfile.mcp.prebuilt`, `Dockerfile.ui.prebuilt` — EXPOSE, uid, healthchecks, tmux/FUSE/bubblewrap
- `crates/nession-mcp/src/bin/nession-mcp.rs`, `crates/nession-mcp/src/standalone.rs` — config resolution, MCP credential env vars
- `crates/nession-common/src/config.rs`, `crates/nession-common/src/paths.rs`, `crates/nession-agent/src/config.rs`, `crates/nession-server/src/main.rs` — config fields, default paths, no-file listener fallback
- `crates/nession-cli/src/args.rs` — config/profile/daemon flags and rejected-flag rules
- `docs/architecture/runtime-directories.md`, `docs/architecture/agent-erofs-cache.md`, `docs/architecture/mcp.md`, `docs/deployment-optimization-summary.md` (historical notice only), `PRODUCT.md` (1.x status)
