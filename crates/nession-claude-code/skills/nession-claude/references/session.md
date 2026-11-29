---
name: nession-claude
description: The relationship between a Nession Session, a Claude process and a Claude conversation - the agent_id:session_name identity, how to discover an existing conversation, entering and resuming safely, incarnation fencing and what survives an Agent or Claude restart.
---

# Sessions, processes and conversations

Four identities participate in every Claude call. Keeping them separate is what
makes the answers trustworthy; collapsing them is how an agent ends up reading
someone else's conversation.

## Identity spelling

A Nession Session is named canonically as:

```text
session_id = "<agent_id>:<session_name>"      e.g. "agent-a:dev"
```

- `agent_id` is the owning Agent. Control and status Tools require it, compare
  it against the Agent that serves the provider, and refuse any other value
  **before** any tmux or CLI observation. Read Tools may omit it (bounded
  cluster search) or name a foreign Agent explicitly (the host routes to that
  Agent through its configured Server, or reports that it cannot).
- A canonical `session_id` must start with exactly that Agent's `agent_id:`
  prefix and carry a non-empty name after it. `"agent-a"`, `"agent-a:"` and
  `"agent-b:dev"` are all refused when addressed to one Agent. A bare Session
  name is only meaningful during a distributed search, where each candidate
  Agent's prefix is supplied by the search.
- The Agent strips its own prefix to address the tmux Session, using the same
  normalization the Git capability uses, so a Claude request and a Git request
  carrying the same id can never address different Sessions.

Claude's own identity is a different string entirely: a conversation id Claude
persists, used unchanged as `conversation_id` in `enter`, `submit` and
`get_conversation`. It is never derived from a title, a cwd, a timestamp or a
Nession Session name. `get_conversation` accepts it **without** any Session:
the conversation is a provider resource, and a Session is only one way to ask
which of those resources is current.

## The three lifetimes

```text
Nession Session     durable tmux surface; outlives attachment and outlives Claude
Claude process      starts and exits; may be absent for days
Claude conversation persisted transcript; outlives the process, the Session and cwd drift
```

Consequences that have actually caused wrong answers:

- `not_running` says the Session contains no Claude process. It does **not** say
  the work is finished. Read the conversation.
- `running` says a Claude process exists in this Session. It does not say which
  conversation, that it is ready, or that anything was delivered.
- A conversation whose Claude exited is still fully readable, and its binding is
  still real evidence: a `SessionEnd` report names a usable conversation that is
  simply no longer live.
- The Session may also hold a shell, a build or another agent. The Claude
  capability describes Claude, not the pane.

## Discovering what already exists

The correct order, every time:

1. `nession_claude_status` on the named Session — the only call that proves
   *this* Session's live process, activity and verified conversation id.
2. `nession_claude_list_conversations` — the conversations this Session can see,
   plus `binding` naming the current one and its activity.
3. `nession_claude_get_conversation` on an id you selected.

The list is **scoped, not machine-wide**: strict-cwd candidates plus exactly the
conversations this Session instance has evidence for — its current binding, its
lifecycle history, and the host's fresh verified observation. Identity is the
join key and reported evidence outranks an inferred cwd, which is why a resumed
conversation whose recorded cwd drifted is still listed instead of vanishing. A
report that resolves to no real transcript contributes nothing: an unprovable
answer is worse than none.

Read the answer as what it is:

- `state: "ready"` with `items: []` — settled: this scope has no conversations.
- `state: "unavailable"` — the provider could not establish the Session's cwd,
  so it cannot say. Never treat it as empty.
- `binding.conversation_id` is one of `items[]` and is structural, so the two
  surfaces cannot disagree.
- `binding.activity`: `active` (Claude is running this one now), `inactive`
  (finished, or the Session's live Claude belongs to another), `unknown` (the
  host could not say, and is never presented as either of the others).
- Newest-first ordering is a listing convention, **not** a selection. Nothing is
  auto-opened, and a list of one is still a list.

## Entering and resuming

`nession_claude_enter` takes `mode: "new"` or `mode: "resume"`.

