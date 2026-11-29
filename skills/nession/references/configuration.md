---
name: nession
description: Reference for Nession configuration documents, every verified key and default, the file/env/flag precedence rules, and the fail-closed behavior of an invalid or missing value.
---

# Nession configuration

Nession has three independent configuration surfaces. Do not assume a key from
one works in another.

| Document | Read by | Owns |
|---|---|---|
| Agent config (`~/.nession/agent-config.toml`) | the Agent daemon | node-local execution, tmux, advertised endpoints, Sandbox host facts, embedded MCP |
| Server config (`~/.nession/server-config.toml`) | the Server daemon | listener, Server Token, persistence, image store, embedded MCP |
| Standalone MCP config (default `mcp.toml`) | the `nession-mcp` program | the inbound MCP endpoint and its outbound backend credentials |

The two daemon default paths are documented on the CLI flags themselves and
produced by `agent_config_path`/`server_config_path`. A release container may
mount a document at another path; the container entrypoints own that, not the
daemon.

## 1. File selection and precedence

**Which file.** `nession agent start|restart|install-service` and
`nession server start|restart` accept `-c/--config <path>`. An explicit
selection must exist and be readable; a missing file named by `--config` is an
error, never a silent fall back to defaults. Only an implicit selection may be
absent, and then the daemon runs on the built-in defaults. The diagnostics name
the source as `--config` or `the default path`.

**Which value wins.**

- Agent: file values, then `NESSION_TERMINAL_COLS` overrides `terminal_cols`,
  then `--server-url`/`--auth-token` override `server_url`/`auth_token` as daemon
  overrides. For `[erofs] storage_dir` the rule is inverted on purpose: an
  explicit TOML value always beats `$NESSION_EROFS_STORAGE_DIR`, which is only a
  default for deployments that do not write the section.
- Server: file values, then `NESSION_TERMINAL_COLS` and
  `NESSION_TERMINAL_WEB_FONT_SIZE` override their keys, because the environment
  carries the release-level parameter and the file is its projection.
- Standalone MCP: `--config <path>` (or `--config=<path>`) beats
  `$NESSION_MCP_CONFIG`, which beats the literal default `mcp.toml`. For a
  credential, a fixed environment variable and its TOML key are mutually
  exclusive: supplying both is an error.
- An embedded host ignores `[mcp] listen_address`, `[mcp] auth_token` and the
  MCP TLS fields entirely; it reuses its own listener and its own token.

`nession-mcp` performs no TOML interpolation. Never write a `${...}` value into
it; an unresolved placeholder is refused at load.

## 2. Server config keys

Required keys (no deserialization default, so a hand-written file must state
them; empty strings are accepted): `listen_address`, `tls_cert_path`,
`tls_key_path`, `auth_token`. Everything else defaults.

| Key | Type | Default | Notes |
|---|---|---|---|
| `listen_address` | string | `127.0.0.1:8080` | the built-in default `nession-server` uses when no config file exists; a file must state it |
| `tls_cert_path` / `tls_key_path` | string | empty | empty means no native TLS |
| `auth_token` | string | empty | the Server Token; empty means loopback no-auth only |
| `allowed_origins` | string array | empty | refuses every browser `Origin`; a scheme is required |
| `allow_insecure_remote` | bool | `false` | deliberate opt-in to an unauthenticated remote listener |
| `heartbeat_interval_secs` | u64 | `10` | sent to Agents in the registration response |
| `heartbeat_timeout_secs` | u64 | `30` | |
| `db_path` | string | `<home>/server/server.db` | |
| `image_blob_dir` | string | `<home>/server/images/blobs` | Server is the only writer |
| `image_build_dir` | string | `<home>/server/images/build` | private build workspace |
| `image_source_root` | string | empty | empty disables the `local_directory` source adapter; when set it must be absolute |
| `image_max_concurrent_builds` | usize | `2` | must be in `[1, 8]` |
| `image_build_stage_timeout_secs` | u64 | `1800` | `0` or `[30, 86400]` |
| `image_build_log_max_bytes` | u64 | `1048576` | must be in `[4096, 16777216]` |
| `image_build_retention_secs` | u64 | `604800` | must be in `[60, 31536000]` |
| `image_gc_interval_secs` | u64 | `21600` | `0` disables the scheduled sweep, else `[60, 604800]` |
| `image_gc_max_candidates` | usize | `64` | must be in `[1, 1024]` |
| `legacy_blob_route` | bool | `true` | operator-only compatibility toggle for the legacy blob route |
| `terminal_stall_grace_secs` | u64 | `15` | floor on the rate a client must drain to stay attached |
| `query_concurrency_per_connection` | usize | `8` | also the connection's backpressure |
| `max_pending_ws_auth` | usize | `64` | upgraded-but-unauthenticated sockets |
| `ws_auth_timeout_secs` | u64 | `10` | absolute deadline for a first successful authentication |
| `terminal_cols` | u16 | `96` | creation width for a new Session; must be in `[20, 400]` |
| `terminal_web_font_size` | f64 | `14.0` | introspection mirror only; must be in `[6.0, 32.0]` |
| `logging.level` | string | `"info"` | `trace`, `debug`, `info`, `warn`, `error` |
| `logging.rotation` | string | `"daily"` | `daily`, `hourly`, `never` |
| `logging.retention_days` | u64 | `7` | `0` means never clean up |

