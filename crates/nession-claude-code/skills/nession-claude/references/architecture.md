---
name: nession-claude
description: How the Claude capability is composed into Nession — the nession-claude-code extension, its Tool provider, the owning Agent that executes it, Protocol Kernel units, the Agent-embedded and Server-embedded MCP surfaces, and what actually reaches an MCP client.
---

# Architecture of the Claude capability

This reference says who owns what. It matters because every "can I just…?"
question in this capability is answered by ownership, not by what the Claude CLI
happens to support.

## Layers, in composition order

```text
nession-claude-code (extension crate)
  ├─ ClaudeCodeToolProvider        five MCP Tools + one product Skill declaration
  ├─ ClaudeCodeAgentExtension      Protocol Unit handlers (Session views)
  ├─ ConversationResolver          authorized provider roots, exact-id reads (#4767)
  └─ ClaudeControl / ClaudeConversationReader   seams the Agent implements
                 ↑ composed by
nession-agent  (the owning Agent node)
  ├─ compose_mcp_tool_providers()  builds the provider over its own tmux state
  ├─ AgentClaudeControl            the execution authority
  └─ McpService mount              Agent-embedded /mcp endpoint
                 ↑ registered with
nession-server
  ├─ validates each Agent's tool manifest
  ├─ merges compatible Tools into its own catalog generation
  ├─ brokers one contributed call to the Agent the caller named
  └─ bounds and merges an Agent-less resource search/listing (#4767)
                 ↓ served to
Web / App / CLI / any MCP client
```

| Layer | Owns | Does not own |
|---|---|---|
| `nession-claude-code` | Tool names, descriptions, typed input/output contracts, argument validation, the packaged Skill bundle | session lifecycle, tmux, Claude processes |
| the owning Agent | tmux Sessions, process membership, the CLI probe it runs in a Session's environment, Workspace Trust preparation | the Tool contract shape |
| Protocol Kernel (`nession-protocol`) | versioned unit identities and wire contracts | Claude-specific semantics |
| `nession-mcp` | MCP protocol, catalog composition and validation, authentication, concurrency, deadlines, result shape | knowledge of Claude configuration |
| `nession-server` | Agent discovery, authorization, routing of contributed calls | execution of a Session's work |
| Web / App | the Claude Code Workspace presentation | any second management plane |

## Two shapes, one truth

The capability reaches clients as **Protocol Units** and as **MCP Tools**, and
they are deliberately the same answer rather than two implementations:

| MCP Tool | Underlying owner |
|---|---|
| `nession_claude_list_conversations` | resource listing over authorized provider roots; or `claude-code.conversations` when a Session filter is named |
| `nession_claude_get_conversation` | resource read over authorized provider roots; or `claude-code.messages` when a Session filter is named |

The reader behind those Tools is a seam that calls the same handler the Agent's
protocol routing uses. Messages are parsed by the same canonical reader, and a
Session-filtered list is the same `claude-code.conversations` answer as the Web.
There is no second message or pagination parser on the MCP path.

The raw transcript Units (`claude-code.transcript-records` /
`claude-code.transcript-record`) still power the Web/App raw inspector and
internal sidechain views. After the #4767 owner decision they are **not**
projected as MCP Tools, and no MCP response carries a record chunk, a subagent
transcript or a filesystem path.

`nession_claude_status`, `nession_claude_enter` and `nession_claude_submit` are
not Unit projections. They are live control operations, and their execution
authority is the Agent that owns the Session.

## How observation reaches the answer

The Agent does not maintain a store of Claude state. Each `status` (and each
control precondition check) is an on-demand observation that combines:

- **Session membership** from read-only process discovery — the reported PID is
  accepted only when the named Session's process tree already lists it. Cwd,
  process name and transcript recency are not identity;
- **Claude's own self-report** from the official agent-view command
  (`claude agents --json`), run with the Session's own cwd, `HOME`,
  `CLAUDE_CONFIG_DIR` and `PATH`. Compatibility is *observed*, not gated: a CLI
  that prints the shaped records is interpreted whatever version it reports; a
  CLI without the command is `unsupported`; a failed, timed-out or unparseable
  answer is `cannot_observe`; a missing executable is `absent`. There is no
  version allowlist, and no non-verified answer is ever presented as `idle`;
- **the input box**, read from the Session's pane capture, because the CLI's
  activity report is blind to composer content;
- **reported identity**: the lifecycle report the Nession-owned Claude plugin
  writes from Claude's own `SessionStart`/`SessionEnd` hooks, reconciled against
  a real transcript. A report that resolves to nothing contributes nothing.

A fact the Agent cannot observe resolves to `unknown` with a bounded `detail`,
never to a default and never to the newest conversation.

## What reaches MCP

