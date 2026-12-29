# Worker V1 — Reusable Execution Configuration Templates (#5770)

- **Owning Requirement:** [#5770](https://github.com/BestNathan/nession/issues/5770)
- **Sibling Timer Prototype:** [#5771](../timer-multi-execution-5771/index.html)
- **Pages Preview (pending Pages publish after push):** `https://bestnathan.github.io/nession/prototypes/worker-templates-5770/index.html`
- **Status:** Interactive mock (not production Acceptance evidence)

## Surface & IA ownership tree

- **Web (`>= 760px`):** `WebLayout → Sidebar (Agents + Sessions) + ShellMain → WorkspaceShell → Workers / Work + bottom CapabilityCapsule + Terminal return`
- **App (`< 760px`):** `AppLayout → single AppPageHeader (Back + title) → WorkspaceShell → Workers / Work + bottom CapabilityCapsule`
- Shared presentation frame: `../prototype-frame-2758/frame.css` + `frame.js` (`data-nession-prototype-frame="v1"`).
- Responsive layout listens strictly to `np:resize` on `[data-np-device]` and never queries outer `window.innerWidth`.

## What this prototype validates

1. Optional `Project` target vs `Direct { agent_id, working_dir }`, with `InheritProject` ENV disabled/rejected on Direct targets.
2. Strict omission of `model` and `account_ref` fields (owned solely by `#170` ENV abstraction).
3. `PromptComposer` live preview (`{{work}}` substitution, auto-append `## Work Context`, `extra_prompt` ordering, fail-closed on offline GitHub Work).
4. Unified launch creating a Session with `worker_id@revision` provenance and automatic `#2541` `Work <-> Session` binding (both from Workers Run dialog and Work "Dispatch with Worker").
5. Worker delete preserving existing Projects, Works, and Sessions.

## Fidelity classification

- Business data, Work resolution, and Session launch: **mock** (in-memory synthetic fixtures).
- Live Server/Agent/GitHub integration: **not executed here**.
- Production Acceptance: **Pending** on #5770.

## Verification

- `node --test worker-templates-5770/smoke.test.mjs` — **7/7 passed** (`PromptComposer`, `model`/`account_ref` rejection, `InheritProject` Direct guard, offline GitHub Work fail-closed, launch provenance + M:N binding, delete preserving Sessions, static frame/IA checks).
- **Real Chromium Playwright verification (2026-12-29):** passed with 0 console/page errors.
  - Desktop `1440×900` → `Web 1180`: measured product width `1180px`, single `.w-web-layout`, zero prototype controls inside `[data-np-device]`.
  - Narrow review browser `960×800` vs `Web 1180`: device stayed `1180px`, `maxScroll: 337px`, left edge `20.19px`, right gap `20.03px` (both edges reachable).
  - Round trip `Web 1180 → App 390 → Web 1180` without reload: measured `390px` with single `.w-app-layout` / `.w-app-header`, restored `1180px` `.w-web-layout`.
  - Click-through verified: Direct Worker creation (`InheritProject` disabled), Run Worker with Work (`## Work Context` preview + receipt), Work capsule `Dispatch with Worker`, and `github-offline` fail-closed notice.
