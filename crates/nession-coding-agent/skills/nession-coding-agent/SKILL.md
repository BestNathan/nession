---
name: nession-coding-agent
description: Observe and control a supported coding agent in its Nession Session and read authorized conversations.
---

# Coding agents in a Nession Session

Address each call to its owning `agent_id`. Use
`nession_coding_agent_list_providers` for registered IDs and display names.
Use `nession_coding_agent_status` with a Session to identify the current runtime
and binding. Call the operation directly and handle Unsupported if the adapter
cannot perform it.

Use `nession_coding_agent_enter` to start a new interactive TUI or resume an
explicit conversation. Use the verified Session incarnation, runtime instance,
provider and conversation for `nession_coding_agent_submit`,
`nession_coding_agent_cancel` and `nession_coding_agent_exit`. Assign each
intended action an `operation_request_id` and retain it while reconciling a
timeout. Confirm runtime state or conversation progress before resubmitting.

`input_dispatched` reports terminal delivery. Read provider evidence through
`nession_coding_agent_get_conversation` to confirm prompt acceptance or observed
progress. Use `nession_coding_agent_list_conversations` with the authorized
default storage scope to find inactive conversations. Supply either a Session
context or an opaque `storage_scope_id` to select another authorized scope.
Read a page with the exact `conversation_ref` returned by the list. When the provider reports
structured history unsupported, `nession_agent_session_capture` can show the
terminal and `nession_agent_session_input` provides explicit raw input.
