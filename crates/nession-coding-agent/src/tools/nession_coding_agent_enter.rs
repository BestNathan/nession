use crate::protocol::enter::v1::EnterArguments;
use crate::EnterOutcome;

tool!(
    "nession_coding_agent_enter",
    "Enter a new or explicitly named Coding Agent conversation in a Session (<session_name> or <agent_id>:<session_name> matching agent_id). See skill://nession-coding-agent/SKILL.md.",
    enter,
    EnterArguments,
    EnterOutcome
);
