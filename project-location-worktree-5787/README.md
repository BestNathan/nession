# Unified Project Location & Git Worktree Isolation (#5787)

- **Owning Requirement:** [#5787](https://github.com/BestNathan/nession/issues/5787)
- **Related:** [Worker V1 #5770](../worker-templates-5770/index.html) · [Timer Multi-Execution #5771](../timer-multi-execution-5771/index.html)
- **Pages Preview (pending Pages publish after push):** `https://bestnathan.github.io/nession/prototypes/project-location-worktree-5787/index.html`
- **Status:** Interactive mock (not production Acceptance evidence)

## Surface & IA ownership tree

- **Web (`>= 760px`):** `WebLayout → Sidebar (Projects + active Sessions) + ShellMain → WorkspaceShell → Projects → nession → Locations / Location Detail`
- **App (`< 760px`):** `AppLayout → single AppPageHeader (Back + title) → WorkspaceShell → Locations / Location Detail`
- Shared presentation frame: `../prototype-frame-2758/frame.css` + `frame.js` (`data-nession-prototype-frame="v1"`).
- Responsive layout listens strictly to `np:resize` on `[data-np-device]` and never queries outer `window.innerWidth`.

## What this prototype validates

1. Unified `ProjectLocation` (`Existing` + `Managed`) with zero host cache path exposure for `Managed`.
2. External default worktree root (`~/.nession/worktrees/<location_id>/<slug>`) and three-level `root_protection` (`none | warn | forbid_direct`).
3. Fail-closed `fetch_before_worktree` refusal and non-Git `direct`-only enforcement.
4. `Worktree 1 : N Session` attachment and all 4 safety gates on removal (active sibling, dirty, unpushed, non-managed).
5. Managed Location `in_use` delete refusal vs safe `Existing` declaration-only delete.

## Fidelity classification

- Business data, Git topology, and Overlay leases: **mock** (in-memory synthetic fixtures).
- Live Server/Agent/Git/Sandbox execution: **not executed here**.
- Production Acceptance: **Pending** on #5787.

## Verification

- `node --test project-location-worktree-5787/smoke.test.mjs` — **7/7 passed** (external default worktree root, `forbid_direct` blocking, `fetch_before_worktree` fail-closed, `Worktree 1:N Session` + all 4 safety gates, Managed `in_use` delete refusal & no host path, non-Git refusal, static frame/IA checks).
- **Real Chromium Playwright verification (2026-12-30):** passed with 0 console/page errors.
  - Desktop `1440×900` → `Web 1180`: measured product width `1180px`, single `.pl-web-layout`, zero prototype controls inside `[data-np-device]`.
  - Narrow review browser `960×800` vs `Web 1180`: device stayed `1180px`, `maxScroll: 337px`, left edge `20.19px`, right gap `20.03px` (both edges reachable).
  - Round trip `Web 1180 → App 390 → Web 1180` without reload: measured `390px` with single `.pl-app-header`, restored `1180px` `.pl-web-layout`.
  - Click-through verified: `Existing` & `Managed` listed (host cache path hidden for Managed), `forbid_direct` refused Direct, `New Worktree` created under `~/.nession/worktrees/loc-mac-main/`, `Attach Session` (`1:N`) + Gate 1 block on removal, `Managed in_use` delete refused, and `fetch-offline` fail-closed.
