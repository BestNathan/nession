---
title: "Nession Agent-owned Chrome runtime and attachment generations"
description: "Managed Chrome profile ownership, opaque Agent-scoped generations, authorized external attachment boundary, and opt-in browser-level remote authorization with inactive owned background tabs"
topic: engineering
categories: ["architecture", "browser", "agent", "lifecycle", "ownership"]
status: verified
created_at: 2026-12-16T12:56:12Z
updated_at: "2026-12-26T17:18:19Z"
sources: ["https://github.com/BestNathan/nession/issues/5307", "https://github.com/BestNathan/nession/pull/5397", "https://github.com/BestNathan/nession/blob/5da328e853ac8fb36128fd5d2379c5320e454f84/docs/architecture/chrome-runtime.md", "https://github.com/BestNathan/nession/issues/5308", "https://github.com/BestNathan/nession/issues/5453", "https://github.com/BestNathan/nession/pull/5502", "https://github.com/BestNathan/nession/pull/5508", "https://github.com/BestNathan/nession/pull/5497", "https://github.com/BestNathan/nession/blob/13f5691b1bb09f1e76e2e5153e2288da7052456b/gates/checks/chrome-native-linux.sh", "https://github.com/BestNathan/nession/blob/1d59fc79d5fc68cd0538765264ad03f68292e815/docs/architecture/chrome-runtime.md", "https://github.com/BestNathan/nession/issues/5310", "https://github.com/BestNathan/nession/pull/5517", "https://github.com/BestNathan/nession/issues/5519", "https://github.com/BestNathan/nession/issues/5520", "https://github.com/BestNathan/nession/issues/5523", "https://github.com/BestNathan/nession/pull/5526", "https://github.com/BestNathan/nession/blob/948c2b720c3ffd0df75120a8dc8a72cf3ba3918c/docs/architecture/chrome-runtime.md", "https://github.com/BestNathan/nession/issues/5521", "https://github.com/BestNathan/nession/pull/5524", "https://github.com/BestNathan/nession/blob/f631bdcdac5840895a5fce9e5f5badae2fc718ac/crates/nession-protocol/src/contracts/mcp/v1.rs", "https://github.com/BestNathan/nession/issues/5522", "https://github.com/BestNathan/nession/pull/5525", "https://github.com/BestNathan/nession/blob/5a3a538c9a088c6185a4eac5104cdd78fd4089a7/extensions/chrome/src/commands.ts", "https://github.com/BestNathan/nession/issues/5712", "https://github.com/BestNathan/nession/pull/5716", "https://github.com/BestNathan/nession/blob/7de6e2b877706d1f72ae178c35a20528270d50af/docs/architecture/chrome-runtime.md"]
---

# Nession Agent-owned Chrome runtime and attachment generations


## Decision

Chrome belongs to the Agent as a contextual capability. One durable Agent-scoped
Chrome ID represents each managed instance or explicitly paired external
profile. A new launch or attachment receives a new instance generation.
Lifecycle mutations and adapter inventory updates are fenced by that
generation. Opaque tab handles belong to the authorized inventory of a single
external attachment. Replacing or detaching an attachment withdraws its
inventory.

## Managed process and profile ownership

The host allocates the Chrome extension’s private storage. Managed Chrome
uses a configured browser executable, an independent profile and a private
DevTools pipe with the browser sandbox enabled. Persistent profiles survive
stop. Ephemeral profiles are cleaned after confirmed exit. A live child
handle supplies signal authority. An unverifiable recovered launch blocks
restart or purge. External disconnect withdraws local authorization while the
user’s Chrome remains open.

## Browser-level remote authorization and inactive owned tabs (#5712)

