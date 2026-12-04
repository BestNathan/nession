use crate::protocol::providers::v1::ProvidersArguments;
use crate::ProviderDescriptor;

tool!(
    "nession_coding_agent_list_providers",
    "List registered Coding Agent providers and their current capabilities.",
    providers,
    ProvidersArguments,
    Vec<ProviderDescriptor>
);
