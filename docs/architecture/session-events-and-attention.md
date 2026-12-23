# Session Events, Orthogonal Status Axes, and Attention Queue Architecture

How Nession produces, persists, delivers, and projects authoritative Session
events and human-blocking attention requests across Agent, Server, Web, and App
without collapsing independent state dimensions or introducing a parallel event
bus.

This document is the canonical architecture owner for the `#5581` Session Event
System foundation slice and Requirement
[#5658](https://github.com/BestNathan/nession/issues/5658) (*Project Sidebar
multi-select status filtering and persistent Needs attention section*).

| Package | Owner | Responsibility |
|---|---|---|
| Protocol contracts & codegen | `crates/nession-protocol/src/contracts/session/events_v1.rs`, `crates/nession-protocol-codegen/src/catalog.rs` | Canonical wire vocabulary (`server.session.event.publish`, `server.session.event.list`, `server.session.attention.act`), orthogonal axis enums, and deterministic detail sanitization/redaction |
| Agent producer & durable outbox | `crates/nession-agent/src/session/events.rs`, `crates/nession-agent/src/sync/session_watcher.rs`, `crates/nession-agent/src/connection/server_client.rs` | Native provider state translation (`agy` ACP, `claude-code`, `codex`, `workflow`), false-positive exclusion, bounded disk-backed 0600 outbox, and ACK-gated reconnect replay |
| Server durable log, projection & HTTP/SSE | `crates/nession-server/src/db/migration/m015_session_events.rs`, `crates/nession-server/src/events.rs`, `crates/nession-server/src/server/websocket.rs` | SQLite append log, idempotent dedup, open attention request state, execution projection, Project ACL isolation, snapshot + offset recovery (`GET /api/v1/events`), and bounded SSE fan-out (`GET /api/v1/events/stream`) |
| Web & App consumption & selectors | `web/src/product/session/model/sessionAttention.ts`, `web/src/product/session/sessionEventStream.ts`, `web/src/product/session/hooks/useSessionAttention.tsx`, `web/src/app/patterns/` | Single live snapshot/stream reducer, orthogonal 4-axis row projection, independent `Needs attention` queue, per-Project multi-select filter facets, and non-blocking attention acknowledgement |

The UI presentation and interaction rules for the Sidebar queue, row glyphs, and
anchored non-modal Filters Popover are owned by
[`docs/design/design-system/patterns/session-list.md`](../design/design-system/patterns/session-list.md),
[`docs/design/design-system/patterns/session-item.md`](../design/design-system/patterns/session-item.md),
and [`docs/design/design-system/patterns/overlay-surfaces.md`](../design/design-system/patterns/overlay-surfaces.md).

## 1. Single-owner pipeline

```text
native capability / workflow / lifecycle source
  │
  ▼
nession-agent: SessionEventProducer + SessionEventOutbox (0600 disk-backed)
  │  server.session.event.publish (v1, persist-before-send, ACK-gated removal)
  ▼
nession-server: EventService (SQLite WAL)
  ├── session_event_store_meta        (store_epoch)
  ├── session_event_dedup             (7-day idempotent ledger + payload hash)
  ├── session_events                  (monotonic server offset append log)
  ├── session_attention_requests      (current/recent request records, survives log retention)
  └── session_execution_projections   (authoritative lifecycle/connectivity/execution projection)
  │
  ├── WS Query/Command: server.session.event.list / server.session.attention.act
  └── HTTP/SSE: GET /api/v1/events & GET /api/v1/events/stream (Authorization: Bearer <token>)
  ▼
web (Web & App): LiveSessionAttentionProvider -> sessionAttention.ts pure selectors
```

Invariants:

1. **Generated contracts only.** TypeScript types come exclusively from
   `web/src/generated/protocol/core/server-session-event-{publish,list}/v1.ts`
   and `server-session-attention-act/v1.ts`. Handwritten mirror DTOs or parallel
   ad-hoc WebSocket push channels are forbidden.
2. **One projection authority.** `EventService` owns durable offsets, attention
   request transitions, and Server-side execution/connectivity reconciliation;
   `sessionAttention.ts` owns pure client-side filtering, display precedence,
   and `Needs attention` queue derivation. Web and App share the exact same
   model and anchored Popover pattern.
3. **Incarnation fencing.** Attention requests and lifecycle transitions bind to
   `(agent_id, session_id, instance_id)` plus `revision`. Killing, exiting, or
   replacing a Session incarnation (`instance_id` change or `gone` sync) cancels
   stale open requests so a recreated Session with the same name never inherits
   a predecessor's blocker.

## 2. Four orthogonal status axes and display precedence

Session status is decomposed into four orthogonal dimensions that are never
collapsed into a single enum or inferred from heuristic terminal idle timers:

