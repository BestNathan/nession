---
name: nession-agy
description: Product capability boundaries for Nession's AGY integration — supported MCP Tools, local account boundaries, TUI/ACP single-writer fence, and explicit non-goals.
---

# AGY Capability Boundaries

## Supported MCP Tools

1. `nession_agy_status` — Session-scoped runtime availability, probed CLI
   capabilities, process liveness, activity, and fail-closed Hook binding.
2. `nession_agy_accounts` — Agent-local bounded non-secret account listing,
   explicit enrollment, reconciliation, and removal (`in_use` removal refused;
   never exposes tokens or raw filesystem paths).
3. `nession_agy_list_conversations` — Native conversation index with explicit
   `complete | partial | unsupported | unknown` completeness.
4. `nession_agy_get_conversation` — Paginated semantic messages for one
   explicitly addressed full `conversation_id`, with source transcript
   provenance and stale-cursor detection.

## Explicitly excluded / out of scope

- **No OAuth, login, or token-export Tools**: native OAuth and token refresh
  remain exclusively AGY-owned. Local account roots live under
  `$NESSION_HOME/agent/plugins/agy/accounts/<alias>/`. Nession never launches
  OAuth, exports tokens, rewrites `HOME`, wraps `agy`, or replicates
  credentials across Agents.
- **No daemon environment fallback**: if a Session's `PATH` or `HOME` cannot be
  observed, queries report `unobservable` instead of reading the Agent daemon's
  environment.
- **No ACP launch during history reads**: listing or reading conversations and
  transcripts never starts `agy acp --stdio` or calls `session/load`.
- **No stdio MCP execution during read-only views**: read-only observation
  never spawns user-configured stdio MCP servers.
- **TUI/ACP ownership fence**: simultaneous same-conversation mutation or
  silent takeover between a manual TUI and a managed ACP runtime is forbidden.
  An idle native TUI is never treated as an ACP writer grant, and pending
  permission approvals are never auto-approved.
- **Shared-server hook cross-talk fence**: under a live shared `agy server`
  (`daemon/cli-server.json`), manual clients without a standalone
  `daemon/cli_*.json` discovery file cannot safely attribute hook events to an
  individual tmux Session; Nession fails closed with `unbound` /
  `shared_server_hook_crosstalk_fenced`. Supported mitigations are launching
  manual sessions with `agy --no-server`, using default Managed PTY
  (`nession_coding_agent_enter`, which passes `--no-server`), or explicit
  headless ACP (`control_transport = "native_acp"`).
- **No foreign-target fallback**: every Tool validates `agent_id` matches the
  owning Agent and `session_id` starts with `agent_id:`. Mismatches fail
  immediately without rerouting.
