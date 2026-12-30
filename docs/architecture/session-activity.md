# Session Activity ownership

Status: **delivered on `staging` for #3800 (P0), #3801 (Claude adapter),
#3802 (Shell) and #3804 (Server/Web/App projection)**. This document owns the
domain contract all of them consume.

Session Activity answers one question — **is this Session's work happening
right now?** — and deliberately not any other:

```text
Session activity (capability-reported)
├── working
├── idle
└── unknown
   attention (orthogonal): input_required
```

It is a fourth, independent state dimension. `session.status` (lifecycle),
Agent connectivity and client attachment are not inputs to it and are never
rewritten by it. `docs/design/product-model.md` owns that product boundary.

## Authority

One Agent owns the answer. A capability provider interprets **its own**
workload; the Agent's `SessionActivityCoordinator` resolves Pane ownership,
fences stale observations and aggregates the Session; Server and UI only
consume the Agent's projection. `SessionWatcher` supplies verified tmux facts
and refreshes the coordinator — it is not a second activity oracle.

The contract lives in `crates/nession-common/src/session_activity.rs`
(`ActivityState`, `ActivityLevel`, `SessionActivityProvider`,
`ActivityReporter`). The runtime owner is
`crates/nession-agent/src/session/activity/`.

## Ownership is semantic, not a priority

A probe returning `Some(level)` claims the Pane's current workload; `None`
says "not mine"; an error says "I cannot establish ownership". The coordinator
resolves claims with two rules:

1. **A specialized claim is authoritative before a generic Shell claim.** A
   specialized provider that owns the workload but cannot determine its
   business state reports `Some(Unknown)` — that is still ownership, so generic
   foreground-process evidence cannot turn the Pane `working` in its place. An
   unresolved specialized probe blocks the generic claim for the same reason.
2. **Two claims of the same class are an ambiguity, not a race.** The Pane is
   `unknown`; registration order, provider order and "last writer" are not
   tie-breakers.

A changed foreground workload retires the previous owner and its observations
*before* new claims are read. The same-named tmux Session recreated with a new
`@nession_instance_id` starts with no Activity at all.

## Fencing and ordering

The authority key is (`agent_id`, durable `session_instance_id`, tmux
`pane_id`, owner generation). Every event report carries the generation of the
context it was observed under and is refused once ownership or the workload
has changed. Per `(Pane, capability)` the provider's own `source_generation`
orders levels: higher wins, equal is a duplicate, lower is out of order. A
report is a level, not a durable event stream.

The coordinator keeps at most one level per `(incarnation, Pane, capability)`,
so state is bounded by the observed tmux inventory and the composed providers.
Probes run sequentially outside the state lock; enqueue/report paths never
wait on a probe.

## Aggregation

For one Session incarnation, over every actually observed Pane:

- any Pane `working` ⇒ Session `working`;
- else any Pane `unknown` (including one with no owner) ⇒ Session `unknown`;
- else every observed Pane `idle` ⇒ Session `idle`;
- no observable Pane ⇒ `unknown`, projected as *unknown*, never `idle`.

`attention: input_required` is aggregated independently and only surfaced
while the Session is working. It is not a fourth state and is not inferred
from silence.

## Runtime refresh

`SessionWatcher` asks the coordinator to reconcile only after a **successful**
tmux enumeration, from `list_sessions` plus `list_panes`:

- a failed enumeration is not an empty inventory and keeps the previous
  Activity snapshot;
- Sessions without a durable instance id are skipped rather than fenced with
  an invented identity;
- a Session absent from the verified inventory is retired, so its Activity
  disappears with the Pane.

The Pane row carries `#{pane_current_command}` as foreground evidence
(`nession-tmux::PaneSummary::pane_current_command`). That field is a fact, not
an activity classifier.

## Shell provider (#3802)

`session::activity::shell::ShellActivityProvider` is the Agent's one generic
Shell claimant. It answers from the **Pane root's process groups**
(`session::process_discovery::process_groups`, one bounded `/proc` stat read on
Linux or one `PROC_PIDTBSDINFO` call on macOS):

