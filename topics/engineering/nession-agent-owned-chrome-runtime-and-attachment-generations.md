---
title: "Nession Agent-owned Chrome runtime and attachment generations"
description: "Managed Chrome profile ownership, opaque Agent-scoped generations and the authorized external attachment boundary"
topic: engineering
categories: ["architecture", "browser", "agent", "lifecycle", "ownership"]
status: verified
created_at: 2026-12-16T12:56:12Z
updated_at: 2026-12-19T03:00:00Z
sources: ["https://github.com/BestNathan/nession/issues/5307", "https://github.com/BestNathan/nession/pull/5397", "https://github.com/BestNathan/nession/blob/5da328e853ac8fb36128fd5d2379c5320e454f84/docs/architecture/chrome-runtime.md", "https://github.com/BestNathan/nession/issues/5308", "https://github.com/BestNathan/nession/issues/5453", "https://github.com/BestNathan/nession/pull/5502", "https://github.com/BestNathan/nession/pull/5508", "https://github.com/BestNathan/nession/pull/5497", "https://github.com/BestNathan/nession/blob/13f5691b1bb09f1e76e2e5153e2288da7052456b/gates/checks/chrome-native-linux.sh", "https://github.com/BestNathan/nession/blob/1d59fc79d5fc68cd0538765264ad03f68292e815/docs/architecture/chrome-runtime.md", "https://github.com/BestNathan/nession/issues/5310", "https://github.com/BestNathan/nession/pull/5517", "https://github.com/BestNathan/nession/issues/5519", "https://github.com/BestNathan/nession/issues/5520", "https://github.com/BestNathan/nession/issues/5523", "https://github.com/BestNathan/nession/pull/5526", "https://github.com/BestNathan/nession/blob/948c2b720c3ffd0df75120a8dc8a72cf3ba3918c/docs/architecture/chrome-runtime.md", "https://github.com/BestNathan/nession/issues/5521", "https://github.com/BestNathan/nession/pull/5524", "https://github.com/BestNathan/nession/blob/f631bdcdac5840895a5fce9e5f5badae2fc718ac/crates/nession-protocol/src/contracts/mcp/v1.rs"]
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

## Evidence and limits

