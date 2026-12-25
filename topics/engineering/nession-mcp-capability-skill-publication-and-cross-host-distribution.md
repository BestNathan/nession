---
title: "Nession MCP capability Skill publication and cross-host distribution"
description: "One product Skill per capability owner, distributed as verified immutable packages over authenticated internal lanes, with bounded caches, mixed-version isolation, live standalone convergence and Skill contention kept independent of per-Tool routing compatibility"
topic: engineering
categories: ["architecture", "protocol", "agent", "ownership", "integration"]
status: verified
created_at: 2026-11-29T13:05:05Z
updated_at: 2026-12-25T13:43:50Z
sources: ["https://github.com/BestNathan/nession/issues/4768", "https://github.com/BestNathan/nession/pull/4770", "https://github.com/BestNathan/nession/blob/a5d353e8739fc99f2e9d6213f0569ee791d6c8b1/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/blob/a5d353e8739fc99f2e9d6213f0569ee791d6c8b1/crates/nession-server/src/server/skill_distribution.rs", "https://github.com/BestNathan/nession/blob/a5d353e8739fc99f2e9d6213f0569ee791d6c8b1/crates/nession-mcp/src/standalone.rs", "https://github.com/BestNathan/nession/blob/a5d353e8739fc99f2e9d6213f0569ee791d6c8b1/crates/nession-protocol/src/contracts/mcp/v1.rs", "https://github.com/BestNathan/nession/issues/4825", "https://github.com/BestNathan/nession/pull/4849", "https://github.com/BestNathan/nession/blob/74b608ea3ee7bf669ee04e2b7a144d6beb0dd73f/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/blob/74b608ea3ee7bf669ee04e2b7a144d6beb0dd73f/crates/nession-server/src/server/extension_tools.rs", "https://github.com/BestNathan/nession/issues/5700", "https://github.com/BestNathan/nession/pull/5703", "https://github.com/BestNathan/nession/blob/8387d34c4b70b44193f8579b223f029d3142f7f0/crates/nession-mcp/src/service.rs", "https://github.com/BestNathan/nession/blob/8387d34c4b70b44193f8579b223f029d3142f7f0/crates/nession-cli/src/skills/mod.rs", "https://github.com/BestNathan/nession/issues/5702", "https://github.com/BestNathan/nession/pull/5706", "https://github.com/BestNathan/nession/blob/32e956f81033405b06b63a76392ddafc7c9ff07e/docs/architecture/agent-plugins.md", "https://github.com/BestNathan/nession/blob/32e956f81033405b06b63a76392ddafc7c9ff07e/plugins/product/nession/INSTALL.md"]
---

# Nession MCP capability Skill publication and cross-host distribution

## Decision

A published **product Skill** is a capability's cognitive entry point: the MCP
endpoint publishes exactly one per capability owner — the core `nession` bundle
plus at most one per registered Extension, never one per Tool, Agent, Session or
project. Arbitrary user/project Skills are not publishable.

The bytes belong to the owner and never ride in a manifest. An Agent's
contribution manifest advertises only the package's identity — `owner_id`,
`root_name`, `owner_version`, `sha256:` content digest, file count and byte size.
Two internal authenticated Protocol Units carry the bytes:

- `agent.mcp.skill.fetch` — the Server asks the advertising Agent for exactly
  the announced package;
- `server.mcp.skill.get` — a standalone host asks its Server's verified store.

Neither is an MCP Tool: the public surface is unchanged, and a host needs no
capability-specific build, no filesystem or URL source and no source checkout.

**Verification is not trust in a digest.** A received package is publishable only
when identity, the declared digest, the recomputed byte digest, file count and
byte size all equal the announcement *and* the shared package validator accepts
the bundle (safe paths, YAML frontmatter, Markdown-only, nested roots, file and
byte limits, root-relative reference closure). Announcement fields are untrusted
manifest input and are validated before they become a claim; the core `nession`
root cannot be claimed or contested.

**Bounds and lifecycle.** One transfer is bounded by the package limits
(512 files / 16 MiB) and a 20 s deadline; the lane carries base64 JSON in one
WebSocket message, so the raw transfer bound is 11 MiB and every emitter checks
the actual serialized reply against the transport's 16 MiB frame cap. The cache
is bounded (32 packages / 64 MiB), one in-flight transfer exists per content
identity, and its claim is an RAII guard: a cancelled request releases it and a
registration arriving mid-flight joins the running transfer. A background claim
retries three times with 2 s / 6 s backoff.

A package stays published while any current registration claims its exact
identity: identical announcements deduplicate to one Skill, an offline Agent
does not remove it, and a *different* version of one root withholds only the
contested root (reported as `conflicting-claims`) while both contributors'
compatible Tools keep working. Removing the last claim revokes publication and
reads immediately, even though the bytes were cached; a transfer that completes
after its claim was revoked is discarded on both the background and on-demand
lanes. The verified cache is never a source of truth of its own.

Skill contention is independent of Tool routing. #4825 evaluates each Agent's
advertised Tools against the source-pinned canonical contract per Tool and per
target; a contested root neither disables another contributor's compatible Tool
nor makes an incompatible Tool routable, and a verified Skill is never authority
to execute a Tool.