- `new` must **omit** `conversation_id`: the Agent chooses the new identity, so
  a caller cannot name a conversation into existence. `resume` must supply it:
  an explicit conversation, never "the latest".
- Every `enter` first re-prepares Workspace Trust against the Session's **live**
  directory and Claude environment — nothing cached from creation is trusted. If
  that preparation cannot be verified, the Tool returns `status: "refused"` with
  a detail naming Claude Workspace Trust and nothing is sent; Nession will not
  start Claude into a blocking dialog it cannot see.
- If Claude is **not running**, the Agent then launches the CLI in the Session.
- If Claude **is running and verifiably idle**, the Agent switches conversation
  inside that process: `new` starts a fresh conversation, `resume` selects the
  named one. It never sends an in-process command into a Claude that is not
  verifiably idle.
- If Claude is running but not verifiably idle, or its process state is
  `unknown`, the call is **refused**. Redirecting a busy Claude or creating a
  second transcript writer for one Session is the failure this gate exists for.
- A launch into a Session whose active execution is inside a managed Sandbox is
  refused: Nession cannot verify the in-sandbox working directory and Claude
  configuration that trust would have to be written for.

Results are one of `entered` (identity verified), `pending` (a command was sent
and the resulting identity is not yet verified — read status, do not resend) or
`refused` (nothing was sent).

## Incarnation and recovery

A tmux Session **name** is reusable: delete `dev` and create `dev` again and you
have a different Session wearing the same name. Claude bindings are therefore
fenced by the tmux Session's instance identity, which dies with the Session and
survives an Agent restart with it. The lifecycle report and its append-only
history are read from an instance-derived path, so:

- a recreated same-named Session never inherits the deleted instance's
  conversation;
- a `SessionEnd` hook still finishing from the old instance cannot forge a
  binding into the new one;
- Sessions created before that fence keep their name-derived path for the rest of
  their life, and nothing creates a binding there anymore.

After an **Agent restart**, the instance identity survives while the tmux Session
survives — and the Claude process runs inside that tmux Session, so it and its
transcript are untouched by the Agent's own restart. The Agent re-derives its
view rather than remembering one: re-read status, then re-read the binding and
history. A conversation belonging to the same Session instance is still
reachable; a fresh instance of the same name is a fresh scope.

After a **Claude exit** the conversation stays readable, `binding.activity` goes
`inactive`, and the next `enter` with `mode: "resume"` and that id is the way back
into it — a new process, the same transcript.

For stuck or mismatched states, do not improvise a workaround: read
`references/recovery.md`.

## Provenance and version scope

Repository paths read for this reference:

- `crates/nession-claude-code/src/tools/mod.rs` — `validate_target`, the exact
  `agent_id:session_name` refusal, foreign-Agent refusal before any observation
- `crates/nession-claude-code/src/tools/nession_claude_enter.rs`,
  `nession_claude_status.rs`, `nession_claude_list_conversations.rs`,
  `nession_claude_get_conversation.rs`
- `crates/nession-claude-code/src/{control,workspace_trust,resolution,binding,conversation,session_context}.rs`
- `crates/nession-claude-code/src/protocol/conversations/v1.rs` — `state`,
  `binding`, `activity`, strict-cwd doctrine, "no `not_found` in a listing"
- `crates/nession-agent/src/claude_control.rs` — the enter gates and their
  refusal details; `crates/nession-agent/src/claude_binding.rs` — instance
  fencing; `crates/nession-agent/src/claude_session_context.rs` — id
  normalization shared with the Git resolver
- `docs/architecture/{claude-code-mcp.md,agent-process-discovery.md,session-tmux-sdk-ownership.md}`
- `crates/nession-claude-code/src/{resolution,binding,conversation}.rs` tests for
  drifted-cwd reporting, history retention, unresolvable reports and sidechain
  reach

Verified against this repository at workspace version `1.1.0` (latest release
`v1.1.0`). Session identity, enter semantics, binding scoping and instance
fencing are described as implemented in this tree; nothing here describes a
planned capability. Claude Code's own `--resume` behaviour belongs upstream —
this file describes only what Nession does around it.
