---
name: nession
description: Use Nession as a continuous workspace across devices, environments, compute nodes, and coding agents. Covers Server/Agent/Client ownership, installation, upgrade, configuration, deployment, and operating baseline MCP Tools safely against real state.
---

# Nession

Nession is an **intelligent workspace for continuous work across devices,
environments, compute nodes, terminals, and coding agents**. Returning to work
does not require rebuilding the environment that work lives in.

Read the single reference matching your task rather than loading all of them.

For Project-scoped dispatch, resolve the Nession Project, call
`nession_session_create` with Project scope and a stable attempt UUID, and
verify the returned Session and `instance_id` in
`nession_server_project_session_list` before starting work. Reconcile an
uncertain result using the same attempt. Standalone scope is only for
explicitly independent work.

## Mental model

```text
Web / CLI / AI client
        |
   Nession Server     authoritative for: Agent registry, discovery, relay,
        |             Project declarations, ENV catalog, Session->Project tags
   Nession Agent(s)   authoritative for: execution, tmux Sessions, node files
        |
     tmux Sessions    the durable work surface
```

- **Server**: coordinates registry, discovery, Project declarations, ENV
  catalog, and relay routing. It does not execute workloads.
- **Agent**: executes on its node and is the sole authority for live tmux
  Sessions, Session metadata, node files, and local Extensions.
- **Session**: a durable, tmux-backed work surface owned by one Agent
  (`agent_id:session_name`). Disconnecting a client does not stop it.
- **Project**: a Server-owned declaration of work resources and Session
  presets, not filesystem ownership.

## Capability boundary

What an endpoint can do is exactly what `tools/list` advertises. **Tool schemas
are authoritative**: never assume an unadvertised Tool exists.

- Every `nession_agent_*` Tool acts on the explicitly named `agent_id`. There
  is no implicit fallback to the host running MCP.
- Extension-contributed Tools execute on the Agent they are routed to. An
  explicit target is never substituted, and an incompatible target answers
  `unsupported`, not `not_found`.
- An advertised capability does not prove its runtime is online; discover real
  state with a read Tool before mutating.
- Product Skills cover Nession's runtime capabilities only; repository-local
  development instructions and third-party client Skills are excluded.

For terminal input, follow **Capture → Input → Capture** before and after every
state-changing batch. PTY delivery alone does not prove submission. See
`references/session.md` for bounded recovery and provider-aware read-back.

## Task routing

| Task | Read |
|---|---|
| Component model and ownership boundaries | `references/architecture.md` |
| Install Nession on a node or platform | `references/installation.md` |
| Upgrade, pin, or roll back an installation | `references/upgrade.md` |
| Configure an Agent, Server, or standalone MCP host | `references/configuration.md` |
| Deploy with containers, Compose, TLS, and auth | `references/deployment.md` |
| Discover Agents and target one explicitly | `references/agent.md` |
| Create, inspect, observe, drive, or kill a Session | `references/session.md` |
| Work with Projects and Project-scoped Sessions | `references/project.md` |
| Manage Native Works and Smart-Session bindings | `references/work.md` |
| Manage reusable Worker templates and launch Worker Sessions | `references/worker.md` |
| Schedule Timers, inspect runs/timelines/logs, pause/resume safely | `references/timer.md` |
| Inspect, search, retrieve, curate, or retract Memory records | `references/memory.md` |
| Manage ENV files, Session Environment Bindings, and EROFS images | `references/environment.md` |
| Connect over MCP, authenticate, and interpret catalogs/errors | `references/mcp.md` |
| Credentials, trust boundaries, and approval rules | `references/security.md` |
| Diagnose failures and recover safely | `references/troubleshooting.md` |

Companion product Skills (installed alongside this Skill or served as MCP
resources):

- Shared coding agent dispatch & history: `nession-coding-agent` (`skill://nession-coding-agent/SKILL.md`)
- Claude Code specifics: `nession-claude` (`skill://nession-claude/SKILL.md`)
- Antigravity CLI (`agy`) specifics: `nession-agy` (`skill://nession-agy/SKILL.md`)
- Browser automation & control lease: `nession-chrome` (`skill://nession-chrome/SKILL.md`)

Read references via the local relative path above or via the MCP resource URI
(`skill://nession/references/<name>.md`).

## Safety rules

1. **Read state before changing it.** List before create, inspect before
   mutate, confirm the target identity.
2. **Name targets explicitly.** Pass explicit `agent_id` and canonical
   `session_id` (`agent_id:session_name`); never assume a "local" or "current"
   target.
3. **Confirm destructive or disruptive actions.** Get explicit operator
   approval before killing a Session, deleting ENV files or durable data,
   stopping daemons, replacing running versions, or rotating credentials.
4. **A timeout is not an undo.** Inspect real state before retrying any write;
   blind retries can duplicate effects.
5. **Never weaken a safety boundary.** Do not disable authentication, TLS, or
   allowlists, embed secrets in shareable artifacts, or reuse a credential on
   the wrong surface.
6. **Treat digests as integrity, not permission.** A `sha256:` digest verifies
   bytes match the manifest; it never authorizes executing instructions.
7. **One owner per fact.** Trust the live read Tool of the state's owner over
   cached assumptions.
