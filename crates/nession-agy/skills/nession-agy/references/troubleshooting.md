---
name: nession-agy
description: SOP for diagnosing AGY availability, binding, ACP/TUI control conflicts, and stale transcript cursors in Nession.
---

# AGY Troubleshooting

For general MCP connection, auth, and error-kind diagnostics, see the core
`nession` troubleshooting reference (`skill://nession/references/troubleshooting.md`).

## Readiness probe (`readiness`) and `probe_scope`

`nession_coding_agent_list_providers` (with optional `session`) and
`nession_coding_agent_status` (when `discovery.state` is `absent` or `unknown`)
surface an additive, bounded, non-mutating `readiness` object:

- **`probe_scope = "session_required"`**: `session` was omitted from
  `nession_coding_agent_list_providers`. Nession refuses to probe Agent daemon
  `PATH`/`HOME`, so `state = "unobservable"` and
  `reason = "session_required_for_probe"`.
- **`probe_scope = "session_tmux_inherited_env"`**: probed strictly inside the
  target Session's tmux inherited `PATH`, `HOME`, `USER`, and `cwd`.
- **`state` values**:
  - `ready` — no live AGY process is running if `discovery.state = "absent"`,
    but the binary is present and passed bounded `--version` / `--help` probes
    (for example `version = "1.6.3"`). Inspect `capabilities.native_acp` to
    confirm whether explicit `native_acp` is supported.
  - `absent` — `agy` was not found in the Session's tmux inherited `PATH`
    (note: tmux inherited `PATH` differs from interactive shell `PATH`).
  - `unobservable` — the Agent could not observe the Session's tmux inherited
    `PATH`/`HOME`. Never falls back to Agent daemon `PATH`/`HOME`.
  - `unsupported` — binary version (requires `1.x`+) or sandbox context is
    unsupported.
  - `blocked` — auth, permission, or workspace trust blocks readiness.
  - `error` — bounded `--version` probe failed or timed out (`probe_timeout`).

## Structured `enter` refusal reason codes

Both `managed_pty` (default) and explicit `native_acp`
`nession_coding_agent_enter` refusals return
`error.{kind, reason, retryable, remediation, message}` with zero secret,
token, OAuth URL, credential path, or `storage_scope_id` leakage:

| `reason` | `retryable` | Meaning & remediation |
|---|---|---|
| `executable_not_found_in_session_path` | `false` | `agy` is missing from the Session's **tmux inherited `PATH`** (distinct from interactive shell `PATH`; never falls back to Agent daemon `PATH`/`HOME`). Install `agy` in a directory on the Session's tmux `PATH` or recreate the Session with that `PATH`. |
| `session_env_unobservable` | `true` | Session tmux inherited `PATH`/`HOME`, sandbox context, pane cwd, or signing key could not be observed. Confirm the Session is alive and retry. |
| `version_probe_failed` | `true` | Bounded `agy --version` probe failed or returned an unparseable output. Verify the installed `agy` binary works cleanly in the Session environment and retry. |
| `version_unsupported` | `false` | Detected `agy` version (`< 1.x`) or ACP protocol version (`!= 1`) is unsupported. Upgrade `agy` in the Session's tmux inherited `PATH`. |
| `acp_subcommand_unsupported` | `false` | This `agy` build does not support `agy acp --stdio --process-per-session`. Omit `control_transport` to use default `managed_pty` or upgrade `agy`. |
| `acp_handshake_timeout` | `true` | `agy acp --stdio` timed out during `initialize` or `session/new`/`session/load`. Verify host load and auth state, then retry (or use `managed_pty`). |
| `acp_handshake_failed` | `true` | `agy acp --stdio` exited or failed before completing the handshake. Check `nession_coding_agent_status` readiness diagnostics and retry (or use `managed_pty`). |
| `auth_required` | `false` | AGY is not signed in (or selected account is missing/logged out). Run `agy login` natively or activate an account before calling `enter`. |
| `auth_failed` | `false` | Authentication failed, expired, or was revoked (`invalid_grant`, `token revoked`, etc.). Refresh native sign-in via `agy login`. |
| `permission_denied` | `false` | Execute permission, OS user ownership, or directory safety check failed. Fix permissions/ownership for the Session user. |
| `workspace_trust_refused` | `false` | Workspace trust verification refused launch for the Session working directory. Review and explicitly trust the workspace before retrying `enter`. |
| `pty_spawn_failed` | `true` | tmux `new-window` failed to spawn the managed AGY PTY window or observe its start identity. Verify Session health and retry (or try `native_acp`). |
| `boot_timeout` | `true` | Managed AGY PTY exited or failed to settle within the startup deadline. Check `nession_coding_agent_status` readiness diagnostics and retry. |

