use crate::protocol::enter::v1::EnterArguments;
use crate::EnterOutcome;

tool!(
    "nession_coding_agent_enter",
    "Enter a new or explicitly named Coding Agent conversation in a Session (<session_name> or <agent_id>:<session_name> matching agent_id). For `provider_id = \"agy\"`, omitting `control_transport` defaults to `managed_pty` (fresh `mode=\"new\"` starts `unbound` with `binding_reason: \"pre_first_turn\"` until the first turn binds via hook/transcript readback); pass `control_transport = \"native_acp\"` for explicit headless ACP. See skill://nession-coding-agent/SKILL.md and skill://nession-agy/SKILL.md.",
    enter,
    EnterArguments,
    EnterOutcome
);
