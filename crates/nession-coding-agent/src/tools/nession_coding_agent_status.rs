use crate::protocol::status::v1::ProviderStatus;
use crate::protocol::status::v1::StatusArguments;

tool!(
    "nession_coding_agent_status",
    "Observe Coding Agent runtime candidates in a named Session.",
    status,
    StatusArguments,
    Vec<ProviderStatus>
);
