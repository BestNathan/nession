---
name: nession-claude
description: Recover a stalled or failed Claude interaction inside Nession without recreating recoverable work — locate the failing boundary first, tell a dead process from a resumable conversation from a stale identity, and know which retries are safe and why a timeout never means the action did not happen.
---

# Recovery

Recovery is not restarting. A Claude conversation in Nession is a durable record, so
the overwhelming majority of failures are "the pointer is lost", not "the work is
gone". Recreating a Session, a conversation or a prompt to get unstuck is the action
most likely to destroy real work.

## Step 1: find the boundary that failed

Ask in this order and stop at the first negative answer. Each question has exactly
one owner.

| Question | Tool | Owner of the answer |
|---|---|---|
| Is this Agent in the cluster, and is it online? | `nession_server_list_agents` | Server registry |
| Does the Session exist on that Agent? | `nession_agent_list_sessions` | Agent, live tmux |
| Is a Claude process running in it, and is the claim proved? | `nession_claude_status` → `process` + `observation` | Agent process discovery |
| What is Claude doing now? | `nession_claude_status` → `activity`, `waiting_for` | the CLI's own answer |
| Which conversation is this Session in? | `nession_claude_status` → `conversation_id` | verified binding, never recency |
| What actually happened? | `nession_claude_list_conversations`, `nession_claude_get_conversation` | the existing Protocol Units / resource resolver |

`nession_claude_status` is a read: it never sends keys, never launches anything and is
safe to call repeatedly. It is always the first move.

## Step 2: three different failures, three different repairs

They look alike from the outside. Do not conflate them.

**A dead process, recoverable state.** `process: not_running` together with
`observation: verified`. Claude is gone; the conversation records are not. Repair:
`nession_claude_enter` with `mode: resume` and a `conversation_id` you obtained from
`nession_claude_list_conversations`. Never relaunch a fresh conversation and retype
the prompt — that throws away every recorded turn.

**A live but occupied process.** `process: running`, `activity: busy` or `waiting`.
An enter or submit refusal here is correct behaviour, not a fault. Read
`waiting_for`: Claude may be blocked on input or approval that only a person in the
terminal can give. Repair: wait, or attach — do not send another prompt to "wake" it.

**A stale identity.** The object you are holding no longer names the bytes it was
issued for:

- `state: stale_cursor` — the page a cursor vouched for was rewritten, or the cursor
  belongs to another transcript. Reload from the newest page (read again with no
  `cursor`).
- `state: stale_generation` — the `record_ref`'s own line changed. Re-read the page
  and take a fresh `record_ref`.
- a submit `refused` whose detail says the verified conversation does not match —
  re-read `nession_claude_status` and address the conversation that is actually live.
- an Agent-kill `conflict` — the Session name now holds a different incarnation. Your
  observed `expected_instance_id` is from the old one; re-list and decide again.

A page cursor and a record reference are content-addressed, so an append elsewhere
does not invalidate them; only a rewrite of the covered bytes does.

## Step 3: what may be retried, and what may not

| Action | Blind retry? | Why |
|---|---|---|
| `nession_claude_status`, the two read Tools | safe | pure reads; the newest page is a bounded latest observation |
| `nession_claude_enter` after `refused` | safe once the refusal reason is resolved | nothing was sent on a refusal |
| `nession_claude_enter` after `pending` | **not safe** | the command **was** sent; resending can launch or redirect Claude again |
| `nession_claude_submit` after `refused` | safe once the reason is resolved | a refusal sends nothing |
| `nession_claude_submit` after `unknown` | **not safe** | the keys may have reached the pane; confirm by reading the conversation back |
| a Session create/kill after a timeout | **not safe** | a timed-out write may already have started or completed |

`pending` and `unknown` are **phases**, not failures. The detail on a pending enter
says exactly this: `the launch was sent but the resulting conversation is not yet
verified; read status before relying on it`.

## A timeout is not an undo

