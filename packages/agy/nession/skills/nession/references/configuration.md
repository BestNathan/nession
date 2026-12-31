---
name: nession
description: SOP for configuring Nession Server, Agent, and standalone MCP hosts — configuration files, CLI commands, key precedence, environment variables, and fail-closed validation.
---

# Configuration

Nession uses three independent configuration documents:

| Document | Default path | Owns |
|---|---|---|
| Agent config | `~/.nession/agent-config.toml` | Node-local execution, tmux, advertised endpoints, Sandbox host settings, embedded MCP |
| Server config | `~/.nession/server-config.toml` | Listener, Server token, persistence, image store, embedded MCP |
| Standalone MCP config | `mcp.toml` (or `$NESSION_MCP_CONFIG` / `--config`) | Inbound MCP endpoint and outbound backend credentials |

## 1. Selection and precedence

- **Explicit `--config <path>`**: must exist and be readable; a missing explicit
  file fails startup closed rather than falling back to defaults. Only an
  implicit default path may be absent (using built-in defaults).
- **Agent precedence**: config file values, then `NESSION_TERMINAL_COLS`, then
  `--server-url`/`--auth-token` flags. Exception: explicit `[erofs] storage_dir`
  in TOML overrides `$NESSION_EROFS_STORAGE_DIR`.
- **Server precedence**: config file values, then `NESSION_TERMINAL_COLS` and
  `NESSION_TERMINAL_WEB_FONT_SIZE`.
- **Standalone MCP precedence**: `--config <path>` > `$NESSION_MCP_CONFIG` >
  `mcp.toml`. Supplying both a TOML credential and its env var is a startup
  error. `nession-mcp` does not interpolate `${...}` placeholders in TOML.
- **Embedded MCP**: ignores `[mcp] listen_address`, `[mcp] auth_token`, and
  MCP TLS fields, reusing the host daemon's listener and token.

## 2. Managing configuration via CLI

```bash
nession config agent init [--config PATH] [--force]
nession config agent show [--config PATH]
nession config agent set KEY VALUE [--config PATH]
nession config server init [--config PATH] [--force]
nession config server show [--config PATH]
nession config server set KEY VALUE [--config PATH]
```

- `init` writes private (`0600`) typed defaults atomically; a fresh Server
  config binds loopback `127.0.0.1:8080` with an empty `auth_token`.
- `show` masks `auth_token` and `agent_token` as `********`.
- `set` validates key name, value type, and full daemon config before writing.
  Use `""` or `none` to clear optional fields and `[]` to clear lists, then
  verify with `show` and restart the daemon (`nession agent restart` /
  `nession server restart`).

## 3. Server config keys

Required keys in a hand-written file: `listen_address`, `tls_cert_path`,
`tls_key_path`, `auth_token`.

| Key | Default | Notes |
|---|---|---|
| `listen_address` | `127.0.0.1:8080` | Built-in default when no file exists |
| `tls_cert_path` / `tls_key_path` | empty | Configure both together for native TLS |
| `auth_token` | empty | Empty permits loopback no-auth only |
| `allowed_origins` | `[]` | Empty refuses all browser `Origin` headers |
| `allow_insecure_remote` | `false` | Explicit opt-in for unauthenticated remote bind |
| `heartbeat_interval_secs` / `heartbeat_timeout_secs` | `10` / `30` | Agent liveness timing |
| `db_path` | `<home>/server/server.db` | `<home>` is `$NESSION_HOME` or `~/.nession` |
| `image_blob_dir` / `image_build_dir` | `<home>/server/images/{blobs,build}` | Server-owned image storage |
| `image_source_root` | empty | Must be absolute when set |
| `image_max_concurrent_builds` | `2` | Range `[1, 8]` |
| `image_build_stage_timeout_secs` | `1800` | `0` or `[30, 86400]` |
| `image_build_log_max_bytes` | `1048576` | Range `[4096, 16777216]` |
| `image_build_retention_secs` | `604800` | Range `[60, 31536000]` |
| `image_gc_interval_secs` / `image_gc_max_candidates` | `21600` / `64` | `0` disables GC sweep |
| `terminal_cols` / `terminal_web_font_size` | `96` / `14.0` | `[20, 400]` / `[6.0, 32.0]` |
| `logging.{level,rotation,retention_days}` | `info` / `daily` / `7` | `retention_days = 0` keeps all logs |

## 4. Agent config keys

Required keys in a hand-written file: `server_url`, `auth_token`.

