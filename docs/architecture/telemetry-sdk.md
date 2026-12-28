# Shared Rust Telemetry SDK Architecture and Migration Inventory

**Status:** Canonical architecture for `#5291` (SDK foundation) and `#4505` (runtime telemetry integration).
**Code owners:** `crates/nession-telemetry`, `crates/nession-runtime`, `crates/nession-server`, `crates/nession-agent`, `crates/nession-mcp`
**Scope boundary:** `#5291` delivers the shared native OpenTelemetry SDK substrate; `#4505` wires single-process bootstrap composition in Server, Agent, standalone MCP, and supported CLI embedding paths, migrates WS runtime and Git/GitHub adapters, instruments embedded MCP OAuth, and delivers executable PromQL + importable Grafana provisioning. External infrastructure (`nitops`), live production collector deployment, UI, hot-reload/remote config, durable spooling, and Browser RUM remain deferred to `#4851`. No live production deployment claim is made here.

---

## 1. Ownership and Dependency Boundaries

`crates/nession-telemetry` is the single shared, optional, embeddable Rust telemetry substrate for Nession:

- **Zero Nession business/runtime dependencies:** `nession-telemetry` does not depend on `nession-runtime`, `nession-protocol`, `nession-server`, `nession-agent`, `nession-mcp`, `nession-git`, or `nession-github`, preventing dependency cycles.
- **One canonical process-owned composition:** The process composition owner builds a [`Telemetry`](../../crates/nession-telemetry/src/provider.rs) handle via `TelemetryBuilder` and injects it into modules. The SDK never calls `opentelemetry::global::set_*_provider`, never installs a duplicate global `tracing` subscriber, and never creates hidden Tokio runtimes.
- **Native OpenTelemetry handles, no wrapper explosion:** Modules obtain native `opentelemetry::metrics::Meter`, `opentelemetry_sdk::logs::SdkLogger`, and `opentelemetry_sdk::trace::SdkTracer` handles scoped by registered `ScopeSpec`. The SDK owns bootstrap validation, route compilation, cardinality/stream bounds, readers, bounded export, and teardown; business modules own instrument semantics and closed-enum attribute vocabularies.
- **No new permanent metric catalog or exporter registry:** Existing metric definitions in `crates/nession-runtime/src/metrics.rs` remain migration input for `#4505`. The SDK does not introduce a dynamic plugin/exporter registry.

---

## 2. Pinned OpenTelemetry Dependencies and Spike Findings

Verified on the repository Rust toolchain (`rustc 1.96.0`) with minimal native Linux/macOS features (no OpenSSL, no `tonic` gRPC stack, no ambient blocking HTTP client):

| Crate | Pinned Version | Features | Role |
|---|---|---|---|
| `opentelemetry` | `0.33.1` | `metrics`, `logs`, `trace` (`default-features = false`) | Native API handles (`Meter`, `Logger`, `Tracer`, `InstrumentationScope`, `KeyValue`) |
| `opentelemetry_sdk` | `0.33.1` | `metrics`, `logs`, `trace`, `experimental_metrics_custom_reader`, `spec_unstable_metrics_views` (`default-features = false`) | Native aggregation engine, cardinality Views, cumulative `ManualReader`, `SdkLoggerProvider`, `SdkTracerProvider` |
| `opentelemetry-proto` | `0.33.1` | `gen-tonic-messages`, `metrics`, `logs`, `trace` (`default-features = false`) | Standard OTLP protobuf structs and native SDK→OTLP transforms |
| `opentelemetry-otlp` | `0.33.1` | `http-proto`, `metrics`, `logs`, `trace` (`default-features = false`, dev-dependency compatibility pin) | Ecosystem version-alignment pin in `Cargo.lock` |
| `prost` | `0.14.6` | default | Protobuf encode/decode for OTLP requests and `Export*ServiceResponse` |
| `reqwest` | `0.12` | `rustls-tls` (`default-features = false`) | Hardened async OTLP/HTTP transport |

### Key Spike Decisions and Constraints

