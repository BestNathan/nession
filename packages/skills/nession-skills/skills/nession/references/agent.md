---
name: nession
description: SOP for discovering Nession Agents via nession_server_list_agents, interpreting online/offline status, and targeting Agents explicitly.
---

# Agent

An Agent is a node-side execution endpoint owning tmux Sessions, local files,
mounts, and node-local Extension capabilities. One machine may register more
than one Agent; each has its own stable `agent_id`.

## Ownership boundaries

| Fact | Canonical owner |
|---|---|
| Registered Agents, advertised addresses, heartbeat liveness, registry session counts | Server |
| Live tmux Sessions, working directories, foreground commands, Session metadata | Owning Agent |
| Project declarations, ENV catalog, Session-to-Project tags, Environment Bindings | Server |
| Extension-contributed Tools | Owning Agent |

Renaming or deleting an Agent is not an MCP capability.

## Discovering Agents

Call `nession_server_list_agents` with `{}` (no arguments; extra keys are
refused as `invalid_argument`).

Key fields returned per Agent:

- `agent_id`: stable registry identity — pass verbatim to Agent Tools.
- `hostname`, `ip_address`, `port`, `addresses`: reported network endpoints.
- `display_name`: optional human label.
- `status`: `online`, `offline`, or `degraded`.
- `session_count`, `active_sessions`: Server registry counts (not live tmux
  truth; confirm live Sessions with `nession_agent_list_sessions`).
- `last_heartbeat`, `registered_at`, `protocols`, `metadata`: liveness and
  reported capabilities.

## Explicit `agent_id` rule

Every `nession_agent_*` Tool and every per-Agent Extension Tool requires a
non-empty `agent_id`. There is never an implicit fallback to "the local host"
or another Agent:

- Missing or blank `agent_id` -> `invalid_argument`.
- Unknown Agent -> `not_found` on baseline `nession_agent_*` Tools, or
  `unavailable` (`agent_unknown`) on contributed Extension Tools.
- Offline Agent -> `unavailable`.
- Wrong Agent on an Agent-embedded or direct-Agent MCP host ->
  `invalid_argument`.

## Status semantics

- **`online`**: registered with current heartbeat; eligible for Agent calls.
- **`offline`**: missed heartbeat window. Sessions on that node may still be
  alive; `offline` is a reachability state, not proof that work stopped.
- **`degraded`**: declared status; treat any status other than `online` as
  ineligible for mutations until re-verified.

Server-owned reads (such as `nession_server_project_list`) work even while all
Agents are offline.

## Operating across multiple Agents

There is no fleet-wide mutation Tool. Follow this sequence per Agent:

1. Call `nession_server_list_agents` with `{}` and select an `online`
   `agent_id`.
2. Call `nession_agent_list_sessions` with that `agent_id` to inspect live
   Sessions and their current `instance_id` values.
3. Perform mutations naming that exact `agent_id` and observed `instance_id`
   (see `references/session.md`).
4. Re-read to confirm the outcome.
