---
name: nession-claude
description: Use Claude Code that is already running inside a Nession Session — observe its real state, enter or resume a conversation, submit one prompt and read the result back — through Nession's nession_claude_* MCP Tools. Covers what the Nession adapter does and does not expose, the Session/process/conversation identity model, configuration inside a Nession Session, and truthful delivery/read-back verification. Not general Claude Code training.
---

# Claude in Nession

This Skill is the cognitive entry point for the **Claude capability** Nession
publishes. It teaches how to drive Claude Code *as a Nession resource*: a Claude
process living in someone's Nession Session, on a node you are addressing
explicitly, with an identity that must be verified rather than inferred.

It is **not** Claude Code training. How to prompt Claude, what its slash commands
do, or how its plan mode works is upstream. What lives here is everything that is
true only because Nession sits between you and that process.

For Project work, use the core Nession Session creation procedure. Resolve the
Project, create with Project scope and a stable attempt UUID, and verify the
Session and instance in Project Session List before native enter/submit.

## Mental model: four different things

Most wrong answers about this capability come from collapsing one of these into
another.

```text
owning Agent          the Nession Agent node that executes every call
  └─ Nession Session  a durable, tmux-backed shell surface: `agent_id:session_name`
       └─ Claude process   one interactive CLI in that Session (a PID, maybe none)
            └─ conversation  Claude's own session id + its transcript (may outlive both)
```

- The **owning Agent** is authority. Control and status calls name `agent_id` and
  `session_id`; reads may name one Agent, or omit it and let the routing host
  search the accessible Agents it can actually reach. Nothing ever falls back
  to "the host running MCP".
- The **Nession Session** is a shell, not a Claude object. It exists whether or
  not Claude is running, and it can host a shell, a build, and then Claude.
- The **Claude process** may be `running`, `not_running` or `unknown`. Its
  existence proves nothing about which conversation it is in, or whether a prompt
  reached it.
- The **conversation** is a Claude-persisted resource with its own lifetime:
  readable after the process exits, after the Session is deleted, and after the
  shell's cwd moved. A Session's *current* conversation is an observed runtime
  fact, not the conversation's identity or its read precondition.

## Capability boundary

The Claude capability is exactly five Tools. A Tool that would be reasonable is
not evidence that it exists — read the advertised schema.

| Tool | What it actually does |
|---|---|
| `nession_claude_status` | observe process / activity / waiting / verified conversation id |
| `nession_claude_enter` | enter a new, or an explicitly selected, conversation |
| `nession_claude_submit` | send **one** prompt line to the verified idle conversation |
| `nession_claude_list_conversations` | authorized provider conversations, or the Session-filtered compatibility view |
| `nession_claude_get_conversation` | one conversation by `conversation_id`, or the Session's current one by `session_id` |

The raw transcript Tool was removed. The Web/App raw inspector and the internal
JSONL/Transcript Protocol Units still exist, but no MCP Tool exposes raw records,
paths or subagent chunks. A current host also never re-publishes it for an older
Agent that still announces it.

The same five names are served by a current host even when some Agents in the
cluster are older. The public definition is the capability owner's canonical
contract, and each Agent target is evaluated per Tool: unchanged Tools keep
working, while a changed input/output/routing is refused **on that target** with
`kind: unsupported` and `reason: tool_contract_incompatible`. Upgrade that Agent
or address a compatible one; registration order, reconnects and Server restarts
do not change the per-Tool answer.

Everything they cannot do is listed in `references/capability-boundaries.md`.
Session lifecycle (create/kill), terminal attachment and keystrokes, files and
environment belong to other Nession owners, not to this capability.

## Hard rules

1. **Never infer completion, or identity, from process existence.** `running`
   does not mean a prompt landed; `idle` does not mean the last answer was the
   result of *your* prompt. Identity is only ever the verified
   `conversation_id`, and an absent one is `null`, never "the newest".
2. **Name the resource, not a guessed context.** Control Tools require
   `agent_id` and `session_id` as `agent_id:session_name`. For a conversation
   read, pass exactly one selector: `conversation_id` for a persisted resource
   (no Session, cwd or binding needed), or a canonical `session_id` for that
   Session's current conversation. `agent_id` is an optional location selector;
   without it the host searches only the Agents it can actually reach and says
   how complete that search was. Never replace a missing selector with "the
   newest" or "the local Agent".
