---
name: nession
description: How Nession Sessions work over MCP — what a Session is, why it survives disconnecting, the agent_id:session_name identity spelling, incarnation and recovery semantics, the seven Session Tools with their exact arguments, observing the terminal as text or a native PNG, sending literal input under the ControlLease, durable work-context metadata, and reading real tmux state before you create, update or kill anything.
---

# Session

A Session is Nession's primary durable work surface: "the primary active work
object users create, return to, and switch between", "normally backed by tmux"
(`docs/design/product-model.md:71-75`). One Session belongs to exactly one Agent,
and that Agent is its authority.

**Durability is the point.** A Session outlives your connection: closing an
attachment or losing the client does not stop it. Only an explicit termination
does — "TmuxSession::close terminates the **attachment client**, not the tmux
Session; `SessionManager::kill_session` is the Session-termination authority"
(`docs/architecture/session-tmux-sdk-ownership.md:203-206`). An Agent being
unreachable is likewise not proof the Session is gone
(`docs/design/product-model.md:160`). A Session may run any terminal workload:
shells, TUIs, coding agents, editors (`docs/design/product-model.md:77`).

## Identity: `agent_id:session_name`

The canonical Session identity is the owning Agent's id, a colon, and the tmux
Session name. The MCP projection builds it exactly this way
(`crates/nession-mcp/src/tools/nession_agent_list_sessions.rs:94-96`,
`…/nession_agent_get_session_metadata.rs:60-62`) and callers that take a
`session_id` validate that shape, splitting on the **first** colon: an empty
either side "must name both an Agent and a Session"
(`crates/nession-mcp/src/tools/env_target.rs:38-56`). An extension Tool enforces
the same spelling (`crates/nession-claude-code/src/tools/mod.rs:44-51`).

So `agent-a:dev` is a Session identity; `dev` alone is only a name, valid only
together with the `agent_id` argument you pass beside it.

## Session vs Workspace vs Project

| Concept | What it is | On this MCP surface |
|---|---|---|
| Session | one durable, tmux-backed work surface owned by one Agent | created, listed, inspected, killed, annotated |
| Agent | the node that owns and executes Sessions | named explicitly in every Agent Tool |
| Project | a Server-owned **declaration** of resources and Session presets | an optional durable tag on a Session, plus two read/create views (`references/project.md`) |
| Workspace | the product-level contextual surface around a Session | **no Tool, no field** — a 1.x design concept (`docs/design/product-model.md:44-63`) |

A Session is valid with no Project association. A Project is not a Session type
and not a parent registry.

## The seven Session Tools

All seven require an explicit, non-empty `agent_id` and never fall back to the MCP
host (`references/agent.md`).

| Tool | Arguments | Returns |
|---|---|---|
| `nession_agent_list_sessions` | `agent_id` | `sessions`, `stale_agents` |
| `nession_agent_create_session` | `agent_id`, `name`, optional `working_dir`, optional `metadata` | `name`, `warnings`, `instance_id`, `metadata` |
| `nession_agent_get_session_metadata` | `agent_id`, `name` | `session_id`, `instance_id`, `metadata` |
| `nession_agent_update_session_metadata` | `agent_id`, `name`, `expected_instance_id`, `expected_revision`, `patch` | `session_id`, `instance_id`, `metadata` |
| `nession_agent_kill_session` | `agent_id`, `name`, `expected_instance_id` | `name` |
| `nession_agent_session_capture` | `agent_id`, `name`, `expected_instance_id`, optional `mode` (`text` default, `image`, `both`), optional `history_lines` (0..=2000, text only) | capture snapshot metadata, `text` and/or image descriptor, plus readable text / native image blocks |
| `nession_agent_session_input` | `agent_id`, `name`, `expected_instance_id`, `actions`, optional `take_control` (default false) | input receipt: `operation_id`, `delivery`, `applied_actions`, `applied_bytes`, optional `control_generation` |

(`crates/nession-mcp/src/tools/nession_agent_list_sessions.rs:39-44,137-144`,
`…/nession_agent_create_session.rs:24-59`,
`…/nession_agent_get_session_metadata.rs:23-42`,
`…/nession_agent_update_session_metadata.rs:25-38`,
`…/nession_agent_kill_session.rs:25-34`,
`…/nession_agent_session_capture.rs:34-50`,
`…/nession_agent_session_input.rs`.)