`<home>` is `$NESSION_HOME` when set, otherwise `$HOME/.nession`.

## 3. Agent config keys

Required keys: `server_url`, `auth_token`. Everything else defaults.

| Key | Type | Default | Notes |
|---|---|---|---|
| `agent_id` | string | empty | empty means "not configured"; the identity owner reuses `~/.nession/agent/identity` or persists `agent-{uuid}`. A non-empty value is an operator override and wins |
| `display_name` | string or absent | absent | UI falls back to the hostname |
| `server_url` | string | `ws://localhost:8443` | required in a config file; the built-in default applies only when no file is used. Empty means standalone |
| `auth_token` | string | empty | the **outbound** Server credential |
| `agent_token` | string | empty | the **inbound** endpoint token; when empty the Agent provisions one and persists it at `<config>.token`, mode `0600` |
| `attach_mode` | string | `control` | `control` or `plain`; `plain` is the fallback and delegates history to tmux |
| `listen_address` | string | `0.0.0.0:8080` | Agent P2P listener |
| `tls_cert_path` / `tls_key_path` | string or absent | absent | |
| `heartbeat_interval_secs` | u64 | `10` | |
| `session_poll_interval_secs` | u64 | `5` | |
| `advertise_address` / `connect_url` | string or absent | absent | legacy; superseded by `advertise_addresses` |
| `advertise_addresses` | table array | empty | each entry has `url` (required), `label`, `network_type` (default `tunnel`), `priority` (`0` means the network-type default), `probe_url` |
| `disable_address_autodetect` | bool | `false` | advertise only declared endpoints |
| `default_working_dir` | string | `$HOME` | default working directory for new tmux Sessions |
| `file_root` | string or absent | follows `default_working_dir` | bounds file operations reached over the P2P socket |
| `tmux_socket_path` | string or absent | `$NESSION_TMUX_SOCKET`, else `<temp dir>/nession-<uid>/tmux.sock` | never tmux's default socket; keep it short (a unix socket path is capped near 103 bytes) |
| `erofs.storage_dir` | absolute path or absent | `$NESSION_HOME/erofs`, else `/var/lib/nession/erofs` on Linux and `$HOME/.nession/erofs` elsewhere | must be absolute and contain no `..`; there is no `/tmp` fallback |
| `registry.enabled` | bool | `false` | opt-in read-only OCI Registry endpoint |
| `memory_threshold_percent` | u8 | `90` | new Sessions are refused above this share of the cgroup limit; `100` disables |
| `terminal_cols` | u16 | `96` | the Agent owns the pane, so it owns the authoritative creation width |
| `sandbox.enabled` | bool | `true` | when false every explicit Sandbox policy request is refused; Native Sessions are unaffected |
| `sandbox.bubblewrap_path` / `sandbox.sandbox_exec_path` | path or absent | resolved by the backend | bare names are searched on `PATH` |
| `sandbox.cgroup_root` | path or absent | a `nession` subtree under the Agent's delegated cgroup | a **kernel-relative** path, not a `/sys/fs/cgroup` mount path |
| `sandbox.state_dir` | path or absent | `~/.nession/agent/sandbox` | execution records, profiles, channel sockets |
| `sandbox.bridge_executable` | path or absent | this Agent binary | |
| `sandbox.launch_timeout_secs` | u64 or absent | backend default | bounds the launch-verification wait |
| `logging.level` / `logging.rotation` / `logging.retention_days` | as above | `info` / `daily` / `7` | |

