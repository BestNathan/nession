---
name: nession
description: SOP for Nession Sessions over MCP — durability, agent_id:session_name identity, incarnation guards, observing and driving terminals under ControlLease, metadata updates, and safe termination.
---

# Session

A Session is Nession's primary durable work surface, backed by tmux and owned
by one Agent. A Session outlives client disconnects: closing a client or losing
network reachability does not terminate the Session. Only an explicit kill
terminates it.

## Identity and incarnation

- **Canonical `session_id`**: `<agent_id>:<session_name>` (split on the first
  colon; both sides must be non-empty).
- **Session name policy**: new Session names must start with a lowercase letter
  or digit and contain only lowercase letters, digits, `.`, `_`, and `-`.
- **Incarnation (`instance_id`)**: every Session creation mints a durable
  `instance_id` that survives Agent restarts and ends when the Session is
  killed. Reusing a name creates a new incarnation with a new `instance_id`.
  Guarded operations require `expected_instance_id` so a stale caller fails
  with `conflict` instead of mutating a replacement Session.

## Core Session Tools

Inspect `tools/list` for authoritative schemas. All Agent-owned Session Tools
require an explicit `agent_id`:

- `nession_agent_list_sessions`: live tmux Sessions on one Agent (`agent_id`;
  no `force` argument). Returns `sessions` and `stale_agents`.
- `nession_session_create`: create a Session with explicit `scope` (`project`
  or `standalone`), stable UUID `attempt_id`, `agent_id`, `name`, optional
  `target`, optional `environment`, and optional `metadata`.
- `nession_agent_get_session_metadata`: read full metadata (`title`,
  `description`, `tags`, `revision`) and `instance_id`.
- `nession_agent_update_session_metadata`: guarded patch requiring
  `expected_instance_id`, `expected_revision`, and non-empty `patch`.
- `nession_agent_kill_session`: guarded termination requiring
  `expected_instance_id`.
- `nession_agent_session_capture`: read-only capture of the active pane
  (`mode`: `text` default, `image`, or `both`; optional `history_lines`
  `0..=2000` for text modes).
- `nession_agent_session_input`: send literal text/key actions to the active
  pane under ControlLease (`expected_instance_id`, `actions`, optional
  `take_control`).

Mount operations (`nession_agent_mounts`, `nession_agent_mount`,
`nession_agent_unmount`) follow the same explicit `agent_id` ownership model;
`nession_agent_mount` accepts either a Server catalog `image_digest` or a
direct public OCI `image_ref` resolved via explicit registry or Agent
`[erofs.registry] default_registry`. Check their advertised schemas before use.

### Reading `nession_agent_list_sessions` accurately

Each entry reports Agent-observed tmux truth (`session_id`, `name`,
`window_count`, `attached_clients`, `foreground_command`, `working_dir`,
`instance_id`, `project_id`, and a bounded `metadata` summary).

- **`project_id` is tri-state**: string = confirmed Project association;
  `null` = confirmed unassociated; omitted = unresolved (never treat as
  unassociated).
- **`metadata` is tri-state**: `state: "available"` with `revision: 0` =
  confirmed empty; `state: "unavailable"` = failed lookup (never render as
  empty). The list summary omits `description`; use
  `nession_agent_get_session_metadata` to read it.
- **`stale_agents`**: non-empty means the listing may be incomplete.

## Standard operating procedure: read before mutating

1. Call `nession_agent_list_sessions` on the target `agent_id`.
2. Record the live `instance_id` (and `revision` for metadata updates). Never
   reuse a cached `instance_id` across runs.
3. Execute the guarded mutation with the observed precondition.
4. Re-read to verify the resulting state.

## Observing and driving a live Session

`nession_agent_session_capture` and `nession_agent_session_input` target the
Session's active pane and enforce `expected_instance_id`.

- **Capture is read-only**: it never attaches, resizes, or takes ControlLease.
  Text capture strips control sequences while preserving printable Unicode and
  line structure (`screen` and `history` are separate; `history_lines` is
  rejected in `image`-only mode). Image capture returns a native MCP PNG block
  with metadata (`mime_type`, `width_px`, `height_px`, `byte_length`).
