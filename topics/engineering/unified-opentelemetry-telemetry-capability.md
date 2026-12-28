---
title: "Unified OpenTelemetry telemetry capability"
description: "Multi-class telemetry routing, reusable policies, versioned Server/Agent hot-swap control plane, protected OTLP ingest with dedicated SQLite storage, provider usage adapters, and contextual Web/App UI"
topic: engineering
categories: ["architecture", "telemetry", "observability", "protocol", "server", "agent", "storage", "security", "web"]
status: verified
created_at: 2026-12-28T05:31:00Z
updated_at: 2026-12-28T05:31:00Z
sources: ["https://github.com/BestNathan/nession/blob/4e36dec1e9e0593dc0002bf52a76496bede543a7/docs/architecture/telemetry-capability.md", "https://github.com/BestNathan/nession/issues/4851", "https://github.com/BestNathan/nession/pull/5740"]
---

# Unified OpenTelemetry telemetry capability

## Decision

Nession's Telemetry Capability (`#4851`, merged in PR `#5740` as
`4e36dec1e9e0593dc0002bf52a76496bede543a7`) extends the single
`crates/nession-telemetry` SDK foundation (`#5291`, `#4505`) with dynamic
multi-Class routing, reusable Policies and Destinations, versioned Server/Agent
reconciliation, protected OTLP ingestion backed by a dedicated SQLite store,
version-pinned provider usage adapters, and a contextual Web/App console. No
second SDK, parallel metric registry, or global persistent navigation entry is
introduced.

- **Built-in Classes, single Policy binding, and safe route compilation**:
  each built-in Class (`runtime`, `business`) binds to exactly one effective
  Policy per node (inheriting global defaults or an explicit node override,
  including disable). `CompiledPlan::compile_for_node` unions and deduplicates
  overlapping memberships across a scope's `ClassSet`, selects the shortest
  compatible interval, rejects incompatible `scope_filter` merges, enforces
  deletion guards (`PolicyInUse`, `DestinationInUse`), and defaults to disabled
  with zero external destinations.
- **Zero-restart hot-swap and isolated live snapshots**:
  `Telemetry::apply_plan` atomically swaps outbound OTLP workers using a
  dedicated `export_reader` while keeping a permanent cumulative snapshot reader
  isolated for on-demand reads. Repeated local snapshots never reset counters
  or consume outbound exporter state, and missing/offline/stale/unsupported
  states remain explicit rather than fabricated zeros.
- **Versioned control plane (10 Protocol Units)**:
  `server.telemetry.{status,config.get,config.update,preview,test-destination,snapshot,history}`
  (implemented as individual versioned `server_telemetry_*_v1.rs` modules) and
  `agent.telemetry.{apply,snapshot,status}` ride over the existing authenticated
  control connection. Server persists desired state with monotonic CAS
  revisions, reconciles online/reconnecting Agents, marks offline Agents
  `pending`, and refreshes live Agent status via `agent.telemetry.status`.
  Agents enforce monotonic `applied_revision` fencing, validate locally, and
  persist last-good policy JSON plus bounded durable spool SQLite.
- **Protected OTLP data plane and dedicated SQLite ledger**:
  Server exposes authenticated HTTP/protobuf `/v1/logs` and `/v1/metrics`
  (`/v1/traces` returns `501`), verifying bearer/Agent tokens in constant time,
  sender identity against `nession.agent.id`, bounded body/decompression limits,
  and hop-loop prevention (`TELEMETRY_HOP_HEADER`). Dedicated WAL SQLite
  `telemetry.db` stores CAS config, write-only `telemetry_secret_refs` (never
  returned or logged), event ledger with `UNIQUE(source_namespace, event_id)`,
  conflict quarantine, atomic projections (`telemetry_usage_records`,
  `telemetry_work_intervals`, `telemetry_issue_executions`), metric snapshots,
  and per-sink forwarding outbox across `off`, `store_only`, `forward_only`,
  and `store_and_forward` modes. In `store_and_forward`, duplicate replays and
  conflict-quarantined batches do not enqueue forward outbox entries.
- **Provider adapters and business math**:
  version-pinned sanitized parsers (`parse_claude_transcript_v1`,
  `parse_codex_rollout_v1`, `parse_agy_usage_v1`) preserve native CLI
  ownership, report `Unsupported` explicitly for unknown schema versions, and
  handle dedup/fork/subagent/cumulative resets. Business math separates session
  lifetime from working/idle/unknown intervals, worker-seconds from union
  wall-clock concurrency, and issue lead/execution/review rollups with
  event-time backfill bucketing.
- **Contextual Web/App UI**:
  `TelemetryConsole` mounts inside a dialog from `SidebarServerStatus` (Server)
  and lazily inside a `<details>` disclosure in `AppAgentDetail` (Agent) with
  Overview, Live, Classes, Policies, and Destinations tabs, conflict banners,
  deletion guards, redacted auth display, and deterministic `/fixture/telemetry`.

## Context and evidence

- Parent requirement: [Issue #4851](https://github.com/BestNathan/nession/issues/4851)
- Implementation PR: [PR #5740](https://github.com/BestNathan/nession/pull/5740)
  (squash-merged to `main` as `4e36dec1e9e0593dc0002bf52a76496bede543a7`).
- Canonical architecture doc:
  [docs/architecture/telemetry-capability.md](https://github.com/BestNathan/nession/blob/4e36dec1e9e0593dc0002bf52a76496bede543a7/docs/architecture/telemetry-capability.md).
- PR-stage Acceptance (`SC-01`, `SC-02`, `SC-08`, `SC-09`, `SC-10`) passed at
  exact head `f95b39e3b5435e191cd57bffef02af198e33a286` (run `52230399838`,
  `CI / Quality Gate` run `52219546164` attempt 2).
- Controlled benchmark (`sc09_capability_benchmark`) confirmed non-blocking
  hot-path isolation: p99 baseline=125ns (budget ≤50µs), hotswap=42ns
  (≤250µs), healthy_otlp=84ns (≤250µs), stalled_otlp=2792ns (≤500µs),
  `queue_high_water=65` (≤65 with 1 in-flight), `dropped_items=1936`,
  `spool_bounds.exhausted_rejects=8`.
- Source-aligned post-merge Acceptance Cases (`e2e/acceptance/cases/4851/SC-03..SC-07`)
  run on `main` SHA `4e36dec1e9e0593dc0002bf52a76496bede543a7`.

## Related knowledge

- [Shared Rust telemetry SDK foundation](shared-rust-telemetry-sdk-foundation.md)
- [WebSocket runtime observability and reliability](websocket-runtime-observability-and-reliability.md)
- [Nession WebSocket runtime architecture and message dispatch](nession-websocket-runtime-architecture-and-message-dispatch.md)

## Limits / when to revisit

- External collector infrastructure (`nitops`/`nsible`), Browser RUM capture,
  live three-provider account consumption, and `/v1/traces` HTTP ingestion are
  explicitly out of scope / deferred.
- Provider adapters assert fixture-pinned schema support only; live provider
  verification requires an owner-provisioned isolated account/runner.
- Revisit when external query backends, `/v1/traces` ingest, or production
  collector rollouts are authorized.
