---
name: nession
description: What a Nession Agent is, how to discover its explicit id with nession_server_list_agents, why every Agent Tool must name its own agent_id and never falls back to the MCP host, what online/offline/degraded actually mean in the registry, and how to operate correctly when several Agents are registered.
---

# Agent

An Agent is Nession's node-side execution endpoint: "An Agent is infrastructure
context: a node-side connection, capability, and execution endpoint"
(`docs/design/product-model.md:85-87`). It owns the tmux Sessions on its machine,
their live state, its local files, and any Extension capability running there
(for example a Claude Code integration).

An Agent is deliberately **not** the navigation parent of the user's work, and it
is not a synonym for the machine it runs on: one host can register more than one
Agent, and each has its own `agent_id`.

## What an Agent owns, and what it does not

| Fact | Owner |
|---|---|
| Which Agents exist, their reported hostname/addresses, liveness, session counts | the Server's registry |
| Real tmux Sessions on a node and their current state | that Agent |
| A Session's durable work context (title, description, tags, revision) | that Agent |
| Project declarations, ENV catalog, Session→Project association, Session Environment Binding | the Server |
| An Extension's contributed Tools | the Agent the Extension is registered on |

Renaming or deleting an Agent is **not** an MCP capability: those Tools were
removed and have no replacement (`docs/architecture/mcp.md:107-108`).

## Discover the ids: `nession_server_list_agents`

This Tool takes **no arguments** — an empty argument object. Supplying any key is
refused as `invalid_argument`
(`crates/nession-mcp/src/tools/nession_server_list_agents.rs:18-20,80-91`).
Its reply is `{ "agents": [ … ] }`
(`crates/nession-protocol/src/contracts/agent/v1.rs:457-460`), one entry per
Agent the Server knows, with these fields
(`crates/nession-protocol/src/contracts/agent/v1.rs:406-452`):

| Field | Meaning |
|---|---|
| `agent_id` | the stable registry identity — use this value verbatim |
| `hostname`, `ip_address`, `port` | what the Agent reported at registration; `port` is its P2P WebSocket port |
| `display_name` | optional human name (absent when unset) |
| `status` | `online`, `offline` or `degraded` |
| `session_count` | Sessions the **Server's registry** associates with this Agent |
| `active_sessions` | Sessions the registry reports as currently attached |
| `last_heartbeat`, `registered_at` | RFC 3339 timestamps |
| `addresses` | the Server's probe results for the Agent's advertised addresses |
| `protocols` | what the Agent reported it can serve, or `null` |
| `metadata` | runtime/build information the Agent reported |

Two things this call is **not**:

- It is not a live query of any Agent. It is "the Server's view (registration,
  heartbeat, advertised addresses)"
  (`crates/nession-mcp/src/tools/nession_server_list_agents.rs:28-31`).
- Its `session_count` / `active_sessions` are registry-reported numbers, not the
  Agent's truth. To see what is actually running, call
  `nession_agent_list_sessions` with that `agent_id`.

## The explicit `agent_id` rule

Every `nession_agent_*` Tool requires a **non-empty** `agent_id`, and no Agent
Tool ever falls back to the host that happens to run MCP:

- `agent_id` is in each Agent Tool's `required` list, and a missing, empty or
  whitespace-only value is refused as `invalid_argument` before any backend call
  (`crates/nession-mcp/src/tool.rs:157-167`;
  `crates/nession-mcp/src/tools/nession_agent_list_sessions.rs:232,284,300-311`).
- On a **Server-embedded** endpoint, a target that is not in the registry is
  `not_found` ("Agent '<id>' is not in the registry"), and one that is present
  but not online is `unavailable` ("Agent '<id>' is offline")
  (`crates/nession-server/src/server/mcp.rs:346-357`).
- On an **Agent-embedded** endpoint, naming a *different* Agent is
  `invalid_argument`: "this MCP host is Agent '<id>', not '<other>'; agent tools
  require the id of the node they act on"
  (`crates/nession-agent/src/server/mcp.rs:145-155`).
- In an explicitly configured **direct-Agent standalone** host, the same guard
  applies against the one configured Agent
  (`crates/nession-mcp/src/remote.rs:522`).

Extension-contributed Tools follow the same rule by construction: a contributed
Tool must declare a required top-level `agent_id` string argument or it cannot
enter the catalog at all (`crates/nession-mcp/src/catalog.rs:82-91,138-152`), and
a routed call with an empty `agent_id` is refused
(`crates/nession-mcp/src/provider.rs:168-188`).

