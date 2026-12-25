use crate::protocol::submit::v1::SubmitArguments;
use crate::SubmitOutcome;

tool!(
    "nession_coding_agent_submit",
    "Preferred prompt submission to a verified Coding Agent runtime in a Session (<session_name> or <agent_id>:<session_name> matching agent_id). Read the addressed conversation to confirm a new matching user message or correlated progress; reconcile the same operation_request_id before retrying.",
    submit,
    SubmitArguments,
    SubmitOutcome
);
