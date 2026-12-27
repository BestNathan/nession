# Unified OpenTelemetry Telemetry Capability Architecture (`#4851`)

**Status:** Canonical architecture for `#4851` (Unified OpenTelemetry Telemetry Capability), extending the `#5291` SDK foundation ([telemetry-sdk.md](telemetry-sdk.md)) and `#4505` runtime telemetry integration.
**Code owners:** `crates/nession-telemetry`, `crates/nession-protocol`, `crates/nession-server`, `crates/nession-agent`, `web/src/capabilities/telemetry`

---

## 1. Ownership Model

| Layer | Canonical Owner | Responsibility |
|---|---|---|
| Shared SDK & Storage | `crates/nession-telemetry` | OpenTelemetry `0.33.1` lifecycle, Class/Policy/Destination model, dynamic route compiler, permanent cumulative `ManualReader`, dynamic log/span routers, WAL-mode SQLite spool & store, protected OTLP ingest decoder, version-pinned provider adapters, business math |
| Protocol Contracts | `crates/nession-protocol/src/contracts/telemetry/v1.rs` | Versioned Server/Agent management units and TypeScript/JSON-Schema codegen (`web/src/generated/protocol/core/`) |
| Server Control & Data Plane | `crates/nession-server/src/telemetry/` + `server/handler/telemetry.rs` + `server/websocket.rs` | Single process `Telemetry` handle, `<db_dir>/telemetry.db` store, write-only secret ref vault, protected HTTP/protobuf `/v1/logs` & `/v1/metrics` (`/v1/traces` returns `501`), independent per-sink outbox forwarder, Agent reconnect reconcile |
| Agent Node Controller | `crates/nession-agent/src/telemetry_controller.rs` | Durable local policy (`telemetry-policy.json`), bounded local spool (`telemetry-spool.db`), monotonic `applied_revision` fencing, rollback-safe apply, standalone local snapshots |
| Contextual UI | `web/src/capabilities/telemetry/` | Progressive-disclosure Server Telemetry dialog (`ServerInfoMenu`) and Agent Detail Telemetry disclosure (`AgentLifecycleDetail`) — zero new global persistent navigation |

---

## 2. Class, Policy, Destination, and Node Override Model

- **Built-in immutable Classes (`model.rs`):** `runtime` (operational state/performance) and `business` (durable workload/usage/efficiency facts). Users cannot invent Classes; unknown Class IDs fail validation closed.
- **Reusable Named Policies (`NamedPolicy`):** Arbitrary count including unused policies; multiple Classes may share a Policy. Every built-in Class resolves to **exactly one** effective Policy per node (global default or explicit per-node `Override`/`Inherit`).
- **Reusable Typed Destinations (`DestinationSpec`):**
  - `Memory` — local cumulative snapshot reader (metrics only; no network egress).
  - `Sqlite` — structured built-in tables (logs and/or metrics; traces rejected; no arbitrary SQL or executables).
  - `OtlpHttp` — standard OTLP HTTP/protobuf with `https://` enforcement (plaintext `http://` only for explicit loopback), secret-free `AuthSecretRef`, optional `durable_spool` capability flag, SSRF/metadata/link-local/unspecified/loop rejection.
- **Multi-Class Route Compilation (`CompiledPlan::compile_for_node`):**
  - Disabled Class membership removes its own route without vetoing another enabled Class sharing an instrument; all disabled = safe no-op.
  - Overlapping compatible destinations deduplicate by canonical endpoint, select the shortest compatible period (`min`), and upgrade durability to `Durable` only when the destination supports it.
  - Incompatible temporality, incompatible `scope_filter` declarations targeting the same destination, unsupported signals, alias conflicts, and self-loops fail explicitly with typed conflict errors.
- **Deletion Guards & Impact Analysis:** `policy_change_impact` reports affected global Classes and nodes. `validate_delete_policy` and `validate_delete_destination` reject deletion until all bindings/policies/overrides are migrated.

---

## 3. Versioned Protocol Units & Protected OTLP Data Plane

### Management Protocol Units (NOT OTLP data transport)

- **Server-served (`server_routes!`):**
  - `server.telemetry.status` (v1)
  - `server.telemetry.config.get` (v1)
  - `server.telemetry.config.update` (v1) — monotonic `expected_revision` CAS + write-only `secrets`
  - `server.telemetry.preview` (v1) — compiled routes, binding provenance (`inherited` vs `overridden`), conflicts, policy impact
  - `server.telemetry.test-destination` (v1) — hardened no-redirect bounded probe
  - `server.telemetry.snapshot` (v1) — Server local snapshot or relayed Agent snapshot (`offline` / `stale` / `disabled` / `unsupported` explicit)
  - `server.telemetry.history` (v1) — read-only ledger events, canonical usage totals, retention status
- **Agent-served (`core_routes!`):**
  - `agent.telemetry.apply` (v1) — rejects stale `revision <= applied_revision`; retains last good policy on error; zero session restart
  - `agent.telemetry.snapshot` (v1) — non-resetting cumulative snapshot
  - `agent.telemetry.status` (v1) — sanitized health & registered scopes