- **Tools**: the five Claude Tools appear in `tools/list` with both an input and
  an output schema. A per-Agent Tool must declare a required top-level
  `agent_id` string; a resource read may declare it optional and must declare
  its `routing` mode (`resource_search` / `resource_list`). One Tool name has
  one approved canonical contract, selected by the source-pinned owner
  inventory rather than by registration order or Agent version. Each target is
  evaluated per Tool: unchanged contracts stay usable on every Agent, while a
  changed contract is `unsupported` (`tool_contract_incompatible`) only on the
  target that advertises it. A mixed-version fleet therefore keeps working; only
  the changed Tools require upgrading the Agent you address, and there is no
  fleet-wide agreement or minimum-version gate.
- **Skills**: the same provider that contributes the Tools declares **one**
  product Skill, root `nession-claude`, owner `claude-code`, versioned by the
  build that packaged it. Everything the manifest advertises — frontmatter,
  every `skill://nession-claude/<path>` URI, every digest and byte size — is
  derived from the packaged bytes, so an advertised manifest cannot drift from
  what is served. Only registered first-party bundles are served at all.
- **Not pushed**: runtime change is not a catalog change. A Session appearing,
  Claude going busy, or a transient disconnect never re-advertises Tools; only
  an explicit manifest install/removal or host reconfiguration advances the
  catalog revision, which a modern client observes as `_meta` on `tools/list`.
- **Distributed reads**: absent `agent_id`, the host fans out to at most 32
  Agents (online first) with 8 concurrent calls, a 5 s per-Agent timeout and a
  15 s global deadline. Offline/degraded Agents remain candidates so their
  silence is unavailable coverage, not absence. A named Agent is the only
  target; a canonical `agent_id:session_name` routes directly. Duplicate
  answers are `ambiguous`, and an unavailable Agent makes the search incomplete
  rather than `not_found`.
  Listing cursors are opaque, query-bound and pin their Agent scope and
  revisions, so a page cannot silently duplicate or lose an item.
- **Server-mediated reads**: a Server-attached or Server-routed client reaches
  contributed Tools through the Server's routing; the Server never executes a
  Session operation itself. The Server publishes a capability Skill only after it
  has obtained the announced bundle from its owning Agent over the authenticated
  internal lane (`agent.mcp.skill.fetch`) and re-verified the identity, byte
  digest, file count, size and package layout; a standalone host obtains the
  same verified bytes from the Server (`server.mcp.skill.get`). Tool routing is
  independent of that publication: a bundle the Server cannot fetch or verify
  keeps the Tools routed and the Skill unpublished. Ask the endpoint you are
  connected to what it publishes rather than assuming a Skill is present.

## Boundaries this architecture enforces

- The extension never depends back on its host: the Agent *injects* a session
  view, so the provider can be built and tested alone.
- There is no per-Extension MCP server, no second Session management plane and
  no unbounded machine-wide scan. An Agent reads only roots it is authorized to
  use (its effective user config and a named Session's observed config). It
  answers for persisted conversations even when no Session exists; an
  Agent-less *cluster* search is the routing host's bounded job, not a
  machine-wide scan by one Agent.
- A digest is an **integrity** claim: it proves the bytes you read are the bytes
  advertised. It is not source trust and never authorizes executing what the
  content describes.
- The endpoint's inbound credential stays at the endpoint. No Claude Tool mints,
  returns or forwards a credential.

## Provenance and version scope

Repository paths read for this reference (per-Agent compatibility in `#4825`):

- `crates/nession-claude-code/src/tools/mod.rs`, `control.rs`,
  `conversation_reader.rs`, `conversation_resource.rs`, `agent_view.rs`,
  `process.rs`, `resolution.rs`, `binding.rs`, `session_context.rs`,
  `composer.rs`, `workspace_trust.rs`, `skill_assets.rs`, `plugin.rs`,
  `protocol/mod.rs`,
  `protocol/{conversations,messages,transcript_records,transcript_record}/v1.rs`
- `crates/nession-agent/src/runtime.rs`, `mcp_call.rs`, `claude_control.rs`,
  `claude_session_context.rs`, `claude_binding.rs`, `server/mcp.rs`,
  `session/activity/claude.rs`
- `crates/nession-mcp/src/{provider,catalog,canonical,distributed,skills,skill_assets,error,service,tool}.rs`,
  `crates/nession-mcp/src/tools/mod.rs`,
  `crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`,
  `crates/nession-protocol/src/contracts/mcp/v1.rs`
- `crates/nession-server/src/server/{mcp,extension_tools,skill_distribution,websocket}.rs`
- `crates/nession-agent/tests/integration/mcp.rs`
- `docs/architecture/claude-code-mcp.md`, `docs/architecture/mcp.md`

Verified against the workspace at version `1.2.0` (`Cargo.toml`), whose latest
release tag is `v1.2.0`. This describes the capability as it exists in this
tree: the five Claude Tools, two projected read paths, the internal raw Units
used by the Web/App inspector, and one product Skill. Anything not in this list
is not shipped by this capability, whatever later plans say.