Practical consequence: **never** assume "the Agent" means the machine you are on,
and never send an empty or placeholder id to mean "local". Discover the id, then
use it.

## Status semantics as implemented

The contract declares three statuses
(`crates/nession-protocol/src/contracts/agent/v1.rs:347-353`) and the Server's
projection emits their lowercase spellings
(`crates/nession-server/src/server/agent_view.rs:43-49`):

- **`online`** — the Agent registered and its heartbeat is current
  (`crates/nession-server/src/server/handler/server_agent_register_v1.rs:186`).
- **`offline`** — the Server's sweep moved it there because it missed its
  heartbeat window (`…/crates/nession-server/src/registry/agent.rs:461-487`).
  Its Sessions may still exist on the node; offline is a **reachability** fact,
  not evidence that the work disappeared.
- **`degraded`** — a declared status the projection can render, but nothing in
  this build assigns it: an Agent's heartbeat reports `online`
  (`crates/nession-agent/src/sync/heartbeat.rs:131-141`). Treat any value other
  than `online` as "do not attempt a mutation here yet", and re-read rather than
  guessing a cause.

Online/offline is an observation, not a write precondition for the Server's own
declared state: Project reads work while every Agent is offline
(`crates/nession-mcp/src/tools/nession_server_project_list.rs:3-7`).

## Several Agents at once

A single MCP endpoint can reach every registered Agent, and one call touches
exactly one of them:

- There is no fleet-wide Tool. To act across Agents, iterate: list Agents, then
  call per `agent_id`.
- `nession_agent_list_sessions` lists one Agent's Sessions only
  (`…/nession_agent_list_sessions.rs:41-44`).
- A contributed Tool is advertised by the catalog but executed by the Agent the
  caller names. An offline owning Agent keeps its Tools listed and answers
  `unavailable` (`agent_offline`); an unknown Agent is `unavailable`
  (`agent_unknown`); a Tool the target does not advertise is `unsupported`
  (`tool_not_advertised`); a different semantic contract is `unsupported`
  (`tool_contract_incompatible`); a manifest the host cannot validate is
  `unsupported` (`manifest_unvalidated`). There is **never** a cross-Agent
  fallback (`docs/architecture/mcp.md:522-572,607-618`;
  `crates/nession-server/src/server/extension_tools.rs:974-1140`).
- The same Agent id is a stable handle across hosts: the same Agent answers
  whether you reached it through the Server-embedded endpoint, the Server's
  routed standalone host, or its own embedded endpoint
  (`crates/nession-mcp/src/lib.rs:55-65`).

## Recommended sequence

1. `nession_server_list_agents` with `{}` → pick the `agent_id` you need.
2. Confirm reachability: you want `status: "online"`.
3. `nession_agent_list_sessions` with that `agent_id` → read the real Sessions,
   their `instance_id`, `working_dir`, `foreground_command`.
4. Only then create, update metadata, or kill — always naming the same
   `agent_id`, and using an `instance_id` you actually read
   (see `references/session.md`).

## Provenance and version scope

Read in this tree: `crates/nession-mcp/src/tools/nession_server_list_agents.rs`,
`nession_agent_list_sessions.rs`, `crates/nession-mcp/src/tool.rs`, `lib.rs`,
`catalog.rs`, `provider.rs`, `crates/nession-protocol/src/contracts/agent/v1.rs`,
`crates/nession-server/src/server/mcp.rs`, `server/agent_view.rs`,
`server/extension_tools.rs`, `server/handler/server_agent_register_v1.rs`,
`crates/nession-server/src/registry/agent.rs`,
`crates/nession-agent/src/server/mcp.rs`, `crates/nession-agent/src/sync/heartbeat.rs`,
`crates/nession-mcp/src/remote.rs`, `docs/architecture/mcp.md`,
`docs/design/product-model.md`.

Verified against workspace version `1.2.0` (`Cargo.toml:23`), newest observed
release tag `v1.2.0`. The seventeen baseline Tools are
`crates/nession-mcp/src/tools/mod.rs:71-89`; additional Tools you see are
Extension contributions owned by one Agent. The `degraded` status is declared in
the contract but has no producer in this build — that statement is version-scoped
and worth re-checking against a newer release.
