---
name: nession
description: Nession's component model for an MCP caller — what the Server owns, what each Agent owns, where Sessions, Projects and environments live, how the shared MCP layer serves three hosting modes with one contract, and which parts of the product model are shipped in 1.2.0 versus the 1.x design target.
---

# Architecture

Nession is "an intelligent workspace for working continuously across devices,
environments, and compute nodes" (`VISION.md:3`). The point of the architecture
is that work keeps its home when you, your device or your tool change.

## The one rule that explains everything else

Every piece of state has exactly one **semantic owner**. Read that owner; do not
reconstruct the fact from a guess, a cache, or a neighbouring component's view.
On this MCP surface that means:

- **The Server coordinates.** It is authoritative for the Agent registry
  (which Agents exist, their reported identity, addresses and liveness), for
  Project declarations, for the environment (ENV) file catalog, and for the
  Session→Project association. It does not execute anything.
- **An Agent executes.** It is authoritative for its own node: the tmux Sessions
  that actually exist there, their live state, their files, their work context
  metadata, and anything an Extension running on that Agent contributes.
- **`nession-mcp` is an access layer, not a fourth component.** It owns the MCP
  protocol, the Tool catalog and schemas, argument validation, the result and
  error shape, authentication, concurrency and deadlines. It owns no business
  state and it never decides who the owner is (`docs/architecture/mcp.md:9-12`).

Ownership is a property of the **state**, not of the endpoint you happen to be
talking to. A Tool's owner is the same whether the endpoint runs inside the
Server, inside an Agent, or in its own process.

## Component map

```text
Web / CLI / AI client  ── Protocol units (ws)  or  MCP (Streamable HTTP /mcp)
        │
   Nession Server      authoritative: Agent registry, Project declarations,
        │              ENV file catalog, Session→Project association, relay/routing
   Nession Agent(s)    authoritative: tmux Sessions and their live state on its
        │              node, Session work-context metadata, node files,
        │              contributed Extension capabilities
   tmux Sessions       the durable, terminal-backed work surface
```

- The Server routes a request to a named Agent; it does not answer for the
  Agent's runtime state from its own copy (`docs/architecture/mcp.md:444-447`).
- There is no Server-local tmux fallback and no second management plane behind
  the MCP surface.

## The two seams behind every Tool

Each Tool uses exactly one of two semantic seams, chosen by its owner
(`crates/nession-mcp/src/backend.rs:1-21`):

| Seam | Answers | Used by |
|---|---|---|
| Cluster (Server-owned view) | registry discovery, Project reads, ENV catalog and mutation, Session→Project association, Session Environment Binding | the 12 `nession_server_*` Tools |
| Node (one explicitly named Agent) | that Agent's real tmux Session state and its Session metadata | the 5 `nession_agent_*` Tools |

A backend never chooses a Tool name, schema, validation or result shape; those
live with the Tool module, and a backend never sees your inbound MCP token
(`crates/nession-mcp/src/backend.rs:20-21`).

## Three hosting modes, one contract

The same endpoint can be served by three hosts
(`crates/nession-mcp/src/lib.rs:55-65`):

| Host | How it binds the seams |
|---|---|
| Standalone `nession-mcp` | remote clients: the configured Server for cluster reads, and either Server-routed Agent calls (default) or an explicitly configured single Agent |
| `nession-server` embedded | the Server's own registry and Project store; Agent calls brokered to the named Agent |
| `nession-agent` embedded | this Agent's local Session services; cluster reads reuse the Server this Agent reports to, or fail as unavailable when it has none |

What is **identical** across them: the advertised Tool set and schemas, argument
validation, the success and error shapes, and the semantics of each operation
(`crates/nession-mcp/src/error.rs:1-7`). What differs is only the transport
route and which node answers. So a script written against one host works against
another, and an error kind means the same thing everywhere.

Two consequences worth internalising:

1. An Agent-embedded endpoint still refuses to act on a *different* `agent_id`;
   it does not quietly answer for itself
   (`crates/nession-agent/src/server/mcp.rs:145-155`).
2. When a host has no reachable Server, the Server-owned Tools stay listed and
   return a truthful `unavailable` error rather than disappearing or being
   answered from local state
   (`docs/architecture/mcp.md:603-605`).

## Extensions and capability surfaces

