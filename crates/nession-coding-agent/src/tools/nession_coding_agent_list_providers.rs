use crate::protocol::providers::v2::ProvidersArguments;
use crate::ProviderDescriptor;

tool!(
    "nession_coding_agent_list_providers",
    "List registered Coding Agent providers by ID and display name. See skill://nession-coding-agent/SKILL.md.",
    providers,
    ProvidersArguments,
    Vec<ProviderDescriptor>
);
