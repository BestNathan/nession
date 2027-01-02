use crate::protocol::status::v1::ProviderStatus;
use crate::protocol::status::v1::StatusArguments;

tool!(
    "nession_coding_agent_status",
    "Observe Coding Agent runtime candidates in a named Session. Accepts either <session_name> or <agent_id>:<session_name> matching agent_id. When bound, returns the exact ConversationRef usable directly with nession_coding_agent_get_conversation; otherwise returns binding_reason diagnostics and any last_verified_conversation_ref. When discovery.state is absent or unknown, additive readiness probe diagnostics report binary availability, version, capabilities, reason, retryable, and remediation strictly in the Session's tmux inherited environment.",
    status,
    StatusArguments,
    Vec<ProviderStatus>
);
