---
name: nession-claude
description: Per-Session Claude Code configuration observed and written by Nession — config paths, environment variables, Workspace Trust, integration hooks, and NESSION_MCP_TOKEN binding.
---

# Configuring Claude inside Nession

Nession observes Claude Code's configuration per Session rather than per Agent
daemon. `HOME`, `CLAUDE_CONFIG_DIR`, `PATH`, and `cwd` are read from the
Session's own tmux environment; unobservable values report `unavailable` rather
than falling back to the Agent daemon's defaults.

## Files and environment variables Nession observes

| Path / Variable | Role |
|---|---|
| `<home>/.claude.json` or `<CLAUDE_CONFIG_DIR>/.claude.json` | Claude global state (`projects[<cwd>]`, user `mcpServers`, trust records) |
| `<cwd>/.mcp.json` | Project-scoped MCP server definitions |
| Platform `managed-mcp.json` | Exclusively controlled managed MCP entries |
| `HOME`, `CLAUDE_CONFIG_DIR`, `PATH` | Locate Claude executable and state file for the Session |
| `CLAUDE_CODE_PROJECT_DIR_NAME` | Honored alongside a custom `CLAUDE_CONFIG_DIR` |
| `CLAUDE_COWORK_MEMORY_PATH_OVERRIDE`, `CLAUDE_CODE_REMOTE_MEMORY_DIR` | Memory/projects directory overrides |
| `NESSION_MCP_TOKEN` | Inbound credential referenced by a Claude-to-Nession MCP entry |

Note on transcript discovery: authorized conversation discovery uses the
Agent-resolved projects root (`<home>/.claude/projects`). If a Session sets a
custom `HOME` or `CLAUDE_CONFIG_DIR`, verify that listed conversations match
where Claude writes. Unverifiable overrides (such as `autoMemoryDirectory` in
settings) are reported as unsupported rather than assumed.

## What Nession writes (narrowly scoped)

1. **Workspace Trust for the Session's live project root**: before `enter`,
   Nession records `projects[<project root>].hasTrustDialogAccepted = true`
   atomically under an advisory lock. It refuses Claude's home or its ancestors
   and never adds tool permissions, `allowedTools`, or preapproved MCP servers.
2. **Nession integration plugin (`nession-agent@nession-integration`)**:
   installed at user scope with `SessionStart` and `SessionEnd` hooks that copy
   hook JSON only when the Agent-injected `NESSION_RUNTIME_SESSION_ID` and
   `NESSION_RUNTIME_BINDING_FILE` (or legacy `NESSON_*` in older Sessions) are
   present. Claude run outside a Nession Session is unaffected.

## Connecting Claude to Nession MCP

Claude client MCP registration uses Claude's own CLI (`claude mcp add-json` /
`claude mcp remove`) with `Authorization: Bearer ${NESSION_MCP_TOKEN}`.
Prerequisites are fail-closed: reachable endpoint, MCP enabled,
`NESSION_MCP_TOKEN` provisioned into the Session via Session Environment
Binding (never embedded in `.mcp.json`, logs, or CLI arguments), and explicit
confirmation for project-scope writes.

## Installed but unconfigured states

- No Claude process in the Session -> `process: "not_running"`,
  `observation: "verified"`.
- Missing `claude` in Session `PATH` -> `observation: "absent"`.
- Unsupported CLI probe -> `observation: "unsupported"`.
- Unreadable probe output -> `observation: "cannot_observe"`.
- None of these is ever reported as `idle`.
- Unverifiable Workspace Trust (for example in a Sandbox) -> `enter` returns
  `status: "refused"` rather than dropping Claude into an unseen prompt.
