---
title: "Chrome Workspace application and shared remote page control"
description: "Contextual Chrome Workspace capability across Web and App: Agent-scoped protocol ownership, remote capture without target iframes, observe-by-default human/AI lease fencing, external browser-level authorization UI, and strict separation of mock prototype from production acceptance"
topic: web
categories: ["web", "app", "browser", "workspace", "ownership", "protocol"]
status: verified
created_at: 2026-12-18T17:32:00Z
updated_at: "2026-12-29T08:55:23Z"
sources: ["https://github.com/BestNathan/nession/issues/5310", "https://github.com/BestNathan/nession/pull/5517", "https://github.com/BestNathan/nession/blob/7e0b24478b4b722cd1bbcf2613bf844ddd1403a6/docs/design/chrome-workspace.md", "https://github.com/BestNathan/nession/blob/7e0b24478b4b722cd1bbcf2613bf844ddd1403a6/web/src/capabilities/chrome/contribution.ts", "https://github.com/BestNathan/nession/blob/7e0b24478b4b722cd1bbcf2613bf844ddd1403a6/web/src/capabilities/chrome/model.ts", "https://github.com/BestNathan/nession/issues/5712", "https://github.com/BestNathan/nession/pull/5716", "https://github.com/BestNathan/nession/blob/7de6e2b877706d1f72ae178c35a20528270d50af/docs/design/chrome-workspace.md", "https://github.com/BestNathan/nession/issues/5767", "https://github.com/BestNathan/nession/pull/5776", "https://github.com/BestNathan/nession/blob/339949b6b0a85c627b21176a8a32a1108c3e52ed/docs/design/chrome-workspace.md"]
---

# Chrome Workspace application and shared remote page control


## Decision

Chrome is a contextual Workspace capability registered through the existing Workspace capability provider (`chromeProvider`) and view binding (`chromeView`, `appScroll: 'bounded'`). It is never a global browser-management dashboard, never adds permanent global navigation or a resting capsule chip, and never forces a Terminal Peek entry. The current Session remains mounted across navigation.

