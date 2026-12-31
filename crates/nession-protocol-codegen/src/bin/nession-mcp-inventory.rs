//! Unified single-command generator for `crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`
//! covering all 3 extension owners (`claude-code`, `nession-chrome`, `nession-coding-agent`)
//! (`#5819`).
//!
//! Usage:
//!   nession-mcp-inventory --write <path>
//!   nession-mcp-inventory --check <path>

use std::process::ExitCode;

use nession_mcp::{OwnerContractSet, OwnerContractsDocument, OWNER_CONTRACTS_SCHEMA_VERSION};

fn build_document() -> OwnerContractsDocument {
    let mut owners = vec![
        OwnerContractSet {
            owner_id: nession_claude_code::skill_assets::CLAUDE_SKILL_OWNER.to_string(),
            retired_tools: nession_claude_code::tools::RETIRED_TOOL_NAMES
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
            tools: nession_claude_code::tools::published_descriptors(),
        },
        OwnerContractSet {
            owner_id: nession_chrome::tools::OWNER.to_string(),
            retired_tools: nession_chrome::tools::RETIRED_TOOL_NAMES
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
            tools: nession_chrome::tools::published_descriptors(),
        },
        OwnerContractSet {
            owner_id: nession_coding_agent::tools::OWNER.to_string(),
            retired_tools: Vec::new(),
            tools: nession_coding_agent::tools::published_descriptors(),
        },
    ];
    owners.sort_by(|left, right| left.owner_id.cmp(&right.owner_id));
    OwnerContractsDocument {
        schema_version: OWNER_CONTRACTS_SCHEMA_VERSION,
        owners,
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let document = build_document();
    let rendered = match serde_json::to_string_pretty(&document) {
        Ok(text) => format!("{text}\n"),
        Err(error) => {
            eprintln!("cannot serialize owner contracts inventory: {error}");
            return ExitCode::FAILURE;
        }
    };

    match args.as_slice() {
        [] => {
            print!("{rendered}");
            ExitCode::SUCCESS
        }
        [flag, path] if flag == "--write" => match std::fs::write(path, rendered) {
            Ok(()) => {
                let count: usize = document.owners.iter().map(|o| o.tools.len()).sum();
                println!(
                    "wrote {} owner(s) / {count} extension tool(s) to {path}",
                    document.owners.len()
                );
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("cannot write `{path}`: {error}");
                ExitCode::FAILURE
            }
        },
        [flag, path] if flag == "--check" => match std::fs::read_to_string(path) {
            Ok(existing) if existing == rendered => ExitCode::SUCCESS,
            Ok(_) => {
                eprintln!(
                    "`{path}` is stale; regenerate with `cargo run -p nession-protocol-codegen --bin nession-mcp-inventory -- --write {path}`"
                );
                ExitCode::FAILURE
            }
            Err(error) => {
                eprintln!("cannot read `{path}`: {error}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("usage: nession-mcp-inventory [--write <path> | --check <path>]");
            ExitCode::from(2)
        }
    }
}