| Axis | Canonical values | Meaning |
|---|---|---|
| **`lifecycle`** | `starting`, `live`, `exited`, `terminated`, `missing` | Existence of the Session incarnation |
| **`connectivity`** | `online`, `reconnecting`, `offline`, `stale` | Reachability of the hosting Agent / location |
| **`execution`** | `running`, `idle`, `completed`, `failed`, `unknown` | Authoritative workload execution state |
| **`attention`** | `open` (`SessionAttentionRequest` set) or `none` | Explicit human blocker requiring user input, approval, authentication, decision, or intervention |

### Display precedence and orthogonal clamping

1. **Offline clamping without false resolution.** When `connectivity` is
   `offline`, `reconnecting`, or `stale`, `execution` clamps to `unknown`
   (preventing stale `running` spinners or fake `idle` badges while the Agent is
   unreachable). Any open `attention` request **remains open** and is marked
   with stale connectivity metadata rather than silently cleared.
2. **Primary visual indicator precedence.** A row's primary indicator resolves
   in strict order:
   ```text
   open attention  >  offline / degraded connectivity  >  execution state
   ```
   Secondary context (such as `Offline · last known need` when an Agent drops
   with an open request) remains accessible in row metadata and the attention
   banner without displacing the blocker.
3. **Multi-request aggregation.** Multiple open `SessionAttentionRequest`
   records on one Session aggregate into **one** row in `Needs attention`
   (`openRequests.length` badge, highest severity first:
   `urgent > high > normal`, then latest `updated_at`), so a noisy Session never
   duplicates itself in navigation.

## 3. Provider capability matrix and false-positive exclusion

Only authoritative human-blocking signals open a `SessionAttentionRequest`.
Transient automation states update `execution` (or remain `unknown`) and **must
not** enter `Needs attention`:

| Source / Provider | Authoritative `attention.opened` triggers | Authoritative resolution triggers | Excluded from `attention` (zero false positives) |
|---|---|---|---|
| **Antigravity (`agy` ACP)** | Structured ACP permission/approval prompt, user question/input wait, interactive auth challenge | Prompt answered/cancelled, new running turn for same/newer revision, Session exit/kill | Automatic tool execution, model streaming, rate-limit backoff, subagent wait |
| **Claude Code (`claude-code`)** | Hook/transcript permission prompt, `AskUserQuestion` / plan approval wait, OAuth/login blocker | User input/approval hook, resumed assistant/tool turn, Session exit/kill | `running` tool/turn progress, automatic retry/compaction, ordinary idle prompt after normal turn completion (`execution: idle`) |
| **Codex (`codex`)** | Explicit command/patch approval wait, sandbox escalation prompt, user input request | Approval/rejection submitted, resumed turn execution, Session exit/kill | Background command execution, rate-limit/network retry backoff |
| **Workflow / system (`workflow`, `agent`, `server`)** | Explicit human gate (`approval_required`, `decision_required`, `auth_required`, `intervention_required`) | Gate satisfied/cancelled, user `Acknowledge` (`server.session.attention.act`), Session kill/termination/incarnation replacement | Background CI polling, retry timers, transient disconnect/reconnect |
| **Generic shell / unsupported TUI** | None unless an explicit structured hook publishes an attention request | Explicit hook resolution, user `Acknowledge`, Session kill/exit | Plain shell prompt (`$`, `%`, `#`), quiet PTY output, interactive TUI redraws (`execution: unknown`) |

## 4. Durability, idempotency, retention, and bounded recovery

### Agent durable outbox (`SessionEventOutbox`)

- Events are written to a `0600` local disk outbox before WebSocket transmission
  and removed **only** when the Server returns a `SessionEventPublishReceipt`
  (`Accepted` or `Duplicate`).
- If the connection drops before ACK receipt — including after the Server has
  already committed the row — reconnect replays the pending `event_id` entries
  in causal order.
- Outbox capacity is strictly bounded in record count and serialized bytes. If
  an extended offline partition overflows the local budget, the oldest
  non-critical execution transitions compact first without blocking PTY/tmux IO
  or terminal responsiveness, recording `source_gap_before: true` on the next
  emitted event so Server and UI surface explicit degraded continuity.

### Server SQLite persistence and retention (`EventService`)

- **`store_epoch` + monotonic `offset`.** `session_event_store_meta` initializes
  a persistent UUID `store_epoch`. Every accepted event receives the next
  SQLite monotonic `offset` inside a write transaction.
- **7-day idempotency ledger.** `session_event_dedup` stores `(agent_id,
  event_id, payload_hash, offset, recorded_at)` for 7 days (`604,800,000 ms`),
  surviving normal 24–72h `session_events` log pruning:
  - Same `(agent_id, event_id)` + identical canonical `payload_hash` returns
    `Duplicate { existing_offset }` without advancing `offset` or re-triggering
    transitions.
  - Same `(agent_id, event_id)` + different `payload_hash` is rejected with
    `ConflictingDuplicate` without mutating stored state.