`nession_agent_list_sessions` has **no** `force` argument — passing one is
refused (`…/nession_agent_list_sessions.rs:314-324`). A forced live refresh
exists only on `nession_server_project_session_list` (`references/project.md`).

### What the list actually reports

Each entry is one live tmux Session: `session_id`, `name`, `window_count`,
`attached_clients`, and when reported `foreground_command`, `working_dir`,
`instance_id`, `project_id`, plus a bounded `metadata` summary
(`…/nession_agent_list_sessions.rs:46-83`). It is "Agent truth, not the Server
registry view" (`…/nession_agent_list_sessions.rs:207-216`).

Deliberately absent: there is no `status`, `activity` or `attention` field in
this projection — those belong to other contracts. Read `attached_clients`,
`window_count`, `foreground_command` and `working_dir` instead of inventing a
lifecycle state.

Two tri-state fields you must read carefully:

- `project_id`: a string is a confirmed association, explicit `null` is a
  confirmed **non**-association, and an **omitted** field means the Server could
  not be asked — never "unassociated"
  (`…/nession_agent_list_sessions.rs:68-74,179-198`).
- `metadata`: `state: available` with `revision: 0` is a confirmed empty record;
  `state: unavailable` is a failed lookup and must never be rendered as an empty
  task. The summary carries `title` and `tags` but never `description` — use
  `nession_agent_get_session_metadata` for that
  (`…/nession_agent_list_sessions.rs:76-83,207-215`).

`stale_agents` names Agents that did not answer a refresh, so the list may be
incomplete rather than complete-and-empty (`…/nession_agent_list_sessions.rs:140-143`).

## Read actual state before you mutate

Every guard below is enforced by the owner, so guessing costs you a `conflict`
at best and the wrong target at worst:

1. `nession_agent_list_sessions` on the `agent_id` you intend to use.
2. Read the returned `instance_id` — do not carry one over from an earlier run.
3. Create or mutate with that observed identity.
4. Re-list to confirm the outcome.

Session names for a **new** Session follow a creation-time policy: they "must
start with a lowercase letter or digit and contain only lowercase letters,
digits, '.', '_' and '-'"
(`crates/nession-protocol/src/contracts/session/v1.rs:2321,2354-2369`). The MCP
Tool only requires a non-empty `name`; the policy is enforced where the Session
is created (`crates/nession-agent/src/tmux/manager.rs:991`,
`crates/nession-server/src/server/handler/server_session_create_v1.rs:157`), so
an invalid name surfaces as a create failure.

## Incarnation and recovery

Each tmux Session has a durable instance identity, stored as the
`@nession_instance_id` option on the tmux Session itself, so it survives an Agent
restart and dies with the Session (`crates/nession-agent/src/tmux/manager.rs:183,700`).

A name can be reused: kill `dev`, create `dev` again, and you have a **new
incarnation** with a different `instance_id`. That is why the guarded writes exist:

- `nession_agent_kill_session` requires `expected_instance_id` and the Agent
  checks it against the name's current instance **before** terminating
  (`crates/nession-agent/src/tmux/manager.rs:1697-1710`,
  `crates/nession-agent/src/session/metadata.rs:447`).
- A stale caller is refused as `conflict` and **the successor keeps running**,
  with its identity, binding and resources
  (`crates/nession-mcp/src/tools/nession_agent_kill_session.rs:7-12`).
- The same fence guards metadata writes (`references/mcp.md`).

## Observing and driving a live Session

`nession_agent_session_capture` and `nession_agent_session_input` act on the
Session's **active pane** on the named Agent, fenced by the same
`expected_instance_id` as kill and metadata writes: a recreated same-name
Session is a `conflict` and is never read or written by accident.

**Capture is read-only.** It never attaches, resizes or takes the ControlLease,
so it works with no Web client and does not displace a Controller. `mode` is
`text` (default), `image` or `both`. The text half is the visible pane with
ANSI/OSC/DCS/CSI and C0/C1 controls removed, printable Unicode, wide/combining
characters, box drawing, indentation and physical row breaks preserved; invalid
UTF-8 is replaced with `U+FFFD`. Only trailing ASCII padding is trimmed. The
reply carries distinct `screen` and `history` fields; `history_lines` (0..=2000)
returns bounded scrollback above the screen and is **rejected in image-only
mode**. The alternate screen reports its displayed content and never mixes main
history into it.

