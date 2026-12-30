---
title: "Timer multi-execution architecture and end-to-end lifecycle"
description: "Pluggable Timer multi-execution architecture on ExecutorRegistry (worker_execution v1 and session_submit_execution v1), Server materialization with follow_latest re-materialization vs pinned isolation, real runtime launch/SessionAffinity guards, #5581 observe_run loop with 9-condition reclaim and keep_session fence, full-lifecycle timeout, Queue dequeue, internal tick, launchd local-TZ Once cleanup, and Web/App Timer Workspace UI"
topic: engineering
categories: ["architecture", "protocol", "server", "agent", "web", "storage", "security"]
status: verified
created_at: 2026-12-30T03:09:19Z
updated_at: 2026-12-30T11:30:20Z
sources: ["https://github.com/BestNathan/nession/blob/35205d69b5059bd90c0cd6c28ad2647ecad9ea81/docs/architecture/timer.md", "https://github.com/BestNathan/nession/blob/35205d69b5059bd90c0cd6c28ad2647ecad9ea81/crates/nession-protocol/src/contracts/timer/v1.rs", "https://github.com/BestNathan/nession/blob/35205d69b5059bd90c0cd6c28ad2647ecad9ea81/crates/nession-agent/src/timer/executors_v2.rs", "https://github.com/BestNathan/nession/blob/35205d69b5059bd90c0cd6c28ad2647ecad9ea81/crates/nession-server/src/db/migration/m024_timer_multi_execution.rs", "https://github.com/BestNathan/nession/blob/cdf820aeaa64eadc2d38a8784905ccf3f2661afa/docs/architecture/timer.md", "https://github.com/BestNathan/nession/issues/5771", "https://github.com/BestNathan/nession/pull/5783", "https://github.com/BestNathan/nession/issues/5773", "https://github.com/BestNathan/nession/pull/5788"]
---

# Timer multi-execution architecture and end-to-end lifecycle

## Decision

Nession Timer separates trigger scheduling from execution semantics inside `#3809`'s single canonical `ExecutorRegistry`, splitting the legacy inline `session` v1 form into two strict, pluggable Execution types while closing all five end-to-end production execution-loop gaps identified in `#5771`:

- **`worker_execution` v1 (`timer.executor.worker.run`).** Persists lightweight reference config (`worker_id`, `version_mode`: `follow_latest | pinned`, conditional `pinned_revision`, optional `work_ref`, optional `extra_prompt`, optional `cleanup_policy_override`). Server pre-materializes `MaterializedWorkerExecution` (`worker_id@revision`, resolved directory, `#170` ENV snapshots, Sandbox policy, Provider, `launch_mode`, `base_prompt`, `cleanup_policy`) into `TimerDesiredItem`, persisted `0600` on Agent for deterministic `offline_allowed` execution. On `server.worker.update`, Server auto re-materializes and pushes `follow_latest` Timers (bumping `epoch` if the target Agent changed) while leaving `pinned` Timers untouched. Execution delegates to the real directory, ENV binding, Sandbox launch barrier, provenance tags, and shared `PromptComposer` (`crates/nession-protocol/src/contracts/worker/prompt_composer.rs`).
- **`session_submit_execution` v1 (`timer.executor.session_submit.run`).** Enforces `TimerPlacementPolicy::SessionAffinity(agent_id, target_session, target_instance_id)` on Server and Agent. Before calling `submit_prompt`, Agent verifies live `target_instance_id`, real Coding Agent `runtime_instance_id` (refusing tmux `instance_id` fallback), `busy == false`, and `manually_controlled == false`. Supports optional `work_ref` augmentation and never auto-reclaims (`cleanup_status = not_applicable`, `keep_session = true`).
- **ENV owns `model` and `account_ref` (`#170`).** Both Execution contracts and the Web/App Timer Workspace UI omit and reject `model` and `account_ref` duplication; `validate_against_schema` in `executor.rs` supports JSON Schema nullable type arrays (e.g. `["integer", "null"]`) so serialized optional `null` fields validate strictly.
- **End-to-end execution lifecycle closure.**
  1. `session/events.rs` retains a bounded local recent-event ring (`MAX_RECENT_LOCAL_EVENTS = 1024`) after Server ACK.
  2. Background `observe_run` consumes real `#5581` Session Events (plus honest snapshot fallback; `QuietTerminal` never completes), drives `Running` / `WaitingAttention` / `Completed` / `Failed`, runs 9-condition `finalize()` auto-reclaim for `worker_execution`, and re-reads atomic `keep_session` fences right before reclaim.
  3. Full-lifecycle `enforce_timeouts` spans the entire `Running` duration (`started_at_ms + timeout_seconds`), invokes `cancel()`, and records `Failed` (confirmed stopped) vs `Unknown` (`possible_external_side_effect = true`, ambiguous).
  4. `TimerOverlapPolicy::Queue` dequeues `Scheduled` runs FIFO reusing `run_id` after active run completion; `SchedulerRegistry::fire_internal_due` ticks when `internal` fallback is active.
  5. `LaunchdUserProvider::render_plist` emits local-timezone wall-clock `Once` schedules and `AgentTimerStore::cleanup_consumed_once` removes consumed one-shot plists.