- **Minimal MV3 permissions preserved:** `extensions/chrome/manifest.json` keeps `["activeTab", "debugger", "nativeMessaging", "storage"]` with no `tabs` permission and no `host_permissions`. Authoritative URL and cross-origin 302 drift detection use CDP `Page.getFrameTree` and `Page.frameNavigated` rather than `tabs.onUpdated` (which hides URLs without `tabs` permission).
- **Explicit opt-in and readiness:** Paired external profiles default to `manual_only` (`remote_control_enabled = false`, `default_profile = false`). Missing Chrome permissions report `local_setup_required`; legacy/unconfigured clients report `unsupported` and fail closed. Turning remote access off immediately detaches owned background tabs without affecting manual `activeTab` sharing.
- **Owned vs manual tab lifecycle:** `owned` background tabs are opened inactive (`active: false`, capped at 8 per profile), reject `tab_activate` so AI never steals foreground focus, expire via a bounded reaper (never closing manual user tabs), and persist origin-scoped policies (`allow_once`, `always_allow`, `deny`), monotonic `policy_revision`, and redacted audit entries in `remote-auth.json` (`0600`, `O_NOFOLLOW`, atomic writes). Uncertain mutation timeouts record `Indeterminate` to prevent replay.
- **Human-only approval authority:** `chrome.auth-status`, `chrome.auth-request`, `chrome.auth-decide`, and `chrome.auth-revoke` bring the contract surface to 31 `chrome.*` v1 units. The Server overwrites `authenticated_principal` on relayed auth calls from the authenticated client session. MCP exposes only `nession_chrome_auth_status` and `nession_chrome_auth_request` (25 Chrome tools total; zero approval/revoke MCP tools).

## Evidence and limits

