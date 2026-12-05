use crate::protocol::cancel::v1::CancelArguments;
use crate::CancelOutcome;

tool!(
    "nession_coding_agent_cancel",
    "Request cancellation of the addressed Coding Agent turn.",
    cancel,
    CancelArguments,
    CancelOutcome
);