## Context and evidence

- Delivered in PR #5783 (`35205d69b5059bd90c0cd6c28ad2647ecad9ea81`) for Requirement #5771 on top of Worker V1 (`#5770`).
- SQLite migration `m024_timer_multi_execution` adds non-secret materialized projection columns on `timer_assignments`, lineage columns (`worker_id`, `worker_revision`, `runtime_instance_id`, `work_ref`) on `timer_runs`, and a non-cascading `worker_revisions` snapshot table.
- Lease builder handlers (`create`, `update`, `pause`, `resume`) propagate `TimerService::authorized_permissions_for(&timer)` instead of empty permission lists.
- Web/App UI (`web/src/capabilities/timers/`) retires the redundant inline `session` v1 form, lets users pick `worker_execution` vs `session_submit_execution`, displays `worker_id@revision` / Session target lineage, non-secret materialized snapshots, and run statuses (`scheduled`, `running`, `unknown`, `Cancel run`, `Keep Session`) across Web 1180/1024 and App 390/375.
- Verified on exact PR HEAD `aabb7ae35e8d68a67dc3d9411521add89a6d1888`: `CI / Quality Gate` (`52665239970`, 48 passed incl. `chrome-native-linux`, `rust-test-integration`, `rust-coverage`), `E2E / Tests` (`52665239973`, `timer-workspace` 5/5 Pass), `Agent / SC Acceptance` (`52667452459`, `SC-01..09` 9/9 Pass), and local `nession-workspace-tests` (`timer_multi_execution.rs` + existing suites 13/13), `nession-agent` (34/34), `nession-server` (19/19), `nession-protocol` (14/14).

## Related knowledge

- [Timer Agent-local Run Timeline and on-demand Execution Logs](./timer-agent-local-run-timeline-and-on-demand-execution-logs.md) owns the `0600` Agent-local execution timeline, ring-truncated dual-redacted logs, authenticated relay RPCs, and 3-line sanitized Server failure summaries delivered in `#5773` (PR `#5788`).
- [Worker reusable execution configuration templates and Work prompt augmentation](worker-reusable-execution-configuration-templates-and-work-prompt-augmentation.md) owns `WorkerDefinition`, `WorkerLauncher`, `PromptComposer`, and optional Project/Direct targeting consumed by `worker_execution`.
- [Session environment binding and effective observation](session-environment-binding-and-effective-observation.md) owns `#170` model/account/credential ownership and ENV snapshots materialized into `TimerDesiredItem`.

## Limits / when to revisit

- **#5773 delivered:** Agent-local Run Timeline (`64` events head+tail truncated) and on-demand Execution Logs (`256 KiB` ring-truncated, dual-redacted, ENV keys only, 3-line sanitized failure summaries on Server) shipped in PR `#5788` (`cdf820aeaa64eadc2d38a8784905ccf3f2661afa`). Server still never stores timeline events or raw execution logs.
- `launchd` `StartCalendarInterval` evaluates host local wall clock only; non-local IANA timezones for `Once` schedules are not natively evaluated by `launchd`.
- Timer Run Manager never claims exactly-once external execution (`exactly_once_guaranteed = false`); ambiguous exits remain `Unknown` for explicit operator review.
