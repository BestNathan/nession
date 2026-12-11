---
title: "Shared Rust telemetry SDK foundation"
description: "Canonical optional Rust telemetry substrate: pinned OpenTelemetry, static class routing, bounded best-effort delivery, diagnostics and the #4505 migration boundary"
topic: engineering
categories: ["architecture", "telemetry", "observability", "runtime", "sdk"]
status: verified
created_at: 2026-12-11T08:38:20Z
updated_at: 2026-12-11T08:38:20Z
sources: ["https://github.com/BestNathan/nession/issues/5291", "https://github.com/BestNathan/nession/blob/f880a4075e0b1174fa821bb696ef3d1f3a86f4ff/docs/architecture/telemetry-sdk.md", "https://github.com/BestNathan/nession/blob/f880a4075e0b1174fa821bb696ef3d1f3a86f4ff/crates/nession-telemetry/src/lib.rs"]
---

# Shared Rust telemetry SDK foundation

## Decision

`crates/nession-telemetry` is the single optional, embeddable telemetry
substrate for Nession Rust processes. It owns bootstrap validation, static route
compilation, native OpenTelemetry handles, bounded export workers, diagnostics
and shutdown; product modules own instrument semantics and closed-enum attribute
vocabularies. It has no Nession business/runtime dependencies, never installs
global providers or a duplicate `tracing` subscriber, and creates no hidden
Tokio runtime.

- **Pinned native OpenTelemetry stack**: `opentelemetry`, `opentelemetry_sdk`
  and `opentelemetry-proto` at `0.33.1` with `prost` and a rustls-only hardened
  `reqwest` transport; `opentelemetry-otlp` is a version-alignment pin only.
  `internal-logs` stays disabled so OpenTelemetry internal tracing cannot
  re-enter a bridged subscriber during export errors.
- **Static class routing**: one effective policy per `Class`; a scope `ClassSet`
  unions enabled destinations, deduplicates by destination and canonical
  endpoint, takes the shortest compatible interval, and fails closed on durable
  delivery, delta temporality, unknown class/destination, unsupported signal,
  endpoint aliases and wildcard loops.
- **Independent cumulative readers**: each local snapshot and outbound
  destination collects from its own `ManualReader`, so repeated local snapshots
  never consume or reset outbound cumulative export.
- **Bounded best-effort delivery**: disabled by default and TLS by default (an
  insecure loopback exception only); endpoints reject userinfo, query
  credentials and fragments; redirects and proxies are off; secrets are redacted
  and sensitive OTLP attributes scrubbed; queue, batch, retry and shutdown are
  bounded.
- **Honest state and diagnostics**: snapshots distinguish `Disabled`, `NoData`,
  `Stale`, `Unsupported` and `Available` so a missing metric is never reported
  as a measured zero; `TelemetryStatus` is lock-free/bounded and emits no
  telemetry, keeping export failure observable without self-observation
  recursion.

## Context and evidence

- Requirement and acceptance: Issue #5291; SC-01..SC-06 accepted at source
  `9547d8337db90ee1aa1689ac438fc6f1e88c0698`, merged by PR #5298 as
  `f880a4075e0b1174fa821bb696ef3d1f3a86f4ff`.
- Canonical architecture and full migration inventory:
  `docs/architecture/telemetry-sdk.md` at the exact merged commit.
- Acceptance evidence covers deterministic contract/route tests, isolated
  loopback OTLP wire identity for metrics/logs/traces, bounded stress and
  adversarial security fixtures, a controlled benchmark with predeclared
  budgets, and the architecture/migration inventory.
- This article records the library foundation, not production process wiring.

## Migration boundary

- #4505 wires existing WS/Git/GitHub/OAuth process instrumentation to this SDK
  and migrates the existing metric definitions; production rollout belongs to
  that Issue.
- #4851 remains deferred: external infrastructure (`nitops`), UI,
  hot-reload/remote config, durable spooling and Browser RUM.
- No new permanent metric catalog or plugin/exporter registry is introduced;
  `crates/nession-runtime/src/metrics.rs` stays migration input.

## Related knowledge

- [WebSocket runtime observability and reliability](websocket-runtime-observability-and-reliability.md)
- [Nession WebSocket runtime architecture and message dispatch](nession-websocket-runtime-architecture-and-message-dispatch.md)
- [WebSocket execution budgets and backpressure](websocket-execution-budgets-and-backpressure.md)

## Limits / when to revisit

- Production wiring and deployment are not claimed; revisit when #4505 records
  actual process destinations and migrated instruments.
- The benchmark budgets are guardrails, not a production SLO.
- The OpenTelemetry pin is a deliberate compatibility boundary; upgrade it only
  as a coordinated migration with the pinned feature set and wire fixtures.