The endpoint bounds execution, but a deadline is not a rollback. A tool call that
exceeds its budget answers `kind: timeout` with the sentence:

```text
tool `<name>` timed out before returning a result. A write may already have started or completed; inspect the affected state before retrying. The timeout does not imply rollback
```

and a routed call whose Agent is slow answers the same way:

```text
Agent '<agent_id>' did not answer `<tool>` in time. The call may already have started or completed; inspect the target's state before retrying
```

Once the owning Agent has claimed execution, a later timeout cannot retract it. So
after any timeout: re-read the affected state (`nession_claude_status`, then the
conversation) and only then decide whether the action still needs to happen.

## Step 4: do not duplicate the work

The capability is built so that an unproven delivery is never reported as proven:

- `input_sent` means the prompt's **submission was confirmed by read-back** — the
  exact user message, newly recorded in the addressed conversation. A tmux send
  exit code alone never produces it.
- Before sending, the Agent reads a baseline of already-recorded item ids, so an
  earlier identical prompt cannot vouch for a replay whose Enter was lost.
- Before sending, the composer must be verifiably empty. Unsubmitted text, an unsent
  paste placeholder or an overflow indicator refuses the call, precisely so a retry
  cannot concatenate onto the prompt you are about to re-send.
- After a `status: unknown`, the correct move is the read: call
  `nession_claude_get_conversation` for that `conversation_id` and check whether your
  prompt is already there. If it is, **do not send it again**.

If Claude is mid-turn and you only want to know where it got to, the answer is
reading the same conversation again later — there is no operation id, no result object
and no second "get result" Tool to poll.

## Never do these to get unstuck

- Do not kill and recreate a Session to reset Claude. You lose the durable surface,
  and the replacement is a different incarnation with a different instance identity.
- Do not run `nession_claude_enter` twice in a row on a `pending` result.
- Do not retype a prompt whose delivery was never confirmed before reading the
  conversation.
- Do not invent a `conversation_id`, a `transcript_id` or a `record_ref`. They come
  from a list or a page.
- Do not bypass authentication, TLS or the endpoint's token to reach a node "just
  this once"; report the boundary instead.
- Do not treat `unknown`, `absent` or `cannot_observe` as `idle`, `not_running` or
  `installed`. Those are different claims with different repairs.
- Do not retry an `unsupported` target unchanged. `tool_contract_incompatible`
  means that Agent serves a different contract; upgrade it or address a
  compatible Agent. A retry cannot make the same target compatible, and a
  `not_found`/`unavailable` coverage gap must not be read as absence.

## Read next

- `references/troubleshooting.md` for the verbatim refusal strings and the boundary
  each one names.
- `references/lifecycle.md` for which layer owns the transition you are repairing.
- `references/session.md` for Session durability and instance identity.
- `references/interaction.md` for what submit does and does not promise.

## Provenance and version scope

Read in this repository: `crates/nession-claude-code/src/control.rs`,
`crates/nession-claude-code/src/tools/{mod.rs,nession_claude_enter.rs,nession_claude_submit.rs,nession_claude_get_conversation.rs}`,
`crates/nession-claude-code/src/records.rs`, `crates/nession-claude-code/src/composer.rs`,
`crates/nession-claude-code/src/protocol/{messages,transcript_records,transcript_record,conversations}/v1.rs`,
`crates/nession-agent/src/claude_control.rs`,
`crates/nession-mcp/src/{service.rs,error.rs,registry.rs,provider.rs}`,
`crates/nession-server/src/server/extension_tools.rs`,
`crates/nession-server/src/server/mcp.rs`, `crates/nession-mcp/src/tools/nession_agent_kill_session.rs`,
`docs/architecture/mcp.md`, `docs/architecture/claude-agent-view.md`.

Workspace version 1.2.0 (`Cargo.toml`); latest release tag `v1.2.0`. Refusal sentences
are quoted verbatim from that build; a deployed endpoint may word a detail
differently, so treat the `kind` and the typed state fields — not the prose — as the
contract.