- **Input sends literal bytes**: `actions` is a non-empty ordered array of
  `{"type":"text","text":"..."}` and `{"type":"key","key":"..."}` (up to 64
  actions / 16 KiB). Text is literal UTF-8 with no implicit Enter and no
  embedded CR/LF/ESC control bytes. Supported keys include `Enter`, `Escape`,
  `Tab`, `Backspace`, `Delete`, arrow keys, `Home`, `End`, `PageUp`,
  `PageDown`, `Ctrl+C`, `Ctrl+L`, and `Ctrl+D`.
- **ControlLease**: if another controller holds the lease, default delivery is
  `refused`. `take_control: true` acquires the lease and fences the prior
  holder — use it only with explicit operator authorization.
- **Receipt semantics**: `applied` means written to the PTY only, never that a
  command ran or completed. `partial` or `unknown` requires fresh capture
  reconciliation before any retry.

### Capture → Input → Capture

For every terminal operation, capture the same Session instance before input
and after every state-changing input batch, even if delivery is refused,
partial, or unknown. Use fresh captures, with bounded read-only polling if the
pane is settling. Prefer advertised native coding-agent submit and conversation
read-back when supported. Raw input is an explicit operator fallback, never a
way around a native refusal or a held ControlLease.

Before sending a new prompt, verify the intended Project-scoped Session (read
back its persisted `project_id`), active pane, provider, and interaction state.
Record a baseline of the visible composer and conversation when available. For
a ready, empty composer, send the text alone, capture, then submit with the
provider's verified submit key and capture again. Never assume a combined
text+Enter batch submitted anything.

Interpret the fresh evidence in context:

- **Composer residue**: the exact intended prompt is still unsubmitted. Only
  if the same pane and conversation are verified ready, the prompt is intact,
  and there is no evidence of a submission or queue entry, send one explicit
  submit key without retyping. Capture again. Allow at most one such recovery
  per intended prompt; if residue persists or evidence conflicts, stop.
- **Submitted / queued**: require a new matching user message or distinct
  visible queue entry beyond the baseline. Report queued separately from
  execution; do not send more text or Enter to advance it.
- **Running / waiting**: observe progress, permissions, or other prompts.
  Never interrupt a busy agent, force approval, or assume its activity belongs
  to the intended prompt. Report confirmed dispatch only with evidence
  correlated to that prompt.
- **Unknown**: failed capture, ambiguous composer, changed identity, partial
  delivery, or missing correlated evidence calls for bounded read-only
  reconciliation, then report unconfirmed and stop. Never blindly resend text
  or Enter, steal control, or clear someone else's composer.

For an interactive shell, verify an idle shell prompt and use the same capture
loop; confirm execution via new command-specific output or an explicit result
marker (shell echo alone is insufficient). For coding agents, consult the
`nession-coding-agent` Skill and the provider-specific Skill for composer,
queue, and permission semantics.

## Creating and updating metadata

- Use `nession_session_create` with explicit `scope` and a stable UUID
  `attempt_id`. For Project work follow `references/project.md`; for
  independent work provide a standalone reason.
- Metadata bounds: `title` up to 120 characters, `description` up to 2000
  characters, up to 12 case-insensitively unique `tags` (each up to 32
  characters, non-empty).
- `nession_agent_update_session_metadata` requires both `expected_instance_id`
  and `expected_revision`. Omitted fields are preserved; `null` clears `title`
  or `description`; `tags: []` clears tags; empty patches are refused. Stale
  preconditions fail with `conflict` without mutating state.

## Killing a Session and timeout recovery

- `nession_agent_kill_session` irreversibly terminates the tmux Session, its
  processes, its local environment-binding record, and its Sandbox resources.
  Always obtain explicit operator approval before killing a Session, and report
  what was terminated.
- **A timeout is not an undo**: a timed-out create, kill, or metadata update
  may already have executed. Inspect `nession_agent_list_sessions` and
  `nession_agent_get_session_metadata` before retrying.

## Coding Agent control and history

Use the `nession-coding-agent` Skill (`skill://nession-coding-agent/SKILL.md`)
for provider-neutral Coding Agent MCP Tools (provider discovery, status, enter,
submit, cancel, exit, and persistent conversation history).
