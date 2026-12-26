use crate::protocol::cancel::v1::CancelArguments;
use crate::CancelOutcome;

tool!(
    "nession_coding_agent_cancel",
    "Request cancellation of the addressed Coding Agent turn in a Session (<session_name> or <agent_id>:<session_name> matching agent_id).",
    cancel,
    CancelArguments,
    CancelOutcome
);
