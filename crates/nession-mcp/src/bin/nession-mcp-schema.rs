//! Public, single-source canonical MCP Tool catalog exporter covering all 64
//! advertised baseline and extension tools plus retired tombstones (`#5819`).
//!
//! Usage:
//!   nession-mcp-schema                 # write pretty JSON to stdout
//!   nession-mcp-schema --write <path>  # write canonical JSON file
//!   nession-mcp-schema --check <path>  # fail non-zero on drift

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let document = match nession_mcp::canonical::build_canonical_catalog_document() {
        Ok(doc) => doc,
        Err(error) => {
            eprintln!("failed to build canonical MCP catalog: {error}");
            return ExitCode::FAILURE;
        }
    };
    let rendered = match serde_json::to_string_pretty(&document) {
        Ok(text) => format!("{text}\n"),
        Err(error) => {
            eprintln!("failed to serialize canonical MCP catalog: {error}");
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
                println!(
                    "wrote {} tools to {path}",
                    document
                        .get("tool_count")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0)
                );
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("failed to write `{path}`: {error}");
                ExitCode::FAILURE
            }
        },
        [flag, path] if flag == "--check" => match std::fs::read_to_string(path) {
            Ok(existing) if existing == rendered => ExitCode::SUCCESS,
            Ok(_) => {
                eprintln!(
                    "`{path}` is stale; regenerate with `cargo run -p nession-mcp --bin nession-mcp-schema -- --write {path}`"
                );
                ExitCode::FAILURE
            }
            Err(error) => {
                eprintln!("failed to read `{path}`: {error}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("usage: nession-mcp-schema [--write <path> | --check <path>]");
            ExitCode::from(2)
        }
    }
}