The image half is a deterministic PNG rendered on the Agent from the same
styled snapshot: fixed 8×16 cells, a bundled bitmap font and a fixed palette,
with no browser, X server or GPU. It is a **native MCP image block**, not a
base64 field; `structuredContent.image` carries only `mime_type`, `width_px`,
`height_px` and `byte_length`. `missing_glyphs`/`unsupported_styles` disclose
renderer limits. A renderer failure is an explicit Tool error, never a silent
text-only success. Bounds: 256 KiB text, 4 million pixels, 2 MiB PNG; an
oversized visible screen is a limit error, not a crop.

**Input sends literal bytes, not a command.** `actions` is an ordered non-empty
list of `{type:"text", text}` and `{type:"key", key}`. Text is literal UTF-8: no
implicit Enter, no shell escaping or interpolation, and embedded CR/LF/ESC or
other control bytes are refused. The v1 keys are Enter, Escape, Tab, Backspace,
Delete, arrows, Home, End, PageUp/PageDown, Ctrl+C, Ctrl+L and Ctrl+D. The whole
batch is validated before the first write (at most 64 actions / 16 KiB).

The call joins the Session's existing writer lane as a scoped participant under
the ControlLease. If another Controller holds the lease the default receipt is
`refused`; `take_control=true` uses the canonical acquisition and fences the
previous holder. It never resizes the grid. Without attached Web clients the
Agent opens a temporary scoped attachment at the current geometry, writes, and
releases only its own generation.

Read the receipt, not the intent: `applied` means **written to the PTY**, never
that a command ran or completed. `partial`/`unknown` mean the proven prefix
and/or an unproven tail; inspect the Session with capture before any intentional
retry. Never retry blindly, and never treat an ACK as process success.

### Capture → Input → Capture

For every terminal operation, capture the same Session instance before input
and after every state-changing input batch, even if delivery is refused,
partial or unknown. Use fresh captures, with bounded read-only polling if the
pane is settling. Prefer the advertised native Coding Agent submit and
conversation read-back when supported. Raw input is an explicit operator
fallback, never a way around a native refusal or a held ControlLease.

Before a new prompt, verify the intended Project-scoped Session (read back its
persisted project_id), active pane, provider and interaction state. Record a
baseline of the visible composer and conversation when available. For a ready,
empty composer, send the text alone, capture, then submit with the provider's
verified submit key and capture again. Never assume a combined text+Enter
batch submitted anything.

Interpret the fresh evidence in context:

- **Composer residue:** the exact intended prompt is still unsubmitted. Only
  if the same pane and conversation are verified ready, the prompt is intact,
  and there is no evidence of a submission or queue entry, send one explicit
  submit key without retyping. Capture again. Allow at most one such recovery
  per intended prompt; if residue persists or evidence conflicts, stop.
- **Submitted / queued:** require a new matching user message or distinct
  visible queue entry beyond the baseline. Report queued separately from
  execution; do not send more text or Enter to advance it.
- **Running / waiting:** observe progress, permissions or other prompts.
  Never interrupt a busy agent, force approval, or assume its activity
  belongs to the intended prompt. Report confirmed dispatch only with
  evidence correlated to that prompt.
- **Unknown:** failed capture, ambiguous composer, changed identity, partial
  delivery or missing correlated evidence calls for bounded read-only
  reconciliation, then report unconfirmed and stop. Never blindly resend text
  or Enter, steal control, or clear someone else's composer.

These are interpretations of observed interaction, not additional API
delivery states. For a shell, verify an idle shell prompt and use the same
capture loop; confirm execution with new command-specific output or an
explicit result marker (shell echo alone is insufficient). For coding agents,
use the provider Skill for the composer, queue and permission semantics.

## Creating and annotating

