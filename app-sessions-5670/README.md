# App Sessions Spatial Layer · Views, On-Demand Search & Filter Sheet · #5670

[Owning Requirement: #5670](https://github.com/BestNathan/nession/issues/5670)

## Scenario and fidelity contract

### 1. Product surface and fidelity baseline

- **Surface:** Nession App Experience (`[data-experience="app"]`), specifically the `Sessions` spatial navigation layer (`AppSessionsSurface`) inside `AppLayout → AppLayers` (`Sessions ← Terminal → Workspace`).
- **Source baseline:** `main` [`708c8f47571f3f3a43ac204c2085479ee3f03bce`](https://github.com/BestNathan/nession/tree/708c8f47571f3f3a43ac204c2085479ee3f03bce) (`AppLayout.tsx`, `AppLayers.tsx`, `AppSessionsSurface.tsx`, `Sidebar.tsx`, `webSessionNavigation.ts`, `SessionList.tsx`, `SessionItem.tsx`, `ProjectsSection.tsx`, and `design/generated/web.css`).
- **Canonical design owners:** `VISION.md`, `PRINCIPLE.md`, `docs/design/interaction/app.md`, `docs/design/composition.md`, `docs/design/design-system/patterns/session-list.md`, and `docs/design/design-system/patterns/session-item.md`.
- **Related baselines:** extends Web's icon-first navigation model ([#5379](https://github.com/BestNathan/nession/issues/5379), [#5406](https://github.com/BestNathan/nession/issues/5406)) to the mobile App spatial shell while preserving App-specific invariants ([#1049](https://github.com/BestNathan/nession/issues/1049), [#1073](https://github.com/BestNathan/nession/issues/1073), [#1083](https://github.com/BestNathan/nession/issues/1083), [#2724](https://github.com/BestNathan/nession/issues/2724), [#2875](https://github.com/BestNathan/nession/issues/2875), [#3025](https://github.com/BestNathan/nession/issues/3025), [#4602](https://github.com/BestNathan/nession/issues/4602), [#4729](https://github.com/BestNathan/nession/issues/4729), [#4938](https://github.com/BestNathan/nession/issues/4938)).

### 2. Ownership tree & current-vs-candidate IA delta

**DOM ownership tree inside `[data-np-device]`:**

```text
AppLayout ([data-app-viewport-environment])
└── AppLayers ([data-testid="app-layer-root"][data-experience="app"])
    ├── Terminal root ([data-testid="app-layer-terminal"]) — permanently mounted
    │   └── ShellMain (surface="terminal")
    │       ├── SessionHeader ([data-testid="session-header-line"]) — ☰ Sessions | Session title | status | Workspace
    │       ├── TerminalViewport (persistent per-Session transcript buffer)
    │       └── TerminalCapsule (intent/command input + "+" Context Peek)
    ├── Sessions slab ([data-testid="app-layer-sessions"]) — full-width overlay, never a 56px rail
    │   ├── AppSessionsSurface ([data-testid="app-sessions-surface"])  OR  AppProjectDetail (on Project selection)
    │   │   ├── SessionsHeader ([data-testid="app-sessions-header"]) — h1 "Sessions" + conditional count + Search / View / Filters / New Session (44×44px)
    │   │   ├── On-demand Search row (hidden at rest; 16px input when open)
    │   │   ├── Active facet chips row (hidden when no filter/relationship active; 44px removable pills)
    │   │   ├── SessionsPullRegion ([data-testid="app-sessions-pull-host"], min-height: 30%)
    │   │   │   ├── HostPullIndicator (≥64px downward pull-to-refresh accelerator)
    │   │   │   ├── CurrentSessionHint (shown only when selected Session is filtered out, collapsed, or scrolled out)
    │   │   │   └── SessionList ScrollArea
    │   │   │       ├── Session rows / groups (List time buckets | By Project | By Agent | #4729 Relationship tree)
    │   │   │       └── Scroll footer: symmetric collapsible Projects (Projects · N) & Agents (Agents · M online)
    │   │   └── SessionsProblemStrip (absent when connected; rendered only when connection is degraded)
    │   └── AppSessionsFilterSheet (bottom sheet over Sessions layer for Project/Agent/Status facets, Sort, Relationships, Refresh sessions)
    └── Workspace slab ([data-testid="app-layer-workspace"]) — single AppPageHeader (Back) + Workspace content + CapabilityCapsule
```

**Candidate IA delta vs current shipped `AppSessionsSurface`:**

1. **Resting chrome compression (~96px reclaimed):** Search opens on demand from a 44px header icon (clearing query on close while keeping facets), and the standalone `Flat | Relationship` toggle row moves into the Filters bottom sheet. At rest, Session history starts immediately below the single `Sessions` page header.
2. **Bottom Sheet filters (`AppSessionsFilterSheet`):** Replaces the inline `SessionsFilterPanel` expansion so opening filters on an `844×390` landscape phone never squeezes the list or creates a nested top-chrome scrollbar. Hosts `Project`, `Agent`, and `Agent status` intersection facets, four-way `Sort by`, `Show session relationships` (in `List` view), and `Refresh sessions` (#4602 manual refresh contract).
3. **Three Session views (`List` / `By Project` / `By Agent`) & cross-field search:** Brings Web `#5379` `webSessionNavigation` parity to mobile while keeping App's two-line touch-readable rows (`16px` display title + `12px` `workload · agent` metadata, omitting row recency when time-grouped).
4. **Conditional `Current session` locator:** Surfaces a `≥44px` locator banner above the list when the active Session is excluded by search/filters, hidden inside a collapsed group/parent, or scrolled out of view.
5. **Symmetric collapsible `Projects` & `Agents` in scroll footer:** Both start collapsed by default on a fresh Server scope, persist open/closed preferences independently per Server scope, keep `44×44px` `···` resource menus reachable while closed, and scroll inside `SessionList`'s viewport.

### 3. Question / decision to validate

- Does a 4-icon `Sessions` header (`Search`, `View`, `Filters`, `New Session`) keep all touch targets `≥44×44px` without crowding `Sessions` + `M of N` at `375px` (`app.narrow-phone`)?
- Does moving multi-facet filters, sort, `Show session relationships`, and manual `Refresh sessions` into a bottom sheet eliminate the `844×390` landscape squeeze while keeping active filters obvious via external `44px` removable chips?
- Can users seamlessly locate a hidden/scrolled-out active Session and inspect a standalone Project detail without losing their mounted `Terminal` buffer?

### 4. Representative states & critical paths

1. **Spatial entry & Terminal persistence:** Enter `Terminal`, append a command (`cargo test -p nession-agent`) to the live transcript, open `Sessions` via the `☰` header button or a left-edge rightward drag (after the `24px` OS guard), interact with views/filters/Projects, and return to verify the exact Terminal transcript and selection survived without remounting.
2. **On-demand cross-field search & three views:** Tap `Search`, query `nession devbox` or `build-runner`, and switch `List` → `By Project` → `By Agent`; verify identical Session ID sets, disambiguated duplicate Agent names (`build-runner · runner-eu-1` vs `runner-us-2`), `No project` / `Project unavailable` groups, and single-bucket vs multi-bucket recency deduplication.
3. **Filter bottom sheet, relationship tree & manual refresh:** Open `Filters`, filter `Agent status = Offline` or `Project = Nession`, toggle `Show session relationships` (in `List` view, checking `#4729` exact incarnation parenting and `Parent instance replaced` warning), trigger `Refresh sessions` (plus `≥64px` pull-to-refresh at scroll top), and remove individual `44px` filter chips outside the sheet.
4. **Current session recovery:** Collapse the active Session's group, filter it out, or scroll down past it; tap `Current session` to auto-clear/expand and scroll-focus the active row.
5. **Row actions & symmetric footer resources:** Open a row's `···` menu (`Session details`, `Edit details`, `Attach settings`, `Project…`, typed tmux-name `Kill session`) without switching the active Session. Scroll to the list footer, independently expand `Projects` and `Agents`, tap a Project to enter `AppProjectDetail`, and tap `Back` to return.
6. **Negative & edge viewports:** Test `844×390` landscape, `Reconnecting` degraded problem strip, `All Agents offline` disabled creation explanation, and `0 Sessions` `AppHome` / empty state.

### 5. Devices and fidelity classification

- **Target App viewports (`design/contracts/viewports.json`):** `375×812` (`app.narrow-phone`), `390×844` (`app.standard-phone`), `430×932` (`app.large-phone`), and `844×390` (`app.landscape-phone`), rendered at true `1:1` CSS pixels inside `prototype-frame-2758` with zero CSS scaling.
- **Fidelity boundaries:**
  - *Tokens & typography:* Real generated `--nession-*` semantic and `[data-experience="app"]` values from `design/generated/web.css` at `main` `708c8f4757`.
  - *Data & transport:* `mock` / deterministic synthetic fixtures (Sessions, Projects, Agents, metadata edits, terminal scrollback). Section collapse preferences use browser `localStorage` scoped to this prototype.
  - *Non-goals:* Not production React code, live WebSocket/tmux transport, native iOS Safari edge-back gesture arbitration, or trusted production Acceptance evidence.

## Usage and verification

Run the dependency-free deterministic smoke suite:

```sh
node --test app-sessions-5670/smoke.test.mjs
```

Serve locally from the `prototype` worktree root to inspect in Chromium:

```sh
python3 -m http.server 8765
# Open http://127.0.0.1:8765/app-sessions-5670/index.html
```

### Verification evidence recorded at authoring

- **Deterministic Node smoke (`node --test app-sessions-5670/smoke.test.mjs`):** 4/4 passed (identical Session ID set & deduplication across `List` / `By Project` / `By Agent`, multi-term cross-field search & intersection facets, multi-bucket vs single-bucket recency and `#4729` incarnation-exact relationships, swipe resistance curve & `publish-prototypes.mjs` structured frame contract).
- **Trusted Pages publisher dry-run (`node pages/scripts/publish-prototypes.mjs`):** passed; validated `app-sessions-5670/index.html` `data-nession-prototype-frame="v1"` gallery & source link slots, CSP injection, and flat asset inventory.
- **Real Chromium + Playwright verification (24 assertions, 0 console/page errors):**
  - Measured 1:1 `np-device` boxes at `375×812`, `390×844`, `430×932`, and `844×390` landscape (`scrollWidth === clientWidth`, zero horizontal product overflow).
  - Narrow reviewer browser (`680×800` against `844×390` landscape): confirmed stage horizontal scrolling reaches both leftmost and rightmost device pixels without shrinking `844px`.
  - Touch target audit: every header button, session primary button, row `···` trigger, filter chip, and resource disclosure header measured `≥44px`.
  - Verified on-demand `16px` search open/close (closing clears query while keeping `Offline` facet chip), `List → By Project → By Agent` view transitions, Filter & Sort bottom sheet, `Current session` locator recovery from excluded filter and collapsed group, `Projects` & `Agents` `localStorage` collapse persistence across reload, `AppProjectDetail` Back round-trip, and permanent `Terminal` transcript preservation (`cargo test --workspace`) across layer switches.
