# Timer Architecture

How Nession models, places, persists, reconciles, and executes durable
recurring or one-shot Timers across Server, Agent, Web, and App.

This document is the canonical architecture owner for the Timer series:

- [#3807](https://github.com/BestNathan/nession/issues/3807) — Server-owned Timer definitions, versioned Agent placement, CAS, tombstones, and reconcile protocol.
- [#3808](https://github.com/BestNathan/nession/issues/3808) — Agent-native scheduler providers (`systemd` user / `launchd` LaunchAgent / bounded `internal`) and trusted opaque dispatcher.
- [#3809](https://github.com/BestNathan/nession/issues/3809) — Generic versioned Executor Registry, durable Run Manager/journal, offline leases, and epoch fencing.
- [#5675](https://github.com/BestNathan/nession/issues/5675) — Legacy P0 Session Executor (retained for compatibility) and managed Session lifecycle, consuming the canonical `#5581` Session Event System.
- [#5771](https://github.com/BestNathan/nession/issues/5771) — Multi-execution architecture (`worker_execution` v1 & `session_submit_execution` v1), Server-side `MaterializedExecution`, Worker-update re-materialization, real runtime adapter, and full execution lifecycle loops.
- [#3810](https://github.com/BestNathan/nession/issues/3810) — Web/App Timer Workspace UI inside the existing `WorkspaceShell`.
- [#5773](https://github.com/BestNathan/nession/issues/5773) — Agent-local Run Timeline (`TimerRunEvent`), on-demand Execution Logs (`0600`, `256 KB` ring-truncated, dual redaction), Server-side 3-line sanitized failure summary, and authenticated relay RPCs.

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

## 3. Agent scheduler realization & opaque dispatcher (#3808)

`nession-agent` composes probed `SchedulerProvider` implementations beneath
`AgentTimerStore` via `SchedulerRegistry`:

- **`systemd` (Linux user-scope)**: writes `nession-timer-<id>.{service,timer}`
  under `$XDG_CONFIG_HOME/systemd/user` (or `~/.config/systemd/user`). Never
  escalates to system scope and never invokes `loginctl enable-linger`.
  `Persistent=true` is emitted only for `missed_slot = bounded_catch_up`;
  `survives_reboot` reflects read-only `Linger=yes`.
- **`launchd` (macOS user-scope)**: writes `com.nession.timer.<id>.plist` under
  `~/Library/LaunchAgents` and bootstraps into `gui/<uid>` (fallback
  `user/<uid>`). Surfaces honest sleep/logout/local-timezone limits and never
  claims systemd `Persistent` equivalence.
- **`internal` (bounded fallback)**: in-memory scheduler capped at
  `TIMER_RECONCILE_MAX_ENTRIES`, explicitly reporting
  `survives_agent_restart = false` and `survives_reboot = false`. An explicitly
  requested provider that is unknown or unavailable fails closed (`Blocked`)
  with zero silent fallback.
- **Ownership markers & orphan sweep**: every generated unit/plist embeds
  `X-Nession-Managed-Timer`. Mutating or deleting a file without that marker
  fails closed with `OwnershipViolation`; foreign OS units are never touched.
  Full `reconcile` removes only Nession-owned orphaned realizations.
- **Opaque trusted dispatcher (`nession-agent --timer-dispatch`)**: native
  scheduler units invoke `nession-agent --timer-dispatch` with opaque identity
  flags only (`--trigger-dir`, `--agent-id`, `--timer-id`, `--epoch`,
  `--revision`, `--provider`, optional `--planned-slot`). No raw shell commands,
  prompts, or secrets enter OS unit/plist files. The dispatcher validates inputs
  and atomically writes a `0600` `TimerTriggerRecord` under
  `<trigger_dir>/pending/`. `agent.timer.status` reports probed
  `TimerSchedulerProviderInfo` diagnostics alongside observed realizations.

## 4. Generic Executor Registry & durable Run Manager (#3809)

`nession-agent` composes a single immutable `ExecutorRegistry`
(`crates/nession-agent/src/timer/executor.rs`) and a durable `TimerRunManager`
(`crates/nession-agent/src/timer/run_manager.rs`):

- **Explicit Action registration (never auto-registered MCP Tools)**: Core and
  Extension contributors register versioned `TimerExecutorHandler` implementations
  keyed by `(executor_type, executor_version)`. Duplicate keys fail closed at
  composition time naming both contributors. MCP Tools and Protocol Units are
  never automatically exposed as schedulable actions; both layers delegate to
  shared business services.
- **Fail-closed dispatch authorization**: before any `prepare` or `start` side
  effect runs, `ExecutorRegistry::validate_and_authorize` rejects absent keys,
  `disabled`/`unavailable` descriptors, missing required permissions (Project
  ownership alone never grants action execution permission), and schema-invalid
  configs (strict `required`, `properties`, `enum`, `additionalProperties: false`).
- **Durable journal & non-guarantee of exactly-once**:
  `timer-journal-{suffix}.json` (`0600` atomic write) persists logical runs,
  unique `idempotency_key` deduplication (`slot:{timer_id}:{epoch}:{planned_slot_ms}`
  and independent `manual:{timer_id}:{epoch}:{key}`), persisted authorization
  leases, and pending Server report IDs. A crash, restart, or timeout after a
  `submission_receipt` exists marks the Run `unknown` with
  `possible_external_side_effect = true` and `exactly_once_guaranteed = false` —
  it is **never** blindly re-executed.
- **Overlap, missed-slot & stale Session fencing**: `skip`, `queue`, and
  `bounded_catch_up` policies are enforced per `timer_id`. Pinned
  `SessionAffinity` targets re-verify `@nession_instance_id` via the canonical
  `TmuxClient`; stale/missing instances block or fail without silent recreation.
- **Online vs offline leases & epoch fencing**: `online_required` refuses
  dispatch while disconnected from the Server; `offline_allowed` requires a
  persisted, unrevoked, unexpired lease matching `(agent_id, epoch)`. There is
  no implicit cross-Agent failover.
- **Sanitized Server projection vs local raw logs**: raw execution logs stay
  strictly local under `timer-logs-{suffix}/<run_id>.log` (`0600`). On reconnect
  (and after manual run/cancel), the Agent flushes sanitized `TimerRunRecord`
  facts over `server.agent.timer-runs` into SQLite `timer_runs` (`m018_timer_runs`),
  rejecting raw credential patterns and `exactly_once_guaranteed = true`.
  Clients inspect lineage via `server.timer.runs` and control runs via
  `server.timer.trigger`, `server.timer.cancel-run`, and
  `server.timer.keep-session`.

## 5. P0 `session` v1 Executor & managed Session lifecycle (#5675)

`nession-agent` registers the P0 **`session` v1** Executor directly inside
`#3809`'s single immutable `ExecutorRegistry`
(`crates/nession-agent/src/timer/session_executor.rs`) — there is **no**
second registry, scheduler, event bus, Kafka, or separate control plane.

### 5.1 Provider capability matrix (authoritative in `supported_provider_capabilities`)

| Provider (`provider_id`) | `model` override | `account_ref` | Explicit `sandbox_profile` override | Enforced `read_only` scope |
|---|---|---|---|---|
| `claude-code` | Yes | Yes | Yes | Yes |
| `codex` | Yes | Yes | Yes | Yes |
| `agy` | Yes | Yes | **No** (rejected fail-closed; provider-managed) | Yes |
| Other / unknown | Rejected | Rejected | Rejected | Rejected |

Unsupported overrides fail closed in `validate_session_executor_config` before
any side effect executes.

### 5.2 Execution modes & ownership

- **`existing_session` (borrowed):** binds exact `(agent_id, target_session,
  target_instance_id)` and optional `expected_conversation_id`. Re-verifies the
  live incarnation before submit, refuses busy or manually controlled Sessions,
  submits prompt only via the canonical `CodingAgentEndpoint`, and **never**
  auto-reclaims (`cleanup_status = not_applicable`, `keep_session = true`).
  Using `cleanup_policy = reclaim_on_success` with `existing_session` is
  rejected at validation.
- **`new_session` (Run-owned managed lifecycle):** requires explicit
  `project_id` (cross-project ownership mismatch fails `Unauthorized`),
  `provider_id`, `permission_scope` (`read_only` or `workspace_write`), and
  `cleanup_policy` (`reclaim_on_success` or `retain_always`). Creates a Session
  with orthogonal `TimerSessionProvenance { origin: Timer, owner_ref, timer_id,
  run_id, managed_policy, managed_revision, keep_session }`, enters the
  provider via `CodingAgentEndpoint::enter`, and submits via
  `CodingAgentEndpoint::submit`. Read-only scope is enforced by the runtime
  adapter before creation; prompt text is never treated as a security boundary.

### 5.3 Recovery & `#5581` Session Event reconciliation

- `SessionExecutor::observe` consumes canonical `#5581` Session Events by
  `event_cursor`. An expired cursor triggers authoritative snapshot
  reconciliation (`snapshot_session_state`).
- **Quiet terminal output or plain shell idle never emits completion.**
  Completion requires an explicit `execution.completed` event or confirmed
  native turn outcome.
- `SubmitOutcome::Indeterminate`, timeouts with ambiguous cancellation, and
  Agent restarts after `submission_receipt` transition the Run to `unknown`
  with `possible_external_side_effect = true` and `exactly_once_guaranteed =
  false` — never blindly re-executed.
- `business_outcome` is persisted independently of execution `status`.

### 5.4 Race-safe managed Session reclaim & `keep_session` fence

Auto-reclaim of a `new_session` managed Session runs in
`SessionExecutor::try_reclaim_managed_session` **only** when all nine
conditions hold:

1. `mode == new_session` (borrowed Sessions never auto-reclaim).
2. `cleanup_policy == reclaim_on_success`.
3. Execution confirmed `completed` (failure/unknown/attention/ambiguity retain).
4. Durable `result_ref` exists.
5. No open attention request on the instance.
6. No human takeover (`manually_controlled == false`).
7. `keep_session == false` (checked atomically before terminate).
8. Live `@nession_instance_id` still equals the owned `session_instance_id`
   (replacement fenced).
9. No active dependent/background work and conversation history persisted.

`server.timer.keep-session` / `agent.timer.keep-session` atomically sets
`keep_session = true` and `cleanup_status = detached_keep_session` in the
Agent's `0600` journal before notifying the Executor, fencing any concurrent or
future reclaim. Cleanup failure records `cleanup_status = failed` independently
of execution `status = completed`; terminating a runtime never deletes
workspace or conversation history.

Server projection persists all nullable Session lineage columns in SQLite
(`m019_timer_run_session_fields`) and authorizes only
`timer.executor.session.run` on leases bound to `session` v1.

## 6. Multi-Execution Architecture & End-to-End Lifecycle (#5771)

`#5771` evolves the single canonical `ExecutorRegistry` into a multi-execution
model while keeping it open for future types (e.g. `command_execution`,
`webhook_execution`). Both P0 built-ins strictly exclude `model` and
`account_ref` — both are owned solely by `#170` ENV profiles.

### 6.1 Built-in Execution types

1. **`worker_execution` v1 (`timer.executor.worker.run`)**
   - Persists lightweight reference config: `worker_id`, `version_mode`
     (`follow_latest` | `pinned`), `pinned_revision?` (required iff `pinned`),
     `work_ref?`, `extra_prompt?`, `cleanup_policy_override?`.
   - Server resolves `WorkerDefinition` (`workers` for `follow_latest`,
     immutable `worker_revisions` snapshots from `m024_timer_multi_execution`
     for `pinned`), target directory, `#170` `env_snapshots`, effective
     `SandboxPolicy`, `provider_id`, `launch_mode`, `base_prompt`, and
     `cleanup_policy` into a self-contained `MaterializedExecution::Worker`
     inside `TimerDesiredItem` (persisted `0600` on the Agent for
     `offline_allowed` autonomy and exact `worker_id@revision` audit lineage).
   - `env_snapshots` never cross back to Web/App; `timer_assignments` stores
     only non-secret summary columns (`materialized_worker_id`,
     `materialized_worker_revision`, `materialized_working_dir`,
     `materialized_provider_id`, `materialized_launch_mode`,
     `materialized_cleanup_policy`, `materialized_env_files_json`).
   - Updating a Worker (`server.worker.update`) automatically re-materializes
     and pushes fresh `TimerDesiredItem` snapshots to all `follow_latest`
     Timers referencing it (bumping `epoch` if the resolved Agent changed);
     `pinned` Timers remain untouched.
   - On trigger, Agent composes the final prompt via the single shared
     `PromptComposer` (`nession_protocol::contracts::worker::prompt_composer`),
     launches a real managed Session (validated `working_dir`, ENV binding,
     Sandbox barrier, `@nession_origin=timer` / `@nession_worker_id` /
     `@nession_worker_revision` options), enters with the mapped
     `RuntimeControlTransport` (`interactive_tui` → `ManagedPty`,
     `managed_acp` → provider native transport), and runs the 9-condition
     auto-reclaim fenced by atomic `keep_session`.

2. **`session_submit_execution` v1 (`timer.executor.session_submit.run`)**
   - Config: `target_session`, `target_instance_id`, `provider_id?`,
     `expected_conversation_id?`, `prompt`, `work_ref?`.
   - Enforces `TimerPlacementPolicy::SessionAffinity(agent_id, target_session,
     target_instance_id)` matching the target fields exactly.
   - Verifies live `target_instance_id`, real Coding Agent
     `runtime_instance_id` (never falls back to tmux `instance_id`),
     `busy == false`, and `manually_controlled == false` before calling
     `CodingAgentEndpoint::submit()`.
   - Supports optional `work_ref` prompt augmentation via `PromptComposer`.
   - Never auto-reclaims the borrowed Session (`cleanup_status =
     not_applicable`, `keep_session = true`).

### 6.2 Closed production execution-loop semantics

1. **Real `LiveSessionRuntimeAdapter`**: `create_managed_session` validates
   `working_dir`, attaches `#170` `env_snapshots`, enforces `SandboxPolicy`,
   records initial metadata, and writes provenance tmux options.
   `inspect_session` combines tmux `list_sessions_observing` (`instance_id`,
   `attached_clients`) and `coding_agent.status` (`runtime_instance_id`,
   `provider_id`, `conversation_id`, `busy`, `manually_controlled`,
   `open_attention_reason`, `active_dependent_work`, `history_persisted`).
2. **Local `#5581` event ring & background `observe_run` loop**:
   `SessionEventOutbox` keeps a bounded in-memory ring
   (`MAX_RECENT_LOCAL_EVENTS`) independent of Server ACK retirement. The Agent
   background loop calls `observe_active_runs`, translating `#5581` events
   (`QuietTerminal` never completes) with honest snapshot fallback on
   `CursorExpired`, re-reading `keep_session` atomically right before
   `finalize()`.
3. **Full-lifecycle timeout enforcement**: `enforce_timeouts` spans the entire
   `Running` / `WaitingAttention` duration (`started_at_ms + timeout_seconds`),
   invokes `cancel()` with real `runtime_instance_id`, and records `failed`
   (confirmed stopped, managed Session retained) vs `unknown`
   (`possible_external_side_effect = true`, ambiguous).
4. **Overlap `Queue` FIFO dequeue & `internal` fallback tick**:
   `dequeue_scheduled_runs` promotes the oldest `scheduled` run for each idle
   Timer in-place preserving `run_id` and `idempotency_key`.
   `SchedulerRegistry::fire_internal_due` ticks when the bounded `internal`
   fallback is active (with deterministic `Cron` next-due computation).
5. **`launchd` `Once` local timezone & cleanup**: `LaunchdUserProvider`
   renders `Once` `StartCalendarInterval` in host local wall-clock time
   (with `--planned-slot` and `X-Nession-Schedule-Kind: once` marker), and
   `AgentTimerStore::cleanup_consumed_once` removes consumed one-shot plists
   (preserving `X-Nession-Managed-Timer` ownership checks).

## 7. Agent-local Run Timeline & On-demand Execution Logs (#5773)

Detailed execution telemetry stays **strictly local on the executing Agent**
(`crates/nession-agent/src/timer/observability.rs`). Server SQLite never adds a
`timer_run_events` / timeline / raw-log table; it stores only the existing
`timer_runs` snapshot plus a concise sanitized failure summary.

### 7.1 Local storage, bounds, and dual redaction

- **Execution Timeline (`<log_dir>/<run_id>.timeline.json`, `0600` atomic write):**
  - Stores ordered `TimerRunEvent` entries covering all 8 lifecycle stages:
    `trigger_received`, `policy_checked`, `prepared`, `session_ready`,
    `prompt_submitted`, `event_observed`, `user_action` / `timeout_triggered`,
    and `finalized`.
  - Bounded to `TIMER_TIMELINE_MAX_EVENTS` (`64`) events per run, preserving
    head (`32`) + tail (`32`) with `truncated = true`.
  - Repeated `#5581` `quiet_terminal` ticks collapse into a single counter
    (`quiet_terminal_count`) and never mark completion.
  - ENV metadata records sorted unique key names only — never values.
- **Execution Logs (`<log_dir>/<run_id>.log`, `0600` atomic write):**
  - Structured line format: `[<RFC3339-UTC-ms>] [<stage>] [<level>] <msg>`.
  - Bounded per-run size (`TIMER_LOG_MAX_BYTES = 256 KB`) with line-boundary
    ring truncation (`truncated = true`).
  - Redacted via the canonical `nession_protocol::contracts::timer::v1::redact_secret_patterns`
    helper on **both** write and read (covering token prefixes, `Bearer <token>`,
    and `key=value` / `key: value` secret assignments).
- **Retention & deterministic pruning:** artifacts are pruned alongside journal
  retention (latest `TIMER_LOG_MAX_RETENTION_RUNS = 200` terminal runs, max
  `TIMER_LOG_MAX_RETENTION_DAYS = 7` days). Pruned runs clear
  `local_log_retained = false` and surface `unavailable_reason = "pruned_locally"`.

### 7.2 Server-side 3-line sanitized failure summary

When a Run becomes `failed` or `blocked`, `build_failure_summary` populates
`TimerRunRecord.error_reason` with the sanitized reason plus up to
`TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES` (`3`) sanitized recent context lines,
strictly bounded within `TIMER_SUMMARY_MAX_CHARS` (`1024`). Users can therefore
diagnose failures even while the executing Agent is offline.

### 7.3 On-demand authenticated relay RPCs

- `server.timer.run-timeline` → `agent.timer.run-timeline` (`timer_id`, `run_id`)
  returns `{ available, unavailable_reason?, events, truncated, quiet_terminal_count? }`.
- `server.timer.run-log` → `agent.timer.run-log` (`timer_id`, `run_id`,
  `cursor_offset?`, `limit_bytes?`, `tail_lines?`) returns
  `{ available, unavailable_reason?, chunks, next_offset, has_more, truncated }`.
- Unauthenticated callers are rejected with `unauthorized`. Offline or
  unreachable Agents return honest `unavailable_reason = "agent_offline"`,
  missing capabilities return `"capability_unavailable"`, and runs known to
  Server but absent on Agent return `"pruned_locally"`. Server defensively
  re-redacts relayed text before replying to clients.

### 7.4 Progressive disclosure Run Detail UI & drill-down

- Runs list remains compact. Clicking a Run row opens Run Detail (Web detail
  subview; App single `AppPageHeader` + Back via `WorkspaceDepthControl`).
- Header surfaces status, cleanup pill, duration, Worker/Work/Session lineage,
  and the Server-side 3-line failure summary card when `failed`/`blocked`
  (always visible even when `agent_offline`).
- No conversation transcripts or PTY output are duplicated in Timer logs:
  live/retained/detached runs link to **Open Session**, while reclaimed runs
  with a persisted `conversation_id` link to **View Conversation**.
- **Execution Timeline** is the default tab; **Execution Log** fetches
  `server.timer.run-log` strictly on demand when opened, supporting level
  filtering, search, `Load older` pagination, `Refresh tail`, and `Copy`.