1. **No `internal-logs` feature:** Keeping `internal-logs` disabled prevents OpenTelemetry's own internal `tracing` macros from re-entering a bridged `tracing` subscriber during export errors (preventing self-observation recursion).
2. **Independent cumulative `ManualReader` pipelines:** `SdkMeterProvider` isolates each registered `MetricReader` in its own native `Pipeline`. Wrapping `Arc<ManualReader>` in `SharedManualReader` allows one independent reader for local snapshots and one independent reader per active outbound OTLP metric destination. Repeated local `snapshot()` reads never reset or consume outbound cumulative export.
3. **Native cardinality views:** `SdkMeterProvider::builder().with_view(...)` applies `StreamBuilder::with_cardinality_limit(limit)` across all instruments using the official SDK aggregator (no second aggregation engine).
4. **Scope-level filtering without duplicate instruments:** Each outbound OTLP destination worker collects from its own `ManualReader`, converts via `ExportMetricsServiceRequest::from(&rm)`, and retains only `scope_metrics` whose `scope.name` is in the destination's compiled `allowed_scopes`. Logs (`ScopedLogProcessor`) and spans (`ScopedSpanProcessor`) filter on `InstrumentationScope::name()` before enqueueing.
5. **Why hardened `reqwest` + `opentelemetry-proto` is used for OTLP/HTTP delivery:** `opentelemetry-otlp`'s default HTTP builder reads ambient `OTEL_EXPORTER_OTLP_*` environment variables and logs `partial_success` warnings via `otel_warn!` without exposing rejected counts to diagnostics. Direct `opentelemetry-proto` + hardened `reqwest` guarantees:
   - explicit config-only endpoints and auth headers (zero ambient env leakage),
   - `redirect::Policy::none()` (never forwards credentials across HTTP redirects),
   - `no_proxy()` and default `rustls` TLS certificate verification always on,
   - honest decoding of `ExportMetricsServiceResponse`, `ExportLogsServiceResponse`, and `ExportTraceServiceResponse` `partial_success` fields directly into lock-free `TelemetryStatus` counters.

---

## 3. Resource, Scope, Config, and Static Route Semantics

### Resource Identity (`identity.rs`)

- `service.namespace`: fixed `"nession"`.
- `service.name`: closed `ServiceRole` enum (`nession-server`, `nession-agent`, `nession-mcp`, `nession-cli`, `nession-relay`).
- `service.version`: validated non-empty string.
- `service.instance.id`: per-process-generation unique identifier (UUIDv4 default), preserving distinct writers without flattening resource attributes into backend metric labels.
- `deployment.environment.name`: closed `DeploymentEnvironment` enum (`development`, `staging`, `production`, `test`).
- `nession.node.id`: optional explicit stable node identity.

### Instrumentation Scopes and Static `ClassSet`

- A `ScopeSpec` declares `name`, `version`, static sorted/deduplicated `ClassSet` (defaults: `runtime`, `business`), `SignalSet` (`metrics`, `logs`, `traces`), and optional `InstrumentDecl` (`name`, `kind`, `unit`, `description`).
- `ClassSet` is attached to `InstrumentationScope` as the scope attribute `nession.telemetry.classes` (`"business,runtime"`). Class is scope routing metadata, never an automatic per-measurement metric label.
- Conflicting scope registrations (same name with differing version/classes/signals), conflicting instrument declarations (same name with differing kind/unit), unknown classes, and unsupported signals fail at bootstrap before any side effects.

### Static Route Compiler (`routes.rs`)

`CompiledPlan::compile(&TelemetryConfig, &[ScopeSpec])` produces an immutable validated plan:

- **One effective Policy per Class:** Each class maps to at most one `ClassPolicy` (`name`, `enabled`, `local_snapshot`, `interval`, `delivery`, `temporality`, `signals`, `destinations`).
- **Complete `ClassSet` resolution:**
  1. Ignore disabled class policies.
  2. Union remaining destinations across enabled classes on the scope.
  3. Deduplicate by `DestinationId` and canonical endpoint: when multiple enabled classes target the same destination with compatible settings, compile ONE route with the shortest period (`min(intervals)`).
  4. Enable local snapshot for a scope if any enabled class policy sets `local_snapshot = true` or targets a `Memory` destination.
