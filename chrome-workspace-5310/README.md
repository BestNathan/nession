# Chrome Workspace & Local Extension Pairing Prototype (#5310 / #5308)

Interactive mock prototype exploring the **Chrome Workspace capability** ([#5310](https://github.com/BestNathan/nession/issues/5310)) and the companion **local Chrome Extension Popup** ([#5308](https://github.com/BestNathan/nession/issues/5308)), built on the Agent-local runtime and typed automation contracts of [#5307](https://github.com/BestNathan/nession/issues/5307) and [#5309](https://github.com/BestNathan/nession/issues/5309).

> **Fidelity notice:** This is a **mock-only interactive design prototype** for product/IA review. It does **not** connect to a real Chrome process, CDP target, Native Messaging bridge, Agent, Server, or MCP runtime, and does **not** prove production Success Criteria or trusted Acceptance.

## 1. Product surface, IA ownership & fidelity baseline

- **Source baseline:** `main` commit `5914dd56b160` (`web/src/app/workspace/WorkspaceShell.tsx`, `web/src/app/WorkspacePanel.tsx`, `web/src/app/workspace/CapabilityCapsule.tsx`, `web/src/app/patterns/AppPageHeader.tsx`, `web/src/app/fixture/FixtureWorkspace.tsx`, `design/generated/web.css`).
- **Web (`1180` CSS px) — Workspace fixture crop:**
  - Ownership tree: `FixtureWorkspace → WorkspaceShell → Chrome capability` + bottom Capsule Zone (`SurfaceNavigation` Terminal-return circle left + `CapabilityCapsule` right).
  - **Explicitly labeled as a Web Workspace fixture crop** (omits the sibling `WebLayout` Session sidebar; does not claim a full Web 1:1 sidebar recreation).
  - No extra global branding bar, no Session metadata header, no permanent tool catalog, no duplicate host capsule.
- **App (`375` / `390` / `430` CSS px):**
  - Ownership tree: `WorkspacePanel → ONE AppPageHeader per current depth → WorkspaceShell → Chrome capability` + full-width bottom `CapabilityCapsule` (present at every Workspace depth; App leaves via `AppPageHeader` Back, never a second Web surface-return circle).
  - Push stack: `Chrome root (Instances)` → `Tabs (selected instance)` → `Page (selected tab)` with resume-to-last-valid-context and single-owner Back (`Page → Tabs → Instances → Terminal`).
- **External Chrome Extension Popup (#5308):**
  - Rendered **outside** `.np-device` as a clearly separate local browser-extension companion surface, live-linked to the same mock state store so pairing, per-tab grants (`Not shared` / `Read only` / `Interactive`), and `Revoke all` immediately govern Workspace visibility and control.
- **Token baseline:** Local snapshot of canonical `--nession-*` CSS custom properties from `design/generated/web.css` (`main` `5914dd56b160`). Not a live React/shadcn bundle; visual approximations vs production fixture are listed under Limitations.

## 2. Product questions this prototype tests

1. **Page-first hierarchy:** Can the remote Chrome page capture dominate Web Workspace while keeping Agent scope, instance selection, tab strip, browser toolbar, and optional Semantic Inspector quiet and non-intrusive?
2. **Managed vs External safety boundaries:** Are managed instances (`headful` / `headless`, `persistent` / `ephemeral`, stop/start/delete) clearly separated from user-owned external instances (extension pairing, per-tab grants, disconnect-only without kill/purge, explicit confirmation before closing external tabs)?
3. **Human / AI shared control:** Does Observe-by-default → explicit `Take control` (with lease conflict & handoff) → `Release control` keep authority transparent without allowing input while observing, read-only, stale, offline, or revoked?
4. **Scope cleanup & continuity:** Does switching tabs/instances/capabilities or returning to Terminal immediately stop obsolete view subscriptions (`chrome.view-unsubscribe`), release active human leases, keep the Terminal Session mounted, and preserve valid selection on return?
5. **Mobile push navigation:** Does App 375/390/430 cleanly separate `Instances → Tabs → Page` under one `AppPageHeader` without desktop split-pane squeeze or duplicate Back controls?

## 3. Representative states & critical paths

- **Initial / Healthy:** Default current Session Agent (`macbook-pro-local`), selected External or Managed Chrome instance, authorized tabs only, live remote `<canvas>` capture (never an `<iframe>`), AI observing or holding lease, Semantic Inspector closed by default.
- **Managed creation:** Create a managed instance with validated name, mode (`Headless` / `Headful` — Headful explicitly unsupported on `linux-ci-runner` due to display probe), persistence (`Persistent` / `Ephemeral`), and access scope.
- **#5308 Extension Popup pairing & grants:** Pair/disconnect local profile with explicit Agent + pairing nonce + OS confirmation (no Server URL, no AI chat, no credentials); toggle per-tab `Not shared` / `Read only` / `Interactive`; trigger `Revoke all` (clears Workspace frame, detaches debugger, cancels streams, leaves user Chrome alive).
- **AI observe / takeover / release & conflict:** Observe AI lease holder + last action; request `Take control` (handles conflict/handoff); click/type/scroll on canvas targeting exact `(chrome_id, instance_id, tab_id, doc_gen, frame_seq)`; `Release control`.
- **Negative / recovery states:** Stale document generation (input disabled until refreshed), Revoked permission (frame cleared, debugger detached), Chrome offline / Replaced `instance_id` (no silent retargeting), Empty instance list (offers Create / Connect), Agent unreachable / Launch unsupported.
- **Scope cleanup & Terminal return:** Switch capability (`Chrome → Files → Chrome`) or return to Terminal (`SurfaceNavigation` on Web, `AppPageHeader` Back on App) and verify `activeSubscriptions` drops to `0`, human lease releases, Terminal stays mounted, and returning restores valid selection.

## 4. Fidelity classification

| Aspect | Classification | Notes |
|---|---|---|
| Chrome instances, tabs, AX snapshot, lease & events | **Mock** | Deterministic in-memory state machine modeling `#5307`/`#5308`/`#5309`/`#5310` typed payloads |
| Remote page viewport | **Mock `<canvas>` capture** | High-DPI canvas-drawn fixture pages with aspect-ratio letterboxing & coordinate mapping; zero `<iframe>` or HTML injection |
| Extension Popup (#5308) | **Mock companion surface** | Lives outside `.np-device`; models local Native Messaging pairing & per-tab grants without real OS/socket/debugger |
| Design tokens & shell geometry | **Local token snapshot** | Copied from `design/generated/web.css` (`5914dd56b160`); standalone HTML/CSS approximation, not production React/shadcn |
| Live API / Agent / Chrome / MCP | **Not live** | Zero network calls, zero credentials, zero side effects |

## 5. Local usage & checks

Serve the prototype branch root via any static HTTP server (or open locally):

```sh
# Deterministic state/IA smoke tests (Node)
node chrome-workspace-5310/smoke.test.mjs
```

## 6. Verification status

- **Mock smoke tests (Node):** Passed (`node chrome-workspace-5310/smoke.test.mjs` — 6/6 assertions; `node --test prototype-frame-2758/frame-geometry.test.mjs` — 2/2 tests; `pages/scripts/publish-prototypes.mjs` dry-run — 3 static assets validated).
- **Real Chromium Playwright verification (local static server):** Passed (9/9 checks, 0 console errors, 0 page errors, 0 failed requests):
  - **Web `1180` CSS px (1440×900 reviewer browser):** measured `#product` = `1180×740` CSS px; `WorkspaceShell=1`, `CapabilityCapsule=1`, `SurfaceNavigation=1`, `AppPageHeader=0`, `iframe=0`, `#5308` extension popup outside `.np-device`.
  - **Narrow `960×900` reviewer browser vs Web `1180`:** `#product` remained `1180` CSS px (no shrink/scale); `.np-stage` horizontal scroll reached both leftmost and rightmost edges (`leftReachable=true`, `rightReachable=true`).
  - **App `430` / `390` / `375` CSS px + `Web 1180 → App → Web 1180` round-trip:** measured exact widths `430` / `390` / `375` CSS px; `AppPageHeader=1`, `app-page-back=1`, `workspace-surface-navigation=0`, `CapabilityCapsule=1`; verified pushed `Instances → Tabs → Page` and Back `Page → Tabs → Instances → Terminal` and return to `Web 1180` without refresh.
  - **Mock scenarios verified:** AI observe → Take control → canvas/input/Inspector AX ref actions → Release control; managed instance creation (Headful disabled on `linux-ci-runner`, Headful+Ephemeral created on `macbook-pro-local`); external instance has no Stop/Delete and requires close-tab confirmation; `#5308` Extension Popup Read-only / Revoke-all / Disconnect / Pair; conflict, stale, revoked, offline/replaced, empty, agent-unreachable; capability switch & Terminal return drop `activeSubscription=null` and release human lease.
- **Live API / real Chrome / real extension / trusted production Acceptance:** **Not verified** (out of scope for mock prototype; all production SCs remain `Pending`).

## 7. Known limitations & non-goals

- Web preview is a **Workspace fixture crop** (`WorkspaceShell`), not a full `WebLayout` + `Sidebar` recreation.
- Canvas captures are synthetic mock screens, not real CDP `Page.startScreencast` JPEG frames.
- No real Native Messaging stdio framing, Unix socket peer-UID check, `chrome.debugger` attach, or MCP `tools/list` runtime is exercised.
- Mobile touch gestures (swipe-back arbitration, pinch-to-zoom, IME composition) are approximated with click/keyboard/input controls in Chromium emulation.