- **Independent open-attention survival.** `prune_retained_events` (clamped to
  the 24–72h window, default 72h, running periodically on the Server) prunes
  aged rows from `session_events` and resolved historical rows while
  **preserving all open `session_attention_requests`** regardless of age until
  resolved, cancelled, or acknowledged.
- **Snapshot & offset recovery (`OFFSET_EXPIRED` / `STORE_EPOCH_MISMATCH`).**
  - Calling `server.session.event.list` or `GET /api/v1/events` without
    `after_offset` returns an authoritative snapshot (`store_epoch`,
    `head_offset`, `open_attention`, `projections`, `project_attention_counts`).
  - Calling with a valid `store_epoch` and retained `after_offset` returns
    ordered delta events (`offset > after_offset`).
  - Calling with a mismatched `store_epoch` or an `after_offset` older than the
    earliest retained event returns structured `reset_required` (`HTTP 410 Gone`
    on `/api/v1/events` and `/api/v1/events/stream` with `STORE_EPOCH_MISMATCH`
    or `OFFSET_EXPIRED`) plus a fresh authoritative snapshot so clients re-sync
    in one step without ghost open requests.

### Bounded SSE streaming (`GET /api/v1/events/stream`)

- Each live SSE subscriber owns an isolated bounded 32-frame channel and
  per-user / global active-stream quota guard (`StreamQuotaGuard`).
- If a slow consumer falls behind its 32-frame buffer, only that subscriber
  receives a `reset_required` (`STREAM_LAGGED`) snapshot frame (or terminates
  for immediate snapshot reconnect); healthy subscribers and WebSocket control
  traffic are completely unaffected.

## 5. Security, Project ACL, and credential redaction

1. **Header-only bearer auth on HTTP/SSE.** `GET /api/v1/events` and
   `GET /api/v1/events/stream` require `Authorization: Bearer <token>` (matching
   WebSocket session/PAT verification). Any `?token=` / `?access_token=` URL
   query parameter is rejected immediately with `401 Unauthorized` so bearer
   credentials never leak into access logs, browser history, or referrers. Web
   and App consume the SSE endpoint via `fetch()` (`sessionEventStream.ts`)
   with the `Authorization` header rather than native `EventSource` query URLs.
2. **Project ACL filtering and live revocation.**
   - Non-admin users only receive snapshots, events, projections, attention
     requests, and `project_attention_counts` for Projects in their resolved
     accessible Project set (plus unassociated Sessions on Agents they are
     authorized to observe).
   - `server.session.attention.act` verifies access to the target Session's
     current Project before mutating state.
   - Live SSE subscribers re-evaluate Project authorization per frame and emit
     `reset_required` (`ACL_CHANGED`) with a freshly filtered snapshot whenever
     the user's accessible Project set changes or a Session moves out of an
     accessible Project, immediately revoking unauthorized open items on the
     client.
3. **Deterministic sanitization and secret redaction.**
   `SessionEventDetail::sanitized()` runs at protocol boundary ingestion before
   SQLite persistence or broadcast:
   - Strips ANSI CSI/OSC escape sequences and ASCII/Unicode control characters;
   - Redacts bearer headers, known secret key/token prefixes (`sk-`, `ghp_`,
     `github_pat_`, `glpat-`, `xox[baprs]-`, `AKIA...`), `key=value` / `key:
     value` credential assignments, URL userinfo (`scheme://[REDACTED]@host`),
     and secret URL query parameters (`?token=[REDACTED]`);
   - Enforces strict character length bounds on `summary`, `prompt`, and
     `context`.

## 6. Sidebar filtering & persistent `Needs attention` contract

- **`Needs attention` queue independence (`SC-01`, `SC-06`, `SC-07`).**
  `buildNeedsAttentionQueue` derives the persistent queue above the ordinary
  `Sessions` list scoped to the active Project view (`All projects` vs selected
  `Project`). Ordinary list status/provider/agent facets (`SessionFilterSet`)
  and list grouping modes (`list`, `project`, `agent`, relationship tree) **do
  not** hide open items in `Needs attention`. Only explicit Project scope and
  active text search scope it; when an active search query hides open items in
  the current Project scope, the section header surfaces `N hidden by search`.
- **Multi-select facet semantics (`SC-01`).**
  `filterOrdinarySessions` evaluates OR within each facet dimension
  (`sessionStatuses`, `providers`, `agentIds`, `agentStatuses`) and AND across
  distinct non-empty dimensions, persisted per Project key (`__all__` or
  `project:<id>`) in `localStorage` (`nession.sidebar.sessionFilters.v1`).
- **Unified Web & App anchored non-modal Filters Popover.**
  Both Web and App render `SessionFiltersPopover` (`modal={false}`,
  `initialFocus={false}`, token-sized `280px` width and `360px` max-height with
  viewport collision avoidance), keeping the Sidebar and mounted Terminal live
  without backdrop, `inert`, or focus trapping.