- **Fail-closed rejections:**
  - `DeliveryMode::Durable` → `TelemetryError::UnsupportedDeliveryMode` (never silently downgraded to best-effort).
  - `MetricTemporality::Delta` → `TelemetryError::IncompatibleRouteMerge` (SDK V1 supports cumulative only).
  - Unknown class / unknown destination → `UnknownClass` / `UnknownDestination`.
  - Scope/policy requesting a signal not supported by destination → `UnsupportedSignal`.
  - Distinct destination IDs resolving to the same canonical endpoint (e.g., `localhost:4318` and `127.0.0.1:4318`) → `EndpointAliasConflict`.
  - Unspecified wildcard bind addresses (`0.0.0.0`, `[::]`) → `RouteLoopDetected`.
- **Sanitized inspection:** `RoutePlanPreview` and `TelemetryStatus` expose only destination IDs, canonical scope names, intervals, signals, merge reasons, and sanitized endpoints (`scheme://host[:port][path]`)—never credentials, userinfo, or query parameters.

---

## 4. Bounds, Security, Lifecycle, and Delivery Guarantees

### Startup Limits (Validated Before Bootstrap)

| Limit | Default | Allowed Range | Enforcement Point |
|---|---|---|---|
| `cardinality_limit` | `2000` | `2..=10000` | Native `SdkMeterProvider` `StreamBuilder::with_cardinality_limit` |
| `max_scopes` | `64` | `1..=512` | `CompiledPlan::compile` |
| `max_streams` | `512` | `1..=4096` | `CompiledPlan::compile` + `LocalSnapshotReader` |
| `max_routes` | `64` | `1..=512` | `CompiledPlan::compile` |
| `max_destinations` | `16` | `1..=64` | `CompiledPlan::compile` |
| `shutdown_deadline` | `5s` | `50ms..=60s` | `Telemetry::shutdown` |
| `snapshot_min_interval` | `100ms` | any `Duration` | `LocalSnapshotReader` coalescing cache |
| `export_timeout` | `5s` | `20ms..=60s` | Per-request HTTP timeout |
| `queue_capacity` | `512` | `1..=16384` | Per-destination bounded `mpsc` channel |
| `max_batch_count` | `128` | `1..=4096` | Per-destination worker batch flush |
| `max_batch_bytes` | `512 KiB` | `256 B..=8 MiB` | Pre-enqueue and pre-POST payload size cap |
| `max_retries` | `3` | `0..=10` | Transient HTTP (429/408/5xx) and network errors only |
| `retry_initial_backoff` / `retry_max_backoff` | `200ms` / `2s` | `initial <= max` | Exponential backoff with 50%–100% bounded jitter |
| `max_retry_age` | `10s` | `<= 120s` | Stops retry loop once wall-clock age is exceeded |

### Security Invariants

- **Disabled by default:** `TelemetryConfig::disabled()` creates no readers, no background tasks, no HTTP clients, and no network egress.
- **TLS by default:** Only `https://` is accepted unless `allow_insecure_loopback = true` AND the host is a loopback literal (`127.0.0.1`, `[::1]`, `localhost`).
- **No embedded credentials or redirects:** Endpoint URLs with userinfo, query parameters, or fragments are rejected. `reqwest` uses `redirect::Policy::none()` and `no_proxy()`.
- **Secret redaction and scrubbing:** `SecretString` renders `[REDACTED]` in `Debug`/`Display` and is not `Serialize`. `validate_attribute` rejects sensitive keys and secret-like values. Outbound OTLP protobuf encoders additionally scrub any sensitive attribute key or secret-like string value to `[REDACTED]` before transmission.
- **Self-diagnostics without recursion:** `TelemetryStatus` reads lock-free atomics and a bounded `FailureClass` enum (no arbitrary error strings). Diagnostics remain observable when all collectors fail and never emit telemetry signals.

### Missing-vs-Zero and Best-Effort Semantics

