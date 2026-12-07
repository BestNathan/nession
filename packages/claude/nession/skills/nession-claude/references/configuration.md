---
name: nession-claude
description: The configuration that actually governs Claude running inside a Nession Session - the files and environment variables Nession observes and writes, the integration plugin and its hooks, the Workspace Trust record, the Session Environment Binding boundary for credentials, and what installed-but-unconfigured looks like.
---

# Configuring Claude inside Nession

There is no Nession-side model of Claude's settings. Nession **observes** the
configuration Claude Code already keeps for the Session's user, and writes two
things and only two. Everything in this file is a fact Nession can verify at
runtime; nothing here is a documented-by-anecdote Claude Code setting.

## Configuration is per Session, never per daemon

`HOME`, `CLAUDE_CONFIG_DIR`, `PATH` and the working directory are read from the
**Session's own tmux environment**, not from the Agent process. A Session running
as a different OS user therefore gets that user's Claude, and an unobservable
fact resolves the view to "unavailable" rather than to someone else's default.
The CLI probe runs in that same cwd with the Session's observed `HOME`,
`CLAUDE_CONFIG_DIR` and `PATH`.

## What Nession reads

| Path | What it holds |
| --- | --- |
| `<home>/.claude.json` | Claude's global state: `projects[<cwd>]`, user `mcpServers`, trust acceptances |
| `<config>/.claude.json` | the same file when the Session sets a config dir — the state file moves with it |
| `<cwd>/.mcp.json` | project-scoped MCP servers |
| the platform `managed-mcp.json` | exclusively-controlled managed entries, when present |

`<config>` is the Session's `CLAUDE_CONFIG_DIR` when set (it must be absolute),
otherwise `<home>/.claude`. Project keys are matched against both the raw and
the canonicalized cwd, NFC-normalized, because the shell reports a logical path
while Claude keys by the canonical one.

