use crate::protocol::exit::v1::ExitArguments;
use crate::ExitOutcome;

tool!(
    "nession_coding_agent_exit",
    "Exit the verified Coding Agent runtime in a Session (<session_name> or <agent_id>:<session_name> matching agent_id) while preserving the Session shell.",
    exit,
    ExitArguments,
    ExitOutcome
);
