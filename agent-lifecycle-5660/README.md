# Agent Lifecycle Management & Registry Removal · #5660

[Owning Requirement: #5660](https://github.com/BestNathan/nession/issues/5660) · [Sidebar & Attention #5658](https://github.com/BestNathan/nession/issues/5658) · [Session Events #5581](https://github.com/BestNathan/nession/issues/5581) · [Timers #3807](https://github.com/BestNathan/nession/issues/3807) · [Telemetry #4851](https://github.com/BestNathan/nession/issues/4851)

> Supersedes the preliminary inline `#5660` snippet added in `session-attention-5658/index.html` (`2e0ddd8ea8`) with a dedicated, source-aligned Web + App interactive prototype and full Phase 1 verification.

## Scenario and fidelity contract

### 1. Product surface and fidelity baseline

- **Surfaces:** Both **Web** (`[data-experience="web"]`, 1180×760 & 1024×760) and **App** (`[data-experience="app"]`, 390×844 & 375×812) inside the shared `#2758` true-size 1:1 CSS-pixel review frame (`../prototype-frame-2758/frame.css`, `frame.js`).
- **Source baseline (`origin/main` `05be9e1160`):**
  - `web/src/app/WorkspaceRegion.tsx` (standalone sibling destination pattern `projectDetail` / `appProjectDetail`)
  - `web/src/app/experiences/web/WebLayout.tsx` (Sidebar + 56px `SidebarRail` + `ShellMain`)
  - `web/src/app/experiences/app/AppLayout.tsx` & `AppSessionsSurface.tsx` (`Sessions ← Terminal → Workspace`, single `AppPageHeader`)
  - `web/src/app/Sidebar.tsx`, `web/src/app/patterns/SidebarAgentsEntry.tsx`, `web/src/app/patterns/SidebarAgents.tsx`
  - `web/src/product/agent/patterns/AgentDetail.tsx`, `web/src/product/agent/components/AgentDetails.tsx`, `web/src/product/agent/AgentsPlugin.ts`
  - `design/generated/web.css` (`--nession-*` semantic tokens)
- **Canonical design owners:** `VISION.md`, `PRINCIPLE.md`, `PRODUCT.md`, `docs/design/product-model.md`, `docs/design/information-architecture.md`, `docs/design/interaction/web.md`, `docs/design/interaction/app.md`, `docs/design/design-system/patterns/agent-detail.md`, `docs/design/design-system/patterns/agent-context.md`.

### 2. Ownership tree & current-vs-candidate IA delta

**Rendered DOM ownership tree inside `[data-np-device]`:**

```text
Web ([data-experience="web"], width >= 600):
WebLayout ([data-testid="web-layout"])
├── SidebarRail ([data-testid="web-sidebar-rail"], 56px in-flow when collapsed)
├── Sidebar ([data-testid="web-sidebar"], 246px when expanded)
│   ├── Top bar (Collapse toggle | Search toggle)
│   ├── Needs attention queue (#5658, persistent — unaffected by Agent filter)
│   ├── Sessions section (active Agent filter chip + flat Session rows)
│   ├── Projects section (collapsible)
│   ├── Agents section ([data-testid="sidebar-agents-region"], collapsible)
│   │   └── Agent rows: identity + quiet status + session count + accessible `···` trigger
│   └── Server status footer ("Server connected")
└── ShellMain ([data-testid="shell-main"])
    ├── Active Session Terminal (default, preserved across Details/Back)
    └── OR Agent Details sibling destination ([data-testid="agent-detail-route"])
        ├── Back to session bar (preserves selected Session & ordinary filters)
        ├── Identity, platform/version, connectivity, heartbeat/last-seen (explicit stale badge when offline/unknown)
        ├── Observed resource metrics (explicitly Unavailable — never 0; #4851 pending)
        ├── Session summary & supported capability entries
        └── Registry removal preview / blocker list / confirmation surface (when invoked)

App ([data-experience="app"], width < 600):
AppLayout -> AppLayers ([data-testid="app-layer-root"])
├── Terminal root ([data-testid="app-layer-terminal"]) — permanently mounted underneath
└── Sessions spatial layer ([data-testid="app-layer-sessions"])
    ├── AppSessionsSurface (Sessions header, Needs attention, ordinary Sessions, collapsible Agents with 44px `···` trigger)
    └── OR AppAgentDetail ([data-testid="agent-detail-route"]) — pushed depth with EXACTLY ONE AppPageHeader (`‹ Sessions` Back + title)

Anchored non-modal row menu ([data-testid="agent-row-menu"]):
- role="menu", aria-modal="false", NO backdrop/scrim, NO focus trap
- Viewport collision avoidance clamped within `[data-np-device]` bounds (flips upward near bottom)
- Dismisses on outside click, Escape (restoring focus to trigger), or list scroll
```

**Candidate IA delta vs current shipped `origin/main` (`05be9e1160`):**
1. `SidebarAgents` rows gain an accessible `···` anchored non-modal menu (`Details`, `View sessions`, `Remove agent`) rather than remaining inert rows.
2. Selecting `Details` opens a standalone sibling destination in Web (`ShellMain`) and a single-header pushed layer in App (`AppAgentDetail` with one `AppPageHeader`), mirroring `ProjectDetail` / `AppProjectDetail` (`#3025`) while keeping the active Session and Terminal mounted and untouched.
3. Selecting `View sessions` (or clicking an Agent row) applies an Agent filter chip to ordinary Sessions without hiding the persistent `Needs attention` queue (`#5658`).
4. `Remove agent` routes through a server-owned preview + blocker inspection + explicit confirmation flow (`server.agent.remove.preview` → `server.agent.remove`) with no cascade/force option in P0.

### 3. Open product questions this prototype settles

1. **Row menu ergonomics & non-modal collision behavior:** Does a non-modal anchored `···` menu (no backdrop, upward flip near bottom, keyboard + 44px App touch target) work cleanly inside both the narrow 246px Web Sidebar and the 375/390px App Sessions layer without layout shift?
2. **Details/Back navigation & state preservation:** Does opening Agent Details as a sibling destination (Web) / single-`AppPageHeader` pushed layer (App) preserve the selected Session, Terminal context, and active Session filters on return?
3. **Stale & unavailable honesty:** Are offline/unknown snapshots clearly marked stale, and are unsupported/unimplemented fields (such as `#4851` host resource metrics or offline protocol manifests) shown as explicitly `Unavailable` rather than `0`?
4. **Blocker remediation vs permitted removal:** Does separating blocked offline agents (`gpu-remote-03`, with unconfirmed Session, Project Location, Timer assignment, pending dispatch, and optional redacted restricted reference) from removable offline agents (`retired-box`, preserving 3 historical conversation/event snapshots) make registry-only removal semantics unmistakable?
5. **Concurrency, idempotency & tombstone convergence:** How should the UI behave when a concurrent reconnect (`409 STALE_CONNECTIVITY_GENERATION`), new blocker (`409 STALE_REVISION`), transient server error (`503`), duplicate idempotent replay, or post-removal stale heartbeat occurs?

### 4. Critical interactive walkthrough

1. Expand `Agents` in the Sidebar (open by default on load) and inspect the four states: `devbox-01` (Online), `macbook-pro` (Unknown/stale), `gpu-remote-03` (Offline · Blocked), `retired-box` (Offline · Removable).
2. Open `···` on `devbox-01` → verify `Remove agent` is disabled with an inline explanation; choose `View sessions` → verify ordinary Sessions filter to `devbox-01` while `Needs attention` keeps all urgent items visible.
3. Open `···` on `macbook-pro` → verify `Remove agent` is disabled due to unknown/stale connectivity; open `Details` → inspect stale last-known snapshot and `Unavailable` resource metrics; click `Back` → confirm active Session and filters are preserved.
4. Open `···` on `gpu-remote-03` → choose `Remove agent` → inspect server-owned preview listing 4 blocker categories (unconfirmed Session, Project Location, Timer assignment, pending dispatch) with remediation text and disabled confirm button (toggle external `Scoped viewer (redact restricted)` to verify redaction of restricted Project Location details).
5. Open `···` on `retired-box` → choose `Remove agent` → review preview (`permitted: true`, exact `agent_id`, revision, connectivity generation, history preservation notice) → test `Cancel` (safe, no mutation) → reopen and click `Confirm removal` → observe `Removing…` duplicate-submit guard → verify committed removal, Agent list & facet convergence, preserved history/attention, and audit entry without secrets.
6. Reset and test negative/concurrency paths via external controls: `Reconnect retired-box`, `Add Timer blocker to retired-box`, `Fail next remove (503)`, `Replay last idempotency key`, and `Send stale heartbeat to tombstoned` (verifying tombstone fences resurrection).
7. Switch viewports live (`Web 1180 → App 390 → App 375 → Web 1180`) without reloading and confirm App renders single `AppPageHeader` on pushed Agent Details and restores Web composition cleanly.

### 5. Fidelity classification & explicit gaps

| Aspect | Classification | Gap / Non-goal |
|---|---|---|
| Agent registry, blockers, revisions, tombstones | **Mock** (in-memory deterministic state machine) | No live WebSocket/SQLite server mutation |
| Protocol payloads (`server.agent.get`, `server.agent.remove.preview`, `server.agent.remove`) | **Mock** (candidate v1 shapes logged in external inspector) | Production Protocol Units + Rust/TS codegen belong to P0 implementation |
| Visual styling & layout | **Standalone HTML/CSS approximation** using `--nession-*` tokens from `05be9e1160` | Not React/shadcn runtime or live xterm PTY; not pixel-parity proof |
| Authorization / redaction | **Mock toggle** (`Scoped viewer (redact restricted)`) | Real principal ACL enforcement belongs to server implementation |
| Trusted Acceptance / E2E | **Not claimed** | Production SCs and Playwright E2E belong to P0 implementation PR |

### 6. Verification commands & Phase 1 results

```sh
# Deterministic static + state/IA smoke tests (dependency-free Node)
node --test agent-lifecycle-5660/smoke.test.mjs
# Result: 5/5 passed, 0 failed

# Real Chromium + Playwright verification (Chromium 151.0.7922.34, local HTTP server)
# Verified:
# - Web 1180 true-size: 1180×760 px (`data-experience="web"`)
# - Narrow 960px browser vs Web 1180: product stayed 1180 px (unshrunk); stage scrolls left=0 to right=337 (clientWidth=881, scrollWidth=1218)
# - Live resize without reload: Web 1180 → App 390 (844 px) → App 375 (812 px) → Web 1180 (760 px)
# - Non-modal menu (`aria-modal="false"`), Escape focus restoration, online/unknown disabled removal explanation, Agent filter chip independent of Needs attention (2 items retained)
# - Details/Back preserving selected Session & filter; stale snapshot notice; resource metrics `Unavailable` (not `0`)
# - Offline blocked preview (4 blockers, confirm disabled) + Scoped viewer ACL redaction toggle
# - Cancel safe; concurrent reconnect (409) & concurrent Timer blocker (409) & transient 503 error retain context and refresh preview
# - Happy path commit (`Removing…` pending lock) → tombstone rev 12, live Agent list converges (4 → 3), Needs attention untouched (2), idempotent replay verified, stale heartbeat fenced & dropped, audit log secret-free
# - App 390: 44 px `···` touch target, menu bounds clamped within [156..380] × [641..786], single `agent-detail-header` & `agent-detail-back`, full 844 px pushed detail with mounted Terminal hidden behind it
# - Console errors: 0; Failed requests: 0
```

> Note: Visual defects caught during first screenshot review (CSS button-reset specificity overriding `.btn`/`.attention-row`/`.filter-chip` borders, `.session-row-body` inline wrapping, and App detail stacking below Terminal instead of covering it) were fixed at their CSS owners and re-verified with all 4 screenshots re-inspected.