These are operator facts about one host. A Session's policy never chooses an
executable, a cgroup root or a state directory; this section does.

## 4. The `[mcp]` section

Same shape in the Server config, the Agent config and the standalone document,
except where noted.

| Key | Type | Default | Notes |
|---|---|---|---|
| `enabled` | bool | `false` | disabled registers no route at all. OCI image entrypoints default this to enabled; native host configs stay disabled |
| `path` | string | `/mcp` | must be absolute and at least two characters; must not be the reserved `/probe` |
| `listen_address` | string or absent | absent | **standalone-only** (required there) |
| `auth_token` | string or absent | absent | **standalone-only**; an embedded host uses its own token |
| `tls_cert_path` / `tls_key_path` | string or absent | absent | **standalone-only**; must be configured together |
| `tool_timeout_secs` | u64 | `60` | must be greater than zero |
| `max_concurrent_calls` | usize | `16` | must be greater than zero |
| `allowed_origins` | string array | empty | empty refuses every browser `Origin` |
| `allowed_hosts` | string array or absent | derived from the bind host plus loopback | an unspecified bind cannot derive a list, so Host validation is disabled there |
| `allow_query_token` | bool | `false` | **standalone-only**; embedded hosts are Bearer-only in code |

The standalone document additionally carries `[backend.server]`
(`endpoint`, `auth_token`, optional `request_timeout_secs`) and the optional
`[backend.agent]` (`endpoint`, `auth_token`, `agent_id`). `[backend.server]` is
always required. `[backend.agent]` narrows the Agent target and refuses any
other `agent_id`; there is no implicit fallback between direct and routed mode.

## 5. Environment variables a Nession process reads

| Variable | Read by | Meaning |
|---|---|---|
| `NESSION_HOME` | Server, Agent, CLI | durable root; overrides `$HOME/.nession` |
| `NESSION_RUNTIME_DIR` | CLI lifecycle | the runtime directory itself; must be absolute; never resolves relative to `NESSION_HOME` |
| `NESSION_READY_FILE` | common readiness | readiness marker location |
| `NESSION_TERMINAL_COLS` | Server, Agent | fixed column count; validated as an integer in `[20, 400]` |
| `NESSION_TERMINAL_WEB_FONT_SIZE` | Server | mirrors the Web maximum CSS font size; `[6.0, 32.0]` |
| `NESSION_EROFS_STORAGE_DIR` | Agent | EROFS cache default, only when `[erofs] storage_dir` is absent |
| `NESSION_TMUX_SOCKET` | Agent, CLI | private tmux socket path; both must agree or the CLI lists no Sessions |
| `NESSION_MCP_CONFIG` | `nession-mcp` | config path when `--config` is absent |
| `NESSION_MCP_INBOUND_TOKEN` | `nession-mcp` | maps to `[mcp].auth_token` |
| `NESSION_MCP_BACKEND_SERVER_TOKEN` | `nession-mcp` | maps to `[backend.server].auth_token` |
| `NESSION_MCP_BACKEND_AGENT_TOKEN` | `nession-mcp` | maps to `[backend.agent].auth_token` |
| `RUST_LOG` | Server, Agent, `nession-mcp` | overrides the configured log level when set |

CLI remote targeting reads `NESSION_SERVER_URL`, `NESSION_AUTH_TOKEN` and
`NESSION_PROFILE`, plus the deprecated `NENSION_` spellings of the first two.
Resolution order is: `--server-url`, then `--profile`, then
`NESSION_SERVER_URL`/`NENSION_SERVER_URL`, then `NESSION_PROFILE`, then the
persisted current profile, then a one-time Agent endpoint bootstrap, then
`ws://127.0.0.1:8080`. Combining `--server-url` with `--profile` is rejected as
ambiguous. `NESSION_VERSION_DISPATCHED`, `NESSION_CLIENT_HOME`,
`NESSION_INSTALL_DIR`, `NESSION_CREDENTIAL_STORE`, `NESSION_UPDATE_*`,
`NESSION_RUNTIME_*` and `NESSION_MCP_TOKEN` are internal or owner-specific
variables, not operator configuration keys; do not set them to configure a
daemon.