- Runtime and protocol foundation (#5307): PR [#5397](https://github.com/BestNathan/nession/pull/5397) (`fc71f3154d49db5ec01121a60bdd68534e8d7dbd`) established the managed runtime, generation fencing, and local macOS fixture proof.
- Trusted Linux observer and registered native Gate (#5453): [#5502](https://github.com/BestNathan/nession/pull/5502) (`6ab3505e9637a62b5ec1993e21d96704e1cf98a1`), observer/admission repairs [#5507](https://github.com/BestNathan/nession/pull/5507), [#5509](https://github.com/BestNathan/nession/pull/5509), [#5510](https://github.com/BestNathan/nession/pull/5510), and registration [#5508](https://github.com/BestNathan/nession/pull/5508) (`13f5691b1bb09f1e76e2e5153e2288da7052456b`) landed `chrome-native-linux` on Ubuntu 24.04 x86_64 with pinned immutable Chrome (`0b20b130e7edd9dd51873be867761295fe0cfad490c2b9a64f95bd3cfc08fa71`), exact-path AppArmor confinement, unprivileged fixture identity (`fixture_uid=1002`), independent kernel observer verification (`renderer_pid_depth=3`, `seccomp=2`, `renderer_filters=1`, `no_new_privs=1`, `cap_eff=0`, `teardown=true`), and exact-source `NESSION_CHROME_MANAGED_V1` receipt ([run 50268205885](https://github.com/BestNathan/nession/actions/runs/50268205885/attempts/1), job `155043828553`).
- Extension pairing and two-UID isolation (#5308): Runner follow-ups [#5511](https://github.com/BestNathan/nession/pull/5511), [#5512](https://github.com/BestNathan/nession/pull/5512), [#5513](https://github.com/BestNathan/nession/pull/5513) and product PR [#5497](https://github.com/BestNathan/nession/pull/5497) (`1d59fc79d5fc68cd0538765264ad03f68292e815`) proved real Linux Ubuntu 24.04 x86_64 extension pairing, cross-profile/two-UID denial, and teardown with authenticated `NESSION_CHROME_EXTENSION_V1` receipts ([explicit run 50282877781](https://github.com/BestNathan/nession/actions/runs/50282877781/attempts/1), job `155093836065`; [ordinary PR run 50290592997](https://github.com/BestNathan/nession/actions/runs/50290592997/attempts/1), job `155119724802`).
- Real staging deployment and operational limits (#5519, #5520, #5523): Snapshot `7e0b24478b4b722cd1bbcf2613bf844ddd1403a6` (build [50411328485](https://github.com/BestNathan/nession/actions/runs/50411328485), deploy [50414503548](https://github.com/BestNathan/nession/actions/runs/50414503548), `Deploy / Identity` [50415374747](https://github.com/BestNathan/nession/actions/runs/50415374747), `gitops` `df396996650c1123baa53918c130ceb5baf874b9`) verified all 27 `chrome.*` v1 protocols on `nession-agent-staging`, all 23 `nession_chrome_*` MCP tools on `nession-mcp-staging`, and live disposable Managed Chrome + Paired Extension + Web/App Workspace flows against staging. Because `nession-agent` holds a fail-closed exclusive lock on `/data/agent/plugins/chrome/`, single-PVC Kubernetes deployments require `strategy.type: Recreate` rather than `RollingUpdate` ([#5519](https://github.com/BestNathan/nession/issues/5519), same class as `#3454`). All non-production single-PVC overlays (`staging`, `staging-01`, `staging-01/isolated`, `staging-01/shared-rwx`, `staging-02/shared-rwx`, `preprod`) are converged (`df39699665`, `6a62814660`), while `base/nession/deployment-agent.yaml` (auto-synced to `production` by `argocd/apps/nession.yaml`) stays untouched until authorized production release promotion. PR [#5526](https://github.com/BestNathan/nession/pull/5526) (`948c2b720c3ffd0df75120a8dc8a72cf3ba3918c`) added actionable `WouldBlock` lock diagnostics, documented the `Recreate` precondition, fixed stale `session_count` on offline Agents, and added opt-in `ServerConfig::offline_agent_ttl_secs` (`SERVER_OFFLINE_AGENT_TTL_SECS`) TOCTOU-safe reclamation ([#5523](https://github.com/BestNathan/nession/issues/5523)).
- Relayed MCP native image content (#5521): PR [#5524](https://github.com/BestNathan/nession/pull/5524) (`f631bdcdac5840895a5fce9e5f5badae2fc718ac`) added additive `McpToolContentBlock` / `McpToolCallReply::content` with canonical MIME allowlist (`image/png`, `image/jpeg`, `image/webp`, `image/gif`), base64 validity, 4 MiB decoded image budget, and fail-closed error stripping across Agent -> Server -> Server-embedded and Standalone MCP hosts while keeping `image_b64` out of `structuredContent`. Verified on live staging snapshot `f631bdcdac5840895a5fce9e5f5badae2fc718ac` (`https://staging-mcp-nession.bestnathan.top/mcp`).
- Paired Extension snapshot bounds and live `element_ref` resolution (#5522): PR [#5525](https://github.com/BestNathan/nession/pull/5525) (`5a3a538c9a088c6185a4eac5104cdd78fd4089a7`) populated viewport-relative CSS `bounds` via `DOM.getBoxModel`, live `cssVisualViewport` scroll metrics, same-origin iframe `frame_id`, and DOM-backed password redaction.
- Unified staging deployment & live verification (#5523, #5524, #5525, #5526): Snapshot `5a3a538c9a088c6185a4eac5104cdd78fd4089a7` (build [50443656166](https://github.com/BestNathan/nession/actions/runs/50443656166), deploy [50445199948](https://github.com/BestNathan/nession/actions/runs/50445199948)) rolled out cleanly under `Recreate`.
- Browser-level remote auth & owned background tabs (#5712, PR #5716): Merged in `7de6e2b877706d1f72ae178c35a20528270d50af` (PR #5716); verified by real isolated Chrome/MV3/native-bridge Linux CI receipt (run 51979682541, job 160713208167, `extension_fixture_executed=1`, `uid_fixture_executed=1`).

Related knowledge:

- [Nession runtime directories and daemon process state ownership](nession-runtime-directories-and-daemon-process-state-ownership.md) describes the Agent installation’s process-state boundary.
- [Nession Gate execution architecture integrity](../workflows/nession-gate-execution-architecture-integrity.md) records the canonical Gate routing guard and `chrome-native-linux` protected execution boundary.
- [Chrome Workspace application and shared remote page control](../web/chrome-workspace-application-and-shared-remote-page-control.md) records the `#5310`/`#5712` Web/App Workspace capability UI, remote authorization panel, and human/AI control lease surface built on top of this runtime.
- [Nession MCP access layer semantic tool ownership and protocol versions](nession-mcp-access-layer-semantic-tool-ownership-and-protocol-versions.md) documents the 25-tool Chrome MCP surface and read-only `chrome-auth` MCP App handoff.