### Protected OTLP Receiver (`/v1/logs`, `/v1/metrics`)

- Auth: constant-time Server token or per-Agent token (`401` on invalid/missing).
- Identity binding: authenticated `agent_id` must match resource `nession.agent.id` / `nession.node.id` (`403` on spoof).
- Bounds: max raw body bytes (`413`), bounded gzip decompression (zip-bomb protection), strict protobuf decode (`400`).
- Loop protection: rejects inbound payloads carrying `X-Nession-Telemetry-Hop` (`409`); outbound Server forwarders always inject `X-Nession-Telemetry-Hop: 1`.
- Traces: `/v1/traces` returns `501 Not Implemented` unless explicitly enabled.
- Server-owned ingest modes: `off` (retains existing history), `store_only`, `forward_only` (durable transient outbox before ACK), `store_and_forward` (atomic ledger + projections + per-sink outbox in one SQLite transaction before HTTP `200` ACK).

---

## 4. Pinned OTel Rust SDK (`0.33.1`) & Zero-Restart Hot-Swap

- Keeps **one** `SdkMeterProvider`, `SdkLoggerProvider`, `SdkTracerProvider`, one permanent cumulative `ManualReader` for local snapshots, one `export_reader` for outbound metric workers, and dynamic `DynamicLogRouter` / `DynamicSpanRouter` processors alive for the process lifetime.
- `Telemetry::apply_plan(desired_revision, compiled_plan)` builds all new workers **before** swapping routers and `LocalSnapshotReader` visibility; any build failure leaves prior workers and `applied_revision` intact (atomic rollback).
- Cumulative counters/histograms are never reset by repeated snapshot reads or compatible policy changes.
- Lazy WS sink installation keeps startup disabled behavior identical to `#4505` (`metrics::enabled() == false` until telemetry is enabled).

---

## 5. Dedicated SQLite Storage, Retention & Security

`telemetry.db` is strictly separate from the core Server DB (WAL mode, `synchronous = FULL`, `busy_timeout = 5s`):

- `telemetry_config_state` & `telemetry_node_sync` — CAS desired config & per-node reconcile tracking.
- `telemetry_secret_refs` — write-only auth credentials, never serialized into API responses or logs.
- `telemetry_event_ledger` — `UNIQUE(source_namespace, event_id)` idempotency.
- `telemetry_event_quarantine` — conflicting payload hashes for existing event IDs are quarantined rather than silently overwriting.
- Typed atomic projections: `telemetry_usage_records`, `telemetry_work_intervals`, `telemetry_issue_executions`.
- `telemetry_metric_snapshots` — bounded row cap, separate from business ledger.
- `telemetry_forward_outbox` — per-sink durable retry queue; independent sink failures never block healthy sinks.
- `telemetry_retention_state` — preserves declared dedup horizon, tracks purge cutoff and gap count. Disabling ingest/export never deletes persisted history.

---

## 6. Provider Adapters & Business Math (`SC-08`)

- **Claude Code (`claude-transcript/v1`):** `total_input = input + cache_read + cache_write`; deduplicates streamed revisions by `request_id`/`message_id`; excludes fork-inherited baseline counts; flags subagents.
- **Codex (`codex-rollout/v1`):** handles cumulative vs delta modes, safe counter-reset detection (no negative deltas), and subset semantics (`cached_input_tokens`, `reasoning_output_tokens`) without double counting.
- **Antigravity (`agy-usage/v1`):** parses supported structured shape; unknown versions return explicit `ProviderCoverage::Unsupported` (never fabricated zeros).
- **Aggregation math:** event-time bucketing for late backfill, coverage-disclosed cache hit ratio, `#3800` working/idle/unknown vs session lifetime, worker-seconds vs union wall-clock duration, average/peak concurrency (sweep-line), and parent/child rollup double-count prevention.

---

## 7. Metric Naming Migration Mapping & Dashboard Compatibility (`SC-10`)

All `#4505` WebSocket runtime metrics (`nession.ws.runtime`) and Git/GitHub capability metrics (`nession.git.capability`) remain registered under their exact canonical names, UCUM units, and bounded attributes listed in [telemetry-sdk.md §6](telemetry-sdk.md#6-migration-inventory-for-4505-accepted-ws-gitgithub-and-oauth). Existing Grafana dashboards under `crates/nession-runtime/assets/grafana/` remain usable without breaking changes.

---

## 8. Rollback

- Disabling telemetry via `server.telemetry.config.update` (`enabled: false`) or `ingest_mode: "off"` stops collection/export immediately while preserving all historical data in `telemetry.db` and avoiding restarts of active Sessions, Server, or Agents.
- Reverting a node to a prior policy re-applies the previous policy definition under a higher monotonic revision (preserving `applied_revision` fencing).
- Code rollback drops `telemetry.db` cleanly without impacting the core Server SQLite database.
