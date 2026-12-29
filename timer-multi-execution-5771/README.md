# Timer Multi-Execution & End-to-End Lifecycle (#5771)

- **Owning Requirement:** [#5771](https://github.com/BestNathan/nession/issues/5771)
- **Depends on:** [Worker V1 #5770](../worker-templates-5770/index.html)
- **Pages Preview (pending Pages publish after push):** `https://bestnathan.github.io/nession/prototypes/timer-multi-execution-5771/index.html`
- **Status:** Interactive mock (not production Acceptance evidence)

## Surface & IA ownership tree

- **Web (`>= 760px`):** `WebLayout → Sidebar (Agents + Sessions) + ShellMain → WorkspaceShell → Timers + bottom CapabilityCapsule + Terminal return`
- **App (`< 760px`):** `AppLayout → single AppPageHeader (Back + title) → WorkspaceShell → Timers + bottom CapabilityCapsule`
- Shared presentation frame: `../prototype-frame-2758/frame.css` + `frame.js` (`data-nession-prototype-frame="v1"`).
- Responsive layout listens strictly to `np:resize` on `[data-np-device]` and never queries outer `window.innerWidth`.

## What this prototype validates

1. Pluggable Execution type selection (`worker_execution` v1 vs `session_submit_execution` v1), retiring the redundant inline `session` v1 form and rejecting duplicate `model`/`account_ref` fields.
2. Server-side `MaterializedExecution` snapshot preview and `follow_latest` vs `pinned` behavior when a Worker updates revision.
3. Offline lease gating (`offline_allowed` runs from materialized snapshot; `online_required` blocks).
4. `session_submit_execution` `SessionAffinity` / busy refusal, real `runtime_instance_id` display, and `not_applicable` / never-reclaim guarantee.
5. Full `#5581` event lifecycle: `QuietTerminal` never completes, `WaitingAttention`, `Completed` with 9-condition reclaim vs atomic `keep_session` fence, `Timeout → Cancel` (`failed` vs `unknown`), and `Queue` dequeueing `scheduled` runs.

## Fidelity classification

- Business data, scheduler ticks, and `#5581` events: **mock** (in-memory synthetic fixtures).
- Live Server/Agent/OS Scheduler execution: **not executed here**.
- Production Acceptance: **Pending** on #5771.

## Verification

- `node --test timer-multi-execution-5771/smoke.test.mjs` — **6/6 passed** (`model`/`account_ref` rejection, `follow_latest` vs `pinned` re-materialization, offline lease vs online-required gating, `session_submit` busy refusal & never-reclaim, `QuietTerminal` non-completion, `keep_session` fence & `Queue` dequeue, static frame/IA checks).
- **Real Chromium Playwright verification (2026-12-29):** passed with 0 console/page errors.
  - Desktop `1440×900` → `Web 1180`: measured product width `1180px`, single `.tm-web-layout`, zero prototype controls inside `[data-np-device]`.
  - Narrow review browser `960×800` vs `Web 1180`: device stayed `1180px`, `maxScroll: 337px`, left edge `20.19px`, right gap `20.03px` (both edges reachable).
  - Round trip `Web 1180 → App 390 → Web 1180` without reload: measured `390px` with single `.tm-app-layout` / `.tm-app-header`, restored `1180px` `.tm-web-layout`.
  - Click-through verified: Execution Type toggle (`worker_execution` ↔ `session_submit_execution`, zero `model`/`account_ref` fields), Worker update re-materialization (`re-materialized: 1, pinned kept: 1`), `Run Now` + `Queue` + `QuietTerminal` + `Keep Session` + `Completed` (`detached_keep_session` + dequeue), and `busy` refusal on `session_submit_execution`.
