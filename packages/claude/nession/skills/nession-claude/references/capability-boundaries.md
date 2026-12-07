---
name: nession-claude
description: The exact capability boundary of Nession's Claude Tools — what the five nession_claude_* Tools support, what they refuse, and what Claude Code can do that Nession deliberately does not expose. Read this before assuming any operation exists.
---

# Capability boundaries

An agent's most expensive mistake here is confidence about an operation nobody
shipped. This file is the list. It is written as three columns: **supported**,
**refused by design**, and **not exposed at all** (Claude Code may do it; Nession
gives you no Tool for it).

## Supported by the five Tools

| Operation | How |
|---|---|
| Observe live state of one named Session | `nession_claude_status`: process, activity, `waiting_for`, verified `conversation_id`, how it was observed |
| Start a fresh conversation in that Session | `nession_claude_enter` with `mode: "new"` and no `conversation_id` |
| Resume one explicitly selected conversation | `nession_claude_enter` with `mode: "resume"` and that `conversation_id` |
| Send exactly one prompt line | `nession_claude_submit` with the verified `conversation_id` |
| List authorized provider conversations | `nession_claude_list_conversations` with no Session and an optional `cwd` filter; opaque cursor pagination; optional `agent_id` |
| List the Session-filtered compatibility view | `nession_claude_list_conversations` with `session_id`; adds the Session's current `binding` |
| Read one persisted conversation by id | `nession_claude_get_conversation` with `conversation_id`; no Session, cwd, binding or history needed |
| Read the Session's current conversation | `nession_claude_get_conversation` with `session_id`; resolved through verified live status, not a binding guess |
| Search across accessible Agents | omit `agent_id` on either read Tool; the routing host performs a bounded search and reports `coverage` |

Arguments are exactly what the advertised schema declares. An unknown extra key
is refused (`additionalProperties: false`), and every string argument refuses a
blank value. Control and status Tools require `agent_id` and `session_id`; the
read Tools accept at most one of `conversation_id` / `session_id` (both only as
the documented legacy form) and make `agent_id` optional.

## Refused by design (the Tool exists and answers "no")

These are answers, not bugs. A refusal means nothing was sent.

- A target on another Agent: *"this Claude provider is Agent '…', not '…'"*.
- A Session id that is not `agent_id:session_name`.
- `mode: "new"` **with** a `conversation_id` — the Agent chooses a new identity.
- `mode: "resume"` **without** a non-blank `conversation_id`.
- A submit whose `conversation_id` is not the currently verified one —
  re-read status, then address the actual conversation.
- A multi-line or empty `prompt` — one call cannot submit multiple prompts.
- Entering while Claude is running but not **verifiably idle**: Nession never
  redirects a busy or waiting Claude and never creates a second transcript
  writer.
- Submitting when the process state, activity or observation is `unknown`.
- Submitting when the input box is not verifiably ready, or already holds
  unsubmitted text — the composer observation gates sending and refuses instead
  of concatenating onto someone's draft.
- Entering a Session whose Claude would run inside a managed Sandbox execution,
  because Workspace Trust cannot be prepared against the in-sandbox root.
- Launching when Workspace Trust could not be prepared first: the refusal
  arrives as `status: "refused"` and no command is sent.
- A read whose authorized roots cannot be observed: `state: "unavailable"`,
  never an empty list and never another conversation.
- Reading an id that no authorized root holds: `not_found`, with **no**
  substitution of the binding, the Session's current conversation or the newest
  transcript.
- A Session selector when Claude is not running or no current id is verifiable:
  `unavailable`, distinct from a missing conversation.
- The same id found in more than one authorized root or Agent: `ambiguous` with
  the candidate locations; the Tool never first-match selects.
- A distributed search where some Agents could not answer: a typed incomplete
  answer (`state: "unavailable"` with `coverage`) or `coverage.complete = false`,
  never a false `not_found`.
- A target whose Tool contract changed: `unsupported` with
  `reason: "tool_contract_incompatible"` (or `tool_not_advertised` /
  `manifest_unvalidated`), refused before execution and never rerouted to another
  Agent.

## Not exposed by Nession at all

Claude Code may support these in its own terminal. There is **no** Nession Claude
Tool for them, so do not assume one, do not "try the obvious name", and do not
describe them as available.

