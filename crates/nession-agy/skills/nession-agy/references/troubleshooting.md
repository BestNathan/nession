---
name: nession-agy
description: SOP for diagnosing AGY availability, binding, ACP/TUI control conflicts, and stale transcript cursors in Nession.
---

# AGY Troubleshooting

For general MCP connection, auth, and error-kind diagnostics, see the core
`nession` troubleshooting reference (`skill://nession/references/troubleshooting.md`).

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
  `conflict`; re-read `nession_coding_agent_status` before acting.
- Single-writer conflict between TUI and ACP: another live `agy` candidate
  already owns the conversation or storage scope. Observe via
  `nession_coding_agent_status` and stop rather than forcing takeover.

## `state: stale_cursor` (`reload_required: true`)

The underlying transcript was truncated, rewritten in place, compacted, or
replaced since the cursor was issued. Re-read from `cursor: null` to obtain a
fresh coherent snapshot.
