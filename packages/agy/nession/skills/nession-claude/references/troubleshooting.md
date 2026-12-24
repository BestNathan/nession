---
name: nession-claude
description: SOP for diagnosing Claude-specific refusals, mixed-version incompatibilities, Workspace Trust failures, pending/ambiguous reads, and dirty composer states.
---

# Claude Troubleshooting

For general MCP connection, auth, and error-kind diagnostics, see the core
`nession` troubleshooting reference (`skill://nession/references/troubleshooting.md`).

## 1. Mixed-version or unreachable targets

- `unsupported` with `reason: "tool_contract_incompatible"` or
  `"tool_not_advertised"`: the target Agent's Claude capability does not match
  the canonical contract. Upgrade that Agent or address a compatible Agent; do
  not retry the same target.
- `unavailable` (`agent_offline` / `agent_unknown`): check
  `nession_server_list_agents` for liveness; never assume a missing Agent means
  conversations were deleted.

## 2. Target validation refusals

- Foreign `agent_id` or bare `session_name` (instead of
  `agent_id:session_name`): pass the exact owning `agent_id` and canonical
  `session_id`.
- `mode: "new"` with `conversation_id` or `mode: "resume"` without
  `conversation_id`: fix arguments to match the advertised schema.

## 3. Claude not installed, unobservable, or untrusted

- `observation: "absent"`: `claude` is not in the Session's observed `PATH`.
- `observation: "unsupported"` / `"cannot_observe"`: CLI lacks probe support or
  returned unreadable output; never treat as `idle`.
- `enter` refused on Workspace Trust: trust preparation failed (unresolvable
  cwd, unexpected `.claude.json` shape, or Sandbox execution). Inspect the
  Session's environment and cwd before retrying.

## 4. `submit` refused or `unknown`

- **Not idle / mismatched `conversation_id`**: call `nession_claude_status` and
  wait for `idle` or address the verified `conversation_id`.
- **Dirty composer / dialog on screen**: unsubmitted text, paste placeholder,
  or a permission/startup dialog is blocking ready state. Never force past it;
  reconcile at the terminal or obtain operator action.
- **`unknown` delivery or timeout**: call `nession_claude_status` and
  `nession_claude_get_conversation` before retrying to prevent duplicate
  submissions.

## 5. Conversation read states

- `state: "pending"`: conversation ID is known but its transcript file has not
  materialized yet; re-read later without falling back to an older
  conversation.
- `state: "ambiguous"`: the same `conversation_id` exists in multiple
  authorized locations or Agents; pass an explicit `agent_id` or location.
- `coverage.complete: false` / `state: "unavailable"`: some Agents could not
  be reached during a distributed read; do not report the conversation as
  deleted or absent.
- `listing_changed`: restart pagination from the newest page (`cursor`
  omitted).