`SERVER_*` and `AGENT_*` names (for example `SERVER_AUTH_TOKEN`,
`AGENT_TOKEN`, `AGENT_EROFS_STORAGE_DIR`, `NESSION_MCP_ENABLED`) belong to the
container entrypoints, which render a TOML document from them. They are not
daemon configuration keys.

## 6. Inspecting and applying configuration

Only these leaves exist.

```text
nession config agent init [--config PATH] [--force]
nession config agent show [--config PATH]
nession config agent set KEY VALUE [--config PATH]
nession config server init [--config PATH] [--force]
nession config server show [--config PATH]
nession config server set KEY VALUE [--config PATH]
```

- `init` writes the target's typed defaults at the selected path. If the file
  already exists it prints `... config already exists at '<path>'. Use --force
  to overwrite.` and changes nothing. Every write is created `0600` and swapped
  in atomically.
- `show` prints `--- agent config (<path>) ---` with the parsed document and
  masks `auth_token`/`agent_token` as `********` at any depth. It never prints a
  secret.
- `set` edits one dotted key while preserving comments and unrelated keys. Pass
  `""` or `none` to clear an optional field; `[]` clears a list key. Confirm it
  took with `show`, then restart the daemon to apply it.
- Generated Server config listens on loopback with an empty token: local no-auth
  mode. Making it reachable is an explicit edit of **both** `listen_address` and
  `auth_token`, plus naming the real Web origin in `allowed_origins`.
- Start/restart a daemon with `nession agent start|restart` /
  `nession server start|restart`. Inspect a running component with
  `nession agent status` / `nession server status` and its logs with
  `nession agent logs` / `nession server logs`.

## 7. Fail-closed behavior

Nothing falls back silently.

- An unparseable file, or an explicit path that does not exist, stops startup
  with the file and its selection source named.
- `config set` rejects an unknown key before touching the file
  (`unknown agent config key: '<key>'. Valid keys: ...`), rejects a mistyped
  value (`invalid value for '<key>'`), then deserializes and runs the daemon's
  own `validate` on the candidate. A value the runtime would refuse is reported
  as `'<key>' would make the server config invalid` and is never written.
- At startup, out-of-range or non-numeric environment values fail with text
  naming the variable, for example
  `NESSION_TERMINAL_COLS must be a positive integer; got "80x"`.
- A non-loopback `listen_address` with an empty `auth_token` refuses to start
  until you set a token, bind loopback, or deliberately set
  `allow_insecure_remote = true`.
- `[mcp] enabled = true` with an empty inbound token refuses to start. A path
  claiming the reserved `/probe`, a zero `tool_timeout_secs` or a zero
  `max_concurrent_calls` is refused the same way.
- `erofs.storage_dir` that is relative, empty, or contains `..` or control
  characters is a startup error.
- An advertised `connect_url` or `advertise_addresses[].url` that is not
  `ws://`/`wss://`, has no host, or carries userinfo is refused, because it
  reaches clients verbatim.

## Provenance and version scope

Statements were verified against workspace version `1.1.0` (the release tag
`v1.1.0` is the latest tag in this repository). Files read:
`crates/nession-common/src/config.rs`, `crates/nession-common/src/paths.rs`,
`crates/nession-common/src/logging.rs`, `crates/nession-common/src/tmux_socket.rs`,
`crates/nession-common/src/readiness.rs`, `crates/nession-agent/src/config.rs`,
`crates/nession-cli/src/args.rs`, `crates/nession-cli/src/configuration/mod.rs`,
`crates/nession-cli/src/connection/mod.rs`, `crates/nession-mcp/src/standalone.rs`,
`crates/nession-mcp/src/bin/nession-mcp.rs`, `crates/nession-mcp/src/protocol.rs`,
`crates/nession-mcp/src/service.rs`, `crates/nession-mcp/src/lib.rs`,
`deploy/mcp.example.toml`, `deploy/docker-compose.yml`,
`deploy/docker-compose.mcp.yml`, `deploy/entrypoint-server.sh`,
`deploy/entrypoint-agent.sh`, `deploy/render-mcp-config.sh`,
`docs/architecture/mcp.md`, `Cargo.toml`, `PRODUCT.md`.

Version scope: the 1.x product generation is marked "In development; target, not
a released product claim", so a documented capability may be a target rather than
a shipped one. Configuration keys above are read by code present in the tree this
bundle was packaged from; verify a key against your running build before relying
on it, and treat an unknown key as unsupported rather than as accepted-and-ignored.