- **Missing vs. measured zero:** `TelemetrySnapshot.quality` explicitly distinguishes `Disabled`, `NoData` (no samples recorded yet), `Stale` (reader unavailable/shut down), and `Unsupported` from `Available` with a real measured `0.0` gauge or `0` counter.
- **Best-effort V1 guarantee:** Metrics coalesce/drop obsolete cumulative snapshots on failure; Logs and Traces are best-effort bounded events, never a durable audit ledger. OTLP retries may duplicate batches on the wire; deduplication refers to static route selection, not exactly-once network delivery.
- **Idempotent bounded lifecycle:** `Telemetry::shutdown(deadline)` flushes and stops all destination workers within `min(deadline, limits.shutdown_deadline)` and returns `ShutdownDisposition` (`Completed`, `TimedOut`, `AlreadyShutdown`, `Disabled`). `Drop` cancels workers non-blockingly without blocking any async worker thread.

---

## 5. Controlled Benchmark Budgets (SC-05)

`crates/nession-telemetry/tests/sc05_controlled_benchmark.rs` runs a controlled baseline-vs-candidate workload on the same runner/toolchain (`sample_count >= 2000`, overridable via `NESSION_TELEMETRY_BENCH_SAMPLES`):

- **Recorded source and resource identity:** crate version plus exact source SHA (`GITHUB_SHA`, `CI_COMMIT_SHA`, or `NSESSION_SOURCE_SHA`; `local` only outside CI), runner OS/architecture/CPU model/cores, process memory before/after, and per-scenario process CPU time and peak RSS alongside `p50/p95/p99`, throughput, queue high-water, and drops.
- **Evidence artifact:** the report is printed as one `SC05_BENCHMARK_REPORT <json>` line and written to `$CARGO_TARGET_DIR/telemetry-sc05-benchmark.json` (workspace `target/` by default), following the `ws_runtime_baseline` source-aligned artifact pattern.
- **Variance rule:** Single-runner deterministic workload; `sample_count >= 2000`; `p99` must remain strictly below predeclared hard budgets across disabled, healthy, and stalled sinks, and `queue_high_water <= queue_capacity`.
- **Predeclared hard budgets (debug-safe ceilings):**
  - `baseline_noop`: `p99 <= 50,000 ns` (50 µs)
  - `candidate_local_snapshot`: `p99 <= 250,000 ns` (250 µs)
  - `candidate_healthy_otlp`: `p99 <= 250,000 ns` (250 µs)
  - `candidate_stalled_otlp`: `p99 <= 500,000 ns` (500 µs; strictly isolated from 80 ms collector stall timeout), `queue_high_water <= queue_capacity`, `dropped_items > 0`.

---

## 6. Migration Inventory for `#4505` (Accepted WS, Git/GitHub, and OAuth)

This inventory maps all accepted instrumentation currently in `crates/nession-runtime/src/metrics.rs`, `crates/nession-git/src/telemetry.rs`, `crates/nession-github/src/telemetry.rs`, and `crates/nession-agent/src/git_telemetry.rs` onto `nession-telemetry`. **No existing behavior is changed in `#5291`; `#4505` executes the cutover.**

### 6.1 WebSocket Runtime Metrics (`#4437`, `#4501`, `#4502`)

Target scope: `nession.ws.runtime`, `ClassSet = [runtime]`, `SignalSet = METRICS | LOGS | TRACES`.

