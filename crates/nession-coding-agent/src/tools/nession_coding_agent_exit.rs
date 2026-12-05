use crate::protocol::exit::v1::ExitArguments;
use crate::ExitOutcome;

tool!(
    "nession_coding_agent_exit",
    "Exit the verified Coding Agent runtime while preserving the Session shell.",
    exit,
    ExitArguments,
    ExitOutcome
);
