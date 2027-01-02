---
name: nession-agy
description: AGY-specific SOP for observing native Antigravity CLI (agy) Sessions, managing local user-owned account boundaries, understanding Managed PTY (default) and explicit native_acp control vs manual TUI, and operating via provider-neutral nession_coding_agent_* MCP Tools (provider_id = "agy"). Not general Antigravity CLI training.
---

# Antigravity CLI (`agy`) in Nession

## Purpose and when to use

Use this Skill for Antigravity CLI (`agy`)-specific capabilities, account
boundaries, and Managed PTY (default) and explicit `native_acp` control vs
manual TUI semantics inside Nession Sessions. General Session lifecycle and
provider-neutral coding-agent dispatch are owned by companion Skills:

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
- **Server-managed & discovery-first OAuth accounts**: native OAuth and
  token refresh remain exclusively AGY-owned. The Server library (`m027_agy_accounts`)
  stores AES-256-GCM encrypted opaque native token bundles produced either by
  managed native `agy login --no-browser` in a disposable `0700` temp `HOME`
  (zero host `~/.gemini/` pollution) or explicit-consent `sync_from_agent` from a
  signed-in host. Delivery for UI **Activate** or pre-start
  `NESSION_AGY_ACCOUNT=<alias>` preserves real host `$HOME` (keeping
  `~/.gemini/config/` MCP and host user skills shared), restarts any idle
  shared `agy server`, and fails closed with `agy_account_host_conflict` when
  another account has active AGY processes/sessions. Local Agent discovery
  (`$NESSION_HOME/agent/plugins/agy/accounts/<alias>/`) continues to separate
  inventory/credential/auth/usage states without exposing secrets.
- **Live binding**: a `cwd`, newest transcript, or display status never proves
  live binding. Live binding requires authoritative Hook evidence correlated
  to the Session's `instance_id` and live process.

## Advertised Tools

No standalone AGY-prefixed MCP Tools are advertised in the live catalog
(local AGY account management uses host/CLI configuration). Operate AGY through
the provider-neutral `nession_coding_agent_*` Tools with `provider_id = "agy"`.
Inspect `tools/list` for authoritative schemas:

| Tool | Role |
|---|---|
| `nession_coding_agent_list_providers` | List registered Coding Agent providers (confirm `"agy"` availability); pass optional `session` to run bounded, non-mutating readiness probes (`readiness`) strictly inside that Session's tmux inherited environment |
| `nession_coding_agent_status` | Observe Session-scoped `agy` runtime availability, activity, `binding_reason`, verified `conversation_ref`, and additive `readiness` probe diagnostics when `discovery.state = "absent"` or `"unknown"` |
| `nession_coding_agent_enter` | Start a new or resumed managed AGY runtime (`managed_pty` default; explicit `native_acp` for headless ACP); returns structured `reason`, `retryable`, and `remediation` on refusal |
| `nession_coding_agent_submit` | Submit a prompt to an idle, verified managed AGY runtime |
| `nession_coding_agent_cancel` | Cancel the active turn on a managed AGY runtime |
| `nession_coding_agent_exit` | Safely exit an owned managed AGY runtime while preserving the Session shell |
| `nession_coding_agent_permissions` | List pending structured tool permission requests |
| `nession_coding_agent_permission_respond` | Respond explicitly to a pending permission request with operator authorization |
| `nession_coding_agent_list_conversations` | List native AGY conversations for the authorized storage scope |
| `nession_coding_agent_get_conversation` | Read paginated semantic conversation messages for an explicit `conversation_ref` |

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
  hook/transcript readback confirms `rootConversationId`. Submit the first turn
  with `expected_conversation_ref` omitted or `null`; once bound, pass the
  exact returned `conversation_ref` (mismatches refuse before send with
  `field = "expected_conversation_ref"`). Replaying the exact same
  `operation_request_id` and payload never duplicates delivery. Multiline
  prompts containing `\n`, `\r\n` (normalized to `\n`), and `\t` are delivered
  atomically via validated bracketed paste (NUL, ESC, bare CR, DEL, other
  C0/C1 controls, and payloads over the 16384-byte encoded budget fail closed
  before send with `field = "prompt"` and zero prompt leakage). All refusals
  return `error.{kind, reason, message}` plus structured `field`, `condition`,
  `retryable`, and `remediation`. Safe `exit` preserves the Session shell.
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
  `nession_coding_agent_enter` (defaults to Managed PTY; pass
  `control_transport = "native_acp"` for headless ACP) for full native control.

- **Structured readiness & `enter` refusal diagnostics**:
  - `nession_coding_agent_list_providers` (with optional `session`) and
    `nession_coding_agent_status` (when `discovery.state = "absent"` or
    `"unknown"`) return additive `readiness` diagnostics
    (`state`: `ready`/`absent`/`unsupported`/`unobservable`/`blocked`/`error`,
    `probe_scope`: `session_tmux_inherited_env` or `session_required`,
    `version`, `capabilities`, `reason`, `retryable`, `remediation`,
    `limitations`) without ever falling back to Agent daemon `PATH` or `HOME`.
  - Both `managed_pty` and `native_acp` `nession_coding_agent_enter` refusals
    return structured `error.{kind, reason, retryable, remediation, message}`
    with zero secret, token, OAuth URL, credential path, or `storage_scope_id`
    leakage. See `references/troubleshooting.md` for all refusal reason codes
    (including tmux inherited `PATH` vs interactive shell `PATH` remediation).

For separately authorized manual terminal interaction on a manual TUI, follow
**Capture → Input → Capture** in the core Nession Skill
(`skill://nession/references/session.md`) before input and after every
state-changing batch. PTY delivery does not prove submission. Prefer native
managed control (Managed PTY default or explicit `native_acp`) submit and
conversation read-back when supported. For manual AGY TUI, only
submit into a verified ready composer; do not infer ACP readiness from the
display, bypass permission waits, or type into a managed ACP runtime. Observe
unknown states without replay.

## Task routing

| Task | Read |
|---|---|
| Supported Tools, TUI/ACP ownership fence, and explicit non-goals | `references/capability-boundaries.md` |
| Standard vs Full transcripts, completeness limits, and opaque cursors | `references/history-and-transcripts.md` |
| Diagnosing `absent`, `unobservable`, `unsupported`, `unbound`, `stale_cursor`, and `ambiguous` | `references/troubleshooting.md` |
