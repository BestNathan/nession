---
name: nession-claude
description: How the Claude capability is registered, started, entered, resumed and stopped inside Nession, which layer owns each transition, what "registered but offline" actually means, and which target and approval boundaries a caller may never cross.
---

# Lifecycle

The Claude capability is an **Agent-side Extension** that reaches an MCP client as
contributed Tools plus one product Skill. Every state transition below has exactly
one owner; a client consumes that owner's answer and never replaces it.

## Who owns each layer

| Layer | Owns | Never owns |
|---|---|---|
| `nession-claude-code` (this Extension) | The five Tool contracts, target/selector validation, Workspace Trust preparation, authorized-root conversation reading, the Claude CLI process predicate | tmux, the Session, the endpoint |
| The **Agent** that hosts it | Execution authority: its private tmux Sessions, process discovery, the live Session environment, on-demand CLI observation | Agent discovery, authorization |
| The **Server** | Agent registry, authorization, routing of a contributed call, per-Agent capability facts and the canonical public contract selection, its own `/mcp` endpoint | What is happening on an Agent node |
| `nession-mcp` | MCP protocol, catalog generations, auth, deadlines, result/error shape | Any Claude-specific semantics |
| Claude Code itself | Its conversations, transcripts, config, permission prompts, its own Skills | Nession Session lifecycle |

`crates/nession-claude-code/src/tools/mod.rs` is the provider; its stable identity is
`claude-code` (`CLAUDE_SKILL_OWNER`), the same label the published Skill carries.

## Registration

1. The Agent host **constructs** the provider explicitly —
   `compose_mcp_tool_providers` in `crates/nession-agent/src/runtime.rs`. There is no
   side-effect registration: a provider reaches the endpoint only because a host
   handed it to `McpCatalog`.
2. It contributes five Tools (`nession_claude_status`, `nession_claude_enter`,
   `nession_claude_submit`, `nession_claude_list_conversations`,
   `nession_claude_get_conversation`) and **at most one** product Skill
   (`nession-claude`). Tool count never implies Skill count.
3. On `server.agent.register` the Agent advertises a typed `McpToolManifest`
   (`mcp_tool_manifest`) carrying each Tool's exact name, provider, description,
   both schemas and its `routing` mode (`agent` by default, `resource_search` /
   `resource_list` for the two read Tools), plus a Skill **announcement** (owner,
   version, content digest, file count, size — never the bundle bytes).
   The raw transcript Tool is not registered and cannot be resurrected by a
   client: its name is absent from the catalog and an obsolete call is
   `unknown tool`.
4. The Server validates the envelope (supported version, bounded sizes, names,
   descriptor shape, typed output schema, routable `agent_id`) and records one
   capability fact per Agent and connection generation. Each Tool is evaluated
   separately against the owner's source-pinned canonical contract: a changed but
   well-formed contribution is retained as `incompatible` for that target, not
   treated as a failed registration; a malformed entry is isolated; an unreadable
   manifest makes the target unvalidated. The Agent still registers and serves its
   Sessions either way.
5. Only an explicit public definition install/removal or host reconfiguration
   advances the monotonic catalog revision, exposed as
   `_meta["nession/catalogRevision"]`. A compatibility-only change (a target
   becoming incompatible or compatible again), a Session appearing, Claude going
   busy or idle, or a reconnect is **not** a public catalog change; the per-Agent
   capability revision changes instead.

Separately, on every Agent start the Agent writes and registers a Claude-side
integration plugin (`PLUGIN_NAME` = `nession-agent`, `MARKETPLACE_NAME` =
`nession-integration`, `crates/nession-claude-code/src/plugin.rs`). It declares only
a hook that copies Claude's own lifecycle payload into the Session's binding file.
It answers `Installed::Ready` or `Installed::Unavailable(reason)`, and it is **never
fatal**: a host without a `claude` executable still starts as a working Nession
Agent and reports the Claude capability as unavailable.

## The states the code can actually observe

Three separate fields — never collapse them.

| Field | Values | Source |
|---|---|---|
| `process` | `running`, `not_running`, `unknown` | Agent process discovery proves the PID belongs to the named Session |
| `activity` | `busy`, `waiting`, `idle`, `unknown` | the CLI's own Agent-view answer, only when verified |
| `observation` | `verified`, `absent`, `unsupported`, `cannot_observe`, `unknown` | how the status was obtained |

Read them as:

- **installed** — a `claude` executable was found in the Session environment; the
  usual `observation` here is `verified`.
- **not installed** — `observation: absent`, with the detail naming that no
  executable was found. This is not "offline" and not "idle".
- **not configured / not usable** — `observation: unsupported`: the CLI exists but
  does not offer the command this build reads. Reported, never presented as idle.
- **not running** — `process: not_running` with `observation: verified`: the Session
  is observable and holds no Claude process. Conversations from earlier still exist
  as records and can be resumed.
- **unknown** — `process: unknown`, or `observation: cannot_observe`. "I could not
  ask" is a different claim from "there is no Claude". Never infer a state from it.

