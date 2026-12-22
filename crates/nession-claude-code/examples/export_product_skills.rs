//! Build-only export of the approved Skill owners for the public product plugin.
use std::io;

use anyhow::{ensure, Result};
use nession_mcp::{skills::compose, McpSkillPackage};

fn main() -> Result<()> {
    let contributions = [
        nession_mcp::skill_assets::core_contribution(),
        nession_coding_agent::skill_assets::coding_agent_contribution(),
        nession_claude_code::skill_assets::claude_contribution(),
        nession_agy::skill_assets::agy_contribution(),
        nession_chrome::skill_assets::chrome_contribution(),
    ];
    let catalog = compose(&contributions)?;
    ensure!(
        catalog.exclusions().is_empty() && catalog.len() == contributions.len(),
        "conflicting product Skill contributions"
    );
    let packages: Vec<_> = catalog
        .packages()
        .iter()
        .map(McpSkillPackage::to_payload)
        .collect();
    serde_json::to_writer(io::stdout().lock(), &packages)?;
    Ok(())
}
