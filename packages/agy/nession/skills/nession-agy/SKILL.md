---
name: nession-agy
description: AGY-specific SOP for observing native Antigravity CLI (agy) Sessions, managing local user-owned accounts, understanding ACP-only native control vs manual TUI, and reading conversations through nession_agy_* MCP Tools. Not general Antigravity CLI training.
---

# Antigravity CLI (`agy`) in Nession

## Purpose and when to use

Use this Skill for Antigravity CLI (`agy`)-specific capabilities, account
boundaries, and ACP-only native control vs manual TUI semantics inside Nession
Sessions. General Session lifecycle and provider-neutral coding-agent dispatch
are owned by companion Skills:

- Provider-neutral coding agent SOP (`provider_id = "agy"`): `nession-coding-agent` (`skill://nession-coding-agent/SKILL.md`)
- Core Session & terminal fallback SOP: `nession` (`skill://nession/references/session.md`)
- Project Session creation SOP: `nession` (`skill://nession/references/project.md`)

## Mental model: four distinct entities

```text
owning Agent          the Nession Agent node that executes every call
  └─ Nession Session  durable tmux-backed shell surface (`agent_id:session_name`)
       └─ agy process      unmodified native `agy` CLI in that Session (maybe none)
            └─ conversation   AGY-persisted conversation ID + transcripts
```

- **Owning Agent**: every Tool requires explicit `agent_id` and canonical
  `session_id` (`agent_id:session_name`). Foreign targets fail immediately.
- **Session execution context**: probes and read-only queries run in the
  Session's own observed `PATH`, `HOME`, `cwd`, OS user, and Sandbox context —
  never falling back to the Agent daemon's `PATH` or `HOME`.
- **Discovery-first local OAuth accounts**: native OAuth and
  token refresh remain exclusively AGY-owned. Nession discovers only explicitly
  user-authorized native roots for the effective OS user, keeps unknown
  identities provisional without silent merges, requires explicit opt-in
  consent before importing default-root credentials into
  `$NESSION_HOME/agent/plugins/agy/accounts/<alias>/`, separates
  inventory/credential/auth/usage states (token presence never proves live
  OAuth validity), suppresses watcher resurrection via scoped tombstones, and
  binds Managed ACP accounts fail-closed without shared-home fallback or live
  credential swaps. No OAuth, login, token-export, HOME rewrite, or cross-Agent
  credential sync exists.
- **Live binding**: a `cwd`, newest transcript, or display status never proves
  live binding. Live binding requires authoritative Hook evidence correlated
  to the Session's `instance_id` and live process.

## Advertised Tools

Inspect `tools/list` for authoritative schemas:

| Tool | Role |
|---|---|
| `nession_agy_status` | Observe Session-scoped `agy` availability, probed CLI capabilities, live process state, activity, and fail-closed binding |
| `nession_agy_accounts` | List, enroll, reconcile, or remove Agent-local user-owned AGY accounts (non-secret metadata only; refuses removing in-use accounts) |
| `nession_agy_list_conversations` | List native AGY conversations with explicit completeness and binding state |
| `nession_agy_get_conversation` | Read semantic conversation messages for one explicit `conversation_id` with cursor pagination and provenance |

## Native control modes: Managed PTY default, explicit ACP, manual TUI

Structured dispatch (`enter`, `submit`, `cancel`, `exit`) and authorized
persistent history run through the shared `nession-coding-agent` Tools with
`provider_id = "agy"`:

- **Managed PTY (default for `enter`)**: omitting `control_transport` or passing
  `control_transport = "managed_pty"` launches one isolated owned
  `agy --no-server --settings '{"altScreenMode":"never"}'` TUI inside the
  Session via `AgyPtyDriver` and canonical `ControlLease` arbitration. It never
  auto-trusts workspaces or skips approvals; startup auth/trust and permission
  prompts wait for explicit human action. Recognized unambiguous tool
  permission prompts are registered as canonical pending permission requests
  queryable via `nession_coding_agent_permissions` and answered explicitly via
  `nession_coding_agent_permission_respond` under `ControlLease` with
  prompt-fingerprint verification and bounded readback (ambiguous prompts expose
  read-only Terminal handoff with zero remote writes). Fresh unbound runtimes
  report `present` / `unbound` (`pre_first_turn`) until post-baseline
  hook/transcript readback confirms `rootConversationId`. Safe `exit` preserves
  the Session shell.
- **Managed ACP (explicit `control_transport = "native_acp"`)**: launches one
  headless owned `agy acp --stdio --process-per-session` child over bounded
  stdio JSON-RPC with stdout/stderr separation, single-writer fencing across
  live TUI and ACP candidates sharing the authorized storage scope,
  non-auto-approved permission prompts (`waiting` / `permission_required`),
  native `session/cancel`, and safe idle `exit`. Server-initiated
  `session/request_permission` prompts are registered as canonical pending
  permission requests queryable via `nession_coding_agent_permissions` and
  answered explicitly via `nession_coding_agent_permission_respond` using exact
  advertised choices (empty-option requests report
  `headless_permission_unavailable` with no fake terminal handoff). Never
  pretends to have a terminal surface. Legacy `NESSION_AGY_CONTROL_MODE` is
  deprecated and ignored.
- **Switching transports**: Managed PTY and ACP are mutually exclusive per
  conversation. Cancel/readback → safe `exit` (preserving shell) → explicit
  `enter(resume)` with the desired `control_transport`.
- **Manual `agy` TUI (observation-only)**: manually launched `agy` CLI/TUI
  processes remain observable via `status` (`unknown` / `unbound` unless
  corroborated by isolated Hook evidence) and persistent history (`conversations`,
  `messages`), and refuse native `submit`, `cancel`, and `exit` with
  `unsupported` (never PTY `send-keys` fallback and never terminating unowned
  TUI processes). When a live shared `agy server` (`daemon/cli-server.json`) is
  running and the pane `agy` process lacks a standalone `daemon/cli_*.json`
  file (either on the process or its descendants), binding stays fail-closed
  with `binding_reason = "shared_server_hook_crosstalk_fenced"` because shared
  server hooks do not provide verified per-client attribution. Use
  `agy --no-server` for isolated manual hook binding or managed
  `nession_coding_agent_enter` (ACP) for full native control.

For separately authorized manual terminal interaction on a manual TUI, follow
**Capture → Input → Capture** in the core Nession Skill
(`skill://nession/references/session.md`) before input and after every
state-changing batch. PTY delivery does not prove submission. Prefer native ACP
submit and conversation read-back when supported. For manual AGY TUI, only
submit into a verified ready composer; do not infer ACP readiness from the
display, bypass permission waits, or type into a managed ACP runtime. Observe
unknown states without replay.

## Task routing

| Task | Read |
|---|---|
| Supported Tools, TUI/ACP ownership fence, and explicit non-goals | `references/capability-boundaries.md` |
| Standard vs Full transcripts, completeness limits, and opaque cursors | `references/history-and-transcripts.md` |
| Diagnosing `absent`, `unobservable`, `unsupported`, `unbound`, `stale_cursor`, and `ambiguous` | `references/troubleshooting.md` |
