use crate::protocol::submit::v1::SubmitArguments;
use crate::SubmitOutcome;

tool!(
    "nession_coding_agent_submit",
    "Submit literal text to a verified Coding Agent runtime.",
    submit,
    SubmitArguments,
    SubmitOutcome
);
