# Work V1 interaction prototype — #2541

## Scenario contract

- **Requirement:** https://github.com/BestNathan/nession/issues/2541
- **Product surface:** **Work** is one contextual Workspace capability inside the existing `WorkspaceShell` / `CapabilityCapsule` model — not a top-level app or global route. Work V1 drops the earlier heavy `WorkContract` immutable revision/AST model and focuses on a **pure-reference multi-source Work capability with M:N Session bindings and A+B dispatch**.
- **Product baseline:** main `VISION.md`, `PRINCIPLE.md`, `docs/design/product-model.md`, `docs/design/workspace.md`, `docs/design/interaction/web.md`, `docs/design/interaction/app.md`, `design/generated/web.css` semantic variables, and shared `../prototype-frame-2758/frame.css` / `frame.js`.
- **Core design decisions (2026-12-29):**
  1. **Domain name:** `Work` (not `WorkContract`; immutable revisions/criteria/contract digests are deferred).
  2. **Pure reference (zero external content persistence):** Server DB owns only `native_works` (internal Nession-created Works) and `work_session_bindings` (canonical `WorkRef` + Session incarnation + `relation_state` + optional `dispatch_meta`). External GitHub Issue content is read live through `nession-github` (#1290).
  3. **Source-isolated lists:** `Nession` and `GitHub` have separate capability-local tabs (no cross-source merged pagination/sorting), plus a `Current Session` reverse-lookup tab showing what the selected Session is working on / has queued.
  4. **M:N Session bindings:** one Work can bind multiple Sessions; one Session can bind multiple Works (`active` | `queued` | `done`).
  5. **A+B dispatch:** Flow A-1 (manual bind/unbind existing Session with duplicate guard), Flow A-2 (create new Session → auto-bind as `active`), and Flow B (dispatch to Coding Agent with editable human-confirmed prompt → auto-bind as `active` only after a successful receipt).

## Entry → full flow

1. **Nession tab (`NativeWorkAdapter`):** filter by status (`All` / `Open` / `In progress` / `Done`), create a new Native Work, edit it, and delete it (with confirmation; deletion clears its bindings and leaves bound Sessions running).
2. **GitHub tab (`GithubIssueWorkAdapter`):** inspect read-only Issues derived from the current Session's Git remote via `nession-github`, overlaid with Nession Session binding pills, plus `Refresh` and external browser links.
3. **Current Session tab (reverse overlay):** inspect all Works bound to `state.selectedSession` (default `dev-session` shows `github_issue:...#2541` as `active`, `native:work-101` as `queued`, and `native:work-103` as `done`). Change `relation_state` without touching GitHub.
4. **Work Detail & A+B dispatch:** open any Work to view bound Sessions (independent runtime state `online`/`exited`), bind another Session (duplicate refused), create a new Session (added to Sidebar and auto-bound `active`), or dispatch to Coding Agent with an editable prefilled prompt.
5. **Negative scenarios (external fixture bar):**
   - `No GitHub remote`: `GitHub` tab reports `NoGithubRemote`; `Nession` remains usable; bound GitHub ref in `Current Session` renders a degraded reference placeholder without losing the binding or showing stale local content.
   - `GitHub offline / denied`: `GitHub` tab reports `AccessDenied / NetworkUnavailable`; same degraded reference placeholder behavior.
   - `Coding Agent busy`: Flow B dispatch fails closed and does **not** create or modify any binding.
6. **Navigation & resize:** switch `Work → Files → Git → Work` preserving source tab and detail selection; toggle Web Sidebar collapse (56px rail); switch `Web 1180 ↔ App 390` verifying single `AppPageHeader`, Back unwinding (`detail/create → list → Terminal`), and `Reset`.

## IA ownership tree

- **Web (`> 600px`):** `WebLayout (data-testid="web-layout")` → `Sidebar (data-testid="sidebar", collapsible 56px rail)` + `ShellMain (data-testid="shell-main")` → `WorkspaceShell (data-testid="workspace-shell")` → `workspace-tool-content` + bottom dock (`Terminal` return circle + `CapabilityCapsule`: `Files | Git | Work`).
- **App (`<= 600px`):** no desktop sidebar; `WorkspaceShell` → single `AppPageHeader (data-testid="app-page-header")` owning Back and title + `workspace-tool-content` + full-width bottom `CapabilityCapsule`.
- **Terminal:** `TerminalCapsule` conversation bar with `+` contextual capability disclosure (`Work`) and reciprocal Workspace circle; no fake top header.

## Fidelity & non-goals

- **Mock only:** all Works, GitHub Issues, Sessions, bindings, and Coding Agent dispatch receipts are deterministic in-memory fixtures. Zero network calls, zero local storage, zero GitHub writes, zero Agent execution.
- **Visual baseline:** local snapshot of `design/generated/web.css` semantic tokens rather than live React/shadcn components. `1:1` refers strictly to CSS pixel viewport width without scaling.
- **Deferred (not in V1):** `WorkContract` immutable revisions/digests, structured `WorkCriterion`/SC verification, Feishu/DingTalk live adapters and AST parsing, cross-source merged lists, automatic `queued` scheduling, and CI `issue-contract.mjs` / `#1664` orchestration changes.

## Verification status

- **Static / deterministic smoke:** `node --test work-contract-2541/smoke.test.mjs` — **8/8 passed** (0 failed, 0 skipped, ~92ms on Node `v24.16.0`).
- **Real Chromium verification (Playwright MCP against local `http://127.0.0.1:18541/work-contract-2541/index.html`, 2026-12-29):**
  - Desktop `1400×900` with `Web 1180`: measured product viewport `1180×720` CSS px; single gallery/source links; `WebLayout → Sidebar (248px, collapses to 56px rail) + ShellMain → WorkspaceShell → CapabilityCapsule`; `stageOverflowAt1400: false`.
  - Narrow reviewer browser `960×800` with `Web 1180`: measured `productWidth: 1180` (zero scaling/shrinking), `stageClientWidth: 881`, `stageScrollWidth: 1218`, `leftReachable: true` (`scrollLeft = 0`), `rightReachable: true` (`scrollLeft = 337`).
  - Web `1180` → App `390` → Web `1180` (no reload): `is-mobile` toggled cleanly, `productWidth: 390`, zero Sidebar, single `AppPageHeader`, Back unwound `Back to Work → Back to Terminal → Terminal`, restoring Web `1180` with Sidebar afterwards.
  - Interactive flows verified in Chromium: Native create (`native:work-104`) + delete (`native:work-101` clears binding, keeps `dev-session`), source-isolated `GitHub` tab, `Current Session` M:N reverse overlay, `github-offline` degraded reference placeholders (`2` placeholders, zero stale cached content), capability switch `Work → Files → Git → Work` preserving `#2541` detail, Flow A-1 duplicate guard + bind `hotfix-session`, Flow A-2 create `fix-2541-browser` + auto-bind, binding `relation_state` switch (`queued`), Flow B `agent-busy` fail-closed refusal (0 bindings) + normal `Accepted (req_mock_001)` (1 binding), and `Reset` reload restoring initial 3 Sessions / `native:work-101`.
  - Console errors: 0 prototype JS/CSS errors (only local `http.server` `/favicon.ico` 404 on initial load; 0 errors after reload).
- **Pages publication / manifest SHA:** checked after push to `origin/prototype`; never assumed from a branch push alone.
- **Production Acceptance:** none (mock prototype only).
