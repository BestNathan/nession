use crate::protocol::providers::v2::{ProviderEntry, ProvidersArguments};

tool!(
    "nession_coding_agent_list_providers",
    "List registered Coding Agent providers by ID and display name, with optional additive readiness probe diagnostics. Pass optional `session` (<session_name> or matching <agent_id>:<session_name>) to run bounded, non-mutating probes strictly inside that Session's tmux inherited environment without falling back to Agent daemon PATH/HOME. See skill://nession-coding-agent/SKILL.md.",
    providers,
    ProvidersArguments,
    Vec<ProviderEntry>
);
