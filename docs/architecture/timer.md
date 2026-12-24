# Timer Architecture

How Nession models, places, persists, reconciles, and executes durable
recurring or one-shot Timers across Server, Agent, Web, and App.

This document is the canonical architecture owner for the Timer series:

- [#3807](https://github.com/BestNathan/nession/issues/3807) — Server-owned Timer definitions, versioned Agent placement, CAS, tombstones, and reconcile protocol.
- [#3808](https://github.com/BestNathan/nession/issues/3808) — Agent-native scheduler providers (`systemd` user / `launchd` LaunchAgent / bounded `internal`) and trusted opaque dispatcher.
- [#3809](https://github.com/BestNathan/nession/issues/3809) — Generic versioned Executor Registry, durable Run Manager/journal, offline leases, and epoch fencing.
- [#5675](https://github.com/BestNathan/nession/issues/5675) — P0 Session Executor (existing & new intelligent Sessions) and managed Session lifecycle, consuming the canonical `#5581` Session Event System.
- [#3810](https://github.com/BestNathan/nession/issues/3810) — Web/App Timer Workspace UI inside the existing `WorkspaceShell`.

## 1. Ownership boundaries

```text
Consumer (Web / App / CLI / MCP)
  │  server.timer.{create,get,list,update,delete,pause,resume,assignments}
  ▼
nession-server: TimerService (SQLite WAL, m017_timers)
  ├── timer_definitions   (desired intent, revision CAS, deleted_at_ms tombstone)
  └── timer_assignments   (resolved agent_id, epoch, desired/applied revision, observed status)
  │
  ├── agent.timer.apply       (single revision or tombstone push after commit)
  ├── agent.timer.reconcile   (bounded full snapshot + tombstones on Agent reconnect)
  ├── agent.timer.status      (live observed refresh)
  ├── server.agent.timer-observed  (one-way fenced Agent observation)
  └── server.timers.changed   (identity/epoch/revision/status invalidation push)
  ▼
nession-agent: AgentTimerStore (0600 atomic state; Stage 2 adds SchedulerProvider)
  └── Stage 3 (#3809) adds single ExecutorRegistry + durable RunManager
        └── Stage 4 (#5675) registers P0 `session` v1 Executor
```

1. **Server is the sole authority for desired intent and placement.** A Project
   may own or reference a Timer, but never owns a second scheduler.
2. **Agent owns local realization and execution.** Observed state is evidence
   from the assigned Agent, never a competing definition authority.
3. **One versioned Executor binding per Timer.** `TimerExecutorBinding` stores
   `executor_type`, `executor_version`, `config_revision`, and opaque JSON
   `config` (raw credentials and shell-command keys are rejected at the protocol
   boundary). P0 delivers only the Session Executor (`#5675`) inside `#3809`'s
   single Registry.
4. **Commit before deliver.** Server commits desired state and tombstones
   before attempting `agent.timer.apply`. An offline/unreachable Agent keeps the
   assignment `pending` or `degraded`, never falsely `ready`, and never triggers
   automatic cross-Agent migration.

## 2. Fail-closed placement & fencing

- **`agent`**: target Agent must be registered; if online with a manifest that
  omits `agent.timer.apply`, placement fails closed with
  `capability_unavailable`.
- **`session_affinity`**: target `(agent_id, session_name)` must exist and match
  `instance_id` exactly. Project-owned Timers cannot target a Session bound to
  a foreign Project.
- **`project_location_affinity`**: Project-owned Timers cannot target a foreign
  Project. A multi-Location Project must resolve unambiguously to a single
  Location; zero matches fail with `not_found`, multiple matches fail with
  `ambiguous_placement`.
- **Revision CAS & tombstones**: `update`, `pause`, `resume`, and `delete`
  require matching `expected_revision` and `deleted_at_ms IS NULL`. Deleting
  advances both `revision` and `epoch` and stores a durable tombstone; recreating
  the same `timer_id` is rejected as `tombstoned`.
- **Observed fencing**: `record_observed` accepts updates only from the assigned
  `agent_id` at the exact current `epoch` with monotonic `applied_revision <=
  desired_revision`, and never lets a non-tombstoned observation overwrite a
  tombstone.
