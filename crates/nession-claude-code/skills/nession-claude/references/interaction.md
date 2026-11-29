---
name: nession-claude
description: How to submit input to a Claude conversation inside Nession and read the result truthfully - status semantics, the delivery phases, why a timeout is not a failure, the refusal messages you will see, and how to verify a submission actually landed instead of assuming it did.
---

# Interacting with a Claude conversation

Everything here exists because one mistake is expensive: treating a plausible
response as a proven one. Nession's Claude Tools are built so you never have to
guess — but only if you read the fields they give you.

## Status: three independent facts

`nession_claude_status` reports, for the named Session only:

| Field | Meaning |
| --- | --- |
| `process` | `running` / `not_running` / `unknown` — proved by Session process membership, never inferred |
| `activity` | `busy` / `waiting` / `idle` / `unknown` — Claude's own interactive state |
| `waiting_for` | what Claude said it is waiting for, when it said so |
| `conversation_id` | the **verified** conversation bound to this Session, or `null` |
| `observation` | how it was learned: `verified` / `absent` / `unsupported` / `cannot_observe` / `unknown` |
| `detail` | a bounded reason for a non-verified or refused answer |
| `observed_at` | RFC 3339 timestamp of this observation |

`idle` is an activity. It does **not** prove that the transcript's last answer
was the result of any particular prompt, and it does not prove the input box is
empty: the activity report is blind to composer content. A missing identity is
`null`, never the newest conversation.

## Submitting: the contract

`nession_claude_submit` requires `agent_id`, `session_id`, `conversation_id`
(the verified conversation you expect) and a single-line `prompt`. Newlines,
carriage returns, an empty prompt, a blank `conversation_id` and any unexpected
argument are refused as invalid arguments.

Before sending anything, the Agent refuses unless **all** of these hold, each
with its own message in `detail`:

- the observation is verified and the process is running — *"Claude is not
  verifiably running in this Session; refusing to submit"*;
- activity is `idle` — *"Claude is not idle (busy, waiting or unknown); refusing
  to submit"*;
- the verified conversation equals your `conversation_id` — *"the verified
  conversation does not match `conversation_id`; re-read status and retry
  against the actual conversation"*;
- the addressed conversation can be read back to form a baseline — otherwise it
  refuses *"without a verifiable delivery baseline"*;
- the input box is verifiably ready. Unsubmitted text present → it refuses to
  append; a startup or provider dialog, or an unrecognised layout → *"the Claude
  input box is not verifiably ready (startup or a provider dialog may be on
  screen); read status and inspect the Session before retrying"*.

A refusal changes nothing. That is the point: an unconfirmed screen, a stale
identity or a dirty composer would otherwise lose the keys or concatenate your
prompt onto someone's draft.

## Delivery phases, and what each proves

`status` is a **delivery phase**, never an execution result:

- `input_sent` — the prompt's submission was confirmed by read-back: the exact
  user message is newly recorded in the addressed conversation. A tmux
  `send-keys` exit code alone never produces this, because keys accepted by the
  pane PTY can still be lost to TUI startup or paste handling. It still does
  **not** mean Claude finished, or succeeded.
- `refused` — nothing was sent; the detail says which precondition failed.
- `unknown` — delivery could not be confirmed. Read the conversation back before
  retrying. `unknown` with a detail saying *"the input was sent but its
  submission was not confirmed by read-back within the verification window"* is
  the honest "maybe it landed", and a blind retry may duplicate the prompt.

