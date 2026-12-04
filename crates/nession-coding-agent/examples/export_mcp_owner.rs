//! Emit this crate's MCP owner section for the source-pinned inventory.

fn main() -> Result<(), serde_json::Error> {
    let owner = nession_mcp::OwnerContractSet {
        owner_id: nession_coding_agent::tools::OWNER.into(),
        retired_tools: Vec::new(),
        tools: nession_coding_agent::tools::published_descriptors(),
    };
    println!("{}", serde_json::to_string_pretty(&owner)?);
    Ok(())
}
