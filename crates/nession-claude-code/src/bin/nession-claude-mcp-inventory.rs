//! Generate or check this owner's section of the source-pinned MCP
//! owner-contract inventory (`#4825`).
//!
//! ```text
//! nession-claude-mcp-inventory [--check] <inventory.json>
//! ```
//!
//! Without `--check`, print the document with the `claude-code` owner replaced
//! by this build's approved contracts. With `--check`, compare the file with
//! that output and exit non-zero on drift. Other owners' sections are
//! preserved verbatim, so each capability crate can own its own section while
//! the aggregate file stays a single source-pinned document.

use std::process::ExitCode;

use nession_claude_code::skill_assets::CLAUDE_SKILL_OWNER;
use nession_claude_code::tools::{published_descriptors, RETIRED_TOOL_NAMES};
use nession_mcp::{OwnerContractSet, OWNER_CONTRACTS_SCHEMA_VERSION};
use serde_json::{json, Value};

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let check = args.first().is_some_and(|arg| arg == "--check");
    if check {
        args.remove(0);
    }
    let Some(path) = args.first().cloned() else {
        eprintln!("usage: nession-claude-mcp-inventory [--check] <inventory.json>");
        return ExitCode::from(2);
    };

    let existing = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let mut owners: Vec<Value> = existing
        .as_ref()
        .and_then(|document| document.get("owners"))
        .and_then(Value::as_array)
        .map(|owners| {
            owners
                .iter()
                .filter(|owner| {
                    owner.get("owner_id").and_then(Value::as_str) != Some(CLAUDE_SKILL_OWNER)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let section = OwnerContractSet {
        owner_id: CLAUDE_SKILL_OWNER.to_string(),
        retired_tools: RETIRED_TOOL_NAMES
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        tools: published_descriptors(),
    };
    let section = match serde_json::to_value(&section) {
        Ok(section) => section,
        Err(error) => {
            eprintln!("cannot serialize the generated owner contract set: {error}");
            return ExitCode::FAILURE;
        }
    };
    owners.push(section);
    owners.sort_by(|left, right| {
        left.get("owner_id")
            .and_then(Value::as_str)
            .cmp(&right.get("owner_id").and_then(Value::as_str))
    });

    let document = json!({
        "schema_version": OWNER_CONTRACTS_SCHEMA_VERSION,
        "owners": owners,
    });
    let rendered = match serde_json::to_string_pretty(&document) {
        Ok(rendered) => format!("{rendered}\n"),
        Err(error) => {
            eprintln!("cannot render the owner contract inventory: {error}");
            return ExitCode::FAILURE;
        }
    };

    if check {
        match std::fs::read_to_string(&path) {
            Ok(current) if current == rendered => ExitCode::SUCCESS,
            Ok(_) => {
                eprintln!(
                    "`{path}` is stale; regenerate it with `cargo run -p nession-claude-code --bin nession-claude-mcp-inventory -- {path}`"
                );
                ExitCode::FAILURE
            }
            Err(error) => {
                eprintln!("cannot read `{path}`: {error}");
                ExitCode::FAILURE
            }
        }
    } else {
        print!("{rendered}");
        ExitCode::SUCCESS
    }
}