- **Availability and addressing:** Chrome appears when the active Agent advertises `chrome.list` v1 (even if the instance list is empty) and hides when unsupported, preserving a mounted recovery view if an active selection goes offline. Selection is addressed by the exact tuple `(agentId, chromeId, expectedInstanceId, tabId)` with no automatic same-name retargeting or cross-Agent fallback.
- **Managed vs external safety:** Managed instances validate display name, headful/headless availability probes, and persistent/ephemeral storage. External instances expose `Disconnect` only (never `Stop`, `Delete`, or profile purge) and require explicit confirmation before closing external tabs.
- **Read-only external remote access status (#5767, supersedes #5712 panel controls):** External instances mount read-only `ChromeAuthPanel` in both Web (`ChromeWebWorkspace`) and App (`ChromeAppTabsView`, keeping the single `AppPageHeader`) to surface synced `readiness` (`ready`, `local_setup_required`, `manual_only`, `offline`, `unpaired`, `unsupported`), `default_profile`, `owned_tab_count`, and optional domain allowlist state/entries (`domain_allowlist_enabled`, `allowed_domains`). Pending approval queues and `Allow once`/`Always allow`/`Deny`/`Revoke` controls are retired; remote access and allowlist settings are controlled solely in the local Chrome extension popup. Unshared personal tabs are never listed.
- **Read-only `chrome-auth` MCP App (#5767):** The standalone `chrome-auth` MCP App (`ui://nession/chrome-auth.html`) displays the same read-only `readiness`, `default_profile`, `owned_tab_count`, and domain allowlist state/entries with zero approval/deny/revoke controls or `handoff_url_path` queue.
- **Remote capture and fenced input:** Remote pages render strictly as remote image captures (`<img>`, zero target-site `<iframe>` or HTML injection). Pointer coordinates map through letterbox geometry against the exact rendered `frame_seq` and viewport metrics, rejecting letterbox padding. Input (`click`, `type`, `pressKey`, `scroll`) is fenced by `evaluateInputGuard()` and disabled while observing, read-only, stale, offline, lease-expired, or revoked.
- **Observe-by-default and lifecycle teardown:** Views open in observe mode; interactive control requires explicit `Take control` (and explicit `Takeover` confirmation on AI/CLI lease conflict). Switching tab/instance, unmounting, backgrounding, disconnecting, or losing permission immediately tears down active subscriptions (`view-unsubscribe`) and releases active leases (`lease-release`). Permission revocation clears the rendered frame immediately; transient disconnect preserves the last authorized frame with a `Stale` indicator.
- **Web and App surfaces:** Web (`WorkspaceShell`) keeps the remote page viewport dominant with compact instance/tab/toolbar controls and an optional closed-by-default Semantic Inspector. App (`WorkspacePanel`) uses one `AppPageHeader` with `Back` push navigation (`Instances → Tabs → Page`), touch-safe `--nession-*` tokens, IME composition handling, and no desktop split squeeze.

## Context and evidence

- **Merged implementation (#5310):** PR [#5517](https://github.com/BestNathan/nession/pull/5517) (`7e0b24478b4b722cd1bbcf2613bf844ddd1403a6`) delivered the capability in `web/src/capabilities/chrome/` wired to the 27 Rust-generated `chrome.*` v1 protocol bindings from `#5309` (PR [#5514](https://github.com/BestNathan/nession/pull/5514)) and canonical design doc `docs/design/chrome-workspace.md`.
- **Exact-HEAD verification (#5310):** All 39 PR CI Quality Gates passed on `031d50625a8d613d737b08f4f5f0a921dd346978`, `E2E / Tests` passed `chrome-workspace` 7/7 (run [50347944128](https://github.com/BestNathan/nession/actions/runs/50347944128)), and `SC-01` through `SC-06` recorded `Pass` in `#5310`'s Acceptance Report (run `50340625972`).
- **Browser-level remote authorization (#5712, PR #5716):** Added `ChromeAuthPanel` and `chrome-auth` MCP App wired to the 4 `chrome.auth-*` v1 bindings (31 total `chrome.*` v1 contracts). Interactive mock prototype is pinned at `prototype @ 35b800ad70c81a53f2eaa22c23a1bb45b23fb00c` (`chrome-remote-auth-5712/index.html`, Deploy / Public Pages run `51808426005`).
- **Simplified read-only remote access UI (#5767, PR #5776):** Merged to `main` at `339949b6b0a85c627b21176a8a32a1108c3e52ed` (PR HEAD `82fd69af767eb4f687e3812265e4f15cfeb39021`); simplified `ChromeAuthPanel` and `chrome-auth` MCP App to read-only status + allowlist projection against 28 `chrome.*` v1 contracts (retiring `chrome.auth-request`, `chrome.auth-decide`, `chrome.auth-revoke`). Verified by 51/51 PR CI checks (including `e2e` `chrome-workspace` in run `52478870219`) and `SC-01`..`SC-08` `Pass` (`52484924814`).
- **Prototype fidelity boundary:** Both prototypes (`chrome-workspace-5310` @ `b78a62704b12c241ce82f9407eea297d088827cf` and `chrome-remote-auth-5712` @ `35b800ad70c81a53f2eaa22c23a1bb45b23fb00c`) use client-side mock data and are design evidence only, strictly separate from production CI/E2E/Acceptance and independent product sign-off.

## Related knowledge

- [Nession Agent-owned Chrome runtime and attachment generations](../engineering/nession-agent-owned-chrome-runtime-and-attachment-generations.md) defines the underlying `#5307`/`#5308`/`#5712`/`#5767` Agent-owned managed Chrome runtime, generation fencing, minimal MV3 permissions, and external extension-owned remote access/allowlist boundary.
- [Nession MCP access layer semantic tool ownership and protocol versions](../engineering/nession-mcp-access-layer-semantic-tool-ownership-and-protocol-versions.md) records the 24-tool Chrome MCP surface (`nession_chrome_auth_request` retired) and read-only `chrome-auth` MCP App packaging.
- [App mobile spatial navigation and Terminal touch ownership](../app/app-mobile-spatial-navigation-and-terminal-touch-ownership.md) defines the App host shell navigation and touch-arbitration contract that Chrome App push navigation defers to.

## Limits / when to revisit

- First version intentionally defers full DevTools, downloads/file sharing, WebRTC streaming, browser history sync, mobile Chrome runtime adapters, and replacing Preview.
- `#5712` explicitly excludes native auto-connect, profile copying, generic sensitive form systems, credential extraction, and production dispatch.
- Revisit if `chrome.*` protocol units evolve past v1, if Terminal Peek gains a dedicated Chrome summary contract, or if cross-Sandbox `Open in Chrome` handoff from Preview is introduced.
