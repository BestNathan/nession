# Session Events, Orthogonal Status Axes, and Attention Queue Architecture

How Nession produces, persists, delivers, and projects authoritative Session
events and human-blocking attention requests across Agent, Server, Web, and App
without collapsing independent state dimensions or introducing a parallel event
bus.

This document is the canonical architecture owner for Requirement
[#5581](https://github.com/BestNathan/nession/issues/5581) (*Session Event
System*) and Requirement
[#5658](https://github.com/BestNathan/nession/issues/5658) (*Project Sidebar
multi-select status filtering and persistent Needs attention section*).

| Package | Owner | Responsibility |
|---|---|---|
| Protocol contracts & codegen | `crates/nession-protocol/src/contracts/session/events_v1.rs`, `crates/nession-protocol-codegen/src/catalog.rs` | Canonical wire vocabulary (`server.session.event.publish`, `server.session.event.list`, `server.session.event.subscribe`, `server.session.event.ack`, `server.session.attention.act`), SSE frame constants, orthogonal axis enums, subscription/ACK DTOs, and deterministic detail sanitization/redaction |
| Agent producer & durable outbox | `crates/nession-agent/src/session/events.rs`, `crates/nession-agent/src/coding_agent.rs`, `crates/nession-agent/src/sync/session_watcher.rs`, `crates/nession-agent/src/connection/server_client.rs`, `crates/nession-agent/src/runtime.rs` | Runtime lifecycle events (`created`/`started`/`terminating`/`terminated`/`creation_failed`), Coding Agent binding/execution events (`binding.*`, `execution.*`), native provider state translation (`agy` ACP, `claude-code`, `codex`, `workflow`), false-positive exclusion, bounded disk-backed 0600 outbox with 7-day expiry, peer capability pause (`contract_not_supported`), and ACK-gated reconnect replay |
| Server durable log, subscriptions, projection & HTTP/SSE | `crates/nession-server/src/db/migration/m015_session_events.rs`, `crates/nession-server/src/db/migration/m016_event_subscriptions.rs`, `crates/nession-server/src/db/migration/m021_session_binding_projection.rs`, `crates/nession-server/src/events.rs`, `crates/nession-server/src/server/handler/server_session_event_{publish,list,subscribe,ack}_v1.rs`, `crates/nession-server/src/server/handler/server_session_attention_act_v1.rs`, `crates/nession-server/src/server/websocket.rs` | SQLite append log, 7-day idempotent dedup + expiry horizon, instance ownership validation, durable owner-scoped subscriptions + exclusive lease fencing + cumulative ACK, open attention request state, execution + `#5707` Coding Agent binding projection (single batch `IN (...)` lookup with offline `freshness = "stale"`), Project + Agent ACL isolation, CSRF/Origin checks, operational metrics, snapshot + offset recovery (`GET /api/v1/events`), and bounded SSE fan-out (`GET /api/v1/events/stream`) |
| Reverse proxy (SSE) | `deploy/nginx.conf.template` | Exact-match `location = /api/v1/events/stream` with `proxy_http_version 1.1`, `Connection ""`, `proxy_buffering off`, `proxy_cache off`, header forwarding (`Authorization`, `Origin`, `Last-Event-ID`), and 86400s streaming timeouts |
| Web & App consumption & selectors | `web/src/product/session/model/sessionAttention.ts`, `web/src/product/session/sessionEventStream.ts`, `web/src/product/session/hooks/useSessionAttention.tsx`, `web/src/app/patterns/` | Generated-contract HTTP/SSE clients (including durable subscription & ACK helpers), single live snapshot/stream reducer, orthogonal 4-axis row projection, independent `Needs attention` queue, per-Project multi-select filter facets, and non-blocking attention acknowledgement |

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
  ├── session_event_store_meta        (store_epoch, pruned_through_offset, high_watermark_offset, retention_hours, dedup_pruned_before_ms)
  ├── session_event_dedup_receipts    (7-day idempotent ledger + content hash)
  ├── session_events                  (monotonic server offset append log)
  ├── session_attention_requests      (current/recent request records, survives log retention)
  ├── session_execution_projections   (authoritative lifecycle/connectivity/execution projection)
  ├── event_subscriptions             (durable owner-scoped filters, filter_revision, start_position, store_epoch)
  └── event_consumer_offsets          (committed_offset, delivered_offset, exclusive lease_generation)
  │
  ├── WS Query/Command: server.session.event.{list,subscribe,ack} / server.session.attention.act
  └── HTTP/SSE:
        GET  /api/v1/events
        GET  /api/v1/events/stream                (ephemeral filters or durable subscription_id)
        POST /api/v1/events/subscriptions         (create)
        GET  /api/v1/events/subscriptions         (list)
        GET/DELETE /api/v1/events/subscriptions/{id}
        POST /api/v1/events/subscriptions/{id}/ack
        POST /api/v1/events/subscriptions/{id}/reset
  ▼
