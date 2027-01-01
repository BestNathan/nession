---
name: nession
description: SOP for Nession Timers over MCP — Server-owned schedules, closed execution bindings (worker_execution and session_submit_execution), revision CAS, Agent assignment diagnostics, manual trigger, run history, on-demand timelines/logs, keep-session, cancellation, and safe pause instead of delete.
---

# Timer

A Timer (`timer-<id>`) is a **Server-owned scheduling definition** realized on
its assigned Agent. The Server owns desired intent (`revision`, `schedule`,
`execution`, `placement_policy`, `execution_policy`); the executing Agent owns
local scheduler realization, timelines, and raw execution logs.

## Ownership and security boundaries

- **Closed execution modes**: Phase-1 MCP creation and updates accept only
  `worker_execution` (launching a reusable Worker template) and
  `session_submit_execution` (borrowing an existing Session incarnation; never
  auto-reclaims it).
- **ENV owns model, account, and secrets**: `model` and `account_ref` are
  rejected fail-closed (`invalid_argument` / `forbidden_field`). Assignment
  projections carry non-secret `materialized_env_files[]` filenames only, and
  on-demand timelines/logs are redacted before leaving the Server.
- **No destructive delete in Phase 1**: Destructive Timer deletion is not
  exposed over MCP and remains Web UI only. Stop a Timer safely with
  `nession_server_timer_pause` using its latest `expected_revision`.

## Parameter provenance

| Parameter | Where to get it |
|---|---|
| `owner.project_id`, `placement_policy.project_id`, `location_id` | `nession_server_project_list` / `nession_server_project_get` |
| `execution.worker_id` | `nession_server_worker_list` / `nession_server_worker_get` |
| `placement_policy.agent_id`, `agent_id` | `nession_server_list_agents` |
| `target_session`, `target_instance_id`, `session_name`, `instance_id` | `nession_agent_list_sessions` |
| `timer_id`, `expected_revision` | `nession_server_timer_list` / `nession_server_timer_get` |
| `run_id` | `nession_server_timer_runs` / `nession_server_timer_trigger` |

## Timer Tools (13)

### Discovery and diagnostics

- `nession_server_timer_list`: list Timers with optional `owner_kind`
  (`project` | `user`), `owner_id`, `agent_id`, `status`, and `include_deleted`
  filters.
- `nession_server_timer_get`: read one Timer definition, its current `revision`,
  and its placement assignment status.
- `nession_server_timer_assignments`: inspect Agent realization status
  (`desired_revision` vs `applied_revision`, `deployment_status`,
  `provider_kind`, `next_due_at_ms`, and sanitized errors). Passing `agent_id`
  refreshes live observed state from that Agent when online.

### Lifecycle (CAS-guarded)

- `nession_server_timer_create`: create a Timer with `owner`, `name`, portable
  `schedule` (`once` | `interval` | `cron` + IANA `timezone`), closed `execution`
  (`worker_execution` | `session_submit_execution`), `placement_policy`, and
  optional `overlap_policy`, `missed_slot`, `connectivity_mode`,
  `missing_target`, `timeout_seconds`, `max_retries`, `enabled`.
- `nession_server_timer_update`: replace a Timer definition guarded by required
  `expected_revision`. Stale revisions fail closed with `conflict` /
  `revision_conflict` without mutating state.
- `nession_server_timer_pause`: safely disable future firings with required
  `expected_revision`.
- `nession_server_timer_resume`: re-enable a paused Timer with required
  `expected_revision`.

### Execution and observability

- `nession_server_timer_trigger`: manually trigger one run on the assigned
  Agent with an optional `idempotency_key` (auto-generated when omitted).
- `nession_server_timer_runs`: read bounded, sanitized durable run history
  (1..=200 runs) and `last_outcome`.
- `nession_server_timer_run_timeline`: fetch ordered, redacted lifecycle events
  on demand from the executing Agent. When the Agent is offline or pruned local
  data, returns `available: false` with `unavailable_reason` instead of failing.
- `nession_server_timer_run_log`: fetch bounded, redacted log chunks on demand
  from the executing Agent using `cursor_offset` / `limit_bytes` (1..=131072) or
  `tail_lines` (1..=1000). Degrades cleanly with `available: false` when
  unavailable.
- `nession_server_timer_keep_session`: atomically pin an active Timer-launched
  Session (`keep_session: true`) to prevent auto-reclaim.
- `nession_server_timer_cancel_run`: cancel an active run fenced by `timer_id`
  and `run_id`.

## Workflows

### Create a Worker-backed cron Timer

```json
{
  "tool": "nession_server_timer_create",
  "arguments": {
    "owner": {
      "kind": "project",
      "project_id": "project-123e4567-e89b-42d3-a456-426614174000"
    },
    "name": "Daily Triage",
    "schedule": {
      "kind": "cron",
      "expression": "0 9 * * 1-5",
      "timezone": "UTC"
    },
    "execution": {
      "kind": "worker_execution",
      "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000",
      "version_mode": "follow_latest"
    },
    "placement_policy": {
      "kind": "agent",
      "agent_id": "agent-1"
    },
    "overlap_policy": { "kind": "skip" },
    "missed_slot": "skip"
  }
}
```

### Safely pause, trigger, and inspect a run

```json
{
  "tool": "nession_server_timer_pause",
  "arguments": {
    "timer_id": "timer-daily-review",
    "expected_revision": 1
  }
}
```

```json
{
  "tool": "nession_server_timer_trigger",
  "arguments": {
    "timer_id": "timer-daily-review",
    "idempotency_key": "manual-trigger-1"
  }
}
```

```json
{
  "tool": "nession_server_timer_run_log",
  "arguments": {
    "timer_id": "timer-daily-review",
    "run_id": "run-12345678",
    "tail_lines": 100
  }
}
```
