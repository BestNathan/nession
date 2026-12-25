# Chrome Workspace Capability

Canonical product, UI, and interaction ownership contract for the Chrome Workspace capability ([#5310](https://github.com/BestNathan/nession/issues/5310)), built on the Agent-owned Chrome runtime ([#5307](https://github.com/BestNathan/nession/issues/5307)), local extension pairing ([#5308](https://github.com/BestNathan/nession/issues/5308)), and unified automation/lease/stream protocol ([#5309](https://github.com/BestNathan/nession/issues/5309)).

## 1. Product Placement & Capability Ownership

- **Contextual Workspace capability, not global chrome:** Chrome is registered through the existing Workspace provider (`web/src/app/workspace/capabilities.ts`) and view binding (`web/src/app/workspace/viewBindings.ts`). It introduces no global navigation bar, no resting capsule chip, no separate Agent/Session model, and no forced Terminal Peek or `+` entry in MVP.
- **Manifest-backed availability:** Available (`available`) when the current Session Agent advertises `chrome.list` v1 in its `ProtocolManifest` — even when the instance list is empty — and hidden (`unavailable`) when unsupported. If Chrome is actively open when the selected Agent or instance goes offline, the view remains mounted to show recovery/stale state rather than silently disappearing.
- **Session continuity:** Switching to or from Chrome keeps the current Terminal Session mounted and preserves the exact `(agent_id, chrome_id, expected_instance_id, tab_id)` selection where still valid.
- **Explicit Agent scope:** Defaults to the current Session's Agent. Other authorized Chrome-capable Agents may be selected explicitly. Nession never auto-enumerates all Agents, never falls back silently across Agents, and never silently retargets a same-name replaced `instance_id`.

## 2. Web & App Surface Ownership

- **Web (`WorkspaceShell`):** The remote page capture dominates. A compact instance bar (with optional collapsible list), selected-instance tab strip, browser toolbar (back/forward/reload/address/new tab/capture refresh/inspector toggle), and optional Semantic Inspector (closed by default) remain secondary to the page.
- **App (`WorkspacePanel`):** Uses the host's single `AppPageHeader` and Back via `depth.setPush` with push stack `Instances (root) → Tabs → Page`. Declares `appScroll: 'bounded'`; scrollable lists use `WorkspaceBoundedScrollport`, and the persistent input bar declares `data-workspace-fixed-role="context"` with `workspaceFixedContextClearanceClass` (registered in `web/src/app/workspace/scrollCoverage.ts`). Local zoom adjusts only the rendered capture view and never resizes a user-owned external Chrome window.

## 3. Remote Capture, Stream & Input Fencing Boundaries

- **Actual remote capture only:** The viewport renders bounded PNG/JPEG frames (`<img>` from remote capture bytes). Target URLs are never loaded in an `<iframe>` and remote HTML is never injected or executed.
- **Explicit stream status & teardown:** Live `screencast` vs `screenshot_refresh` fallback are explicitly labeled. View subscriptions (`chrome.view-subscribe` / `chrome.view-frame` with `ack_frame_seq`) start only for the selected visible tab and immediately call `chrome.view-unsubscribe` on tab switch, instance switch, capability leave, App depth pop, background visibility, revocation, or disconnect.
- **Revocation clears frame:** Retaining the last authorized frame is permitted only while authorization remains valid. On `permission_denied` or `access_revoked`, the rendered frame is cleared immediately and input is blocked.
- **Observe by default & fenced control:** Users observe by default. Sending pointer, keyboard, IME/text, scroll, or navigation actions requires an active human control lease (`chrome.lease-acquire` / `chrome.lease-release`) on an `interactive`, connected, non-stale tab. Lease conflicts with an AI/CLI holder require explicit human takeover (`takeover: true`). Every coordinate click maps letterboxed viewport geometry to exact remote CSS coordinates carrying `frame_seq` and `ChromeViewportMetrics`; every mutation carries `expected_document_epoch`, `lease_id`, `lease_generation`, and a fresh `request_id` without automatic retry.
- **Managed vs External safety:** Managed instances validate display mode (`headful`/`headless`) against Agent availability probes and support `start`/`stop`/`delete` (with explicit purge confirmation for `persistent` profiles). External user-owned instances expose `disconnect` only — never `stop`, `delete`, or `purge` — and closing an external tab requires explicit confirmation.
- **External remote browser authorization (#5712):** External instances mount `ChromeAuthPanel` in both Web (`ChromeWebWorkspace`) and App (`ChromeAppTabsView`, preserving the single `AppPageHeader`) to surface readiness (`ready`, `local_setup_required`, `manual_only`, `offline`, `unpaired`, `unsupported`), `default_profile`, owned background tab count, pending confirmation requests (`Allow once` / `Always allow` / `Deny`), persistent origin policies (`Revoke` / `Revoke all origins`), and sanitized audit counts. Unshared personal tabs are never listed. The read-only `chrome-auth` MCP App displays readiness, policies, and `handoff_url_path` without approval buttons so hosts cannot self-approve.

## 4. Prototype Reference & Fidelity Separation

- **Approved interactive mock prototype (pinned source):**
  - Branch/commit: `prototype` @ [`b78a62704b12c241ce82f9407eea297d088827cf`](https://github.com/BestNathan/nession/tree/b78a62704b12c241ce82f9407eea297d088827cf/chrome-workspace-5310)
  - Entry & fidelity notes: [`chrome-workspace-5310/index.html`](https://github.com/BestNathan/nession/blob/b78a62704b12c241ce82f9407eea297d088827cf/chrome-workspace-5310/index.html) · [`chrome-workspace-5310/README.md`](https://github.com/BestNathan/nession/blob/b78a62704b12c241ce82f9407eea297d088827cf/chrome-workspace-5310/README.md)
  - Published Pages preview: `https://bestnathan.github.io/nession/prototypes/chrome-workspace-5310/index.html` (Deploy / Public Pages run `48755510921`).
- **Fidelity boundary:** The prototype uses 100% client-side mock data and synthetic `<canvas>` captures. Prototype verification is design evidence only and is strictly separated from production Acceptance (`SC-01`..`SC-06`), which requires exact-head trusted CI and real disposable Chrome verification.
