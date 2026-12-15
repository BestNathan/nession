---
title: "WebSocket runtime observability and reliability"
description: "Bounded, owner-emitted WS telemetry: closed label enums, unit-carrying counters/gauges/histograms, an optional non-blocking bounded exporter, versioned diagnostic dashboards and a reproducible controlled-load baseline"
topic: engineering
categories: ["architecture", "websocket", "observability", "telemetry", "runtime", "reliability"]
status: verified
created_at: 2026-11-24T12:48:00Z
updated_at: 2026-12-15T11:00:00Z
sources: ["https://github.com/BestNathan/nession/issues/4437", "https://github.com/BestNathan/nession/issues/4505", "https://github.com/BestNathan/nession/blob/ead4ef4cda05317b068661f439407763b4eafb25/docs/architecture/websocket-runtime.md", "https://github.com/BestNathan/nession/blob/36bf67ef0d12546377d43ecfbddea266a71f4e2b/crates/nession-runtime/src/telemetry_sink.rs", "https://github.com/BestNathan/nession/blob/36bf67ef0d12546377d43ecfbddea266a71f4e2b/crates/nession-runtime/assets/grafana/provisioning/dashboards/nession-dashboards.yaml"]
---

# WebSocket runtime observability and reliability

## Decision

Telemetry is an **optional, bounded** contract owned by the runtime, not a
second SDK or an on-path dependency.

- **Labels are closed enums** for runtime, peer, transport, domain, direction,
  result and reason. There is no API that accepts a session, agent, request,
  connection, wire, path or command string, so a high-cardinality label cannot
  be written by accident. Units are carried by the metric definition.
- **Owners emit**: lanes emit admission accepted/refused/waited, task
  active/retained/reaped/panicked and request duration; the classified
  outbound emits accepted/refused/too-large/queued and finite write timeouts;
  the lifecycle emits settlement by bounded reason; ingress emits connection
  attempts/active; the Agent outbox emits latest-state coalescence.
- **Collection is bounded**: the default sink is a no-op; an exporter is a
  bounded channel whose `record` is a non-blocking `try_send` that drops and
  counts. A missing or stalled collector can never delay message handling.
- **Dashboards are versioned** for Overview, Request, Stream and Lifecycle and
  are validated against the metric catalog, so a panel cannot name an unemitted
  metric, a mismatched kind or an unbounded label.
- **Baseline before SLO**: a reproducible controlled-load run records the exact
  SHA, runner class, workload, fixed budgets, sample count, p50/p95/p99,
  memory, task/queue high-water and quiescent values. Candidate latency targets
  are not a production SLO.

## Evidence

- Approved design and Success Criteria: [Issue #4437](https://github.com/BestNathan/nession/issues/4437)
  and runtime telemetry integration [Issue #4505](https://github.com/BestNathan/nession/issues/4505)
  (PR #5320 squash-merged to `main` as `36bf67ef0d12546377d43ecfbddea266a71f4e2b`,
  5/5 SC Pass).
- `TelemetryMetricSink` (`crates/nession-runtime/src/telemetry_sink.rs`) bridges
  canonical WS runtime observations onto the shared native OpenTelemetry SDK
  scope `nession.ws.runtime` without double-emission, preserving `#4501`/`#4502`
  units, aggregation, and drop semantics while filtering out `nession_git_*`.
- Post-merge isolated Case (`Acceptance / Cases` run `49512207455`, Case Ingest
  `49514024590`, record `runs/2026-12-15/49512207455-1/4505/SC-02.json`) proved
  actual `nession-server` and `nession-agent` processes stream terminal output
  under slow and unreachable OTLP collector faults, recover exports, bound
  delivery queues (`queue_high_water = 16`), match trace/span IDs, and redact
  secrets.
- Executable dashboard proof (`sc03_dashboards_and_promql.rs`) validates
  importable Grafana provisioning and executes all 27 versioned PromQL queries
  across Overview, Request, Stream, and Lifecycle dashboards against an isolated
  real `prom/prometheus:v3.2.1` (`--web.enable-otlp-receiver`), distinguishing
  unemitted `ws_task_panicked` (`no_data`) from measured `ws_stream_progress_lag`
  (`0.0`).

## Related knowledge

- [Shared Rust telemetry SDK foundation](shared-rust-telemetry-sdk-foundation.md)
- [Nession WebSocket runtime architecture and message dispatch](nession-websocket-runtime-architecture-and-message-dispatch.md)
- [WebSocket execution budgets and backpressure](websocket-execution-budgets-and-backpressure.md)
- [WebSocket stream delivery and recovery](websocket-stream-delivery-and-recovery.md)
- [Session Activity ownership](session-activity-ownership.md)

## Limits / when to revisit

- Process-level OTLP wiring and isolated Prometheus/Grafana verification are
  complete at `36bf67ef0d12546377d43ecfbddea266a71f4e2b`; live production
  collector deployment (`nitops`) and `#4851` dynamic control-plane features
  remain out of scope.
- A metric absent from the collector is not zero; dashboards and the baseline
  must distinguish missing data from a zero value.
- No production probe and no production SLO are claimed.