3. **Re-read state before every write.** `nession_claude_enter` and
   `nession_claude_submit` refuse a busy, waiting, unknown or mismatched
   target rather than forcing input into it. A refusal is the safe answer.
4. **Confirm delivery by read-back, not by optimism.** `input_sent` means the
   exact user message was newly recorded in the addressed conversation. If the
   answer is `unknown`, read the conversation back before you retry — a blind
   retry can double-submit.
5. **Get approval before disruptive actions.** Launching Claude, `/clear`-ing a
   live conversation, or resuming a different conversation into a Session
   someone may be using are disruptive to whoever owns that workspace. State the
   target and effect, and get the operator's approval, before you do them.
6. **A timeout is not an undo.** The endpoint's deadline can expire while the
   Agent already sent the command. Inspect status and the conversation before
   concluding anything failed or retrying.
7. **Never assume configuration.** "Claude is installed" does not mean it is
   logged in, trusted for that directory, or has the integration Nession needs.
   Observe, and report an unobservable state as unobservable.

For explicit terminal interaction when native control is unsupported, follow
**Capture → Input → Capture** in the core Nession Skill
(`skill://nession/references/session.md`). PTY delivery does not prove
submission. Claude may retain a paste placeholder or wrapped draft; ambiguous
composer contents require observation, not retry. Never use raw input to bypass
the native idle, identity, permission or composer refusal.

## Task routing

SKILL.md is the only route into these references. Read the one that matches your
task; do not read all of them.

| Task | Read |
|---|---|
| How the Claude capability is composed into Nession and what reaches MCP | `references/architecture.md` |
| What these Tools do and, just as importantly, what they do not do | `references/capability-boundaries.md` |
| Real configuration for Claude inside a Nession Session; installed-but-unconfigured | `references/configuration.md` |
| Session ↔ process ↔ conversation: discovery, entering, resuming, incarnation, identity | `references/session.md` |
| Submitting and reading correctly: status, delivery truth, timeouts, verification | `references/interaction.md` |
| The Claude process and Session lifecycle: launch, exit, restart, durability | `references/lifecycle.md` |
| Recovering a stuck, wrong-target or unverified conversation safely | `references/recovery.md` |
| Connecting Claude to Nession's MCP endpoint, transports and auth | `references/mcp.md` |
| Skills and instruction files inside Claude, and how Nession treats them | `references/skills.md` |
| A concrete failure: diagnosing refusals, `unknown`, `unavailable`, drift | `references/troubleshooting.md` |

References are ordinary Markdown files inside this Skill package. Read them at
the manifest URI (`skill://nession-claude/references/…`) or by the literal path
above if you hold the files. They are self-contained: no repository checkout and
no access to the Nession source is needed to use them.

## Reading an answer honestly

Three fields travel together and mean different things:

- `status` — what the operation achieved (`entered` / `pending` / `refused`;
  `input_sent` / `unknown` / `refused`).
- `observation` — how the Agent knows it (`verified`, `absent`, `unsupported`,
  `cannot_observe`, `unknown`).
- `detail` — a bounded reason for a non-verified or refused answer.

A `pending` or `unknown` result is an honest statement of limits, not a transport
error. The two read Tools carry the same discipline in their own `state` field:
`ready`, `not_found`, `pending`, `unavailable`, `ambiguous` or `error`.

- `pending` means the current conversation id is known but its transcript is not
  materialized yet. Read that id later; never fall back to the conversation it
  replaced.
- `ambiguous` means more than one authorized location (or Agent) answered for
  the same identity. Choose one explicitly; the Tool never picks.
- `not_found` after a distributed search is authoritative only when
  `coverage.complete` is true. Otherwise the reply is a typed `unavailable`
  answer carrying per-Agent `coverage` — never a false absence.
- `unavailable` means the scope itself was out of reach — never an empty answer.

An empty list under `ready` is a settled "there is nothing here".
