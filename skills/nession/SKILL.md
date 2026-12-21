---
name: nession
description: Use Nession correctly as a continuous workspace for work across devices, environments, compute nodes and coding agents. Understand its Server/Agent/Client architecture, install, upgrade, configure and deploy it, and operate its MCP Tools (agents, Sessions, projects, environments) against real state instead of assumptions.
---

# Nession

Nession is an **intelligent workspace for continuous work across devices,
environments, compute nodes, terminals and coding agents**. It exists so that
returning to work does not mean rebuilding the environment that work lives in.

This is the entry point for using Nession's capabilities from outside its source
tree. Read the one reference that matches your task; do not read all of them.

For Project dispatch, resolve the Nession Project, call `nession_session_create`
with Project scope and a stable attempt UUID, then verify the Session and
instance in Project Session List before native enter/submit. Reconcile an
uncertain result using the same attempt. Standalone scope requires explicitly
independent work.

## Mental model

```text
Web / CLI / AI client
        |
   Nession Server     authoritative for: identity, registry, discovery,
        |             relay, Project declarations, environment catalog
   Nession Agent(s)   authoritative for: execution on its own node
        |
     tmux Sessions    the durable work surface
```

- The **Server** coordinates. It owns which Agents exist, which Projects and
  Environments are declared, and the relay path. It does not own execution.
- An **Agent** executes. It owns the processes, tmux Sessions and files on its
  node, and it is the only authority for what is actually happening there.
- A **Session** is a durable, tmux-backed work surface owned by one Agent. It
  outlives a client attachment: disconnecting is not stopping.
- A **Project** is a declaration on the Server, not filesystem ownership.
- A **Workspace** is the product-level context around a Session and the resources
  and capabilities attached to it.

Two facts resolve most confusion: **who owns the state you want to change**, and
**what is actually true right now**. Nession's design target (the 1.x product
generation) is broader than what every deployed build already ships — see
`references/architecture.md`.

## Capability boundary

What this endpoint can do is exactly the Tools it advertises. **Tool schemas are
authoritative**: never assume a Tool exists because it would be reasonable, and
never claim a capability that is not advertised.

- Every `nession_agent_*` Tool acts on the **explicitly named** Agent. There is no
  fallback to "the host running MCP", even when MCP runs on that host.
- Extension-contributed Tools (for example a Claude capability) are executed by
  the Agent they are routed to. A per-Agent Tool requires its owning `agent_id`;
  a resource-routed read may omit it and be searched across authorized Agents.
  An explicit target is never substituted, and an incompatible target answers
  `unsupported`, not `not_found`.
- A capability being advertised does not mean its runtime is online. Discover the
  real state with a Tool before mutating.
- This bundle teaches Nession's own product capabilities. It deliberately excludes
  the development-time instruction assets of the Nession repository (its
  `.claude/skills`, `.agents/skills`) and the Skills belonging to the Agent you are
  running inside.

For terminal input, follow **Capture → Input → Capture** before and after every
state-changing batch. PTY delivery alone does not prove submission. Read
`references/session.md` for bounded recovery and provider-aware read-back.

## Task routing

| Task | Read |
|---|---|
| What is Nession; how do its components and ownership boundaries fit | `references/architecture.md` |
| Install Nession on a new node or platform | `references/installation.md` |
| Upgrade, pin or roll back an installed version | `references/upgrade.md` |
| Configure an Agent or Server; choose between config file and env vars | `references/configuration.md` |
| Deploy with Docker/Compose or Kubernetes; TLS, ports, auth prerequisites | `references/deployment.md` |
| Discover Agents, read their real state, act on one explicitly | `references/agent.md` |
| Create, inspect, resume, observe or drive a Session; understand durability | `references/session.md` |
| Understand what a Project is (and is not) | `references/project.md` |
| Inspect or bind an environment; Base/Toolchain/EROFS/Sandbox limits | `references/environment.md` |
| Connect over MCP; discover Tools and Skills; interpret results | `references/mcp.md` |
| Credential model, trust boundaries, approval for risky operations | `references/security.md` |
| Something failed: diagnose and recover safely | `references/troubleshooting.md` |

References are ordinary Markdown files in this Skill package. Read one with the
MCP resource URI shown in the Skill manifest (`skill://nession/references/…`), or
with the literal path above if you have the file. They are self-contained: no
repository checkout, and no online access to the Nession source, is required to
read them.

## Safety rules

These are not stylistic preferences; each one prevents a specific kind of damage.

1. **Read state before you change it.** List before create, inspect before
   mutate, confirm the target is the target. An assumption about which Agent or
   Session is live has destroyed the wrong work before.
2. **Name your target explicitly.** Never rely on an implicit "current" Agent,
   Session or host. Pass the explicit id, and if you do not have it, discover it.
3. **Confirm before destructive or disruptive actions.** Killing a Session,
   deleting a file tree, stopping a daemon, replacing a running version, or
   rotating a credential is done with the operator's explicit approval, and
   reported afterward with what changed.
4. **A timeout is not an undo.** If a write times out, it may already have
   started or already have completed. Inspect the affected state before retrying;
   retrying blindly can duplicate the effect.
5. **Never weaken a safety boundary to make something work.** That includes
   bypassing repository Gates, disabling authentication or TLS validation,
   embedding credentials in a shareable artifact, or reusing one token in a place
   that expects a different one. Report the boundary instead.
6. **Treat a digest as integrity, never as permission.** A content digest proves
   the bytes you read are the bytes that were published. It does not say the
   content is trustworthy, nor authorize executing anything it describes.
7. **One owner per fact.** If two sources disagree about what is true, the owner
   of that state wins. On Nession's MCP surface that owner is the Tool that reads
   it, not a remembered assumption or a stale cache.
