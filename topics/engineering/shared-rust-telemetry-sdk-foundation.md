---
title: "Shared Rust telemetry SDK foundation"
description: "Canonical optional Rust telemetry substrate and #4505 process bootstrap: pinned OpenTelemetry, static class routing, bounded best-effort delivery, redacted config and diagnostics"
topic: engineering
categories: ["architecture", "telemetry", "observability", "runtime", "sdk"]
status: verified
created_at: 2026-12-11T08:38:20Z
updated_at: 2026-12-28T05:31:00Z
sources: ["https://github.com/BestNathan/nession/issues/5291", "https://github.com/BestNathan/nession/issues/4505", "https://github.com/BestNathan/nession/blob/f880a4075e0b1174fa821bb696ef3d1f3a86f4ff/docs/architecture/telemetry-sdk.md", "https://github.com/BestNathan/nession/blob/36bf67ef0d12546377d43ecfbddea266a71f4e2b/docs/architecture/telemetry-sdk.md", "https://github.com/BestNathan/nession/blob/36bf67ef0d12546377d43ecfbddea266a71f4e2b/crates/nession-telemetry/src/bootstrap.rs"]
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

- Foundation requirement and acceptance: Issue #5291; SC-01..SC-06 accepted at
  source `9547d8337db90ee1aa1689ac438fc6f1e88c0698`, merged by PR #5298 as
  `f880a4075e0b1174fa821bb696ef3d1f3a86f4ff`.
- Runtime integration and acceptance: Issue #4505; SC-01..SC-05 accepted 5/5
  (PR #5320 squash-merged to `main` as
  `36bf67ef0d12546377d43ecfbddea266a71f4e2b`, post-merge SC-02 Case run
  `49512207455` / Case Ingest `49514024590`).
- Canonical `[telemetry]` bootstrap (`TelemetryRuntimeConfig` in
  `crates/nession-telemetry/src/bootstrap.rs`) wires the SDK once per process at
  Server, Agent, standalone MCP, and CLI embedding composition roots with
  default-off behavior, explicit `NESSION_TELEMETRY_*` overrides (ignoring
  ambient `OTEL_*`), redacted `SecretString` auth, and single-owner scopes
  (`nession.ws.runtime`, `nession.git.capability`, `nession.auth.oauth`).
- Canonical architecture and migration inventory:
  `docs/architecture/telemetry-sdk.md` at `36bf67ef0d12546377d43ecfbddea266a71f4e2b`.

## Migration boundary

- #4505 completed runtime composition for Server/Agent/MCP, WS runtime
  metrics/traces/logs, Git/GitHub typed lifecycle guards (`#4459`), MCP OAuth
  bounded telemetry/redaction, and real Prometheus v3.2.1 executable Grafana
  dashboards.
- #4851 delivered the dynamic control plane, protected OTLP ingest, dedicated
  SQLite ledger/spool, provider usage adapters, and contextual Web/App UI in PR
  #5740 (`4e36dec1e9e0593dc0002bf52a76496bede543a7`); see
  [Unified OpenTelemetry telemetry capability](unified-opentelemetry-telemetry-capability.md).
  External infrastructure (`nitops`), `/v1/traces` ingest, and Browser RUM
  remain deferred.
- No second SDK, alternate metric registry, or duplicate global provider is
  installed; legacy `crates/nession-runtime/src/metrics.rs` definitions stay
  bridged without double-emission.

## Related knowledge

- [Unified OpenTelemetry telemetry capability](unified-opentelemetry-telemetry-capability.md)
- [WebSocket runtime observability and reliability](websocket-runtime-observability-and-reliability.md)
- [Nession WebSocket runtime architecture and message dispatch](nession-websocket-runtime-architecture-and-message-dispatch.md)
- [WebSocket execution budgets and backpressure](websocket-execution-budgets-and-backpressure.md)

## Limits / when to revisit

- Production collector rollout and `nitops` infrastructure are not claimed;
  revisit when production OTLP collector deployment or `#4851` control-plane
  features are authorized.
- The benchmark budgets are guardrails, not a production SLO.
- The OpenTelemetry pin is a deliberate compatibility boundary; upgrade it only
  as a coordinated migration with the pinned feature set and wire fixtures.
