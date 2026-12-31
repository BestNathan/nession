---
name: nession-agy
description: Product capability boundaries for Nession's AGY integration — supported MCP Tools, local account boundaries, TUI/ACP single-writer fence, and explicit non-goals.
---

# AGY Capability Boundaries

## Supported MCP Tools

No standalone AGY-prefixed MCP Tools are advertised in the live catalog.
Local user-owned AGY account management uses host/CLI configuration. All AGY
observation, control, permission, and history operations use the shared
provider-neutral `nession_coding_agent_*` MCP Tools with `provider_id = "agy"`:

1. `nession_coding_agent_list_providers` — Confirm `"agy"` provider
   availability on the target Agent.
2. `nession_coding_agent_status` — Session-scoped runtime availability,
   activity, `binding_reason`, process liveness, and fail-closed binding.
3. `nession_coding_agent_enter` — Start or resume a managed AGY runtime
   (`control_transport = "managed_pty"` default, or explicit `"native_acp"`).
4. `nession_coding_agent_submit` / `nession_coding_agent_cancel` /
   `nession_coding_agent_exit` — Guarded turn submission, cancellation, and
   safe exit preserving the Session shell.
5. `nession_coding_agent_permissions` /
   `nession_coding_agent_permission_respond` — Observe and explicitly respond
   to pending tool permission requests.
6. `nession_coding_agent_list_conversations` — Native conversation index for
   the authorized storage scope with explicit completeness.
7. `nession_coding_agent_get_conversation` — Paginated semantic messages for
   one explicitly addressed `conversation_ref`, with source transcript
   provenance and stale-cursor detection.

## Explicitly excluded / out of scope

- **No custom OAuth client or exposed tokens**: native OAuth and token refresh
  remain exclusively AGY-owned. `#5835` supersedes `#5239`'s Agent-local-only
  limitation by orchestrating official `agy login --no-browser` inside a
  disposable `0700` temp `HOME` and storing AES-256-GCM encrypted opaque native
  token bundles in the Server library (`m027_agy_accounts`). Raw token bytes,
  hashes, nonces, ciphertexts, and OAuth codes never leave Server↔Agent internal
  paths or appear in Web/App/MCP outputs. Host `$HOME` is never rewritten, so
  `~/.gemini/config/` and `~/.agents/skills/` stay shared across accounts;
  switching while another account has live AGY processes fails closed with
  `agy_account_host_conflict`.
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
  `shared_server_hook_crosstalk_fenced` for **`conversation_id` attribution**.
  Supported mitigations for conversation binding are launching manual sessions
  with `agy --no-server`, using default Managed PTY
  (`nession_coding_agent_enter`, which passes `--no-server`), or explicit
  headless ACP (`control_transport = "native_acp"`).
- **Native OSC 7501 activity & attention (decoupled from conversation binding)**:
  Nession injects `AGY_CLI_OSC7501=on` into new and upgraded tmux Sessions and
  enables compatible tmux `allow-passthrough` (`on` on 3.3, `all` on 3.4+).
  `nession-agent` parses direct `ESC ] 7501 ; ... (BEL | ST)` and tmux DCS
  passthrough frames read-only from both attached terminal streams and a
  bounded background observer (`Osc7501Store` + `AgyActivityProvider`), giving
  accurate real-time `working | idle | blocked | done | error | clear` status
  even under a shared `agy server` — without fabricating an unverified
  `conversation_id` or weakening the Hook binding fence.
- **Self-update resilient process discovery**: when an already-running `agy`
  binary is replaced on disk (e.g., in-place auto-update), `process_discovery`
  strips Linux ` (deleted)` exe suffixes and falls back to bounded Pane-lineage
  OS `comm` (`pbi_name`/`pbi_comm` / `/proc/<pid>/comm`) or `argv[0]` basename
  (never reading `environ` and never scanning outside the Pane tree) so live
  TUI Sessions do not falsely drop to `process_absent`.
- **No foreign-target fallback**: every Tool validates `agent_id` matches the
  owning Agent and `session_id` starts with `agent_id:`. Mismatches fail
  immediately without rerouting.