web (Web & App): LiveSessionAttentionProvider -> sessionAttention.ts pure selectors
```

Invariants:

1. **Generated contracts only.** TypeScript types come exclusively from
   `web/src/generated/protocol/core/server-session-event-{publish,list,subscribe,ack}/v1.ts`
   and `server-session-attention-act/v1.ts`. Handwritten mirror DTOs or parallel
   ad-hoc WebSocket push channels are forbidden. All Nession wire fields are
   `snake_case`, and server-assigned offsets travel as lossless decimal strings.
2. **One projection authority.** `EventService` owns durable offsets, dedup,
   subscriptions, exclusive leases, cumulative ACKs, attention request
   transitions, and Server-side execution/connectivity reconciliation;
   `sessionAttention.ts` owns pure client-side filtering, display precedence,
   and `Needs attention` queue derivation.
3. **Incarnation & ownership fencing.** Attention requests and lifecycle
   transitions bind to `(agent_id, session_id, instance_id)` plus `revision`.
   Server ingestion rejects events whose `agent_id` does not match the
   authenticated connection OR whose `instance_id` already belongs to a
   different `agent_id`. Killing, exiting, or replacing a Session incarnation
   cancels stale open requests so a recreated Session with the same name never
   inherits a predecessor's blocker. `session.creation_failed` refers to a
   reserved attempt UUID and never invents an active Session projection.
4. **No inferred completion.** Quiet terminal output or plain shell idle never
   emits `execution.completed`; only an explicit provider turn-end signal emits
   completion. Completion denotes turn end, not Session termination or verified
   business outcome.
5. **Compatibility & negotiation.** All Session Event units are independently
   versioned at v1 in the Server `ProtocolManifest`. Unsupported
   `contract_version` calls return unit-scoped `contract_not_supported` without
   dropping the WebSocket. If an older Server rejects
   `server.session.event.publish` with `contract_not_supported`, the Agent
   marks `peer_unsupported` on the outbox and pauses flushing on that
   connection until reconnect without blocking terminal I/O.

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
| **Workflow / system (`workflow`, `agent`, `server`)** | Explicit human gate (`approval_required`, `decision_required`, `auth_required`, `intervention_required`) | Gate satisfied/cancelled, fenced user `Dismiss` (`resolution_reason = "user_dismissed"`, distinct from read-only `Acknowledge` and `SourceConfirmResolve`), Session kill/termination/incarnation replacement | Background CI polling, retry timers, transient disconnect/reconnect |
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
  resolved, reconciled, dismissed, or cancelled.
- **Orphan attention reconciliation & stale OSC 7501 retirement (`#5830`).**
  - Agent `SessionEventProducer` normalizes provider aliases (`claude` ↔
    `claude-code`, `agy` aliases) and closes generic `osc7501:*` blockers on
    the same `instance_id` when a specialized provider resumes `Running`/`Idle`.
  - `CodingAgentObserver`'s `PendingBindingEmit::AttentionResolved` always
    closes its previously opened blocker even when `next_activity` transitions
    to `unknown`, and emits an authoritative `permissions_reconciled_empty`
    signal once when a verified `Busy`/`Idle` observation has zero pending
    permissions.
  - On Server, `EventService::reconcile_orphaned_attention_on` converges stale
    open non-permission (`osc7501:*`, `input_required`, `permission_required`,
    `startup_*`) requests on verified `ExecutionStarted (running)`,
    `ExecutionCompleted`, `ExecutionInterrupted`/`ExecutionFailed`,
    `SessionStarted (idle)`, and `Binding (busy|idle, waiting_reason: null)`
    transitions while emitting canonical `attention.resolved` events. Explicit
    pending canonical `perm:` approvals are **preserved** until resolved by the
    provider, `permissions_reconciled_empty`, or `process_absent`; `Workflow`
    and `Server` requests are never auto-closed.
  - `Osc7501Store` keeps independent per-source parsers (`AttachedTap` vs
    `BackgroundObserver`) with 1-to-1 overlap deduplication, and
    `BackgroundOsc7501Observer` keeps an attach grace window and performs
    attach-before-detach handoff so frames emitted during Session switches are
    not dropped. Stale `Osc7501State::Blocked` entries are retired (emitting
    `resolve_osc7501_blockers`) when a newer verified provider `Busy`/`Idle`
    observation arrives with zero pending permissions.
