---
name: nession-claude
description: Claude-specific SOP for observing, entering, submitting to, and reading Claude Code conversations inside Nession Sessions through Nession's nession_claude_* MCP Tools. Not general Claude Code training.
---

# Claude Code in Nession

## Purpose and when to use

Use this Skill for Claude Code-specific behavior when operating Claude inside a
Nession Session through the `nession_claude_*` MCP Tools. General Session
lifecycle, MCP transport/auth, and provider-neutral coding agent dispatch are
owned by companion Skills:

- Core Session & terminal fallback SOP: `nession` (`skill://nession/references/session.md`)
- Project Session creation SOP: `nession` (`skill://nession/references/project.md`)
- Provider-neutral coding agent SOP: `nession-coding-agent` (`skill://nession-coding-agent/SKILL.md`)

## Mental model: four distinct entities

```text
owning Agent          the Nession Agent node that executes every call
  └─ Nession Session  durable tmux-backed shell surface (`agent_id:session_name`)
       └─ Claude process   interactive CLI process in that Session (maybe none)
            └─ conversation  Claude-persisted conversation ID + transcript
```

- **Owning Agent**: control and status calls require explicit `agent_id` and
  canonical `session_id` (`agent_id:session_name`). Read Tools may name one
  `agent_id` or omit it to search reachable authorized Agents and report
  `coverage`.
- **Conversation**: outlives the Claude process and the Session; reading by
  `conversation_id` requires no live Session or binding.

## Advertised Tools

Inspect `tools/list` for authoritative schemas:

| Tool | Role |
|---|---|
| `nession_claude_status` | Observe process, activity, `waiting_for`, verified `conversation_id`, and `observation` |
| `nession_claude_enter` | Enter a fresh (`mode: "new"`) or explicitly selected (`mode: "resume"`) conversation |
| `nession_claude_submit` | Send one single-line prompt to the verified idle conversation |
| `nession_claude_list_conversations` | List authorized provider conversations, or Session-filtered compatibility view |
| `nession_claude_get_conversation` | Read one persisted conversation by `conversation_id`, or the Session's current one by `session_id` |

No raw transcript MCP Tool is exposed.

## Hard rules

1. **Never infer completion or identity from process liveness**: `running` does
   not prove delivery; `idle` does not prove your prompt was answered; absent
   identity is `null`, never "the newest".
2. **Re-read status before every write**: `nession_claude_enter` and
   `nession_claude_submit` fail closed on busy, waiting, unknown, or mismatched
   targets.
3. **Verify delivery by read-back**: `input_sent` means the exact user message
   was newly recorded in the addressed conversation. On `unknown` or timeout,
   re-read `nession_claude_status` and `nession_claude_get_conversation` before
   retrying to avoid double submission.
4. **Confirm disruptive actions**: obtain explicit operator approval before
   launching Claude, clearing a live conversation, or resuming a different
   conversation into an active Session.
5. **Project-scoped dispatch**: follow the core Project Session creation SOP
   (`nession_session_create` with Project scope and a stable attempt UUID, then
   verify in `nession_server_project_session_list`) before native enter/submit.
6. **Authorized terminal fallback**: when native control is unsupported, follow
   **Capture → Input → Capture** in the core Nession Skill
   (`skill://nession/references/session.md`). PTY delivery does not prove
   submission. Claude may retain a paste placeholder or wrapped draft; observe
   ambiguous composer contents rather than retrying. Never use raw input to
   bypass a native idle, identity, permission, or composer refusal.

## Task routing

| Task | Read |
|---|---|
| What the `nession_claude_*` Tools support, refuse by design, and exclude | `references/capability-boundaries.md` |
| Per-Session Claude config, Workspace Trust, integration hooks, and `NESSION_MCP_TOKEN` | `references/configuration.md` |
| Status fields, submit preconditions, delivery phases, read-back, and timeout recovery | `references/interaction.md` |
| Diagnosing refusals, mixed-version targets, `pending`, `ambiguous`, and dirty composers | `references/troubleshooting.md` |

## Reading answers honestly

- Control replies carry `status` (`entered`/`pending`/`refused` or
  `input_sent`/`unknown`/`refused`), `observation`
  (`verified`/`absent`/`unsupported`/`cannot_observe`/`unknown`), and `detail`.
- Read replies carry `state` (`ready`, `not_found`, `pending`, `unavailable`,
  `ambiguous`, or `error`).
- `not_found` after a distributed search is authoritative only when
  `coverage.complete` is `true`; otherwise treat incomplete reachability as
  `unavailable`, never a false absence.
- Managed `stream-json` `enter` reports `binding: unbound` with
  `binding_reason: "pending_handshake"` until initialization finishes; manual
  Claude TUIs ignore prior-process `SessionEnd` bindings
  (`stale_process_evidence`) and distinguish `missing_hook_env`,
  `missing_hook_plugin`, `pre_first_turn`, and `multiple_candidates`.