| You might expect | Reality in this build |
|---|---|
| Interrupt or cancel a running turn | no Tool. Only reading and one-line submits exist; there is no key-level or interrupt surface |
| Approve a permission, trust or provider dialog | no Tool. The composer gate refuses instead of guessing |
| Send an arbitrary in-process command | no argument accepts one. `enter` is the only path that sends a command into a running Claude, and it composes that command itself (`/clear` for a fresh conversation, `/resume <id>` for the named one) |
| Choose or change the model | not exposed |
| Session create/kill, rename, resize, terminal attach | none of these belong to this capability. Create and kill exist as core Tools (`nession_agent_create_session`, `nession_agent_kill_session`) owned by the core `nession` Skill — see `references/lifecycle.md`; renaming, resizing and attach are not MCP Tools at all, and the Claude capability has no fallback for them |
| Read or write files in the workspace | not this capability. File ownership lives with the Agent/Session surface |
| Read Claude's Auto Memory, or the Configuration view | served to Nession's own Web workspace, not published as a Claude MCP Tool |
| Add / update / remove an MCP server in Claude's config, or "Connect Nession" into Claude | the Claude Code Workspace owns that as a typed client integration; no MCP Tool performs the mutation |
| Install, update or remove a Claude plugin or Skill | not exposed |
| Rename, archive, fork, export or delete a conversation | not exposed. Identity and history are read-only |
| Read raw JSONL, a subagent transcript, or a transcript record chunk over MCP | removed. The Web/App raw inspector still reads the internal transcript Units; MCP exposes semantic conversations only |
| List or read a conversation without already naming it, on a host with no cluster discovery | impossible: a read needs an id, a canonical Session, or a routing host that can search Agents |
| Wait/poll with a server-side long-poll, or a submit that returns Claude's answer | `submit` reports the **delivery phase only**. Reading the result is a separate read |
| Force past a refusal (`force`, `ignore_state`, retry-until-accepted) | no such argument exists, by design |

## The boundary between upstream and adapter

Ask two different questions:

1. **Can Claude Code do it?** Upstream's own documentation answers that. Nession
   does not restate or override it.
2. **Can I do it *through Nession*?** Only the advertised Tool schemas answer
   that, and this build advertises five. Anything else is stated as unavailable,
   never approximated by a cleverer call.

Two consequences worth internalizing:

- **Configured is not loaded.** The Claude Code Workspace can show what Claude's
  configuration *declares*, but nothing proves a running Claude session loaded
  it. Nession reports that as unknown rather than claiming it.
- **Sent is not answered, and running is not delivered.** A successful
  `enter` proves a conversation identity, not that any prompt was processed. A
  `status` of `running` proves a process, not a delivery. Only read-back proves
  a delivery, and only the conversation proves an answer.

## Provenance and version scope

Repository paths read for this reference:

- `crates/nession-claude-code/src/tools/mod.rs` and each Tool module
  (`nession_claude_status.rs`, `nession_claude_enter.rs`,
  `nession_claude_submit.rs`, `nession_claude_list_conversations.rs`,
  `nession_claude_get_conversation.rs`) — names, selectors,
  `deny_unknown_fields`, refusal messages
- `crates/nession-claude-code/src/{control,composer,workspace_trust,plugin,memory,resolution,conversation_resource,process}.rs`
- `crates/nession-agent/src/claude_control.rs` — the observed precondition gates
  and their exact refusal details
- `crates/nession-mcp/src/{catalog,provider,distributed,skills,canonical}.rs`,
  `crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`,
  `crates/nession-mcp/src/tools/mod.rs`
- `docs/architecture/claude-code-mcp.md` (MCP client integration, "Not
  provided"), `docs/architecture/mcp.md` (extension-contributed Tools and
  per-Agent compatibility)
- `crates/nession-agent/tests/integration/mcp.rs` — the advertised Tool names

Verified against the workspace at version `1.2.0` (latest release `v1.2.0`). The
boundary above is this build's boundary: two read Tools (resource-first and the
Session-filtered compatibility view), three live-control Tools, no raw transcript
MCP Tool, and no path for interrupt, approval, arbitrary commands, or
configuration mutation. An argument, Tool or state named here and not present in
your client's `tools/list` is a version difference — re-read the catalog rather
than assuming.