- **Fenced user `Dismiss` action (`#5830`, preserving `#5658 SC-06`).**
  - `SessionAttentionAction::Acknowledge` remains strictly read-only and never
    removes a request from `Needs attention`.
  - `SessionAttentionAction::Dismiss` gives authenticated callers with Session
    ACL a revision- and instance-fenced escape hatch for manually handled or
    stuck requests (`resolution_reason = "user_dismissed"`), emitting a
    canonical `Server`/`Observed` `attention.resolved` stream event.
  - Browser WebSocket connections remain forbidden from supplying `authority`
    for `SourceConfirmResolve` / `SourceConfirmCancel`
    (`source_confirmation_required`).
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

## 6. Event taxonomy and producer / transition matrix (#5581 SC-02)

| Family | Event types (`msg_type` / `event_type`) | Authoritative owner | Transition notes |
|---|---|---|---|
| **Lifecycle** | `session.created`, `session.started`, `session.terminating`, `session.terminated`, `session.creation_failed` | Agent runtime (`server_client.rs`, `session_watcher.rs`) + Server kill/gone confirmation | `created` (`starting`) → `started` (`active`); `creation_failed` uses a reserved attempt UUID and creates no active projection; `terminating` precedes kill; `terminated` cancels open attention. |
| **Connectivity** | `connectivity.disconnected`, `connectivity.reconnected`, `connectivity.unreachable` | Server (`websocket.rs`, `server_agent_register_v1.rs`) | Independent of Session lifecycle; disconnect never resolves open attention. |
| **Execution** | `execution.submitted`, `execution.started`, `execution.completed`, `execution.failed`, `execution.interrupted` | Coding Agent endpoint (`coding_agent.rs`) + native provider producer (`events.rs`) | Keyed per `execution_ref` (distinct turn identity); `causation_id` links `started` to `submitted`. Quiet PTY output never emits `execution.completed`. |
| **Attention** | `attention.required`, `attention.resolved` | Native provider / workflow (`events.rs`) | Keyed by stable `attention_ref` with reason (`approval`, `input`, `auth`, `update`, `resource`, `blocked`, `unknown`). |
| **Binding** | `binding.established`, `binding.invalidated`, `binding.restored` | Coding Agent endpoint (`coding_agent.rs`) | Emitted on `enter` (`new` → `established`, `resume` → `restored`) and `exit` (`invalidated`). |

> **Test fixture caveat:** Deterministic Coding Agent and runtime test fixtures
> verify ordering, identity separation, fault recovery, and protocol invariants
> locally; they do **not** claim live third-party provider qualification.

## 7. Durable subscriptions, lease fencing, ACK, and operational bounds (#5581 SC-04..SC-06)

- **Filter semantics:** `project_ids`, `agent_ids`, `instance_ids`, and
  `event_types` evaluate OR within each dimension and AND across dimensions.
  Empty filters match all events within the caller's ACL. Changing a durable
  subscription's filter requires explicit `/reset` and increments
  `filter_revision`.
- **Resume & lease fencing:**
  - Ephemeral streams support `start=latest`, `start=earliest`, `after_offset`,
    and browser `Last-Event-ID`.
  - Durable subscriptions (`subscription_id=...`) **always** resume from SQLite
    `committed_offset` and ignore browser `Last-Event-ID`.
  - Connecting a durable stream acquires an exclusive monotonic
    `lease_generation` and immediately cancels any superseded active stream.
- **Cumulative ACK & Checkpoints:**
  - Skipped non-matching offsets emit `session.event.checkpoint` frames so
    consumers can advance past filtered ranges.
  - `POST /api/v1/events/subscriptions/{id}/ack` (and WS
    `server.session.event.ack`) rejects stale `lease_generation` (`409
    stale_lease`), `store_epoch` mismatch (`410 store_epoch_mismatch`), future
    offsets past `delivered_offset` (`400 invalid_ack`), and cursor regressions
    (`400 invalid_ack`). Repeated ACK at `committed_offset` returns
    `idempotent: true`.
- **Retention & recovery:** Default retention is 72h (configurable 24–72h).
  `pruned_through_offset` persists even when `session_events` is empty. Dedup
  receipts persist for 7 days and advance `dedup_pruned_before_ms` on cleanup;
  Agent outbox retires unacked events older than 7 days with `expired_drops` and
  `source_gap_before: true`. Expired cursors return `410 Gone` (`offset_expired`
  / `store_epoch_mismatch`) before SSE headers or a `session.event.reset_required`
  frame (`irrecoverable_history_gap: true`) mid-stream, then close.
