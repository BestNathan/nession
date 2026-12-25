---
title: "Nession product Agent Plugin distribution and runtime ownership"
description: "How Nession packages public Agent Plugins and assigns embedded runtime plugin ownership"
topic: engineering
categories: ["architecture", "release", "runtime", "skills"]
status: verified
created_at: 2026-12-04T16:32:01Z
updated_at: 2026-12-25T13:43:50Z
sources: ["https://github.com/BestNathan/nession/blob/ccc1cfe2d4102754fa65e7ad78c074b96dd3f603/docs/architecture/agent-plugins.md","https://github.com/BestNathan/nession/issues/4957","https://github.com/BestNathan/nession/issues/5087","https://github.com/BestNathan/nession/issues/5700","https://github.com/BestNathan/nession/pull/5703","https://github.com/BestNathan/nession/blob/8387d34c4b70b44193f8579b223f029d3142f7f0/docs/architecture/agent-plugins.md","https://github.com/BestNathan/nession/blob/8387d34c4b70b44193f8579b223f029d3142f7f0/plugins/product/nession/INSTALL.md","https://github.com/BestNathan/nession/blob/8387d34c4b70b44193f8579b223f029d3142f7f0/crates/nession-cli/src/skills/mod.rs","https://github.com/BestNathan/nession/issues/5702","https://github.com/BestNathan/nession/pull/5706","https://github.com/BestNathan/nession/blob/32e956f81033405b06b63a76392ddafc7c9ff07e/docs/architecture/agent-plugins.md","https://github.com/BestNathan/nession/blob/32e956f81033405b06b63a76392ddafc7c9ff07e/plugins/product/nession/INSTALL.md"]
---

# Nession product Agent Plugin distribution and runtime ownership

## Decision

Users choose the version, installation, updates, removal and MCP configuration of the public Nession Agent Plugin. The package exporter consumes the approved Skill packages from the core and extension owners. The release binds the four target ZIPs (`standard`, `claude`, `agy`, and `skills`) to the Nession workspace version and source commit. Clients discover Tools through the user's authenticated Nession MCP endpoint.

A component that needs a runtime plugin embeds the approved payload and manages its reserved identity in the actual managed execution profile. Its owner is responsible for readiness, reconciliation, rollback and reporting degradation. Session lifecycle remains with the Session owner.

## Production release and Git distribution

The approved release policy makes plugin Git distribution eligible as soon as the stable Release is created and independently verified in the same Main run. Distribution verifies the public Release and approved ruleset revision before requesting the existing Publisher App's repository-scoped Contents-write token. The version tag and Git tree are then read back independently. Recovery reuses the exact published Release version and source.

The distribution job uses no dedicated GitHub Environment. Its trusted Main admission, exact Release readback and policy check guard use of the existing repository Publisher App credential. The approved ruleset digest and App ID are repository Actions variables. A ruleset revision change requires independent administrator re-attestation. Production GitOps approval remains with the production Environment.

## Local CLI Skill sync (#5700)

Alongside Git and release ZIP distribution, #5700 ([PR #5703](https://github.com/BestNathan/nession/pull/5703), merged to `main` as `8387d34c4b70b44193f8579b223f029d3142f7f0`) added `nession skills {install,sync/update,status,uninstall}`, embedding the exact 5 canonical product Skill packages (`nession`, `nession-coding-agent`, `nession-claude`, `nession-agy`, `nession-chrome`) and `plugins/product/nession/metadata.json` directly inside the CLI binary:

- `agy` — `~/.gemini/config/plugins/nession/` (override `--agy-root`)
- `agents` — `~/.agents/skills/<skill>/` for Antigravity CLI and Codex discovery (override `--agents-root`)
- `claude` — `$CLAUDE_CONFIG_DIR/skills/nession/` or `~/.claude/skills/nession/` (override `--claude-root`)

