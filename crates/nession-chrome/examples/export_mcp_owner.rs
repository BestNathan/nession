//! Emit this crate's MCP owner section for the source-pinned inventory.

#[cfg(unix)]
fn main() -> Result<(), serde_json::Error> {
    let owner = nession_mcp::OwnerContractSet {
        owner_id: nession_chrome::tools::OWNER.into(),
        retired_tools: Vec::new(),
        tools: nession_chrome::tools::published_descriptors(),
    };
    println!("{}", serde_json::to_string_pretty(&owner)?);
    Ok(())
}

#[cfg(not(unix))]
fn main() {}
