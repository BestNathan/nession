# AI Resource Management (`#3251`)

Status: current architecture for the contextual Workspace **AI** capability.

Nession exposes non-project, user-level AI resource management through **one**
contextual Workspace capability (`ai`) containing **two strictly independent
domains**:

1. **Skills Management** (`crates/nession-agent/src/skills/`,
   `crates/nession-protocol/src/contracts/skills/v1.rs`,
   `web/src/capabilities/ai-resources/SkillsPlugin.ts`)
2. **MCP Management** (`crates/nession-agent/src/mcp_config/`,
   `crates/nession-protocol/src/contracts/mcp_config/v1.rs`,
   `web/src/capabilities/ai-resources/McpConfigPlugin.ts`)

Do not unify these domains behind a generic resource manager, trait, storage
schema, binding file, error type, or wire unit.

## Shared low-level utilities only

`crates/nession-agent/src/ai_context/` provides only:

- `AuthorizedSessionContext` — resolves exact `@nession_instance_id`
  incarnation, rejects sandboxed Sessions, reads `HOME`, `USER`,
  `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, and `AGY_CONFIG_DIR` strictly from tmux
  `inherited_environment` (never daemon `HOME`), computes
  `context_key = sha256(agent_id || "\0" || os_user || "\0" || canonical_home)`,
  and deliberately omits `cwd` so no adapter can scan Project directories.
- `fs_util` — resource name and relative-path traversal validation,
  root-containment checks, symlink-cycle detection, durable atomic file writes,
  atomic directory replacement with rollback, advisory `flock` with explicit
  `LOCK_UN` on drop, deterministic directory digests, and the generic
  incarnation-scoped `ScopedPreviewTokenStore<T, R>`.

## Verified native adapters

### Skills (`SkillAdapterRegistry`)

| Adapter | Root path | Write | Share modes | Notes |
| --- | --- | --- | --- | --- |
| `global` | `<HOME>/.agents/skills/` | Yes | `symlink`, `copy` | Agent Skills user-level convention |
| `claude` | `<CLAUDE_CONFIG_DIR or HOME/.claude>/skills/` | Yes | `symlink`, `copy` | User-level only |
| `codex` | `<HOME>/.agents/skills/` | No | `native` | Natively discovers Global; share private Skills to Global first |
| `agy` | `<HOME>/.gemini/config/skills/` | Yes | `copy`, `symlink` | `auto` defaults to whole-directory `copy` |

- Native Git commit-pinned install/update runs `git` directly (zero Node/npm
  prerequisite) with `core.hooksPath=/dev/null`, `protocol.ext.allow=never`,
  `core.symlinks=false`, `GIT_TERMINAL_PROMPT=0`, 40-char SHA requirement,
  `https://`/`file://` allowlist, bounded file count/bytes, and atomic swap.
- Identity grouping derives strictly from same canonical physical directory,
  observed symlink resolution, or explicit binding (`ai-skills-bindings.json`).
  Identical names or content hashes never merge entries.
- Removing a symlink removes the link only; removing an original with known
  dependent bindings or incoming symlinks is blocked (no cascade).
- Copy resync verifies `current_target_revision == binding.last_target_revision`
  and refuses to overwrite independent local edits.

### MCP Configuration (`McpAdapterRegistry`)

| Adapter | Config path | Format | Transports | Notes |
| --- | --- | --- | --- | --- |
| `global` | `<HOME>/.config/nession/ai-mcp-definitions.json` | JSON | `stdio`, `http`, `sse` | Optional Nession-local source; not auto-visible to clients |
| `claude` | `<CLAUDE_CONFIG_DIR or HOME>/.claude.json` top-level `mcpServers` | JSON | `stdio`, `http`, `sse` | Ignores `projects[...]`; preserves unrelated keys and unknown fields |
| `codex` | `<CODEX_HOME or HOME/.codex>/config.toml` `[mcp_servers.<name>]` | TOML | `stdio`, `http` | `toml_edit` preserves comments, unrelated tables, unknown keys |
| `agy` | `<HOME>/.gemini/config/mcp_config.json` `mcpServers` | JSON | `stdio`, `http` | Reads legacy `serverUrl`; rejects `sse` |

- Literal `env` and `headers` values are masked in list/get/preview and
  excluded from cross-adapter share applies unless explicitly provided.
  `${VAR}` references are preserved as non-secret references.
- Management is strictly configuration facts only: never executes stdio
  commands, connects to URLs, probes reachability, or lists/invokes MCP tools.

## Non-goals & boundaries

- Project/local MCP discovery and precedence remain client-extension owned
  (`#3600`).
- Inbound Nession-as-MCP remains owned by `nession-mcp` (`#565`).
- Runtime/Workspace Coding Agent flows remain separate (`#2221`, `#5711`).
- No Agent picker, no Project picker, no Server-side catalog or persistence,
  and no cross-Agent auto-distribution.