| Key | Default | Notes |
|---|---|---|
| `agent_id` | empty | Auto-persisted at `~/.nession/agent/identity` when empty; non-empty overrides |
| `display_name` | absent | Optional UI label |
| `server_url` | `ws://localhost:8443` | Empty runs Agent standalone (no Server) |
| `auth_token` | empty | Outbound Server credential |
| `agent_token` | empty | Inbound P2P/MCP token; auto-provisioned to `<config>.token` (`0600`) when empty |
| `listen_address` | `0.0.0.0:8080` | Agent P2P listener |
| `attach_mode` | `control` | `control` or `plain` |
| `advertise_addresses` | `[]` | Entries with `url`, optional `label`, `network_type`, `priority`, `probe_url` |
| `disable_address_autodetect` | `false` | Advertise only explicit addresses |
| `default_working_dir` / `file_root` | `$HOME` / follows working dir | Default cwd and P2P file root |
| `tmux_socket_path` | `$NESSION_TMUX_SOCKET` or `<tmp>/nession-<uid>/tmux.sock` | Keep path short (< 103 bytes) |
| `erofs.storage_dir` | `$NESSION_HOME/erofs` | Must be absolute with no `..` |
| `erofs.registry.default_registry` | `"server"` | `"server"` (LAN Server `/v2/`) or `host[:port][/prefix]` (e.g. `"ghcr.io/bestnathan"`) |
| `erofs.registry.insecure_registries` | `[]` | Explicit opt-in `host[:port]` entries permitted to use plaintext HTTP (HTTPS enforced by default) |
| `erofs.registry.redirect_hosts` | `["pkg-containers.githubusercontent.com"]` | Authoritative Blob CDN redirect allowlist (`host[:port]`, no scheme/wildcard) |
| `erofs.registry.allowed_registries` | `[]` | Optional lockdown allowlist (`"server"` and/or `host[:port][/prefix]`); empty allows compliant HTTPS public OCI v2 registries |
| `memory_threshold_percent` | `90` | `100` disables admission check |
| `terminal_cols` | `96` | Authoritative pane creation width `[20, 400]` |
| `sandbox.enabled` | `true` | `false` refuses explicit Sandbox policies; Native Sessions unaffected |
| `sandbox.{bubblewrap_path,sandbox_exec_path,cgroup_root,state_dir,bridge_executable,launch_timeout_secs}` | host defaults | Host-owned sandbox execution paths (`state_dir` defaults to `~/.nession/agent/sandbox`) |
| `logging.{level,rotation,retention_days}` | `info` / `daily` / `7` | Same as Server |

## 5. `[mcp]` and standalone backend sections

| Key | Default | Notes |
|---|---|---|
| `enabled` | `false` | Disabled registers no `/mcp` route |
| `path` | `/mcp` | Must be absolute, length >= 2, not `/probe` |
| `listen_address` / `auth_token` / `tls_*` | absent | Standalone-only |
| `tool_timeout_secs` / `max_concurrent_calls` | `60` / `16` | Must be > 0 |
| `allowed_origins` | `[]` | Empty refuses browser `Origin` headers |
| `allowed_hosts` | derived on non-wildcard binds | Set explicitly on `0.0.0.0` / `::` behind ingress |
| `allow_query_token` | `false` | Standalone-only |

Standalone `nession-mcp` also requires `[backend.server]` (`endpoint`,
`auth_token`, optional `request_timeout_secs`) and accepts optional
`[backend.agent]` (`endpoint`, `auth_token`, `agent_id`) for single-Agent
direct mode.

## 6. Key environment variables

- `NESSION_HOME`: durable root (overrides `~/.nession`).
- `NESSION_RUNTIME_DIR`: absolute path for ephemeral PID/readiness state.
- `NESSION_TERMINAL_COLS`, `NESSION_TERMINAL_WEB_FONT_SIZE`: terminal sizing.
- `NESSION_EROFS_STORAGE_DIR`: default Agent EROFS storage dir.
- `NESSION_TMUX_SOCKET`: shared tmux socket path between Agent and CLI.
- `NESSION_MCP_CONFIG`, `NESSION_MCP_INBOUND_TOKEN`,
  `NESSION_MCP_BACKEND_SERVER_TOKEN`, `NESSION_MCP_BACKEND_AGENT_TOKEN`:
  standalone MCP config and secrets.
- `NESSION_SERVER_URL`, `NESSION_AUTH_TOKEN`, `NESSION_PROFILE`: CLI remote
  targeting (`--server-url` and `--profile` cannot be combined).
- `RUST_LOG`: overrides configured log level.

## 7. Fail-closed validation

Startup refuses invalid state rather than falling back silently:

- Non-loopback `listen_address` with empty `auth_token` (unless
  `allow_insecure_remote = true`).
- `[mcp] enabled = true` with an empty token, `/probe` path, or zero
  timeout/concurrency.
- Relative or `..`-containing `erofs.storage_dir`.
- Invalid `erofs.registry.*` entries (schemes, userinfo, wildcards, or empty hosts); plaintext non-loopback HTTP not listed in `insecure_registries`.
- Advertised URLs without `ws://`/`wss://`, without host, or carrying userinfo.