An Extension registered on an Agent can contribute MCP Tools
(`crates/nession-mcp/src/provider.rs:1-34`). Contributions are composed into one
immutable catalog generation with the baseline Tools, and only an explicit host
reconfiguration — including a change to the advertised canonical name set —
changes that generation; an Agent reconnecting, going idle, or merely becoming
compatible/incompatible with a Tool is not a catalog event
(`crates/nession-mcp/src/catalog.rs:1-21`). A contributed Tool is required to
carry a **mandatory top-level `agent_id` string argument** — otherwise it cannot
enter the catalog at all (`crates/nession-mcp/src/catalog.rs:82-91,138-152`).
Each public Tool name has one source-pinned canonical contract; a target either
serves that contract or the call is refused with an explicit `unsupported`
target answer, never by publishing a different schema or falling back to another
Agent (`crates/nession-mcp/src/canonical.rs`; `docs/architecture/mcp.md:491-572`).
An Extension's capability set is published to the Server as a typed Tool manifest
that declares its owner and version
(`crates/nession-protocol/src/contracts/mcp/v1.rs:69-105`;
`docs/architecture/mcp.md:371-382`).

Extensions are also the unit that publishes **product Skills**: at most one
Skill per capability owner, never one per Tool, Agent, Session or project. The
owner keeps the immutable package; the Server and each standalone host obtain,
re-verify and cache those exact bytes over the internal capability-distribution
lanes, so a host needs no capability-specific build and no source checkout. See
`references/mcp.md`.

## Shipped in 1.2.0 versus the 1.x target

`PRODUCT.md:11-15` defines two product generations and states plainly that the
1.x line is "**In development**; target, not a released product claim", and that
"the repository can continue shipping 0.x releases while designing and building
1.x". Workspace version here is `1.2.0` (`Cargo.toml:23`), newest tag `v1.2.0`.

**Shipped today** (this endpoint can be relied on for all of it):

- Server + Agent + tmux-backed Session model, and the seventeen baseline Tools
  (`crates/nession-mcp/src/tools/mod.rs:71-89`).
- Projects as persisted Server-owned **declarations** with list/get reads and
  two Project-context Session views
  (`docs/design/product-model.md:178`; `docs/architecture/mcp.md:161-176`).
- Server ENV catalog plus Session Environment Binding as a Server-owned
  capability (`docs/architecture/mcp.md:429-442`).
- Durable, Agent-owned Session work context (title, description, tags, revision)
  (`docs/architecture/mcp.md:231-257`).
- Extension-contributed Tools behind an explicit provider seam
  (`docs/architecture/mcp.md:358-390`).

**Design target, not a shipped claim:**

- **Workspace** as a first-class persisted product entity. The current product
  model still says Workspace identity and Workspace "Locations" "may still be
  inferred from Session, Agent, and current-directory information rather than
  represented as complete first-class persisted entities"
  (`docs/design/product-model.md:176-178`). There is **no** Workspace Tool and
  no `workspace_id` on any MCP result. Do not model a Workspace you can read.
- The capability lifecycle vocabulary `unavailable → available → relevant →
  active` is a product-UI state model, explicitly "not a requirement for one
  specific detection implementation" (`docs/design/product-model.md:96-103`).
  The MCP surface does not report it.
- Connectivity, Session lifecycle, attachment and capability-reported activity
  are separate dimensions of the product model
  (`docs/design/product-model.md:130-164`); some exist in the Web-facing
  contracts but the MCP Session projection deliberately carries only a subset.
- Richer contextual surfaces around a Session (previews, attach flows, prompts,
  tasks, subscriptions, PTY streaming) are not provided by MCP at all
  (`docs/architecture/mcp.md:644-651`).

## How to work against this

1. Pick the owner first: is the fact the Server's or one Agent's?
2. Discover that owner's real state with a read Tool, then mutate.
3. Name your target explicitly in every call — an Agent id, and a Session
   spelled `agent_id:session_name`.
4. Treat an unadvertised capability as absent, even when the product model
   describes it; the target model is not an interface.

## Provenance and version scope

Read in the Nession repository (`main`, after the `#4768` distribution work and
the `#4825` per-Agent capability work):
`crates/nession-mcp/src/lib.rs`, `backend.rs`, `catalog.rs`, `canonical.rs`,
`provider.rs`, `skills.rs`, `remote.rs`, `standalone.rs`, `error.rs`,
`tools/mod.rs`, `crates/nession-server/src/server/{extension_tools,skill_distribution}.rs`,
`crates/nession-protocol/src/contracts/mcp/v1.rs`,
`crates/nession-agent/src/server/mcp.rs`, `docs/architecture/mcp.md`,
`docs/design/product-model.md`, `PRODUCT.md`, `VISION.md`, `Cargo.toml`.

Version verified against: workspace version `1.2.0` (`Cargo.toml:23`), newest
observed release tag `v1.2.0`. The seventeen-baseline Tool set, the canonical
owner catalog and the Skills surface described here are the ones in this build;
the 1.x product-generation statements are `PRODUCT.md:12` and
`docs/design/product-model.md:170-172` verbatim targets, not released-product
claims.
