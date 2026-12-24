---
name: nession-claude
description: SOP for observing Claude status, entering/resuming conversations, submitting prompts with read-back confirmation, and recovering from timeouts or unknown delivery.
---

# Interacting with Claude in Nession

## 1. Observe status

Call `nession_claude_status` with explicit `agent_id` and `session_id`:

- `process`: `running` | `not_running` | `unknown`
- `activity`: `busy` | `waiting` | `idle` | `unknown`
- `waiting_for`: dialog/permission reason when `waiting`
- `conversation_id`: verified bound conversation ID, or `null`
- `observation`: `verified` | `absent` | `unsupported` | `cannot_observe` | `unknown`
- `detail`, `observed_at`

`idle` does not prove the composer is empty or that the last answer belongs to
your prompt.

## 2. Enter or resume a conversation

1. Confirm operator approval before launching Claude, clearing a live
   conversation, or switching conversations.
2. Call `nession_claude_enter` with `mode: "new"` (omitting `conversation_id`)
   or `mode: "resume"` (with an explicit `conversation_id`).
3. Interpret `status`:
   - `entered`: verified conversation identity is ready.
   - `pending`: transition started but transcript/identity not yet settled;
     re-read `nession_claude_status` before submitting.
   - `refused`: nothing was sent; read `detail`.

## 3. Submit a prompt and verify read-back

`nession_claude_submit` requires `agent_id`, `session_id`, verified
`conversation_id`, and a single-line `prompt`.

Preconditions enforced by the Agent (refusal changes nothing):

- `observation: "verified"`, `process: "running"`, and `activity: "idle"`.
- Verified `conversation_id` matches your argument.
- Read-back baseline is available and the input composer is verifiably ready
  (empty, no startup/provider dialog).

Delivery phases:

- `input_sent`: confirmed by read-back — the exact user message was newly
  recorded in the addressed conversation after the pre-send baseline. Does not
  mean Claude finished answering.
- `refused`: precondition failed; nothing sent.
- `unknown`: keys were sent but read-back did not confirm within the
  verification window. **Never blind-retry**; reconcile first.

## 4. Read the conversation result

1. Call `nession_claude_get_conversation` with the same `conversation_id` (omit
   `cursor` for the newest page; pass `next_cursor` for older pages).
2. Check `state` (`ready`, `pending`, `not_found`, `ambiguous`, `unavailable`,
   `error`), `partial_tail`, and `skipped`. If `listing_changed` occurs,
   restart pagination without a cursor.
3. Check `nession_claude_status`: `busy` means still working; `waiting` with
   `waiting_for` requires human interaction.

## 5. Timeout and recovery SOP

Outer MCP deadlines, Server broker deadlines, and inner CLI/verification polls
nest. A timeout does **not** undo an in-flight `enter` or `submit`.

After any timeout or `unknown`:

1. Call `nession_claude_status` to check process, activity, and
   `conversation_id`.
2. Call `nession_claude_get_conversation` to check whether your exact prompt
   was recorded or a reply started.
3. If the prompt is present, do **not** resubmit.
4. If the prompt is absent and a follow-up submit refuses with a dirty composer
   (for example a lost Enter or paste placeholder), stop and reconcile via
   operator inspection or authorized Capture → Input → Capture rather than
   retyping blindly.