`idle` is an **activity**, not proof that a particular prompt produced the last
answer. A missing `conversation_id` is `None` — never the newest transcript.

## "Registered but offline"

`tools/list` keeps advertising a contributed Tool when its Agent is unreachable: the
catalog is stable and the Tool's identity never changes. `tools/call` then answers
truthfully for the named Agent:

- `unavailable` — `Agent '<agent_id>' is offline` (or `is degraded`), or
  `agent_unknown` for a contributed call to an Agent missing from the registry;
- `unsupported` with a stable `reason` — the target has no validated manifest
  (`manifest_unvalidated`), advertises a changed contract
  (`tool_contract_incompatible`), does not advertise the Tool
  (`tool_not_advertised`), or claims a retired/unapproved name;
- `not_found` — a direct-Agent (P2P) call reached that Agent's own catalog and the
  Tool is absent there, or the core Agent Session routes cannot find the Agent.

A registered Tool therefore means *this Agent owns this contract*, not *Claude is
running*; a compatible Tool means *this Agent serves the approved contract*, not
*that every Agent in the cluster does*. Establish liveness with
`nession_claude_status` before any mutation.

## Start, enter, resume, stop

```text
nession_server_list_agents      which Agents exist, and their state
nession_agent_list_sessions     what is actually running on one Agent
nession_session_create          create with verified scope, attempt_id, agent_id, name and target
nession_claude_status           is Claude running there, doing what, in which conversation
nession_claude_enter            start or select a conversation
nession_claude_submit           one prompt line, to a verified idle conversation
nession_claude_list_conversations / _get_conversation
```

- **Enter, nothing running.** The Agent first prepares Claude's own Workspace Trust
  from the Session's *live* cwd and observed Claude environment; a failure is a
  truthful refusal, never a launch into a dialog nobody can see. Then it launches
  `claude --session-id <uuid>` (mode `new`) or `claude --resume <conversation_id>`
  (mode `resume`). The new UUID is chosen by the Agent before launch.
- **Enter, already running.** Only when Claude is verifiably `idle`: mode `new`
  sends `/clear`, mode `resume` sends `/resume <conversation_id>`. A busy, waiting or
  unknown Claude is refused rather than redirected into a second transcript writer.
- **Answer honesty.** `entered` only after the resulting conversation id is verified;
  `pending` when the command was sent but not yet provable; `refused` when nothing
  was sent. Enter and submit share one write lock per Agent.
- **Resume is explicit.** `mode: resume` requires a `conversation_id` taken from
  `nession_claude_list_conversations`. It never means "the newest one".
- **Stop.** Nession exposes no "stop Claude" Tool. A Claude process ends the way a
  person ends it in the terminal, or when its Session ends
  (`nession_agent_kill_session`, which requires the `expected_instance_id` the caller
  actually observed). Killing a Session ends the process; it does not delete the
  conversation records, and it does not remove Workspace Trust — other Claude
  sessions may share that directory.

## Boundaries you may not cross

- Every argument set names a non-empty `agent_id`, and it must be the Agent that
  owns the provider. There is no fallback to "the host running MCP".
- `session_id` is always this Agent's `agent_id:session_name` spelling.
- A foreign target is refused before any tmux or CLI observation happens.
- No Tool takes a filesystem path, a trust path, a config path or a credential.
- No Tool approves Claude's own permission prompts, mints a token, or enables an
  endpoint as a side effect.
- Stopping, deleting or recreating a Session is destructive and needs the operator's
  explicit approval; `nession_agent_kill_session` still enforces its own instance
  precondition whatever the caller believed.

## Read next

- `references/session.md` for Session durability and identity.
- `references/capability-boundaries.md` for what this capability does not do.
- `references/recovery.md` when a transition did not land.
- `references/troubleshooting.md` for the refusal strings themselves.

## Provenance and version scope

Read in this repository: `crates/nession-claude-code/src/tools/mod.rs`,
`crates/nession-claude-code/src/tools/nession_claude_{status,enter,submit,list_conversations,get_conversation}.rs`,
`crates/nession-claude-code/src/conversation_resource.rs`,
`crates/nession-claude-code/src/control.rs`, `crates/nession-claude-code/src/plugin.rs`,
`crates/nession-claude-code/src/skill_assets.rs`, `crates/nession-claude-code/src/workspace_trust.rs`,
`crates/nession-mcp/src/{provider.rs,catalog.rs,canonical.rs,skills.rs,registry.rs,backend.rs}`,
`crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`,
`crates/nession-agent/src/runtime.rs`, `crates/nession-agent/src/claude_control.rs`,
`crates/nession-server/src/server/extension_tools.rs`,
`docs/architecture/mcp.md`, `docs/architecture/claude-agent-view.md`,
`docs/architecture/claude-workspace-trust.md`, `docs/architecture/claude-code-mcp.md`.

Workspace version 1.2.0 (`Cargo.toml`); latest release tag `v1.2.0`. This reference
describes that build only: a deployed endpoint may ship fewer Tools, and the
authoritative set is always what `tools/list` advertises.
