---
name: nession-claude
description: Capability boundaries of Nession's nession_claude_* MCP Tools — what is supported, what is refused by design, and what is not exposed.
---

# Claude Capability Boundaries

## Supported operations

- `nession_claude_status`: observe live `process`, `activity`, `waiting_for`,
  verified `conversation_id`, and `observation` for one named Session.
- `nession_claude_enter`: start a fresh conversation (`mode: "new"`, no
  `conversation_id`) or resume an explicit conversation (`mode: "resume"` with
  `conversation_id`).
- `nession_claude_submit`: send one single-line `prompt` to the verified idle
  `conversation_id`.
- `nession_claude_list_conversations`: list authorized provider conversations
  (optional `cwd` filter, opaque cursor pagination, optional `agent_id`) or a
  Session-filtered view (`session_id` with current `binding`).
- `nession_claude_get_conversation`: read a persisted conversation by
  `conversation_id` (no Session or binding required) or the Session's current
  conversation by `session_id` (resolved through verified live status).
- Omitting `agent_id` on either read Tool searches reachable authorized Agents
  and returns `coverage`.

## Refused by design

A refusal changes nothing and protects active work:

- Foreign `agent_id` or non-canonical `session_id` (must be
  `agent_id:session_name`).
- `mode: "new"` with a `conversation_id`, or `mode: "resume"` without one.
- Empty or multi-line `prompt`, or extra undeclared arguments.
- `submit` when `conversation_id` does not match the currently verified
  conversation, when process/activity/observation is not verifiably idle, or
  when the input box is not ready or already holds unsubmitted text.
- `enter` while Claude is running but not verifiably idle, or when Workspace
  Trust cannot be prepared (for example inside an unsupported Sandbox root or
  malformed state file).
- Reads whose authorized roots are unobservable (`state: "unavailable"`), whose
  ID matches multiple locations (`state: "ambiguous"`), or whose distributed
  search has `coverage.complete: false` (never falsified as `not_found`).
- Per-target schema mismatch: returns `unsupported`
  (`tool_contract_incompatible`, `tool_not_advertised`, or
  `manifest_unvalidated`) without rerouting to another Agent.

## Not exposed through `nession_claude_*`

Do not invent or assume Tools for:

- Interrupting/canceling a running turn (use `nession-coding-agent` when the
  provider supports cancel, or authorized operator action).
- Approving permission, trust, or provider dialogs.
- Sending arbitrary slash commands or raw keystrokes.
- Changing Claude models, managing Claude plugins/skills, or mutating Claude
  MCP configuration over MCP.
- Renaming, forking, archiving, exporting, or deleting conversations.
- Reading raw JSONL transcripts or subagent record chunks over MCP.
- Server-side long-polling for Claude's answer (`submit` returns delivery phase
  only; read results separately via `nession_claude_get_conversation`).
- Forcing past a refusal (`force` / `ignore_state` arguments do not exist).
