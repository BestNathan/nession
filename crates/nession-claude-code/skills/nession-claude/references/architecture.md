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
  ├─ ClaudeCodeToolProvider        six MCP Tools + one product Skill declaration
  ├─ ClaudeCodeAgentExtension      Protocol Unit handlers (conversation reads)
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
  └─ brokers one contributed call to the Agent the caller named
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

| MCP Tool | Underlying Protocol Unit |
|---|---|
| `nession_claude_list_conversations` | `claude-code.conversations` |
| `nession_claude_get_conversation` | `claude-code.messages` |
| `nession_claude_get_transcript` (page) | `claude-code.transcript-records` |
| `nession_claude_get_transcript` (record) | `claude-code.transcript-record` |

The reader behind those Tools is a seam that calls the same handler the Agent's
protocol routing uses. There is no second discovery, selection, pagination or
raw-record parser on the MCP path — which is why an MCP answer and the Web
conversation view cannot legitimately disagree. The unit's own response type
*is* the Tool's output contract; the MCP layer does not restate it.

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

- **Tools**: the six Claude Tools appear in `tools/list` with both an input and
  an output schema. A contributed Tool must declare a required top-level
  `agent_id` string or the catalog refuses it — that is why every Claude Tool
  names its Agent. One Tool name means one contract across the fleet, so the
  Server refuses a manifest whose descriptor differs from another Agent's.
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
- **Server-mediated reads**: a Server-attached or Server-routed client reaches
  contributed Tools through the Server's routing; the Server never executes a
  Session operation itself. A Server cannot receive bundle bytes over the wire —
  it publishes a capability Skill only when it holds a locally built package
  that proves byte-identical to what an Agent announced, and otherwise keeps the
  Tools routed and the core Skill published while logging the refusal. In this
  build the Server builds that catalog without bundled capability sources, so
  expect a Server-mounted endpoint to *route* the Claude Tools while this Skill
  is served by the owning Agent's own endpoint. Discover it rather than assuming
  it: ask the endpoint you are connected to what it publishes.

## Boundaries this architecture enforces

- The extension never depends back on its host: the Agent *injects* a session
  view, so the provider can be built and tested alone.
- There is no per-Extension MCP server, no second Session management plane and
  no machine-wide scan. An Agent's Claude Tools answer for that Agent's
  Sessions only.
- A digest is an **integrity** claim: it proves the bytes you read are the bytes
  advertised. It is not source trust and never authorizes executing what the
  content describes.
- The endpoint's inbound credential stays at the endpoint. No Claude Tool mints,
  returns or forwards a credential.

## Provenance and version scope

Repository paths read for this reference (worktree
`feat-4579-mcp-product-skills`):

- `crates/nession-claude-code/src/tools/mod.rs`, `control.rs`,
  `conversation_reader.rs`, `agent_view.rs`, `process.rs`, `resolution.rs`,
  `binding.rs`, `session_context.rs`, `composer.rs`, `workspace_trust.rs`,
  `skill_assets.rs`, `plugin.rs`, `protocol/mod.rs`,
  `protocol/{conversations,messages,transcript_records,transcript_record}/v1.rs`
- `crates/nession-agent/src/runtime.rs`, `claude_control.rs`,
  `claude_session_context.rs`, `claude_binding.rs`, `server/mcp.rs`,
  `session/activity/claude.rs`
- `crates/nession-mcp/src/{provider,catalog,skills,skill_assets,error,service,tool}.rs`,
  `crates/nession-mcp/src/tools/mod.rs`
- `crates/nession-server/src/server/{mcp,extension_tools,websocket}.rs`
- `crates/nession-agent/tests/integration/mcp.rs`
- `docs/architecture/claude-code-mcp.md`, `docs/architecture/mcp.md`

Verified against the workspace at version `1.1.0` (`Cargo.toml`), whose latest
release tag is `v1.1.0`. This describes the capability as it exists in this
tree: the six Claude Tools, four projected read Units and one product Skill.
Anything not in this list is not shipped by this capability, whatever later
plans say.
