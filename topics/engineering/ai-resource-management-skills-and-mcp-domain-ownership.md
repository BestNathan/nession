---
title: "AI Resource Management Skills and MCP domain ownership"
description: "One contextual Workspace AI capability with two strictly separate domains (Skills Management and MCP Management), exact Session incarnation and OS-user HOME isolation, verified native Global/Claude/Codex/AGY adapters, and zero runtime execution or probing"
topic: engineering
categories: ["architecture", "agent", "protocol", "security", "server", "web"]
status: verified
created_at: 2026-12-28T17:34:47Z
updated_at: 2026-12-28T17:34:47Z
sources: ["https://github.com/BestNathan/nession/issues/3251", "https://github.com/BestNathan/nession/pull/5756", "https://github.com/BestNathan/nession/blob/cc56bce54bc925aa0485188b44465e0e1fe08642/docs/architecture/ai-resources.md", "https://github.com/BestNathan/nession/blob/cc56bce54bc925aa0485188b44465e0e1fe08642/crates/nession-agent/src/skills/manager.rs", "https://github.com/BestNathan/nession/blob/cc56bce54bc925aa0485188b44465e0e1fe08642/crates/nession-agent/src/mcp_config/manager.rs"]
---

# AI Resource Management Skills and MCP domain ownership

## Decision

Non-project, user-level AI resource management lives under **one** contextual
Workspace capability (`ai`), backed by **two strictly independent domains**
with zero generic unified resource manager, adapter trait, storage schema,
binding file, error type, or wire protocol:

- **Skills Management** (`crates/nession-agent/src/skills/`,
  `crates/nession-protocol/src/contracts/skills/v1.rs`,
  `web/src/capabilities/ai-resources/SkillsPlugin.ts`) owns directory-based
  Skill CRUD, SHA-pinned native Git install/update, explicit whole-directory
  sharing (`symlink` / `copy` / read-only `native`), binding metadata
  (`ai-skills-bindings.json`), and safe removal/resync conflict checks.
- **MCP Management** (`crates/nession-agent/src/mcp_config/`,
  `crates/nession-protocol/src/contracts/mcp_config/v1.rs`,
  `web/src/capabilities/ai-resources/McpConfigPlugin.ts`) owns user-level MCP
  server configuration facts across native client files, format conversion
  between JSON and TOML (`toml_edit`), credential masking/exclusion, and
  explicit share previews without runtime execution or probing.

Shared code under `crates/nession-agent/src/ai_context/` is limited to
low-level safety utilities:

- `AuthorizedSessionContext` resolves exact `@nession_instance_id`
  incarnation, rejects sandboxed Sessions, reads `HOME`, `USER`,
  `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, and `AGY_CONFIG_DIR` strictly from tmux
  `inherited_environment` (never daemon `HOME`), computes
  `context_key = sha256(agent_id || "\0" || os_user || "\0" || canonical_home)`,
  and deliberately omits `cwd` so adapters cannot scan Project directories.
- `fs_util` provides traversal/root-containment checks, symlink-cycle
  detection, atomic file writes and directory swaps with rollback, advisory
  `flock` with explicit `LOCK_UN` on drop, deterministic directory digests, and
  incarnation-scoped `ScopedPreviewTokenStore<T, R>`.

Verified native adapter boundaries:

- **Skills (`SkillAdapterRegistry`)**: `global` (`<HOME>/.agents/skills/`,
  symlink/copy), `claude` (`<CLAUDE_CONFIG_DIR or HOME/.claude>/skills/`,
  symlink/copy), `codex` (`<HOME>/.agents/skills/`, read-only `native`), and
  `agy` (`<HOME>/.gemini/config/skills/`, copy/symlink; `auto` defaults to
  `copy`). Native Git installs run `git` directly (zero Node/npm dependency)
  with `core.hooksPath=/dev/null`, `protocol.ext.allow=never`,
  `core.symlinks=false`, `GIT_TERMINAL_PROMPT=0`, 40-hex commit SHA pinning,
  `https://`/`file://` allowlist, and bounded file counts/bytes.
- **MCP (`McpAdapterRegistry`)**: `global`
  (`<HOME>/.config/nession/ai-mcp-definitions.json`, JSON, stdio/http/sse,
  explicitly Nession-local), `claude`
  (`<CLAUDE_CONFIG_DIR or HOME/.claude.json>` top-level `mcpServers` only,
  ignoring `projects[...]`, JSON, stdio/http/sse), `codex`
  (`<CODEX_HOME or HOME/.codex>/config.toml` `[mcp_servers.<name>]`, TOML via
  `toml_edit`, stdio/http, rejects `sse`), and `agy`
  (`<HOME>/.gemini/config/mcp_config.json` `mcpServers`, JSON, reads legacy
  `serverUrl`, stdio/http, rejects `sse`). Literal `env` and `headers` values
  are masked in reads/previews and excluded from cross-adapter shares unless
  explicitly provided; `${VAR}` references are preserved.

## Context and evidence

Implemented in [Issue #3251](https://github.com/BestNathan/nession/issues/3251)
via [PR #5756](https://github.com/BestNathan/nession/pull/5756) (squash-merged
to `main` as `cc56bce54bc925aa0485188b44465e0e1fe08642`).
`docs/architecture/ai-resources.md` is the canonical architecture owner.
Protocol contracts define 12 Skills units and 10 MCP config units mapped 1-to-1
to leaf Server handlers with `authorize_ai_session_incarnation` checks and
typed Web transport plugins.

PR acceptance verified all six criteria (`SC-01` through `SC-06`) and all
declared E2E suites (`ai-resources-workspace`, `fixture-app`,
`fixture-workspace`) as `Pass` at exact PR head
`30ffc9acae61a4b05653bada07918e6c45094234`, including structural independence
between `SkillManager`/`McpManager` and `SkillAdapter`/`McpAdapter`, security
negative cases (path traversal, symlink cycles, revision CAS, credential
masking, incarnation retirement), and Web/App Playwright navigation.

## Related knowledge

- [Claude Code MCP configuration and Nession onboarding](claude-code-mcp-configuration-and-nession-onboarding.md)
  owns project/local Claude Code MCP discovery, precedence, discovery probes,
  and Nession endpoint onboarding (`#3600`); user-level Claude MCP mutation
  in `<config>/.claude.json` top-level `mcpServers` is now owned here.
- [Coding Agent Runtime integration standard](coding-agent-runtime-integration-standard.md)
  owns Workspace Coding Agent runtime operations and Session control fences.

## Limits and when to revisit

- Opening or editing AI Resources never spawns stdio MCP commands, opens
  HTTP/SSE connections, probes server health, discovers/invokes MCP tools, or
  loads Skills into a running Coding Agent.
- There is no Agent picker, Project picker, Server-side catalog, or
  cross-Agent auto-distribution. `SkillStore` on Server is only a bounded
  content-addressed cache for verified packages, not a generic registry.
- Revisit when a target Coding Agent changes its user-level Skills directory
  or MCP config format/location, or when additional native client adapters are
  added inside their respective domain registries.
