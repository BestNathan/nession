use crate::protocol::providers::v2::ProvidersArguments;
use crate::ProviderDescriptor;

tool!(
    "nession_coding_agent_list_providers",
    "List registered Coding Agent providers by ID and display name.",
    providers,
    ProvidersArguments,
    Vec<ProviderDescriptor>
);