| Evidence | Level |
|---|---|
| root's own group == terminal foreground group, command is a known shell | `idle` |
| the two groups differ, command is a known shell | `working` |
| command is not a shell | `working` (the foreground process *is* the work) |
| command is a specialized CLI (`claude`, `codex`, `qwen`, `agy`, `agy.exe`) | `None` — yield |
| groups unavailable, no Pane root, or no command | `None` → `unknown` |

This makes a silent `sleep`, a pipeline, an interactive TUI, a `bash -c` child
named `bash`, `fg` and SIGINT behave correctly without a single timing
heuristic: the foreground group, not output volume, decides. A backgrounded
`&` job leaves the shell's group in the foreground, so it is `idle`, as the
issue requires. A builtin runs in the shell's own group and is not fabricated
into a foreground job. A non-shell foreground command remains `working` even
when the group read fails, because the command itself is foreground evidence.

The yield list prevents a Shell `working` claim for an agent CLI on an Agent
that does not compose that capability's adapter; with no specialized provider
the Pane is `unknown`, which is truthful. It is **not** a second Claude status
engine — the Claude provider (#3801) must still verify its own workload.

Linux and macOS share the contract. A host where the read is unavailable
reports `unknown`; macOS runtime accuracy is not claimed from Linux tests.
The provider is composed by `runtime::compose_activity_providers` beside the
Extension providers, so the composition is one explicit list.

## Claude provider (#3801)

`session::activity::claude::ClaudeActivityProvider` is the specialized Claude
claimant. It consumes **#3779's** source-owned reader
(`ClaudeControl::status` / `AgentClaudeControl`) and maps the verified answer:

| Verified Claude fact | Session Activity |
|---|---|
| `busy` | `working` |
| `waiting` (permission/input) | `working` + `input_required` |
| `idle` | `idle` |
| unsupported / unreadable / ambiguous PID or conversation | `unknown` |
| no Claude process in the Session | no claim (`None`) |

It owns a Pane only when the verified `process_id` is in that Pane's process
tree. If a Claude process exists but the status cannot bind a PID, or the
status is unreadable while the Pane's process tree still contains a Claude
process, the Pane is owned as `unknown` — never released to a Shell `working`
claim. A `claude` foreground name alone is not ownership and never produces
`working`.

`ClaudeControl` answers are reused for two seconds per `(Session incarnation,
foreground)` and a changed foreground retires the answer immediately. This is
a transient query cache, not a persistent hook mirror or a second status
engine; conversation id and `waiting_for` stay capability-local, and only the
activity/attention plus an opaque workload reference reach the generic model.
Real CLI compatibility and credentials remain #3779's acceptance scope; the
runtime Case uses a CLI-compatible fixture.

## AGY provider & Native OSC 7501 Program Status Protocol (#5807)

`session::activity::agy::AgyActivityProvider` (`capability_id: "agy"`) is the
specialized AGY claimant, composed beside `claude-code`, `osc7501`, and `shell`
in `runtime::compose_activity_providers`:

- **OSC 7501 fast path**: Nession injects `AGY_CLI_OSC7501=on` via
  `agy_binding::env_for` into new and upgraded tmux Sessions and enables
  compatible tmux `allow-passthrough` (`set -gq allow-passthrough on` then
  `set -gq allow-passthrough all` in `nession.conf` and runtime upgrades).
- **Bounded streaming ingestion (`session::activity::osc7501`)**:
  `Osc7501StreamParser` parses direct `ESC ] 7501 ; ... (BEL | ESC \)` and
  tmux DCS passthrough (`ESC P tmux; ... ESC \`) across arbitrary split chunks
  with strict bounds (8 KiB payload, 16 KiB DCS envelope), C0/C1 control-char
  stripping, UTF-8 validation, and length caps. `Osc7501Store` is keyed by
  `(session_name, session_instance_id, pane_id)` and retires entries on
  `state=clear`, foreground command change, incarnation change, or Session
  removal.
- **Attached + background Pane observation**: active Control Mode and Plain
  PTY attachments tap raw bytes read-only via `PaneOutputTap` without mutating
  forwarded terminal bytes. Unattached primary Sessions are watched by the
  bounded `BackgroundOsc7501Observer` (max 64 Sessions, no capture, no resize,
  no screen buffer retention); `SessionWatcher` subtracts its internal client
  count from `attached_clients` so unattached Sessions never appear active.
- **Single-owner anti-ambiguity**: `OscStatusActivityProvider`
  (`capability_id: "osc7501"`) claims non-AGY, non-Claude OSC 7501 Panes
  (`codex`, SSH-nested CLIs, custom tools) and yields on AGY and Claude Panes so
  `AgyActivityProvider` and `ClaudeActivityProvider` stay sole specialized
  owners reading the same `Osc7501Store`.
- **Decoupled conversation binding**: OSC 7501 updates real-time execution and
  attention (`blocked` → `HumanBlocker` `Approval`/`Auth`/`Input`) even under a
  shared `agy server` where `coding_agent_binding` remains
  `unbound (shared_server_hook_crosstalk_fenced)`, without fabricating a
  `conversation_id`. When no OSC 7501 state exists, `AgyActivityProvider` maps
  verified `AgyProvider` activity (`Busy → Working`, `Idle → Idle`,
  `Waiting → Working + InputRequired`, `Unknown/fenced → Unknown`).

## Server projection (#3804)

The Agent publishes one level per Session for `server.agent.session-activity` —
a **notification**, deliberately separate from `server.agent.session-update`
because an Activity change is not Session interaction recency. The payload
carries `instance_id`, the Agent process `epoch`, a monotonic per-Session
`generation`, `state`, optional `attention`/`capability_id` and
`observed_at_ms` (`AgentSessionActivityPayload` in
`crates/nession-protocol`).

The Server keeps the level **in memory**, like `foreground_command`:

- a level for another Session incarnation, or a non-newer `(epoch,
  generation)`, is refused — a retried frame or a superseded socket cannot
  resurrect Activity;
- a new Agent epoch is accepted even at generation 1, so an Agent restart does
  not have to defeat the previous process's counter;
- the level never writes `last_activity`, `created_at` or `status`;
- an inventory update and an `agent.session.report`/force refresh preserve the
  level for the same incarnation, so a resync cannot clear a newer observation;
- admission is ordered (#4291): the Agent enqueues a new Session's inventory
  before its Activity level, and the outbox drains an inventory key before a
  pending Activity key. A level that still arrives before its row is held in a
  bounded per-incarnation slot and replayed — under the same fences — when the
  authoritative inventory admits the row, so an early level converges without
  waiting for a workload change or a reconnect; a removed Session's hold is
  dropped, never inherited;
- the projection is ephemeral: a restart, a removed Session or a legacy Agent
  has no level, which consumers render as `unknown`.

`session_to_info` is shared by `server.session.list` and the
`server.sessions.changed` push, so both carry an identical `activity` object.
The Agent restates its levels after a reconnect as part of the same full
resync that restates the Session inventory; no browser need be attached.

## Web/App presentation (#3804, #5807)

`SessionItem` reads the canonical `resolveSessionRowActivity` projection in
`web/src/product/session/model/sessionAttention.ts`, unifying
`executionBySession`, `coding_agent_binding`, open attention requests, and
legacy `session.activity` under one owner. A generic `shell` running claim never
overrides a specialized `coding_agent_binding` state (including live fenced
AGY with `activity: 'unknown'`). The fixed one-size glyph slot renders:
spinning `LoaderCircle` for `working`, quiet `Circle` for `idle`/`completed`,
warning `CircleAlert` for `input_required`, non-spinning `TriangleAlert` for
`failed`, and `CircleHelp` for `unknown` or offline/stale Agents.
`XtermEmulator` registers a safe OSC 7501 handler returning `true` so status
frames are absorbed cleanly without visual glitches or unsolicited PTY replies.

The row projects `unknown` whenever its Agent is offline or stale, even if the
last reported level was `working`; Agent reachability keeps its own existing
copy. Activity never rewrites recency, selects a row, opens a Capability Peek,
or adds a resting Capsule spinner. `session-item.md` owns the pattern contract;
`e2e/acceptance/cases/3804` proves it in Chromium at Web 1180/1024 and App
390/375 with touch.

## Explicit non-goals (P0/#3801/#3802/#3804)

- No second Claude/Codex status engine; #3801 consumes #3779.
- No shell prompt hook or OSC 133 integration; the process-group fallback is
  the current detector.
- No background-job, CPU, output-volume or attachment-based inference.
- No durable activity history and no new persistent store.
- No sorting/filtering by Activity; the list proves the basic reading first.