**Standalone convergence.** A standalone host fetches announced packages at
startup and re-reads the Server's manifest on a bounded interval (default 60 s,
`[backend.server] skill_refresh_secs`, minimum 10 s, `0` disables). It is seeded
with the state it actually applied, so an unchanged catalog never churns the
generation; a transient per-package fetch failure keeps the last verified bundle
for the same announcement, while an announcement that disappeared is a real
removal. An upgrade, uninstall or re-registration reaches a running host without
a restart.

## Context and evidence

The product-Skill surface (`skills/list`, `skills/get`, `resources/list`,
`resources/read` under `io.modelcontextprotocol/skills`, from protocol revision
`2026-07-28` up) landed with #4579 (PR #4755). #4768 (PR #4770) completed the
distribution path: the Server-side acquisition/verification/cache owner
(`crates/nession-server/src/server/skill_distribution.rs`), the publication and
fencing rules in `extension_tools.rs`, the standalone resolver and refresh loop
(`crates/nession-mcp/src/standalone.rs`), and the transfer contracts in
`crates/nession-protocol/src/contracts/mcp/v1.rs`.

Acceptance evidence: SC-01 (contracts, validation, cache, negative fixtures) and
SC-04 (docs/Skill content against the shipped Tool schemas) were re-attested by
the trusted read-only Agent at the final PR head `22fc10ef9`; SC-02 (real
Agent-embedded, Server-embedded and standalone hosts publishing and byte-reading
the registered Claude capability, plus the release-style standalone image) and
SC-03 (multi-Agent dedupe, conflicting-version isolation, offline retention,
revocation, late-transfer fencing, live standalone refresh and cursor
generation) are source-aligned staging Cases at `d0ca8c031`. #4767 (PR #4769)
landed first; the Claude-capability consistency inventory was adapted to its
reduced Tool surface without changing the distribution model.

#4825 (PR #4849, merged to staging as `74b608ea3`) changed per-Tool
compatibility, not distribution: the conflict, verification, cache and
convergence rules above are unchanged, and the per-Tool resolver only decides
whether a target may serve a Tool.

Related: [Nession MCP access layer semantic tool ownership and protocol versions](nession-mcp-access-layer-semantic-tool-ownership-and-protocol-versions.md),
[Claude Code MCP configuration and Nession onboarding](claude-code-mcp-configuration-and-nession-onboarding.md),
[Endpoint-owned Server and Agent tokens](endpoint-owned-server-and-agent-tokens.md).

The build-only exporter consumes validated Skill packages for public delivery. See [Nession product Agent Plugin distribution and runtime ownership](nession-product-agent-plugin-distribution-and-runtime-ownership.md).

With #5700 ([PR #5703](https://github.com/BestNathan/nession/pull/5703), merged to `main` as `8387d34c4b70b44193f8579b223f029d3142f7f0`), `initialize.instructions` for `2026-07-28`-era peers with published Skills directs standard MCP clients to `resources/list` and `resources/read` (`skill://...`) and dynamically enumerates the active published `skill://<name>/SKILL.md` entry URIs from the catalog snapshot (keeping `skills/list` only as an optional extension mention). Key entry Tools (`nession_session_create`, `nession_agent_session_input`, `nession_coding_agent_enter`, `nession_coding_agent_list_providers`, `nession_claude_enter`, `nession_chrome_start`, `nession_chrome_navigate`) cite concise canonical `skill://...` URIs verified deterministically against the published catalog. Legacy `2025-03-26` peers receive strictly Tools-only capabilities and instructions. By owner decision, Nession never exposes skill-reading, docs, or help MCP tools in `tools/list`, and does not add workarounds for clients lacking MCP Resources support. The `nession skills` CLI subcommand synchronizes the exact same 5 canonical packages locally into Antigravity CLI, `~/.agents/skills/`, and Claude Code discovery roots without mutating credentials or unrelated files.

With #5702 ([PR #5706](https://github.com/BestNathan/nession/pull/5706), merged to `main` as `32e956f81033405b06b63a76392ddafc7c9ff07e`), the same single `export_product_skills` invocation also feeds a standalone fourth distribution target `skills` (`nession-plugin-skills-<VERSION>.zip`, manifest name `nession-skills`, Git root `packages/skills/nession-skills`) containing only `plugin.json` and canonical `skills/**/*.md` with zero MCP/App/config/credential payloads, enabling ChatGPT Web users to import the Skills package independently and manually associate their own Custom MCP App (with user-owned reassociation on update and no claim of guaranteed Web availability or retained host binding).

## Limits and when to revisit

- One package must fit one internal message: there is no chunking. The validator
  allows 16 MiB, but a package above the 11 MiB transfer bound is refused with a
  named diagnostic by the owner, the Server and the standalone host.
- A full cache refuses the newest verified package with a diagnostic instead of
  evicting another capability's verified knowledge; there is no eviction policy
  yet.
- The published digest proves integrity of the bytes that were advertised, not
  source trust and not authorization to execute what the content describes.
- Revisit if first-party bundles approach the transfer bound, if the cache needs
  an admission/eviction policy, or if a capability ever needs more than one
  Skill package.
