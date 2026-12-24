# Timer Workspace — clickable IA + state prototype (#3810 / #5675)

**Owning Requirement:** https://github.com/BestNathan/nession/issues/3810
**Backend owners:** #3807 Server definition/placement; #3808 Scheduler Providers; #3809 Executor Registry & Run Manager; #5675 P0 `session` v1 Executor & managed Session lifecycle (consuming merged #5581 Session Event System).
**Status:** Design candidate / mock only. No live backend API, real Agent connection, privileged OS timer installation, trusted production Acceptance verdict, or Pages publication claimed until `prototypes/manifest.json` confirms the exact commit SHA.

## Product / fidelity baseline

- Source-aligned design references: main `VISION.md`, `PRINCIPLE.md`, `docs/design/product-model.md`, `docs/design/visual-language.md`, `docs/architecture/timer.md`, `docs/architecture/session-events-and-attention.md`; `docs/design/design-system/patterns/{resource-detail,configuration-form,operation-surface}.md`.
- Uses shared prototype review frame `../prototype-frame-2758/frame.{css,js}` (`data-nession-prototype-frame="v1"`, review UI strictly outside the product viewport). **1:1 CSS width is not proof of pixel-identical production rendering.** No Web source or generated design tokens are modified.

### Product IA ownership trees (current-vs-candidate)

- **Web full product (1180 / 1024 CSS px):** `WebLayout → Sidebar (Agents + flat Sessions + Projects, controlled collapse/rail) + ShellMain → Active Terminal or WorkspacePanel → WorkspaceShell → Timer capability`. Sidebar displays `Timer` origin badges and `Needs attention` only for genuine human blockers (e.g., an `unknown` Run requiring confirmation). Capability-local controls remain inside `WorkspaceShell`.
- **App (390 / 375 CSS px):** `AppLayout/AppLayers → WorkspacePanel → single AppPageHeader (single Back owner) per depth → WorkspaceShell → Timer capability`. App uses full-page Create/Edit/Delete views rather than nested Web dialogs and omits any competing inner `Cancel` button.
- **Candidate IA delta:** a future Session-less Timer resource route is candidate IA and is not claimed as shipped.

## Interaction questions settled by this revision

1. **Single versioned P0 Executor (`session` v1):** Every Timer binds `session` v1 with NO generic script editor in P0. Users switch explicitly between **Existing Session** (exact `target_session` + pinned `instance_id`, fail-closed on stale target, never auto-reclaimed) and **New Session** (Run-owned managed lifecycle with provider capability-aware fields).
2. **Provider capability awareness:** Switching between `claude-code`, `codex`, and `agy` updates available models/account refs and disables sandbox override when unsupported (`agy`).
3. **Desired vs Observed separation:** Saving against an offline Agent (`macbook-offline`) persists desired revision on Server and shows `Pending · Agent offline` (never `Ready`, no silent fallback). Simulating online via external review controls converges to `Ready`.
4. **Execution outcome vs business result:** Run History separates `outcome` (`completed`, `running`, `cancelled`, `failed`, `blocked`, `unknown · check effect` + `possible external effect` pill) from the business summary, linked Session ref, and ownership (`borrowed` vs `Timer-managed`). `Cancel run` cancels active runs; `Keep Session` atomically detaches management and clears `Needs attention`.
5. **Read-only Agent projection:** `AgentDetail` shows only assigned realizations, probed `systemd` (user) scheduler provider, and registered `session v1` Executor — Timer definitions stay Server-owned.

## Walkthrough / representative states

- **Default seed:** `Daily code review` (`existing_session`, `claude-code`, active `running` + `completed`), `Repository health audit` (`new_session`, `codex`, `macbook-offline` → `Pending`), `Nightly release readiness check` (`new_session`, `claude-code`, paused, `unknown` run raising `Needs attention`), `Stale target status check` (`existing_session`, `agy`, `Blocked`).
- **Create / Edit (Web Dialog / App full-page):** `session · v1` locked; `Existing Session` vs `New Session`; provider switch (`claude-code` → `agy` disables sandbox); validation rejects blank name, malformed `HH:MM`, empty prompt, missing/stale target instance, or mismatched Project Location while preserving draft.
- **Lifecycle actions:** Pause/Resume increments Server revision; Run now (enabled only when `Ready`) appends a local mock Run; `Cancel run` transitions `running` → `cancelled`; `Keep Session` detaches auto-reclaim; Delete requires explicit confirmation tombstone.
- **External review controls (outside product viewport):** `macbook offline`, `macbook online`, `Empty list`, `Reset`. Search no-result copy differs from empty-list copy.

## What is real / mock (fidelity classification)

- **Mock only:** all Timer/Agent/Project/Session seed data, in-memory state updates, Server revisions/epochs, Run outcomes, provider capabilities, and `Keep Session` / `Cancel run` transitions.
- **Not real / gaps:** no Server API calls; no real `systemd`/`launchd` probes; no Coding Agent dispatch; no `#5581` EventService replay; no OS sandbox enforcement; no persistence across reload; no production routing or auth.

## Verification

### Static checks (2026-12-24)
- `node --check timer-workspace-3810/app.js` → exit `0`.
- `grep -rn "claude\.submit\|shell\.execute\|project\.create_session" timer-workspace-3810/` → `0` matches.

### Headless Chromium verification (2026-12-24)
Verified locally via Playwright Chromium against an isolated static HTTP server serving the `proto-3810` worktree:
- **Zero errors:** `consoleErrors: 0`, `pageErrors: 0`, `failedRequests: 0`.
- **Exact usable CSS widths & mode switching:** Web `1180` (`data-mode="web"`), Web `1024` (`data-mode="web"`), App `390` (`data-mode="app"`), App `375` (`data-mode="app"`).
- **Review stage overflow on narrow browser (700px reviewing 1180px):** `scrollWidth: 1204 > clientWidth: 670` (horizontal scroll reaches both edges).
- **Web 1180 flows:** gallery entry, Sidebar `Timer` + `Needs attention` badge, list → detail depth, `Runs` tab (`Business result:` + `Cancel run` → `cancelled`), `unknown · check effect` + `possible external effect` + `Keep Session` (detaches management and clears `Needs attention`), `AgentDetail` (`systemd` + `session v1`, no `shell.execute`), Create dialog (`dlgOverflow: hidden`, `bodyOverflow: auto`, fixed footer, `session · v1` locked, `claude-code` → `agy` disables sandbox, `Existing Session` ↔ `New Session`, invalid `99:99` rejected preserving draft, offline target → `Pending` → external `macbook online` → `Ready`).
- **App 390 / 375 flows:** single visible `AppPageHeader`, single Back owner, Edit uses full-page form (no nested dialog, no competing inner Cancel button), Back returns to `Timer details`.
- **Round-trip & states:** Web → App → Web preserves selected Timer; Reset restores seed; Empty list copy (`Create a Timer`) differs from search no-result copy (`No timers match your search`).

**Not verified by this prototype:** live API/Agent integration, pixel-level diff against production fixtures, hosted GitHub Pages deployment (`prototypes/manifest.json` readback), and trusted Requirement Acceptance.
