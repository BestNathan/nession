---
name: nession
description: SOP for deploying Nession — supported topologies, configuration and durable storage mounts, standalone MCP host operation, TLS/auth prerequisites, and deployment verification.
---

# Deployment

Read this to deploy Nession on a host or container platform. See
`configuration.md` for key-by-key settings and `upgrade.md` for version
changes.

## Supported topologies

| Topology | Components | Notes |
|---|---|---|
| Single Agent (standalone) | `nession-agent` with empty `server_url` | Local `nession_agent_*` Tools work; `nession_server_*` Tools return `unavailable` |
| Server + Agent(s) | `nession-server` + one or more `nession-agent` nodes | Server coordinates registry, Projects, ENV catalog, and relay |
| Standalone MCP host | `nession-mcp` pointing at a remote Server (and optional direct Agent) | Dedicated container image (`mcp-<version>`), separate lifecycle |
| Embedded MCP | `/mcp` served on an existing Server or Agent listener | Reuses the host daemon's listener and auth token |

## Native daemon setup

Default configuration files live under `$NESSION_HOME` (default `~/.nession`):
`agent-config.toml`, `server-config.toml`, and `client-config.toml`. Ephemeral
PID and readiness files live in the OS runtime directory (overridable via an
absolute `NESSION_RUNTIME_DIR`).

```bash
nession config server init
nession config agent init
nession config server set listen_address 0.0.0.0:19090
nession config server set auth_token <token>
nession config agent set server_url ws://127.0.0.1:19090
```

A freshly initialized Server config listens on `127.0.0.1:8080` with an empty
token (local-only). Accepting remote clients requires configuring both a
reachable `listen_address` and a non-empty `auth_token` (plus `allowed_origins`
for browser clients). Avoid passing `--auth-token` on the command line; prefer
`nession profile credential set <name> --stdin` or `NESSION_AUTH_TOKEN`.

## Common ports

- `127.0.0.1:8080`: default local Server listener and CLI default target.
- `0.0.0.0:8080`: default Agent P2P listener.
- `10080`: in-container nginx port for Server/Agent images (`/health`, `/ws`,
  `/api`, `/mcp`, `/probe`).
- `9090`: default standalone `nession-mcp` listener.

## Container deployments

Published images follow `ghcr.io/<owner>/nession:{server,agent,mcp}-<version>`
and `ghcr.io/<owner>/nession:ui-<web-version>`.

- **Durable volumes**: mount persistent storage at `/data` with
  `NESSION_HOME=/data` for Server and Agent containers. Do not point
  `AGENT_TMUX_SOCKET` at an NFS/PVC mount (keep the tmux socket on local
  writable storage such as `/tmp/nession-<uid>/`). Set
  `AGENT_EROFS_STORAGE_DIR` to an absolute persistent path.
- **Container environment variables**:
  - Server: `SERVER_LISTEN`, `SERVER_AUTH_TOKEN`, `SERVER_ALLOWED_ORIGINS`,
    `SERVER_ALLOW_INSECURE_REMOTE`, `TLS_CERT_PATH`, `TLS_KEY_PATH`,
    `NESSION_HOME`, `NESSION_TERMINAL_COLS`, `NESSION_MCP_ENABLED`.
  - Agent: `AGENT_ID`, `AGENT_LISTEN`, `AGENT_SERVER_URL`,
    `AGENT_AUTH_TOKEN` (outbound), `AGENT_TOKEN` (inbound),
    `AGENT_ADVERTISE_URLS`, `AGENT_TMUX_SOCKET`, `AGENT_EROFS_STORAGE_DIR`,
    `AGENT_SANDBOX_ENABLED`, `NESSION_HOME`, `NESSION_MCP_ENABLED`.
  - `NESSION_MCP_ENABLED` accepts only `true` or `false`. Enabling MCP on a
    Server with an empty `SERVER_AUTH_TOKEN` fails startup closed.

## Standalone MCP host

Run `nession-mcp` with a read-only config mount (for example
`/etc/nession/mcp.toml`) and minimal privileges (`read_only: true`,
`cap_drop: [ALL]`, `no-new-privileges:true`, uid/gid `10001`).

- Configure `[mcp] listen_address = "0.0.0.0:9090"` inside the container and
  set `[mcp] allowed_hosts` explicitly for any public ingress hostname.
- Supply credentials via TOML **or** environment variables
  (`NESSION_MCP_INBOUND_TOKEN`, `NESSION_MCP_BACKEND_SERVER_TOKEN`,
  `NESSION_MCP_BACKEND_AGENT_TOKEN`) — never both simultaneously and never
  `${...}` placeholders in TOML.
- Keep `allowed_origins` empty unless a browser client requires exact origin
  access. Prefer TLS termination at a reverse proxy, or configure both
  `tls_cert_path` and `tls_key_path` readable by uid `10001`.
- An HTTP `401` on the listener proves the process is alive, not that the
  backend Server is reachable.

## Verification

```bash
nession agent status && nession server status
nession agents list && nession sessions list
nession profile test
curl -f http://127.0.0.1:18080/health
```

For MCP endpoints, verify that an unauthorized `POST /mcp` returns `401`, and
that an authenticated `tools/list` returns the expected Tool catalog.