Confirmation requires three things together: the **exact** text (not a
substring), a record id **not** in the pre-send baseline (so a prompt submitted
earlier cannot vouch for a replay whose Enter was lost), and the **newest user
position** (Claude's own reply appends assistant/tool items, never a user turn).
If a human typed something newer, your answer degrades to `unknown` rather than
claiming a delivery that did not happen.

## Reading the result

Read, in this order:

1. `nession_claude_get_conversation` with the same `conversation_id`. Without a
   `cursor` you get the **newest** bounded page (the latest-observation read);
   passing a previous `next_cursor` continues to older pages. Both cursors are
   opaque and owned by the Protocol Unit. `state` is `ready`, `not_found`
   (nothing is substituted), `unavailable` (scope out of reach) or `error`.
   Watch `partial_tail` and `skipped` rather than assuming you saw everything.
2. `nession_claude_status` for `activity`: `busy` means it is still working;
   `waiting` with a `waiting_for` usually means it needs a person — Nession has
   no Tool that answers a permission or selection dialog.
3. `nession_claude_get_transcript` when you need the raw record stream,
   including record types the projection does not model. A page returns whole
   source lines in file order; a record that is too large to inline arrives as a
   placeholder carrying its `record_ref` and no `raw` — it is never truncated and
   never dropped. Resolve it with `record_ref` alone (omit the page arguments),
   then continue with `offset` while `has_more`.

`stale_cursor` (page) and `stale_generation` (record) mean your continuation no
longer vouches for those bytes: restart from the newest page. They are never
answered by serving old bytes under a new identity.

## What a send actually is

Under both `enter` and `submit` the same primitive is used: the text is sent as
one literal run, a short settle delay follows, then Enter is sent as its own
input event. The split exists because a full-screen TUI reads input in chunks,
and an Enter that arrives inside the same chunk as a large literal burst can be
absorbed into the application's paste handling — **the text lands in the
composer and the Enter is lost**. Two zero-exit sends still only prove tmux
accepted the keys for the pane PTY.

That is exactly why the Tool reports delivery separately from key acceptance, and
why the two failure modes have different answers:

- a **lost Enter** leaves your text sitting unsubmitted. The next submit refuses
  with a dirty-composer detail rather than appending to it; reconcile at the
  terminal, then re-read;
- a **lost prompt** shows up as `unknown`: the line and Enter were sent, nothing
  was recorded. Read the conversation before doing anything else.

A follow-up `nession_claude_get_conversation` is the only way to tell these
apart, so run it before you conclude either "it failed" or "it worked".

## Short commands

`enter` is the only path that sends an in-process command, and the Agent
composes it: a fresh conversation while Claude is running, or the named resume.
There is no argument that lets you submit an arbitrary command line, and no Tool
that sends a bare key or an interrupt. Anything else a person does interactively
they do in their own terminal.

Do not treat the absence of such a Tool as a gap to route around. If a task
needs it, the answer is that Nession does not expose it.

## Timeouts, and why one is not a failure

Several bounded waits are in play, and they are not the same thing:

- the MCP endpoint's per-Tool deadline (`[mcp] tool_timeout_secs`, 60 seconds by
  default), which also bounds how long it will wait for a free execution slot;
- when the call is brokered by a Server to the owning Agent, the Server's own
  bound on that Agent's answer (35 seconds);
- a single CLI observation, bounded at 10 seconds;
- the verification window after a submit: bounded read-back polls;
- the verification window after an enter: bounded status polls, each of which
  may itself spend the whole CLI bound.

These nest, so a slow target can outlive the deadline above it: a normal `enter`
verification can spend longer than either outer deadline. When that happens the
endpoint answers with a timeout whose message says it plainly — a write **may
already have started or completed**, inspect the affected state before retrying,
and the timeout does not imply rollback.

The correct sequence after any timeout or `unknown`:

1. `nession_claude_status` — did a process/identity change at all?
2. `nession_claude_get_conversation` — is your message there? Is a reply
   starting?
3. Only then decide whether a retry is safe. If the message is present, retrying
   submits it twice. If it is absent and the composer is dirty, a person must
   reconcile that composer: Nession deliberately exposes no keystroke-level
   Tool, because attach and raw input are interactive terminal actions, not
   automation surface.

Never weaken a boundary to get a green answer: do not raise a timeout, skip the
read-back, drop the `conversation_id` guard, or invent a Tool name and hope.

## Provenance and version scope

Verified against this repository (worktree `feat-4579-mcp-product-skills`):

- Tool contracts, argument rules and refusal text, one module per Tool:
  `crates/nession-claude-code/src/tools/nession_claude_status.rs`,
  `nession_claude_enter.rs`, `nession_claude_submit.rs`,
  `nession_claude_list_conversations.rs`, `nession_claude_get_conversation.rs`,
  `nession_claude_get_transcript.rs`, plus `crates/nession-claude-code/src/tools/mod.rs`
- `crates/nession-claude-code/src/control.rs` — `SubmitStatus`,
  `EnterStatus`, `ClaudeActivityState`, `ClaudeObservation` and the "process,
  activity and identity stay separate" doctrine
- `crates/nession-agent/src/claude_control.rs` — the observed bounds
  (`CLI_TIMEOUT` 10 s, the bounded read-back and poll windows, the composer
  capture bound) and every quoted refusal detail
- `crates/nession-claude-code/src/composer.rs` — why activity alone cannot prove
  an empty composer, and why an unrecognised screen refuses
- `crates/nession-claude-code/src/protocol/messages/v1.rs`,
  `protocol/transcript_records/v1.rs`, `protocol/transcript_record/v1.rs` —
  page/record states, cursors, `partial_tail`, `skipped`, inline budget and
  chunk ceiling
- `crates/nession-mcp/src/service.rs` — the timeout and saturation results;
  `crates/nession-common/src/config.rs` — `[mcp] tool_timeout_secs` default
- `docs/architecture/{claude-code-mcp.md,mcp.md}`

Version scope: workspace version `1.1.0`, latest release tag `v1.1.0`. The
delivery-truthfulness behaviour (read-back confirmation and the `unknown`
phase) is the shipped contract in this tree. Numeric bounds are the current
defaults and move with the code; the meaning of each phase does not. Claude
Code's own turn behaviour is upstream's and is not restated here.
