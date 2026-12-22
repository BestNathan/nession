---
name: nession-agy
description: Observe and inspect native Antigravity CLI (agy) Sessions and conversations through Nession's nession_agy_* MCP Tools. Covers Session-scoped runtime discovery, user-owned authentication boundaries, conversation listing, transcript provenance/completeness limits, and truthful unsupported/ownership states. Not general Antigravity CLI training.
---

# Antigravity CLI (`agy`) in Nession

This Skill is the cognitive entry point for the **Antigravity CLI (`agy`) capability** Nession publishes. It teaches how to observe and read native `agy` state *as a Nession resource*: an unmodified `agy` process running in a Nession Session on an explicitly addressed Agent node.

It is **not** general Antigravity CLI training. How to prompt `agy`, configure its upstream models, or manage Google authentication is owned by the user and upstream AGY.

For Project work, use the core Nession Session creation procedure. Resolve the
Project, create with Project scope and a stable attempt UUID, and verify the
Session and instance in Project Session List before native enter/submit.

## Mental model: four distinct entities

```text
owning Agent          the Nession Agent node that executes every call
  └─ Nession Session  a durable, tmux-backed shell surface: `agent_id:session_name`
       └─ agy process      an unmodified native `agy` CLI in that Session (maybe none)
            └─ conversation   AGY's persisted conversation ID + transcripts + artifacts
```

- **Owning Agent**: Every Tool requires explicit `agent_id` and `session_id` (`agent_id:session_name`). Foreign targets are rejected immediately; nothing falls back to another Agent.
- **Discovery-first local OAuth account lifecycle (#5239, #5624)**: Native OAuth and token refresh remain exclusively AGY-owned. The AGY extension discovers only explicitly user-authorized native roots for the effective OS user, keeps unknown identities provisional without silent merges, requires explicit opt-in consent before importing default-root credentials into `$NESSION_HOME/agent/plugins/agy/accounts/<alias>/`, separates inventory/credential/auth/usage states (token presence never proves live OAuth validity), suppresses watcher resurrection via scoped tombstones, and binds Managed ACP accounts fail-closed without shared-home fallback or live credential swaps. No OAuth reimplementation, login/token-export Tool, wrapper, alias, HOME rewrite, or cross-Agent credential sync exists.
- **Session execution context**: Discovery and read-only queries run in the Session's own observed `PATH`, `HOME`, `cwd`, OS user, and Sandbox context — never falling back to the Agent daemon's `PATH` or `HOME`.
- **Conversation & binding**: A `cwd`, latest transcript file, or native `active` status column never proves live binding. Live binding requires authoritative Hook evidence correlated to the Session's immutable `instance_id` and live process.

## Capability boundary

The AGY capability currently exposes four typed MCP Tools. Read the advertised schema; do not assume unadvertised control, login, or token-export Tools exist.

| Tool | What it actually does |
|---|---|
| `nession_agy_status` | Observe Session-scoped `agy` availability, probed CLI capabilities, live process state, activity, and fail-closed binding |
| `nession_agy_accounts` | List, explicitly enroll, reconcile, or remove local user-owned AGY accounts on this Agent (bounded non-secret metadata only; refuses removing in-use accounts) |
| `nession_agy_list_conversations` | List native AGY conversations (via `agy conversations list` or auxiliary `history.jsonl`) with explicit completeness and binding state |
| `nession_agy_get_conversation` | Read semantic conversation messages for one explicitly addressed `conversation_id` with cursor pagination, provenance, and completeness |

No OAuth, login, token-export, or generic terminal-scraping Tools exist. Structured task dispatch (`enter`, `submit`, `cancel`, `exit`) and authorized persistent history are exposed through Nession's common Coding Agent provider contract (`provider_id = "agy"`, `display_name = "Antigravity CLI"`, `#5416`, `#5620`):

- **Managed ACP native `enter` (always)**: programmatic `nession_coding_agent_enter` (`new` / `resume`) exclusively launches one owned `agy acp --stdio` child process over bounded stdio JSON-RPC with stdout/stderr separation, single-writer fencing across live TUI and ACP candidates sharing the authorized storage scope, non-auto-approved permission prompts (`waiting` / `permission_required`), native `session/cancel`, and safe idle `exit`. Legacy `NESSION_AGY_CONTROL_MODE` is deprecated and ignored (it never selects a native TUI launch branch).
- **Manual `agy` TUI (observation-only)**: manually launched `agy` CLI/TUI processes remain observable via `status` (`unknown` / `unbound` unless corroborated by Hook evidence) and persistent history (`conversations`, `messages`), and refuse native `submit`, `cancel`, and `exit` with `unsupported` (never PTY `send-keys` fallback and never terminating unowned TUI processes).

For separately authorized manual terminal interaction use the core Nession
Skill (`skill://nession/references/session.md`) **Capture → Input → Capture**
loop before input and after every state-changing batch. PTY delivery does not
prove submission. Prefer native ACP submit and conversation read-back when
supported. For manual AGY TUI, only submit a verified ready composer; do not
infer ACP readiness from the display, bypass permission waits, or type into a
managed ACP runtime. Observe unknown states without replay.

## References

- `references/architecture.md` — Extension ownership, Session context, single Raw Transcript Reader, and provider isolation
- `references/capability-boundaries.md` — Supported read-only Tools, TUI/ACP ownership fence, and explicit non-goals
- `references/history-and-transcripts.md` — Observed `agy 1.5.21` format, Standard vs Full transcripts, cursors, rewrites, and completeness limits
- `references/troubleshooting.md` — Diagnosing `absent`, `unobservable`, `unsupported`, `stale_cursor`, and `ambiguous` states
