---
title: "Session events, orthogonal status axes and attention queue ownership"
description: "Canonical Session Event System foundation (#5581) and Project Sidebar multi-select filtering plus persistent Needs attention queue (#5658): Agent 0600 durable outbox, Server SQLite append log and projections, 4-axis display precedence, provider blocker capability matrix, Project ACL and redaction"
topic: engineering
categories: ["agent", "architecture", "ownership", "protocol", "recovery", "security", "server", "session", "web"]
status: verified
created_at: 2026-12-23T12:43:00Z
updated_at: 2026-12-23T12:43:00Z
sources: ["https://github.com/BestNathan/nession/blob/38f609b9d2df1d387ee3a9cf649b715ea9bf1456/docs/architecture/session-events-and-attention.md", "https://github.com/BestNathan/nession/blob/38f609b9d2df1d387ee3a9cf649b715ea9bf1456/crates/nession-protocol/src/contracts/session/events_v1.rs", "https://github.com/BestNathan/nession/blob/38f609b9d2df1d387ee3a9cf649b715ea9bf1456/crates/nession-agent/src/session/events.rs", "https://github.com/BestNathan/nession/blob/38f609b9d2df1d387ee3a9cf649b715ea9bf1456/crates/nession-server/src/events.rs", "https://github.com/BestNathan/nession/blob/38f609b9d2df1d387ee3a9cf649b715ea9bf1456/web/src/product/session/model/sessionAttention.ts", "https://github.com/BestNathan/nession/issues/5581", "https://github.com/BestNathan/nession/issues/5658", "https://github.com/BestNathan/nession/pull/5672"]
---

# Session events, orthogonal status axes and attention queue ownership

## Decision

