# Agent Lifecycle Management and Registry Removal

> Requirement: [#5660](https://github.com/BestNathan/nession/issues/5660)
> Prototype: `agent-lifecycle-5660/` on orphan branch `prototype` (`653cf57b97`)
> Design pattern: [AgentDetail](../design/design-system/patterns/agent-detail.md)

This document describes the canonical P0 architecture for inspecting Agent lifecycle state, previewing registry removal blockers, executing race-safe registry removal with durable tombstones, and requiring explicit authenticated re-enrollment before a removed Agent ID may rejoin.

## 1. Scope & Non-Goals

- **Server registry only:** Removing an Agent deletes only the active row in SQLite `agents` and records a durable tombstone. Remote host processes, tmux sessions, files, and host credentials are not modified.
- **No force or cascade delete in P0:** Unresolved dependencies block removal until their owning surface cleans them up.
- **Historical records preserved:** `session_events` and historical conversation/session snapshots retain their stable `agent_id` identity after removal.
- **No fake telemetry:** Observed CPU/memory/load metrics render as `Unavailable` until the telemetry pipeline (#4851) supplies real values.

## 2. Protocol Ownership

All wire units are generated from Rust contracts in `crates/nession-protocol/src/contracts/agent/v1.rs` via `just codegen`:

| Unit | Version | Purpose |
|---|---|---|
| `server.agent.get` | v1 | Read live `WebAgentInfo` + `registry_revision`/`connectivity_generation`, or durable `AgentTombstoneInfo` when removed |
| `server.agent.remove.preview` | v1 | Compute live blockers, `permitted`, revision/generation fencing tokens, and scope summary without mutating state |
| `server.agent.remove` | v1 | Atomically verify auth, CAS (`expected_revision`, `expected_connectivity_generation`), idempotency key, and live blockers; delete `agents` row and persist tombstone + audit |
| `server.agent.reenroll` | v1 | Explicitly authorize a tombstoned `agent_id` for a subsequent authenticated registration |
| `server.agent.delete` | v1 | **Fail-closed disabled** (`legacy_delete_disabled`) after auth, existence, and online checks; performs no cascade delete |

`WebAgentInfo` carries additive optional fields `registry_revision` and `connectivity_generation`. `AgentRegisterResponsePayload` and `ClientAgentDeleteResponsePayload` carry additive `code: Option<String>`.

Web bindings live in `web/src/product/agent/AgentsPlugin.ts` and re-export generated types from `web/src/generated/protocol/core/server-agent-{get,remove-preview,remove,reenroll}/v1.ts`.

## 3. SQLite Schema (`m019_agent_lifecycle_tombstones`)

Defined in `crates/nession-server/src/db/migration/m019_agent_lifecycle_tombstones.rs` and owned by `crates/nession-server/src/db/agent_lifecycle.rs`:

1. `agent_lifecycle_state` — Durable lifecycle row per `agent_id`:
   - `registry_revision` (monotonic CAS revision bumped on registration, metadata/rename updates, removal, and re-enroll authorization)
   - `connectivity_generation` / `min_connectivity_generation` (monotonic fence blocking stale reconnects)
   - `tombstoned_at`, `tombstoned_revision`, `tombstoned_by`, `tombstone_reason`, `reenroll_authorized`
2. `agent_remove_idempotency` — Tracks committed removal `idempotency_key` values per `agent_id` so retries return `replayed: true` with the original committed revision and fenced generation.
3. `agent_lifecycle_audit` — Append-only, secret-free audit log indexed by `(agent_id, created_at)` (`idx_agent_lifecycle_audit_agent_time`). Never records bearer tokens, secrets, or credential payloads.

## 4. Removal Blocker Matrix

Both `server.agent.remove.preview` and the atomic transaction inside `server.agent.remove` evaluate blockers via `collect_agent_removal_blockers`:

| Blocker Kind | Authoritative Source | Blocks Removal? |
|---|---|---|
| `connectivity` | Live registry status != `offline` (online, degraded, or stale/unknown) | Yes |
| `session` | In-memory `session_registry`, SQLite `sessions`, non-exited `session_execution_projections` | Yes |
| `attention` | `session_attention_requests` with `status IN ('pending', 'acknowledged')` | Yes (resolved/dismissed history does not block) |
| `project_location` | `projects.locations_json` entries referencing `agent_id` | Yes |
| `timer` | Non-deleted `timer_assignments` joined with `timer_definitions` (`deleted_at_ms IS NULL`) | Yes |
| `pending_dispatch` | Unsettled `session_create_attempts` (`outcome IS NULL`) and broker `pending_command_count` | Yes |

When `AgentRemovalLiveContext::redact_restricted` is enabled for restricted callers, blocker identifiers are redacted while still blocking removal. (Note: WS endpoints currently use the shared `TokenVerifier`; per-principal WS RBAC is tracked separately from HTTP SSE `EventAclScope`.)

## 5. Atomic Removal Transaction & Race Fencing

`commit_agent_removal_atomic` executes inside a single SQLite transaction:

1. Check `agent_remove_idempotency` for replay (`replayed: true`).
2. Check if already tombstoned (`already_removed`).
3. Verify `expected_revision` and `expected_connectivity_generation` against `agent_lifecycle_state` (`stale_revision` / `stale_connectivity_generation`).
4. Re-run `collect_agent_removal_blockers` atomically (`blockers_present`).
5. Execute `DELETE FROM agents WHERE agent_id = ?` (no cascade).
6. Persist tombstone (`tombstoned_at`, `tombstoned_revision`, `min_connectivity_generation`, `reenroll_authorized = 0`).
7. Insert idempotency row and secret-free `agent_lifecycle_audit` row.

## 6. Re-enrollment Policy

Passive reconnects for a tombstoned `agent_id` are rejected by `server_agent_register_v1` with `code: "agent_removed_requires_reenrollment"`.

An operator must explicitly call `server.agent.reenroll` (setting `reenroll_authorized = 1` and advancing the minimum generation fence) before the Agent's next authenticated registration succeeds and clears the tombstone.

## 7. `offline_agent_ttl` Alignment

`crates/nession-server/src/server/offline_grace.rs` (`reclaim_expired_offline_agents`) uses the same blocker check and atomic commit path:

- Offline agents with any live blocker are **skipped** (never silently dropped).
- Unreferenced expired offline agents are removed via `commit_agent_removal_atomic` with actor `"system:offline_agent_ttl"`, writing a durable tombstone and audit entry.

## 8. Web & App UI Ownership

- **Row entry:** `web/src/app/patterns/SidebarAgents.tsx` keeps row bodies inert and places `Details`, `View sessions`, and `Remove agent` in a trailing non-modal `Popover` (`modal={false}`). Online and degraded/stale rows disable `Remove agent` with an inline explanation.
- **Sibling destination:** `web/src/app/useAgentShell.tsx` + `web/src/app/WorkspaceRegion.tsx` mount `AgentLifecycleDetail` (Web overlay beside `projectDetail`) and `AppAgentDetail` (App pushed single-header layer) without modifying `selectedId` or unmounting the Terminal.
- **Session filter:** `View sessions` filters ordinary Sessions by `agent: [agentId]` in `Sidebar.tsx` and `AppSessionsSurface.tsx` without hiding the independent `Needs attention` queue (#5658).
- **Deterministic fixture:** `web/src/app/fixture/fixtureAgentLifecycle.tsx` activates strictly under `?agentLifecycle=canonical`.
