# Timer Run Timeline & On-Demand Execution Logs (#5773)

- **Owning Requirement:** [#5773](https://github.com/BestNathan/nession/issues/5773)
- **Related:** [Timer Multi-Execution #5771](../timer-multi-execution-5771/index.html) · [Worker V1 #5770](../worker-templates-5770/index.html)
- **Pages Preview (pending Pages publish after push):** `https://bestnathan.github.io/nession/prototypes/timer-run-observability-5773/index.html`
- **Status:** Interactive mock (not production Acceptance evidence)

## Surface & IA ownership tree

- **Web (`>= 760px`):** `WebLayout → Sidebar (Agents) + ShellMain → WorkspaceShell → Timers → Runs / Run Detail`
- **App (`< 760px`):** `AppLayout → single AppPageHeader (Back + title) → WorkspaceShell → Runs / Run Detail`
- Shared presentation frame: `../prototype-frame-2758/frame.css` + `frame.js` (`data-nession-prototype-frame="v1"`).
- Responsive layout listens strictly to `np:resize` on `[data-np-device]` and never queries outer `window.innerWidth`.

## What this prototype validates

1. Agent-local-only storage for both 8-stage Execution Timeline (`TimerRunEvent`, max 64 events head+tail) and Execution Logs (`0600`, `256 KB` cap).
2. Concise 3-line sanitized failure summary persisted on Server `TimerRunRecord` so failures remain readable when Agent is offline (`run-409`).
3. On-demand Execution Log loading (fetched only when opening the Log tab), dual redaction (`[REDACTED]`), level filter, search, pagination (`Load older`), and `Refresh tail` (`run-410`).
4. Honest `agent_offline` and `pruned_locally` (`run-301`) states without fabricating history.
5. `Open Session` (live/retained) vs `View Conversation` (reclaimed) drill-down links without duplicating PTY/chat transcripts.

## Fidelity classification

- Business data, RPC responses, and log lines: **mock** (in-memory synthetic fixtures).
- Live Server/Agent relay execution: **not executed here**.
- Production Acceptance: **Pending** on #5773.

## Verification

- `node --test timer-run-observability-5773/smoke.test.mjs` — **7/7 passed** (`sanitizeLogText`, 64-event head/tail truncation, `agent_offline` + 3-line Server summary, `pruned_locally`, log level/query filtering, `Open Session` vs `View Conversation`, static frame/IA checks).
- **Real Chromium Playwright verification (2026-12-29):** passed with 0 console/page errors.
  - Desktop `1440×900` → `Web 1180`: measured product width `1180px`, single `.ob-web-layout`, zero prototype controls inside `[data-np-device]`.
  - Narrow review browser `960×800` vs `Web 1180`: device stayed `1180px`, `maxScroll: 337px`, left edge `20.19px`, right gap `20.03px` (both edges reachable).
  - Round trip `Web 1180 → App 390 → Web 1180` without reload: measured `390px` with single `.ob-app-header`, restored `1180px` `.ob-web-layout`.
  - Click-through verified: `run-408` (8-stage Timeline, `quiet_terminal` chip, `View Conversation`, on-demand Log tab + `[REDACTED]` + `error` filter), `run-410` (`Open Session`, live append + `Refresh tail`), `run-409` (`agent_offline` preserving 3-line Server failure summary), and `run-301` (`pruned_locally`).