Nession persists and projects authoritative Session execution transitions and
human-blocking attention requests through one canonical, generated protocol and
storage pipeline rather than heuristic terminal silence timers or parallel UI
DTOs ([#5581](https://github.com/BestNathan/nession/issues/5581),
[#5658](https://github.com/BestNathan/nession/issues/5658)):

1. **Single-owner wire and storage authority.**
   - `nession-protocol` (`events_v1.rs`) owns the canonical snake_case contracts
     (`server.session.event.publish`, `server.session.event.list`,
     `server.session.attention.act`) and code-generated TypeScript bindings.
   - `nession-agent` (`SessionEventProducer` + `0600` disk-backed
     `SessionEventOutbox`) translates native capability/workflow signals, writes
     events before WebSocket transmission, removes entries only on Server
     `SessionEventPublishReceipt`, replays unacknowledged events across
     reconnects, and bounds offline overflow with explicit `source_gap_before`
     accounting without blocking PTY/tmux IO.
   - `nession-server` (`EventService`, migration `m015_session_events`) owns the
     monotonic SQLite append log (`session_events` + `store_epoch`), a 7-day
     idempotent dedup ledger (`session_event_dedup` with payload-hash conflict
     refusal), durable open attention records (`session_attention_requests` that
     survive 24–72h event-log retention pruning), active execution projections
     (`session_execution_projections`), and bounded 32-frame per-subscriber
     HTTP/SSE streaming (`GET /api/v1/events` and `GET /api/v1/events/stream`).
   - Web and App share one reducer (`sessionAttentionState.ts`) and one pure
     selector model (`sessionAttention.ts`).

2. **Four orthogonal status axes and display precedence.**
   Session status separates `lifecycle` (`active`, `terminated`),
   `connectivity` (`online`, `degraded`, `offline`, `unknown`), `execution`
   (`running`, `waiting`, `idle`, `completed`, `failed`, `unknown`), and
   `attention` (zero or more open `SessionAttentionRequest` records per
   incarnation).
   - Display precedence resolves strictly as `attention > offline > execution`.
   - When an Agent is `offline` or unreachable, live `execution` clamps to
     `unknown` (never fabricating live `running` or `idle`), while already-open
     `attention` requests remain retained with explicit stale-connectivity
     metadata rather than silently resolving.
   - Multiple open requests on one Session incarnation aggregate onto a single
     row in `Needs attention` (ordered `urgent > longest waiting > deterministic
     ID`), and optional user `Acknowledge` marks read state only; resolution
     requires authoritative source confirmation or confirmed incarnation
     termination/replacement.

3. **Provider capability matrix and false-positive exclusion.**
   Only structured human blockers (`agy` ACP permission/question/auth waits,
   `claude-code` permission/question/auth hooks, `codex` approval/input gates,
   and explicit `workflow` release/decision gates) emit `attention.required`.
   Automatic tool execution, model streaming, rate-limit/network retry backoff,
   background CI checks, plain shell prompts (`execution: idle`), and
   unobservable/unsupported adapters (`execution: unknown`) never enter
   `Needs attention`.

4. **Security, Project ACL, and deterministic redaction.**
   - `GET /api/v1/events` and `GET /api/v1/events/stream` authenticate strictly
     via `Authorization: Bearer` headers (`fetch` stream reader on clients); URL
     query tokens are rejected with `401 Unauthorized`.
   - Snapshots, delta events, Project distinct-Session counts, and
     `server.session.attention.act` enforce Project ACL boundaries; live SSE
     subscribers terminate immediately on grant revocation, and cross-project or
     stale-revision/stale-instance actions fail closed.
   - `SessionEventDetail::sanitized()` strips ANSI/OSC/control sequences,
     enforces bounded field lengths, and redacts bearer credentials, secret
     key/value assignments, URL userinfo, and secret URL query parameters before
     SQLite persistence or fan-out.

## Context and evidence

Implemented in [PR #5672](https://github.com/BestNathan/nession/pull/5672)
(`38f609b9d2df1d387ee3a9cf649b715ea9bf1456`) for Requirement
[#5658](https://github.com/BestNathan/nession/issues/5658), delivering the
required [#5581](https://github.com/BestNathan/nession/issues/5581) Session
Event System foundation slice and canonical architecture reference
[`docs/architecture/session-events-and-attention.md`](https://github.com/BestNathan/nession/blob/38f609b9d2df1d387ee3a9cf649b715ea9bf1456/docs/architecture/session-events-and-attention.md):

- Rust unit suites verify protocol snake_case serialization and secret/ANSI
  redaction (`nession-protocol`, 237 passed), Agent 0600 outbox durability,
  dropped-ACK replay, bounded overflow and false-positive blocker exclusion
  (`nession-agent`, `session::events`), and Server SQLite restart/retention
  survival, `OFFSET_EXPIRED` / `STORE_EPOCH_MISMATCH` recovery, Project ACL,
  live SSE revocation, query-token `401` refusal, and revision/incarnation
  fencing (`nession-server`, `events`).
- Web unit, integration (221 files / 2,148 tests), and real Chromium Playwright
  verification (`sidebar-session-attention.spec.ts` across Web `1180×800`,
  `1024×768` and App `390×844`, `375×812`) verify the independent
  `Needs attention` queue, collapsed rail shortcut, and unified 280×360
  anchored non-modal Filters Popover.

## Related knowledge

- [Session Activity ownership](session-activity-ownership.md) — Agent-side live
  Pane observation (`SessionActivityCoordinator`), which feeds observed runtime
  signals into `SessionEventProducer` without acting as a durable event ledger.
- [Web Session-first navigation, reserved rail and explicit experience mode](../web/web-session-first-navigation-reserved-rail-and-explicit-experience-mode.md) —
  how the Web Sidebar, 56px reserved rail, and App Sessions surface present the
  persistent `Needs attention` queue and multi-select Filters Popover.
- [Unified overlay and operation surface system](../web/unified-overlay-and-operation-surface-system.md) —
  the non-modal anchored Popover role and Experience-scoped token sizing used by
  `SessionFiltersPopover`.

## Limits / when to revisit

- Per-Project multi-select filter selections (`nession.sidebar.sessionFilters`)
  are browser-local UI preferences and deliberately stay separate from
  Server-persisted shared `SessionAttentionRequest` state; revisit if account-wide
  cross-device filter preference sync is introduced.
- P0/P1 scopes `Needs attention` to Project-aware Session navigation (`All
  projects` or selected Project) rather than a cross-product global inbox or
  bulk-approval control plane; revisit only under a dedicated P2 Requirement.