`nession_agent_create_session` creates on the named Agent; optional
`working_dir` sets the initial directory. An optional `metadata` object
(`title`, `description`, `tags`) is validated and committed **with** the create,
so you get the record and the `instance_id` back in one call — no separate
update round trip (`crates/nession-mcp/src/tools/nession_agent_create_session.rs:34-59,67-72`).
It is input only: sending `revision`, `created_at`, `updated_at` or
`instance_id` inside `metadata` is refused as an unknown field
(`…/nession_agent_create_session.rs:36-40,205-229`).

Bounds and normalization belong to the shared contract: title at most 120
characters, description at most 2000, at most 12 tags of at most 32 characters
each; values are trimmed, an all-whitespace title or description becomes absent,
empty tags are rejected, and tags are case-insensitively unique in first-seen
order (`crates/nession-protocol/src/contracts/session/v1.rs:1850-1856,2384-2449`).

`nession_server_project_session_create` accepts the **same** optional top-level
`metadata` object on a Project-context create. It uses the same validation and
normalization, rides the canonical Server create payload, and the Agent commits
it with the Project binding; the reply carries the committed `metadata` and
authoritative `instance_id` (`references/project.md`). An omitted object
preserves the previous Project create.

`nession_agent_update_session_metadata` sends a **patch** under two
preconditions, `expected_instance_id` and `expected_revision`. Per field:
omitted preserves, explicit `null` clears title or description, a supplied value
replaces, `tags: []` clears tags, and an empty patch is refused
(`crates/nession-mcp/src/tools/nession_agent_update_session_metadata.rs:9-12,72-76`).
A stale revision or a replaced incarnation is a `conflict` and leaves the current
record intact (`…/nession_agent_update_session_metadata.rs:46-53`).

## Killing a Session

`nession_agent_kill_session` terminates the tmux Session on that Agent: its
windows, panes and the processes in them go with it, and attached clients lose
it. The Agent also clears the Session's local environment-binding record so a
later same-name Session cannot inherit a stale baseline, and releases the
Agent-owned sandbox resources for it
(`crates/nession-agent/src/tmux/manager.rs:1712-1731`). A name that no longer
settles to a live Session is `not_found` (`docs/architecture/mcp.md:76-80`).

Killing is destructive and irreversible from MCP: do it only with the operator's
explicit approval, and report what you killed.

**A timeout is not an undo.** Once execution has started, a later MCP timeout
cannot retract it; a mutation still queued when the request is abandoned is
skipped (`crates/nession-mcp/src/pending_mutation.rs:1-6,38-55`). A timed-out
create, kill or metadata update may therefore already have happened — inspect
the Session list and metadata before retrying, and never retry blindly
(`docs/architecture/mcp.md:506-508`).

## Provenance and version scope

Read in this tree: `crates/nession-mcp/src/tools/nession_agent_list_sessions.rs`,
`nession_agent_create_session.rs`, `nession_agent_get_session_metadata.rs`,
`nession_agent_update_session_metadata.rs`, `nession_agent_kill_session.rs`,
`nession_agent_session_capture.rs`, `nession_agent_session_input.rs`,
`env_target.rs`, `crates/nession-mcp/src/pending_mutation.rs`,
`crates/nession-protocol/src/contracts/session/v1.rs`,
`crates/nession-agent/src/session/capture/`,
`crates/nession-agent/src/session/scoped_input.rs`,
`crates/nession-agent/src/tmux/manager.rs`,
`crates/nession-agent/src/session/metadata.rs`,
`crates/nession-server/src/server/handler/server_session_create_v1.rs`,
`crates/nession-claude-code/src/tools/mod.rs`,
`docs/architecture/mcp.md`, `docs/architecture/session-tmux-sdk-ownership.md`,
`docs/design/terminal/multi-client-ownership.md`, `docs/design/product-model.md`.

Verified against workspace version `1.2.0` (`Cargo.toml:23`), newest observed
release tag `v1.2.0`. The fields listed as absent (`status`, `activity`,
`attention`) are absent from the MCP Session projection in this build; the Web
contracts carry more, and `docs/design/product-model.md:130-164` describes the
broader target model.


## Coding Agent control and history

Use the installed `nession-coding-agent` skill for the shared Coding Agent MCP
tools. The provider list returns registered IDs and display names. Status
observes a Session, and each operation reports its own outcome. Conversation
history uses an Agent-authorized storage scope and can outlive the runtime.
