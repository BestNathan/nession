use crate::protocol::exit::v1::ExitArguments;
use crate::ExitOutcome;

tool!(
    "nession_coding_agent_exit",
    "Exit the verified Coding Agent runtime in a Session (<session_name> or <agent_id>:<session_name> matching agent_id) while preserving the Session shell. Pass expected_conversation_ref from nession_coding_agent_status whenever the runtime is bound (omitting it on a bound runtime returns conflict; omit only when unbound).",
    exit,
    ExitArguments,
    ExitOutcome
);