- Runtime and protocol foundation (#5307): PR [#5397](https://github.com/BestNathan/nession/pull/5397) (`fc71f3154d49db5ec01121a60bdd68534e8d7dbd`) established the managed runtime, generation fencing, and local macOS fixture proof.
- Trusted Linux observer and registered native Gate (#5453): [#5502](https://github.com/BestNathan/nession/pull/5502) (`6ab3505e9637a62b5ec1993e21d96704e1cf98a1`), observer/admission repairs [#5507](https://github.com/BestNathan/nession/pull/5507), [#5509](https://github.com/BestNathan/nession/pull/5509), [#5510](https://github.com/BestNathan/nession/pull/5510), and registration [#5508](https://github.com/BestNathan/nession/pull/5508) (`13f5691b1bb09f1e76e2e5153e2288da7052456b`) landed `chrome-native-linux` on Ubuntu 24.04 x86_64 with pinned immutable Chrome (`0b20b130e7edd9dd51873be867761295fe0cfad490c2b9a64f95bd3cfc08fa71`), exact-path AppArmor confinement, unprivileged fixture identity (`fixture_uid=1002`), independent kernel observer verification (`renderer_pid_depth=3`, `seccomp=2`, `renderer_filters=1`, `no_new_privs=1`, `cap_eff=0`, `teardown=true`), and exact-source `NESSION_CHROME_MANAGED_V1` receipt ([run 50268205885](https://github.com/BestNathan/nession/actions/runs/50268205885/attempts/1), job `155043828553`).
- Extension pairing and two-UID isolation (#5308): Runner follow-ups [#5511](https://github.com/BestNathan/nession/pull/5511), [#5512](https://github.com/BestNathan/nession/pull/5512), [#5513](https://github.com/BestNathan/nession/pull/5513) and product PR [#5497](https://github.com/BestNathan/nession/pull/5497) (`1d59fc79d5fc68cd0538765264ad03f68292e815`) proved real Linux Ubuntu 24.04 x86_64 extension pairing, cross-profile/two-UID denial, and teardown with authenticated `NESSION_CHROME_EXTENSION_V1` receipts ([explicit run 50282877781](https://github.com/BestNathan/nession/actions/runs/50282877781/attempts/1), job `155093836065`; [ordinary PR run 50290592997](https://github.com/BestNathan/nession/actions/runs/50290592997/attempts/1), job `155119724802`).
- Real staging deployment and operational limits (#5519, #5520, #5523): Snapshot `7e0b24478b4b722cd1bbcf2613bf844ddd1403a6` (build [50411328485](https://github.com/BestNathan/nession/actions/runs/50411328485), deploy [50414503548](https://github.com/BestNathan/nession/actions/runs/50414503548), `Deploy / Identity` [50415374747](https://github.com/BestNathan/nession/actions/runs/50415374747), `gitops` `df396996650c1123baa53918c130ceb5baf874b9`) verified all 27 `chrome.*` v1 protocols on `nession-agent-staging`, all 23 `nession_chrome_*` MCP tools on `nession-mcp-staging`, and live disposable Managed Chrome + Paired Extension + Web/App Workspace flows against staging. Because `nession-agent` holds a fail-closed exclusive lock on `/data/agent/plugins/chrome/`, single-PVC Kubernetes deployments require `strategy.type: Recreate` rather than `RollingUpdate` ([#5519](https://github.com/BestNathan/nession/issues/5519), same class as `#3454`). All non-production single-PVC overlays (`staging`, `staging-01`, `staging-01/isolated`, `staging-01/shared-rwx`, `staging-02/shared-rwx`, `preprod`) are converged (`df39699665`, `6a62814660`), while `base/nession/deployment-agent.yaml` (auto-synced to `production` by `argocd/apps/nession.yaml`) stays untouched until authorized production release promotion. PR [#5526](https://github.com/BestNathan/nession/pull/5526) (`948c2b720c3ffd0df75120a8dc8a72cf3ba3918c`) added actionable `WouldBlock` lock diagnostics, documented the `Recreate` precondition, fixed stale `session_count` on offline Agents, and added opt-in `ServerConfig::offline_agent_ttl_secs` (`SERVER_OFFLINE_AGENT_TTL_SECS`) TOCTOU-safe reclamation ([#5523](https://github.com/BestNathan/nession/issues/5523)). Two live staging follow-ups were tracked separately: [#5521](https://github.com/BestNathan/nession/issues/5521) (resolved in PR [#5524](https://github.com/BestNathan/nession/pull/5524), `f631bdcdac5840895a5fce9e5f5badae2fc718ac`) and [#5522](https://github.com/BestNathan/nession/issues/5522).
- Relayed MCP native image content (#5521): PR [#5524](https://github.com/BestNathan/nession/pull/5524) (`f631bdcdac5840895a5fce9e5f5badae2fc718ac`) added additive `McpToolContentBlock` / `McpToolCallReply::content` with canonical MIME allowlist (`image/png`, `image/jpeg`, `image/webp`, `image/gif`), base64 validity, 4 MiB decoded image budget, and fail-closed error stripping across Agent -> Server -> Server-embedded and Standalone MCP hosts while keeping `image_b64` out of `structuredContent`. Verified on live staging snapshot `f631bdcdac5840895a5fce9e5f5badae2fc718ac` (build [50431371321](https://github.com/BestNathan/nession/actions/runs/50431371321), deploy [50433331857](https://github.com/BestNathan/nession/actions/runs/50433331857), `Deploy / Identity` [50433423142](https://github.com/BestNathan/nession/actions/runs/50433423142), `gitops` `a98e46193158227f0fe69ae692af7aa033bb81e8`) via `https://staging-mcp-nession.bestnathan.top/mcp` with a disposable isolated-profile Chrome tab (`756x469`, `19805` PNG bytes in native `image` block, no `image_b64` in `structuredContent`, and fail-closed negative tab error with zero image blocks).

Related knowledge:

- [Nession runtime directories and daemon process state ownership](nession-runtime-directories-and-daemon-process-state-ownership.md) describes the Agent installation’s process-state boundary.
- [Nession Gate execution architecture integrity](../workflows/nession-gate-execution-architecture-integrity.md) records the canonical Gate routing guard and `chrome-native-linux` protected execution boundary.
- [Chrome Workspace application and shared remote page control](../web/chrome-workspace-application-and-shared-remote-page-control.md) records the `#5310` Web/App Workspace capability UI, remote capture/input fencing, and human/AI control lease surface built on top of this runtime.
