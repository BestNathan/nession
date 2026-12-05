---
name: nession-coding-agent
description: Observe and control a supported coding agent in its Nession Session and read authorized conversations.
---

# Coding agents in a Nession Session

Address each call to its owning `agent_id`. Use
`nession_coding_agent_list_providers` to inspect available operations and
`nession_coding_agent_status` to identify the current runtime and binding.

Use `nession_coding_agent_enter` to start a new interactive TUI or resume an
explicit conversation. Use the verified Session incarnation, runtime instance,
provider and conversation for `nession_coding_agent_submit`,
`nession_coding_agent_cancel` and `nession_coding_agent_exit`. Assign each
intended action an `operation_request_id` and retain it while reconciling a
timeout. Confirm runtime state or conversation progress before resubmitting.

`input_dispatched` reports terminal delivery. Read provider evidence through
`nession_coding_agent_get_conversation` to confirm prompt acceptance or observed
progress. Use `nession_coding_agent_list_conversations` with the authorized
history scope to find inactive conversations. When the provider reports
structured history unsupported, `nession_agent_session_capture` can show the
terminal and `nession_agent_session_input` provides explicit raw input.
