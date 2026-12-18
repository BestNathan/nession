---
title: "Chrome Workspace application and shared remote page control"
description: "Contextual Chrome Workspace capability across Web and App: Agent-scoped protocol ownership, remote capture without target iframes, observe-by-default human/AI lease fencing, and strict separation of mock prototype from production acceptance"
topic: web
categories: ["web", "app", "browser", "workspace", "ownership", "protocol"]
status: verified
created_at: 2026-12-18T17:32:00Z
updated_at: 2026-12-18T17:32:00Z
sources: ["https://github.com/BestNathan/nession/issues/5310", "https://github.com/BestNathan/nession/pull/5517", "https://github.com/BestNathan/nession/blob/7e0b24478b4b722cd1bbcf2613bf844ddd1403a6/docs/design/chrome-workspace.md", "https://github.com/BestNathan/nession/blob/7e0b24478b4b722cd1bbcf2613bf844ddd1403a6/web/src/capabilities/chrome/contribution.ts", "https://github.com/BestNathan/nession/blob/7e0b24478b4b722cd1bbcf2613bf844ddd1403a6/web/src/capabilities/chrome/model.ts"]
---

# Chrome Workspace application and shared remote page control

## Decision

Chrome is a contextual Workspace capability registered through the existing Workspace capability provider (`chromeProvider`) and view binding (`chromeView`, `appScroll: 'bounded'`). It is never a global browser-management dashboard, never adds permanent global navigation or a resting capsule chip, and never forces a Terminal Peek entry. The current Session remains mounted across navigation.

- **Availability and addressing:** Chrome appears when the active Agent advertises `chrome.list` v1 (even if the instance list is empty) and hides when unsupported, preserving a mounted recovery view if an active selection goes offline. Selection is addressed by the exact tuple `(agentId, chromeId, expectedInstanceId, tabId)` with no automatic same-name retargeting or cross-Agent fallback.
- **Managed vs external safety:** Managed instances validate display name, headful/headless availability probes, and persistent/ephemeral storage. External instances expose `Disconnect` only (never `Stop`, `Delete`, or profile purge) and require explicit confirmation before closing external tabs.
- **Remote capture and fenced input:** Remote pages render strictly as remote image captures (`<img>`, zero target-site `<iframe>` or HTML injection). Pointer coordinates map through letterbox geometry against the exact rendered `frame_seq` and viewport metrics, rejecting letterbox padding. Input (`click`, `type`, `pressKey`, `scroll`) is fenced by `evaluateInputGuard()` and disabled while observing, read-only, stale, offline, lease-expired, or revoked.
- **Observe-by-default and lifecycle teardown:** Views open in observe mode; interactive control requires explicit `Take control` (and explicit `Takeover` confirmation on AI/CLI lease conflict). Switching tab/instance, unmounting, backgrounding, disconnecting, or losing permission immediately tears down active subscriptions (`view-unsubscribe`) and releases active leases (`lease-release`). Permission revocation clears the rendered frame immediately; transient disconnect preserves the last authorized frame with a `Stale` indicator.
- **Web and App surfaces:** Web (`WorkspaceShell`) keeps the remote page viewport dominant with compact instance/tab/toolbar controls and an optional closed-by-default Semantic Inspector. App (`WorkspacePanel`) uses one `AppPageHeader` with `Back` push navigation (`Instances → Tabs → Page`), touch-safe `--nession-*` tokens, IME composition handling, and no desktop split squeeze.

## Context and evidence

- **Merged implementation (#5310):** PR [#5517](https://github.com/BestNathan/nession/pull/5517) (`7e0b24478b4b722cd1bbcf2613bf844ddd1403a6`) delivered the capability in `web/src/capabilities/chrome/` wired to the 27 Rust-generated `chrome.*` v1 protocol bindings from `#5309` (PR [#5514](https://github.com/BestNathan/nession/pull/5514)) and canonical design doc `docs/design/chrome-workspace.md`.
- **Exact-HEAD verification:** All 39 PR CI Quality Gates passed on `031d50625a8d613d737b08f4f5f0a921dd346978`, `E2E / Tests` passed `chrome-workspace` 7/7 (run [50347944128](https://github.com/BestNathan/nession/actions/runs/50347944128)), and `SC-01` through `SC-06` recorded `Pass` in `#5310`'s Acceptance Report (run `50340625972`).
- **Prototype fidelity boundary:** The approved interactive prototype is pinned at `prototype @ b78a62704b12c241ce82f9407eea297d088827cf` (`chrome-workspace-5310/index.html`, Deploy / Public Pages run `48755510921`). Prototype checks are design evidence only and remain strictly separate from production CI/E2E/Acceptance.

## Related knowledge

- [Nession Agent-owned Chrome runtime and attachment generations](../engineering/nession-agent-owned-chrome-runtime-and-attachment-generations.md) defines the underlying `#5307`/`#5308` Agent-owned managed Chrome runtime, generation fencing, and external extension pairing boundary.
- [App mobile spatial navigation and Terminal touch ownership](../app/app-mobile-spatial-navigation-and-terminal-touch-ownership.md) defines the App host shell navigation and touch-arbitration contract that Chrome App push navigation defers to.

## Limits / when to revisit

- First version intentionally defers full DevTools, downloads/file sharing, WebRTC streaming, browser history sync, mobile Chrome runtime adapters, and replacing Preview.
- Revisit if `chrome.*` protocol units evolve past v1, if Terminal Peek gains a dedicated Chrome summary contract, or if cross-Sandbox `Open in Chrome` handoff from Preview is introduced.
