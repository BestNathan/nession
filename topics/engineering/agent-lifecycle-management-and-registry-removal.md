---
title: "Agent lifecycle management and registry removal"
description: "Server-owned Agent lifecycle inspection, blocker-checked preview, atomic registry removal with durable tombstones and idempotency, fail-closed legacy delete, explicit authenticated re-enrollment, and shared Web/App UI ownership"
topic: engineering
categories: ["architecture", "protocol", "agent", "server", "storage", "security", "web"]
status: verified
created_at: 2026-12-25T10:17:00Z
updated_at: 2026-12-25T10:17:00Z
sources: ["https://github.com/BestNathan/nession/blob/668dd0a73ee022bf42df8bc850d47e7ea4b6b2e7/docs/architecture/agent-lifecycle.md", "https://github.com/BestNathan/nession/blob/668dd0a73ee022bf42df8bc850d47e7ea4b6b2e7/docs/design/design-system/patterns/agent-detail.md", "https://github.com/BestNathan/nession/blob/668dd0a73ee022bf42df8bc850d47e7ea4b6b2e7/crates/nession-server/src/db/agent_lifecycle.rs", "https://github.com/BestNathan/nession/blob/668dd0a73ee022bf42df8bc850d47e7ea4b6b2e7/crates/nession-protocol/src/contracts/agent/v1.rs", "https://github.com/BestNathan/nession/issues/5660"]
---

# Agent lifecycle management and registry removal

## Decision

Agent removal in Nession is **server registry removal only**, never remote uninstall, process termination, filesystem cleanup, credential exposure, or historical conversation deletion. No force or cascade delete exists in P0.

- **Protocol units (`v1`):** `server.agent.get` reads live state (with `registry_revision` and `connectivity_generation`) or the durable tombstone; `server.agent.remove.preview` computes live blockers and fencing tokens without mutation; `server.agent.remove` atomically validates CAS, idempotency, connectivity, and blockers before deleting the `agents` row and persisting the tombstone; `server.agent.reenroll` explicitly authorizes a tombstoned `agent_id` to rejoin. Legacy `server.agent.delete` fails closed with `legacy_delete_disabled`.
- **Durable schema (`m020_agent_lifecycle_tombstones`):** SQLite owns `agent_lifecycle_state` (monotonic `registry_revision`, `connectivity_generation`, `min_connectivity_generation`, tombstone metadata, `reenroll_authorized`), `agent_remove_idempotency` (`replayed: true` on retries), and append-only secret-free `agent_lifecycle_audit` indexed by `(agent_id, created_at)`.
- **Blocker matrix (no cascade):** Removal is blocked by non-`offline` connectivity (online, degraded, stale/unknown), active/unconfirmed Sessions (`session_registry`, `sessions`, non-exited `session_execution_projections`), unresolved `session_attention_requests` (`pending` or `acknowledged`), `projects.locations_json`, non-deleted `timer_assignments`, and unsettled `session_create_attempts` or broker pending commands. Historical `session_events` and snapshots preserve their stable `agent_id`.
- **Re-enrollment fence:** Passive reconnects for tombstoned IDs are rejected by `server_agent_register_v1` with `agent_removed_requires_reenrollment`. Only an explicit authenticated `server.agent.reenroll` sets `reenroll_authorized = 1` and advances the generation fence so the next authenticated registration clears the tombstone.
- **TTL sweep alignment:** `offline_grace.rs` (`reclaim_expired_offline_agents`) uses the same blocker check and atomic commit path, skipping any referenced offline Agent and recording tombstones for unreferenced ones under actor `system:offline_agent_ttl`.
- **Shared Web/App UI:** `SidebarAgents.tsx` keeps row bodies inert and exposes `Details`, `View sessions`, and `Remove agent` in a trailing non-modal `Popover`. `useAgentShell.tsx` and `WorkspaceRegion.tsx` mount `AgentLifecycleDetail` (Web sibling overlay) and `AppAgentDetail` (App pushed single-header layer) without clearing `selectedId` or unmounting the Terminal. `View sessions` filters ordinary Sessions by `agent: [agentId]` while keeping `Needs attention` independent.

## Context and evidence

Delivered in Requirement [#5660](https://github.com/BestNathan/nession/issues/5660) via squash-merged PR [#5686](https://github.com/BestNathan/nession/pull/5686) (`668dd0a73ee022bf42df8bc850d47e7ea4b6b2e7`), following the owner-approved P0 decisions 1–4 and pinned prototype `agent-lifecycle-5660/` (`653cf57b97`). Verified by Rust unit/integration suites (`agent_lifecycle.rs`, `agent_delete_race.rs`, `against_server.rs`), Web unit/integration tests, Playwright E2E `agent-lifecycle-removal` (with regression specs passing `23/23`), and `Agent / SC Acceptance` (`SC-01`..`SC-07` Pass on PR HEAD `6bc558d5f3bb434df59cf962976711fc1cd758f6`).

## Related knowledge

- [Endpoint-owned Server and Agent tokens](endpoint-owned-server-and-agent-tokens.md): durable endpoint tokens stay separate from lifecycle tombstones and are never logged in `agent_lifecycle_audit`.
- [App mobile spatial navigation and Terminal touch ownership](../app/app-mobile-spatial-navigation-and-terminal-touch-ownership.md): `AppSessionsSurface` embeds `SidebarAgentsEntry variant="app"` in the scroll-footer resources region with lifecycle props forwarded.
- [Web Session-first navigation, reserved rail and explicit experience mode](../web/web-session-first-navigation-reserved-rail-and-explicit-experience-mode.md): `View sessions` filters ordinary Sessions without hiding the independent `Needs attention` queue.

## Limits / when to revisit

- Observed CPU/memory/load metrics render as `Unavailable` until the telemetry pipeline (#4851) supplies real values.
- WebSocket lifecycle endpoints currently enforce the shared `TokenVerifier`; per-principal WS RBAC and scoped blocker visibility (beyond `redact_restricted` plumbing) are tracked separately from HTTP SSE `EventAclScope`.
- Revisit if force/cascade removal, automatic task migration, or remote unenrollment workflows are introduced.
