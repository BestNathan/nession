---
title: "Timer Agent-local Run Timeline and on-demand Execution Logs"
description: "Agent-local 0600 Run Timeline (64-event head+tail truncated) and structured Execution Logs (256 KB ring-truncated, dual write+read redaction, ENV keys only), zero Server SQLite timeline/log tables, 3-line sanitized Server failure summaries, authenticated on-demand relay RPCs with honest offline/pruned degradation, and progressive-disclosure Web/App Run Detail UI"
topic: engineering
categories: ["architecture", "protocol", "server", "agent", "web", "storage", "security", "observability"]
status: verified
created_at: 2026-12-30T11:30:20Z
updated_at: 2026-12-30T11:30:20Z
sources: ["https://github.com/BestNathan/nession/blob/cdf820aeaa64eadc2d38a8784905ccf3f2661afa/docs/architecture/timer.md", "https://github.com/BestNathan/nession/blob/cdf820aeaa64eadc2d38a8784905ccf3f2661afa/crates/nession-protocol/src/contracts/timer/v1.rs", "https://github.com/BestNathan/nession/blob/cdf820aeaa64eadc2d38a8784905ccf3f2661afa/crates/nession-agent/src/timer/observability.rs", "https://github.com/BestNathan/nession/blob/cdf820aeaa64eadc2d38a8784905ccf3f2661afa/crates/nession-server/src/server/handler/server_timer_run_timeline_v1.rs", "https://github.com/BestNathan/nession/blob/cdf820aeaa64eadc2d38a8784905ccf3f2661afa/crates/nession-server/src/server/handler/server_timer_run_log_v1.rs", "https://github.com/BestNathan/nession/issues/5773", "https://github.com/BestNathan/nession/pull/5788"]
---

# Timer Agent-local Run Timeline and on-demand Execution Logs

## Decision

Nession keeps Timer execution telemetry **strictly Agent-local** (`0600`, bounded, redacted) and never persists timeline events or raw execution logs in Server SQLite (owner decisions `1=B` dedicated Requirement `#5773`, `2=A` concise Server failure summary):

- **Bounded Agent-local Execution Timeline (`TimerRunEvent`).** `crates/nession-agent/src/timer/observability.rs` (`TimerRunObservabilityStore`) persists ordered lifecycle events per run atomically with Unix `0600` permissions. Events cover the full lifecycle (`trigger_received`, `policy_checked`, `prepared`, `session_ready`, `prompt_submitted`, `event_observed`, `user_action` / `timeout_triggered`, `finalized`), cap at `TIMER_TIMELINE_MAX_EVENTS = 64` (preserving head 32 + tail 32 with `truncated = true`), and collapse repeated `quiet_terminal` observations into `quiet_terminal_count` (never marking completion).
- **Bounded structured Execution Logs with dual redaction.** Logs are written in `[<RFC3339-UTC-ms>] [<stage>] [<level>] <msg>` format with `0600` permissions and `TIMER_LOG_MAX_BYTES = 256 KiB` line-boundary ring truncation. Canonical `redact_secret_patterns` (token prefixes, `Bearer`, and secret `key=value` / `key: value` pairs) runs on **both write and read paths** (plus defensive Server relay re-redaction). Preparation logs record `#170` **ENV key names only** (`format_env_keys`), never values. Deterministic retention prunes beyond the latest `200` terminal runs / `7` days linked to the Agent journal.
- **3-line sanitized Server failure summary.** On `Failed` / `Blocked` runs, Agent reports `build_failure_summary` (reason + up to `TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES = 3` sanitized context lines within `TIMER_SUMMARY_MAX_CHARS`) onto Server `TimerRunRecord.error_reason` so failures stay readable while the Agent is offline. Zero Server SQLite timeline or log tables exist.
- **Authenticated on-demand relay RPCs & honest degradation.** `server.timer.run-timeline` / `agent.timer.run-timeline` and `server.timer.run-log` / `agent.timer.run-log` (Query lane) verify caller authentication and relay on demand. Responses degrade honestly with `agent_offline` (missing/offline/unreachable Agent), `capability_unavailable` (manifest mismatch), and `pruned_locally` (Agent `not_found` for a run known to Server `timer_runs`), never fabricating history.
- **Progressive-disclosure Web/App Run Detail UI.** `TimerRunDetailView` and `useRunObservability` (`web/src/capabilities/timers/`) render the compact Run header (`Open Session` / `View Conversation` drill-down, always-visible 3-line Server failure summary), load **Execution Timeline** by default, fetch **Execution Log** strictly on tab activation (with level filter, keyword search, `Load older`, `Refresh tail`, `Copy`), use canonical `--nession-*` tokens, and push `run_id` onto the single `AppPageHeader` depth in App mode.

## Context and evidence

- Delivered in PR #5788 (`cdf820aeaa64eadc2d38a8784905ccf3f2661afa`) for Requirement #5773 on top of Timer multi-execution (`#5771` / PR #5783).
- Interactive prototype published at `timer-run-observability-5773` (`2aa1aee0d3d9d475c641032fcfb588be834ab833`).
- Verified on exact PR HEAD `fb943e56aa52584a3f37e78c4142be2d1118c0a7` (`49 successful / 6 skipped / 0 failing / 0 pending`, incl. `E2E / Tests` `timer-workspace` `6/6`, `chrome-native-linux`, `rust-test-integration`, `rust-coverage`, `web-coverage`), and `Acceptance / Orchestrator` (`SC-01..SC-08` all `Pass` on `9333c3f525cfe3d97a7ff4c853ec5a5f38b1d087`).
- Integration coverage in `crates/nession-workspace-tests/tests/integration/timer_observability.rs`, `crates/nession-server/src/server/handler/tests/server_timer_v1.rs` (asserting zero Server SQLite timeline/log tables), `crates/nession-agent/src/timer/observability.rs`, `web/src/capabilities/timers/__tests__/integration/TimerRunDetailView.test.tsx`, `TimersWorkspace.test.tsx`, and `e2e/tests/browser/timer-workspace.spec.ts`.

## Related knowledge

- [Timer multi-execution architecture and end-to-end lifecycle](./timer-multi-execution-architecture-and-end-to-end-lifecycle.md) owns `worker_execution` v1, `session_submit_execution` v1, `TimerRunRecord` lineage, and the `#5581` `observe_run` loop emitting these timeline stages.
- [Session environment binding and effective observation](./session-environment-binding-and-effective-observation.md) owns `#170` ENV ownership (only ENV key names appear in Timer observability artifacts).

## Limits / when to revisit

- Historical timelines and logs are unavailable when the executing Agent is offline (`agent_offline`) or has pruned them past `200` runs / `7` days (`pruned_locally`). Only the sanitized 3-line Server failure summary remains visible offline.
- Regex-based `redact_secret_patterns` defends known token prefixes, `Bearer` headers, and secret key-value patterns; arbitrary unlabelled high-entropy secrets emitted by an external provider remain outside structural pattern detection.
- Revisit if operators later request opt-in external log shipping or remote archival beyond Agent-local retention.