Transcript discovery reads a projects root the **Agent process** resolves
(`<home>/.claude/projects`, from the process's own home directory), with a
subagent's transcript under a directory named for its primary. That is
deliberately *not* the Session-observed environment the trust, MCP and CLI-probe
paths above use. Do not assume the two roots coincide when a Session sets its
own `HOME` or `CLAUDE_CONFIG_DIR`: verify that the conversations a list returns
are the ones Claude actually writes, and treat a surprising list as a scope
question rather than a fact about the user. Nession never scans a machine-wide
root for "the newest conversation".

## Environment variables Nession observes

| Variable | Where it matters |
| --- | --- |
| `HOME` | expands `~/`; locates the Claude state file |
| `CLAUDE_CONFIG_DIR` | moves the config directory and the state file with it |
| `CLAUDE_CODE_PROJECT_DIR_NAME` | honoured only alongside a custom config dir |
| `CLAUDE_COWORK_MEMORY_PATH_OVERRIDE` | an absolute Auto Memory directory |
| `CLAUDE_CODE_REMOTE_MEMORY_DIR` | replaces the projects root |
| `PATH` | decides which `claude` executable the probe runs |
| `NESSION_MCP_TOKEN` | the inbound credential a Claude→Nession MCP entry references |

An override Nession cannot verify is **reported as unsupported rather than
assumed**. `autoMemoryDirectory` lives in settings files whose precedence and
workspace trust the host cannot check, so Nession reports it as an unsupported
override instead of silently reading the default directory; an explicit
`autoMemoryEnabled: false` is reported as disabled. Absent observation is never
read as "unset".

## What Nession writes

**1. Workspace Trust for the Session's project root.** Before any `enter`
launch, Nession records the same acceptance a person records by clicking "yes, I
trust this folder": `projects[<project root>].hasTrustDialogAccepted = true` in
Claude's global state file. The root is the repository identity resolved from
the Session's *live* cwd — never a caller-supplied path; a key that is the Claude
home or one of its ancestors is refused. Writes merge into the existing
document, are guarded by an advisory sidecar lock and land through a
same-directory temp file plus rename; a new state file is created private.

This is deliberately narrow: Workspace Trust is **not** tool permission. Nession
never adds permission rules, never preapproves an MCP server, never changes
`allowedTools` or `enabledMcpjsonServers`, and never edits another project's
entry.

**2. The Nession integration plugin.** The Agent writes and registers a Claude
Code plugin named `nession-agent`, from a marketplace named
`nession-integration`, at user scope, under its own state directory. It declares
`SessionStart` and `SessionEnd` hooks whose script is a few lines of `sh`: it
copies Claude's hook JSON into the file the Agent named, and parses nothing.

The script's first guard is what makes a user-scope install harmless:

```sh
# New Sessions carry NESSION_RUNTIME_* variables. Surviving Sessions created
# before the rename retain their original NESSON_* names until they end.
if [ -n "$NESSION_RUNTIME_SESSION_ID" ] && [ -n "$NESSION_RUNTIME_BINDING_FILE" ]; then
  if [ -n "$NESSION_RUNTIME_BINDING_HISTORY" ]; then
    { tee "$NESSION_RUNTIME_BINDING_FILE"; printf '\n'; } >> "$NESSION_RUNTIME_BINDING_HISTORY"
  else
    cat > "$NESSION_RUNTIME_BINDING_FILE"
  fi
  exit 0
fi
[ -n "$NESSON_SESSION_ID" ] || exit 0
```

Claude started in any terminal that is **not** a Nession Session runs the same
plugin and it does nothing at all. Registration is idempotent
(`claude plugin marketplace add` then `claude plugin install
nession-agent@nession-integration --json`) and each CLI call is bounded to 30
seconds so a hanging CLI cannot hang the Agent's start.

The variables the hook reads are injected by the Agent into the Session:
`NESSION_RUNTIME_SESSION_ID`, `NESSION_RUNTIME_BINDING_FILE` and, for Sessions
created since the lifecycle log, `NESSION_RUNTIME_BINDING_HISTORY`. Sessions that
predate the namespace change keep their original `NESSON_*` names for the rest of
their life; new Sessions never receive those keys. Nothing in this capability
writes Claude's model, auth, permission or general settings, and configuration
Nession does not model is preserved on update rather than dropped.

## Connecting Claude to Nession's MCP endpoint

This is a Claude-client integration, not a second Nession MCP server: Nession
registers its endpoint into Claude **through Claude's own CLI**
(`claude mcp add-json`, `claude mcp remove`), version-gated at CLI `>= 2.0.0`,
with no fallback to editing the state file. The written entry is one HTTP server
whose header is `Authorization: Bearer ${NESSION_MCP_TOKEN}`.

The prerequisites are fail-closed: a real reachable endpoint for the chosen
hosting mode, MCP enabled there, `NESSION_MCP_TOKEN` present in the **Session's**
environment, that credential accepted by a bounded handshake, a supported CLI,
explicit confirmation for a project-scope write, and any name collision resolved.
A missing prerequisite produces `blocked` — the operation does not enable MCP,
mint a token or configure an endpoint as a side effect. `${VAR}` references
expand from the Session's observed environment; a missing variable is reported by
name and the literal reference is never sent as a credential.

## Installed but unconfigured

A host with Claude present and nothing else set up is a normal, working state.
Expect these truthful answers rather than a failure:

- the Agent starts normally. A Claude that cannot be registered as a plugin
  host is reported as the capability being unavailable — never as an Agent
  error — and with no hook report the Session simply has no binding, so identity
  stays `null` and reads fall back to the directory-scoped candidate list;
- `nession_claude_status` answers `process: not_running` (verified) when the
  Session holds no Claude process, and it does not run the CLI in that case.
  When a Claude process *is* present but the executable cannot be found in the
  Session's `PATH`, the answer is `observation: absent`; `unsupported` when that
  CLI does not offer the agent-view command; `cannot_observe` when the command
  exists but its answer cannot be read truthfully. **None of these is ever
  presented as `idle`**;
- an untrusted project is normally *not* what stops an `enter`: trust is
  recorded before launch. A `refused` whose detail names Claude Workspace Trust
  means preparation itself could not be verified — an unresolvable directory, a
  state file of an unexpected shape, a Session whose Claude runs in a Sandbox —
  and Nession declines to launch rather than dropping Claude into a dialog
  nobody can see;
- the MCP-configuration view reports `unavailable` rather than a guessed default
  whenever the Session's `HOME` or config dir cannot be observed.

## Credentials

The canonical credential key is `NESSION_MCP_TOKEN` — deliberately not an
internal `NESSION_RUNTIME_*` control name. The ENV Profile binder permits that
credential while protecting every runtime control, and runtime controls are
never a credential channel. Provisioning belongs to the **Session Environment
Binding**: a Session-scoped desired state bound at launch and materialized into
the Session's own tmux environment, whose files the Server owns
(`server.env.*`). The Claude view never enables an endpoint, mints or exports a
token on a user's behalf, reads a secret back, or puts a token in a protocol
message, a project `.mcp.json`, a log or a CLI argument.

## Provenance and version scope

Read and verified in this worktree (`feat-4579-mcp-product-skills`):

- `crates/nession-claude-code/src/session_context.rs` (observed Session
  environment; "an absent observation is not an unset one"), `conversation.rs`
  and `security.rs` (the `<home>/.claude/projects` discovery root, subagent
  layout)
- `crates/nession-claude-code/src/mcp/config.rs` (file table, `<config>`
  resolution, raw+canonical NFC project keys, fail-closed context),
  `mcp/cli.rs` (CLI `>= 2.0.0` gate, Session-scoped invocation), `mcp/connect.rs`
- `crates/nession-claude-code/src/workspace_trust.rs` (trust key, authorization
  boundary, merge/lock/atomic write, "not tool permission"), `plugin.rs` (names,
  hook script and guard, idempotent registration, 30 s CLI bound),
  `binding.rs` (`NESSION_RUNTIME_*` / legacy `NESSON_*`), `memory.rs`
  (`autoMemoryDirectory` unsupported, `autoMemoryEnabled: false` disabled)
- `crates/nession-claude-code/src/control.rs` and `agent_view.rs`
  (`absent`/`unsupported`/`cannot_observe`, never presented as `idle`)
- `crates/nession-agent/src/claude_control.rs` (Session-scoped CLI runner:
  cwd, `HOME`, `CLAUDE_CONFIG_DIR`, `PATH`), `claude_binding.rs` and
  `crates/nession-common/src/paths.rs` (binding file location)
- `docs/architecture/claude-code-mcp.md` — canonical owner of the client
  integration: file table, scope precedence, connect prerequisites, credential
  rule; plus `session-env-binding.md` and `runtime-directories.md`

Scope: the configuration surface as shipped at workspace version `1.1.0` (latest
release tag `v1.1.0`), measured against the Claude Code `2.1.x` behaviour those
owners record. Claude Code settings that Nession neither reads nor writes are
out of scope here: verify them upstream rather than assuming from this file.
