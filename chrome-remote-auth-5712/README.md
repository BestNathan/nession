# Chrome Browser-Level Authorization & Background Tabs Prototype (#5712)

Interactive mock prototype exploring **Issue [#5712](https://github.com/BestNathan/nession/issues/5712)**: replacing default manual per-tab local `Share Tab` with explicit browser/profile-level opt-in, remote origin/task authorization (in Nession Workspace or a trusted MCP App), and Agent-owned inactive background tabs that leave the user's active tab untouched and private.

> **Fidelity notice:** This is a **mock-only interactive design prototype**. It does **not** connect to Chrome, CDP, Native Messaging, an Agent, a Server, or an MCP runtime, and does **not** establish production Acceptance (`SC-01`..`SC-07` remain `Pending`).

## 1. Product surface, IA ownership & fidelity baseline

- **Source & token baseline:** `origin/main` `32e956f81033405b06b63a76392ddafc7c9ff07e` (`design/generated/web.css` `--nession-*` tokens).
- **Web (`1180` / `1024` CSS px) — Workspace fixture crop:**
  - Ownership tree: `FixtureWorkspace → WorkspaceShell → Chrome capability` + bottom Capsule Zone (`Return to Terminal` circle + `CapabilityCapsule`).
  - Explicitly labeled as a **Workspace fixture crop** (omits sibling Session Sidebar).
- **App (`390` / `375` CSS px):**
  - Ownership tree: `WorkspacePanel → ONE AppPageHeader (single Back) → WorkspaceShell` push stack (`Profiles → Profile & Policy → Owned tab`) + full-width bottom `CapabilityCapsule` (no Web return circle, no duplicate Back).
- **MCP App (all 4 widths, external surface switch):**
  - **Trusted host:** renders the shared semantic confirmation card where an authenticated human submits `Allow once` / `Always allow` / `Deny`.
  - **Handoff-only host:** omits direct approval controls (proving assistant/tool calls cannot self-approve) and surfaces `Open in Nession to approve` which switches to Workspace.
- **External companion — Local Chrome Extension Popup:**
  - Lives strictly **outside** `[data-np-device]` and syncs with the same mock state store (explicit opt-in switch, Chrome optional `tabs` permission state, default profile toggle, legacy manual Share compatibility, preexisting private active tab indicator, Disconnect / Reconnect / Revoke opt-in).

## 2. Current-vs-candidate delta

- **Current baseline (`#5307`/`#5308`/`#5309`/`#5310`/`#5196`):** manual per-tab local `Share Tab` grants tied to navigation/connection lifetime; no remote origin policy or owned background tab creation on external Chrome.
- **Candidate (#5712):** explicit one-time browser opt-in + remote origin/task authorization (`Allow once` / `Always allow` / `Deny`) + inactive Agent-owned background tabs + durable origin policies surviving reconnect. Managed persistent/temporary profiles and legacy manual Share remain separate and unchanged.

## 3. Representative states & critical paths

1. Connected daily profile → pending `https://github.com` request → **Allow once** → inactive owned tab created (synthetic logged-in capture, user active tab untouched).
2. Cross-origin navigation / 302 redirect (`https://accounts.other.example`) → blocked → **Deny** → no re-prompt in same denied task.
3. **Always allow** (`https://github.com`) → new task runs without prompt → **Revoke** → owned tab immediately detached.
4. Missing/revoked Chrome optional `tabs` permission → explicit `local_setup_required` (cannot be bypassed remotely).
5. Offline & reconnect → generation bumps (`inst-gen-4` → `inst-gen-5`), durable policy preserved, stale refs rejected.
6. Pending approval timeout → expires cleanly with zero tabs created.
7. Legacy unsupported extension → fails closed as `unsupported`.

## 4. Fidelity classification

| Aspect | Classification | Notes |
|---|---|---|
| Tokens & shell geometry | Local snapshot | Copied from `main 32e956f81033` `design/generated/web.css` |
| State machine & receipts | Mock | Deterministic in-memory transitions |
| Remote tab viewport | Mock `<canvas>` | Never uses `<iframe>` or live HTML |
| Extension Popup companion | Mock (external) | Strictly outside `[data-np-device]` |
| Live Chrome / Agent / MCP | Not live | Zero network calls, credentials, or cookies |

## 5. Local checks

```sh
node chrome-remote-auth-5712/smoke.test.mjs
node --test prototype-frame-2758/frame-geometry.test.mjs
```

Browser verification results (local Playwright Chromium headless, `1440×960` desktop + `960×800` narrow reviewer viewport, 0 console/page/request errors):

- **Static & smoke:** `node chrome-remote-auth-5712/smoke.test.mjs` — `6/6` assertion groups passed; `node --test prototype-frame-2758/frame-geometry.test.mjs` — `2/2` tests passed; `publish-prototypes.mjs` dry-run validated all assets.
- **Measured `#product` dimensions & IA invariants:**
  - `Web 1180`: `clientWidth=1180`, `scrollWidth=1180`, `mode=web`, `AppPageHeader=0`, `returnCircle=1`, `overflow=false`.
  - `Web 1024`: `clientWidth=1024`, `scrollWidth=1024`, `mode=web`, `AppPageHeader=0`, `returnCircle=1`, `overflow=false`.
  - `App 390`: `clientWidth=390`, `scrollWidth=390`, `mode=app`, `AppPageHeader=1`, `Back=1`, `returnCircle=0`, `overflow=false`.
  - `App 375`: `clientWidth=375`, `scrollWidth=375`, `mode=app`, `AppPageHeader=1`, `Back=1`, `returnCircle=0`, `overflow=false`.
- **Narrow reviewer browser (`960×800` with `Web 1180` selected):** `productWidth=1180` (no shrinking), `stageClientWidth=881`, `stageScrollWidth=1218`, `leftEdge=0`, `rightReached=true`.
- **End-to-end interactions verified (`13/13` checks):** `Web 1180 → App 390 → Web 1180` round trip without reload + `Allow once`, cross-origin `Deny` (no re-prompt), `Always allow` reuse (no prompt) + `Revoke` (immediate detach), `local_setup_required`, offline & reconnect generation bump (`inst-gen-4` → `inst-gen-5`) preserving policy, pending timeout (0 tabs created), legacy `unsupported` fail-closed, and MCP App `Trusted host` vs `Handoff-only host` (handoff omits self-approval and routes to Nession Workspace).