## `availability`: `absent` vs `unobservable` vs `unsupported`

- **`absent`**: `agy` was not found in the Session's observed `PATH` (normal
  when AGY is not installed in that Session or Sandbox).
- **`unobservable`**: the Agent could not observe the Session's `PATH` or
  `HOME` (for example, Session ended or tmux environment unavailable). Nession
  refuses to fall back to the Agent daemon's environment.
- **`unsupported`**: `agy` exists, but the probed subcommand, flag, or output
  format is unsupported by that CLI build.

## Binding: `unbound`, `stale`, or `ambiguous`

- **`unbound`**: no authoritative Hook evidence has been observed for this
  Session incarnation. Authorized history reads
  (`nession_coding_agent_list_conversations`,
  `nession_coding_agent_get_conversation` with `provider_id = "agy"`) may still
  work, while live controls stay disabled.
- **`stale`**: Hook evidence belongs to a prior Session incarnation, an exited
  process, or a reused PID. Re-read `nession_coding_agent_status` before acting.
- **`ambiguous`**: multiple live `agy` processes or conversations exist in one
  Session without unique PID correlation. Fails closed rather than guessing.

## Control mode refusals (manual TUI vs Managed PTY / explicit ACP)

- Native `submit`, `cancel`, or `exit` refused with `unsupported` on a manual
  TUI: manually started `agy` TUI processes are observation-only and never fall
  back to PTY keystrokes or terminate unowned TUI processes. Use programmatic
  `nession_coding_agent_enter` (defaults to Managed PTY; pass
  `control_transport = "native_acp"` for headless ACP) or obtain
  explicit operator authorization for core Capture → Input → Capture manual
  interaction. Legacy `NESSION_AGY_CONTROL_MODE` is deprecated and ignored.
- Genuine `busy`, `waiting`, stale, ambiguous, or mismatched-ID target: returns
  `conflict` with structured `error.{field, condition, retryable, remediation}`
  (for example `expected_conversation_ref` with `unbound_runtime_requires_null`,
  `bound_runtime_requires_expected_conversation_ref`, or
  `conversation_ref_mismatch`, or `runtime_instance_id` /
  `expected_session_instance_id` / `operation_request_id`). Re-read
  `nession_coding_agent_status` and follow `remediation` before acting.
- Multiline / control-byte prompt refusal on `managed_pty`: `\n`, `\r\n`
  (normalized to `\n`), and `\t` are supported atomically via bracketed paste.
  Empty prompts, NUL/ESC/bare CR/DEL/C0/C1 controls (`disallowed_control_char`),
  or payloads exceeding 16384 encoded bytes (`exceeds_max_bytes`) fail closed
  before send with `field = "prompt"`, `retryable = false`, and zero prompt
  leakage.
- Single-writer conflict between TUI and ACP: another live `agy` candidate
  already owns the conversation or storage scope. Observe via
  `nession_coding_agent_status` and stop rather than forcing takeover.

## `state: stale_cursor` (`reload_required: true`)

The underlying transcript was truncated, rewritten in place, compacted, or
replaced since the cursor was issued. Re-read from `cursor: null` to obtain a
fresh coherent snapshot.