Each managed directory stores a `.nession-skill-sync.json` provenance marker (schema version, `managed_by: "nession-cli"`, target, CLI version, bundle SHA-256, and per-skill file digests). Preflight checks all requested targets before mutating anything and fails closed on symlinks, non-Nession conflicts, or malformed markers, manifests, or sibling client configs (`mcp_config.json`, `config.json`, `settings.json`). Staging and replacement use sibling directories and atomic rename with rollback. Local sync directories omit `mcp_config.json` and `.mcp.json` so user-managed MCP endpoints and credentials stay untouched. `scripts/agent-plugins/native_smoke.py` (`--cli-bin`) exercises full `install`/`status`/`sync`/`uninstall` discovery and fixture preservation in a disposable `HOME`.

## Standalone Skills-only target for ChatGPT Web (#5702)

Because private MCP-bundling ZIPs imported via ChatGPT Plugin Creator were observed to remain Desktop-only even with a remote HTTPS MCP endpoint, #5702 ([PR #5706](https://github.com/BestNathan/nession/pull/5706), merged to `main` as `32e956f81033405b06b63a76392ddafc7c9ff07e`) added a fourth target `skills` via `TargetDescriptor` descriptors in `scripts/agent-plugins/packages.py`:

- Asset: `nession-plugin-skills-<VERSION>.zip`
- Manifest name: `nession-skills` (deriving only `name` and `description` from `plugins/product/nession/skills-metadata.json`; reusing `author` and `homepage` from unchanged `plugins/product/nession/metadata.json` so #5700's local CLI sync stays pinned to `nession`)
- Distribution root: `packages/skills/nession-skills`

A single `export_product_skills` invocation produces the identical canonical 5-root Skill path-to-SHA256 map across all four targets (`nession`, `nession-coding-agent`, `nession-claude`, `nession-agy`, `nession-chrome`, and references). The `skills` archive contains only the schema-valid Agent Plugins 1.0.0 `plugin.json` and canonical `skills/**/*.md` files—strictly rejecting `mcp.json`, `.mcp.json`, `mcp_config.json`, `.app.json`, extensions, `userConfig`, `hooks`, executables, credentials, and environment bindings. New release candidates require all four targets and fail closed on missing or corrupt assets; historical three-target receipt verification remains supported strictly via exact historical source definitions predating `plugins/product/nession/skills-metadata.json`. `.agents/plugins/marketplace.json` preserves `nession` and adds `nession-skills`; `.claude-plugin/marketplace.json` remains unchanged.

Users on ChatGPT Web import `nession-plugin-skills-<VERSION>.zip`, manually register an environment-specific Custom MCP App, and use Plugin Creator to associate it with `nession-skills` (verifying via read-only `list_agents`). Nession performs no App ID lookup or automatic association, and makes no guarantee of ChatGPT Web availability or retained App binding across host updates; reassociation on update is user-owned.

## Evidence and limits

Release builds and unit/smoke verification cover all four target ZIPs (`standard`, `claude`, `agy`, and `skills`) with identical Skill digests and native client discovery (`claude`, `codex`, `agy`). External ChatGPT Web import, Custom MCP App association, and association retention across updates are not proven by ZIP or local native smoke tests. The published source also defines Git tree and archive parity, and immutable version tags. The protected release workflow uses the existing repository Publisher and verifies the owner-approved ruleset revision before requesting Contents write. The v1.3.0 Production run verified Release and Git distribution through the old reviewer policy. Qualification of automatic distribution requires the next authorized normal release after retirement of the previous plugin Environment.

- [v1.3.0 Production baseline](https://github.com/BestNathan/nession/actions/runs/47780378942)
- [Staging verification](https://github.com/BestNathan/nession/actions/runs/47347606430)
- [Nession MCP capability Skill publication and cross-host distribution](nession-mcp-capability-skill-publication-and-cross-host-distribution.md)
- [Coding Agent Runtime integration standard](coding-agent-runtime-integration-standard.md)
