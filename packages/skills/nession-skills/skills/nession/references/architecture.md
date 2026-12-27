---
name: nession
description: Nession's component model and ownership boundaries across Server, Agent, MCP hosting modes, and Extensions.
---

# Architecture

## Semantic ownership

Every piece of state in Nession has one canonical owner. Always read from the
owner rather than reconstructing state from a cache or neighboring component.

- **Server**: authoritative for the Agent registry (identities, addresses,
  liveness), Project declarations, ENV file catalog, Session Environment
  Bindings, image metadata, and Session-to-Project associations. It relays
  requests to Agents and does not execute workloads.
- **Agent**: authoritative for its node's live tmux Sessions, Session
  work-context metadata, node files, mounts, and local Extension capabilities.
- **MCP access layer**: owns the MCP protocol, Tool/Skill catalog, argument
  validation, authentication, concurrency bounds, deadlines, and error shapes.
  It owns no business state and never substitutes a different owner.

```text
Web / CLI / AI client  ── WebSocket or MCP (Streamable HTTP /mcp)
        |
   Nession Server      Agent registry, Projects, ENV catalog, relay routing
        |
   Nession Agent(s)    live tmux Sessions, metadata, mounts, Extensions
        |
     tmux Sessions     durable terminal-backed work surfaces
```

There is no Server-local tmux fallback and no second management plane behind
MCP.

## Hosting modes

The same MCP contract is served identically across all three hosting modes:

| Host | Cluster reads (`nession_server_*`) | Agent operations (`nession_agent_*` and Extensions) |
|---|---|---|
| Standalone `nession-mcp` | Configured Server | Server-routed by default, or one explicitly configured Agent in direct mode (never an implicit switch) |
| `nession-server` embedded | Server registry and stores | Brokered to the explicitly named online Agent |
| `nession-agent` embedded | Server this Agent reports to, else `unavailable` | This Agent only; naming another `agent_id` is refused |

Tool schemas, argument validation, result envelopes, and error kinds are
identical across hosting modes. When a Server is unreachable, Server-owned
Tools stay listed and return `unavailable` rather than disappearing or falling
back to local state.

## Extensions and product Skills

An Extension running on an Agent can contribute typed MCP Tools and at most one
product Skill per capability owner:

- Contributed Tools compose into the same immutable catalog generation as
  baseline Tools.
- Each public Tool name has one canonical contract. A target Agent either
  serves that contract or refuses the call with `unsupported`; calls never fall
  back to another Agent.
- Product Skills are embedded immutable Markdown packages verified by content
  digest and served over MCP resources (`skill://<root>/...`) and packaged
  product plugins.

## Operating against advertised capabilities

1. Identify the owner (Server vs specific Agent).
2. Read the owner's live state with a read Tool before mutating.
3. Address every target explicitly (`agent_id`, `agent_id:session_name`).
4. Treat `tools/list` schemas as authoritative: an unadvertised capability is
   unavailable on that endpoint.