| Current Metric Name | Kind | Current Unit → UCUM | Bounded Attributes | Special Semantics |
|---|---|---|---|---|
| `ws_connection_active` | Gauge | `count` → `1` | `runtime`, `peer`, `transport` | Latest open connections |
| `ws_connection_attempts` | Counter | `count` → `1` | `runtime`, `peer`, `transport` | Cumulative monotonic sum |
| `ws_connection_closed` | Counter | `count` → `1` | `runtime`, `peer`, `transport`, `result`, `reason` | Cumulative monotonic sum |
| `ws_admission_accepted` | Counter | `count` → `1` | `runtime`, `peer`, `transport`, `domain` | Cumulative monotonic sum |
| `ws_admission_refused` | Counter | `count` → `1` | `runtime`, `peer`, `transport`, `domain`, `reason` | Cumulative monotonic sum |
| `ws_admission_waited` | Counter | `count` → `1` | `runtime`, `peer`, `transport`, `domain` | Cumulative monotonic sum |
| `ws_task_active` | Gauge | `count` → `1` | `runtime`, `domain` | Latest active lane tasks |
| `ws_task_retained` | Gauge | `count` → `1` | `runtime`, `domain` | Running + finished-not-reaped |
| `ws_task_reaped` | Counter | `count` → `1` | `runtime`, `domain` | Cumulative monotonic sum |
| `ws_task_panicked` | Counter | `count` → `1` | `runtime`, `domain` | Cumulative monotonic sum |
| `ws_request_duration` | Histogram | `millisecond` → `ms` | `runtime`, `domain`, `result` | Explicit bucket histogram |
| `ws_outbound_queued` | Gauge | `byte` → `By` | `runtime`, `peer`, `transport` | Bytes queued including in-flight |
| `ws_outbound_accepted` | Counter | `count` → `1` | `runtime`, `peer`, `transport` | Cumulative monotonic sum |
| `ws_outbound_refused` | Counter | `count` → `1` | `runtime`, `peer`, `transport`, `reason` | Cumulative monotonic sum |
| `ws_outbound_too_large` | Counter | `byte` → `By` | `runtime`, `peer`, `transport` | Refused frame bytes |
| `ws_outbound_write_timeout` | Counter | `count` → `1` | `runtime`, `peer`, `transport` | Finite write deadline hits |
| `ws_stream_credit_lag` | Gauge | `byte` → `By` | `runtime`, `peer`, `transport` | Unapplied subscriber credit bytes |
| `ws_stream_progress_lag` | Gauge | `count` → `1` | `runtime`, `peer`, `transport` | Parser progress lag |
| `ws_stream_gap` | Counter | `count` → `1` | `runtime`, `peer`, `transport`, `direction` | `#4502`: `direction` (`inbound` vs `outbound`) separates terminal input from output gaps |
| `ws_stream_replay` | Counter | `count` → `1` | `runtime`, `peer`, `transport` | Replay windows served |
| `ws_stream_coalesced` | Counter | `count` → `1` | `runtime`, `peer`, `transport` | Latest-state frames coalesced |
| `ws_pending_outcome` | Counter | `count` → `1` | `runtime`, `domain`, `result`, `reason` | Pending broker terminal outcomes |
| `ws_exporter_dropped` | Counter | `count` → `1` | `domain=lifecycle` | `#4501`: Owned today by `BoundedExporter`; after `#4505` cutover, per-destination drop ownership moves to `TelemetryStatus.destinations[].dropped_items` (and optional compatibility gauge/counter without self-recursion) |

### 6.2 Git and GitHub Capability V2 Metrics (`#4459`)

Target scope: `nession.git.capability`, `ClassSet = [business]`, `SignalSet = METRICS | LOGS | TRACES`.

| Current Metric Name | Kind | Current Unit → UCUM | Bounded Attributes | Provider Owner |
|---|---|---|---|---|
| `nession_git_requests_total` | Counter | `count` → `1` | `operation`, `result` | `nession-git` + `nession-github` (`OperationGuard` / `RequestGuard`) |
| `nession_git_request_duration_seconds` | Histogram | `second` → `s` | `operation`, `result` | `nession-git` + `nession-github` |
| `nession_git_subprocess_total` | Counter | `count` → `1` | `command_class`, `result` | `nession-git` (`SubprocessGuard`) |
| `nession_git_subprocess_active` | Gauge | `count` → `1` | (none) | `nession-git` / `RuntimeGitTelemetry` |
| `nession_git_subprocess_duration_seconds` | Histogram | `second` → `s` | `command_class`, `result` | `nession-git` (`SubprocessGuard`) |
| `nession_git_admission_rejected_total` | Counter | `count` → `1` | `reason` | `nession-git` |
| `nession_git_query_coalesced_total` | Counter | `count` → `1` | `layer` | `nession-git` + `nession-github` |
| `nession_git_mutation_conflicts_total` | Counter | `count` → `1` | `reason` | `nession-git` |
| `nession_git_github_cache_requests_total` | Counter | `count` → `1` | `result` (`hit`/`miss`) | `nession-github` |
| `nession_git_github_api_requests_total` | Counter | `count` → `1` | `operation`, `result` | `nession-github` (`ApiGuard`) |
| `nession_git_github_api_duration_seconds` | Histogram | `second` → `s` | `operation`, `result` | `nession-github` (`ApiGuard`) |