- **Backpressure & limits:**
  - Agent outbox: `MAX_DURABLE_OUTBOX_EVENTS = 512`, `MAX_DURABLE_OUTBOX_BYTES =
    1 MiB`, `MAX_OUTBOX_FLUSH_BATCH = 16`, `DEFAULT_MAX_RETRY_AGE_MS = 7d`.
  - Server query/stream: `DEFAULT_EVENT_QUERY_LIMIT = 100`,
    `MAX_EVENT_QUERY_LIMIT = 500`, `MAX_SSE_STREAMS_PER_PRINCIPAL = 16`,
    `MAX_SUBSCRIPTIONS_PER_PRINCIPAL = 64`, `SSE_STREAM_QUEUE_CAPACITY = 32`,
    `DEFAULT_SSE_SLOW_CONSUMER_TIMEOUT = 5s`, `SSE_HEARTBEAT_INTERVAL = 15s`.
  - No DB transaction is held across network writes or SSE channel waits.
- **Operational metrics:**
  - Agent (`SessionEventOutboxHealth`): `pending_events`, `pending_bytes`,
    `oldest_pending_age_ms`, `degraded_drops`, `expired_drops`,
    `persistence_errors`, `acked_events`, `retried_events`, `next_gap_pending`,
    `peer_unsupported`.
  - Server (`EventServiceMetricsSnapshot`): `events_ingested`,
    `ingestion_duplicates`, `ingestion_conflicts`, `ingestion_failures`,
    `active_sse_streams`, `slow_consumer_disconnects`,
    `expired_cursor_rejections`, `retention_runs`, `retention_pruned_events`,
    `durable_subscriptions_active`, `max_consumer_lag_offsets`.

## 8. Explicitly deferred scope

> **Consumer note (`#5675`):** Timer's P0 `session` v1 Executor
> (`crates/nession-agent/src/timer/session_executor.rs`) consumes this
> canonical Session Event pipeline by `event_cursor`, falling back to
> authoritative snapshot reconciliation on expired cursors and never inferring
> turn completion from quiet terminal output or introducing a parallel event
> bus. See [`timer.md`](timer.md#5-p0-session-v1-executor--managed-session-lifecycle-5675).

The following items are **out of scope** for `#5581` and remain separate future
designs:

- Intelligence Control Plane (Task, Intent, Decision, Primary Conversation)
- Claude SDK integration or model wakeup triggers
- External notification channels (email, Slack, mobile push)
- Kafka or any standalone event-broker service
- New UI surfaces beyond `#5658`'s existing Sidebar queue/filters

## 9. Sidebar filtering & persistent `Needs attention` contract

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

## 10. Automatic Coding Agent binding projection (#5707)

Requirement [#5707](https://github.com/BestNathan/nession/issues/5707) extends
this single `#5581` pipeline (with zero parallel event bus or duplicate store)
to project automatic Coding Agent bindings alongside execution state:

- **Agent producer (`CodingAgentObserver`).** One coalescing observer per Agent
  (`crates/nession-agent/src/coding_agent_observer.rs`) reconciles live
  Sessions on lifecycle/mutation/hook-file-stat (`1s` metadata-only watch) and
  bounded `10s` periodic ticks (max concurrency `4`, backoff `2s..30s`). It
  maintains a separate `last_verified_conversation_ref` within each Session
  incarnation and emits `binding.established` / `binding.restored` /
  `binding.invalidated` and `attention.required` / `attention.resolved` only on
  genuine transitions (zero duplicate emits on unchanged polls, strict
  `session_instance_id` fencing).
- **Additive `SessionEventDetail::Binding` fields.** Optional
  `storage_scope_id`, `runtime_instance_id`, `binding_state`, `control_mode`,
  `activity`, `waiting_reason`, and `freshness` travel on the existing
  `binding.*` wire events and are sanitized through `sanitized()`.
- **Server batch projection (`m021_session_binding_projection`).** Thirteen
  nullable `binding_*` / `last_verified_*` columns on
  `session_execution_projections` persist the live binding separately from
  `last_verified_*` (invalidation clears live `binding_conversation_id` while
  preserving `last_verified_*` within the same incarnation).
  `EventService::batch_binding_projections` loads bindings for `server.session.list`,
  `client.sessions.list`, and `sessions.changed` broadcasts in a single SQLite
  `IN (...)` query (zero N+1 provider scans) and degrades `freshness` to
  `"stale"` when the hosting Agent is offline.
- **Web & App parity.** `SessionCodingAgentBindingProjection` is carried on
  `WebSessionInfo` and `SessionExecutionProjection`. The shared pure selector
  `resolveSessionCodingAgentBinding` in `sessionAttention.ts` fences by
  `session_instance_id`, degrades `freshness` to `'stale'` offline, and feeds
  both `projectOrthogonalSessionStatus` and `SessionDetails`.