### 6.3 First New Consumer: OAuth (`#5095` / `#5096`, wired in `#4505`)

- Target scope: `nession.auth.oauth`, `ClassSet = [business]`, `SignalSet = METRICS | LOGS`.
- Bounded closed-enum attributes only: `grant_type`, `outcome`, `error_class`, and fixed event names.
- Never place client URLs, redirect URIs, authorization codes, or token material in attributes or log bodies.

### 6.4 Temporary Adapter Cutover and Removal Plan (`#4505`)

To guarantee **zero double emission** and **zero regression** during `#4505`:

1. Keep `nession-git::telemetry::GitTelemetry` and `nession-github::telemetry::GithubTelemetry` observer traits and their drop-safe guards (`OperationGuard`, `SubprocessGuard`, `RequestGuard`, `ApiGuard`) unchanged at the provider seam.
2. In `#4505`, introduce a single `Telemetry`-backed `RuntimeGitTelemetry` implementation (acquiring native `Meter` handles for `nession.git.capability`) and a `Telemetry`-backed `MetricSink` adapter for `nession-runtime::metrics` (acquiring native `Meter` handles for `nession.ws.runtime`).
3. Verify dashboard contract tests (`assets/ws-runtime-dashboards.json`, `assets/git-capability-dashboards.json`) and `#4437`/`#4459`/`#4501`/`#4502` baseline fixtures pass against the new `Telemetry`-backed path.
4. Remove the legacy `BoundedExporter` and global `SINK` slot once all Server/Agent/MCP startup paths inject `Telemetry` directly. Never run both sinks concurrently for the same process.

---

## 7. Explicit Delivery Boundaries

| Milestone | Scope |
|---|---|
| **`#5291` (SDK Foundation)** | `crates/nession-telemetry`, workspace OTel `0.33.1` pin, static Class/Policy/Destination compiler, native Metrics/Logs/Traces, independent cumulative `ManualReader`, bounded OTLP/HTTP protobuf workers, diagnostics, SC-01–SC-05 test & benchmark fixtures, and initial architecture/migration doc. |
| **`#4505` (Runtime Integration)** | Shared `[telemetry]` bootstrap config (`crates/nession-telemetry/src/bootstrap.rs`, disabled by default, explicit `NESSION_TELEMETRY_*` overrides, redacted summaries); single-process composition in `nession-server` (`ServerTelemetry`), `nession-agent` (`AgentTelemetry`), standalone `nession-mcp` (`StandaloneTelemetry`), and CLI embedding paths; WS runtime native OTel sink (`crates/nession-runtime/src/telemetry_sink.rs`) + correlated request spans/logs; isolated Server+Agent loopback OTLP + fault-injection Case (`e2e/acceptance/cases/4505/SC-02/`); versioned importable Grafana provisioning & dashboards (`crates/nession-runtime/assets/grafana/`) executed against an isolated real Prometheus v3 (`prom/prometheus:v3.2.1` `--web.enable-otlp-receiver`) with SHA-bound report (`sc03_dashboards_and_promql`); Git/GitHub native SDK adapter (`RuntimeGitTelemetry::with_telemetry`, zero duplicate emission); and bounded MCP OAuth metrics/structured events (`crates/nession-mcp/src/oauth/telemetry.rs`). Distinguishes production-wired optional exporter and tested isolated loopback data path from actual deployed production environments. |
| **`#4851` (Unified Telemetry Capability)** | Delivered in [telemetry-capability.md](telemetry-capability.md): dynamic Class/Policy/Destination model, zero-restart hot-swap, WAL durable spool, dedicated SQLite `telemetry.db` store with quarantine/outbox/retention, protected OTLP `/v1/logs` & `/v1/metrics` ingest, versioned Server/Agent management Protocol Units with reconnect reconcile, provider usage adapters & business math, and contextual Web/App Telemetry UI. External `nitops`/`nsible` collector deployment remains out of scope. |
