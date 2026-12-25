use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf, process::Command};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=NESSION_MCP_APPS_DIR");
    println!("cargo:rerun-if-env-changed=NESSION_MCP_APPS_SOURCE_SHA");
    let output =
        PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR missing")?).join("mcp_apps.rs");
    let Some(dir) = env::var_os("NESSION_MCP_APPS_DIR") else {
        if env::var_os("NESSION_MCP_APPS_SOURCE_SHA").is_some() {
            return Err("release MCP Apps directory is missing".into());
        }
        fs::write(output, "const APPS: &[AppResource] = &[];")?;
        return Ok(());
    };
    let dir = fs::canonicalize(dir)?;
    let manifest = dir.join("manifest.json");
    println!("cargo:rerun-if-changed={}", manifest.display());
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(manifest)?)?;
    let git = Command::new("git").args(["rev-parse", "HEAD"]).output()?;
    assert!(
        git.status.success(),
        "MCP Apps source must be an exact checkout"
    );
    let sha = String::from_utf8(git.stdout)?;
    let sha = sha.trim();
    assert_eq!(
        manifest
            .get("source_sha")
            .and_then(serde_json::Value::as_str),
        Some(sha),
        "MCP Apps source SHA mismatch"
    );
    if let Ok(expected) = env::var("NESSION_MCP_APPS_SOURCE_SHA") {
        assert_eq!(expected, sha, "release source SHA mismatch");
    }
    let entries = manifest
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .ok_or("MCP Apps entries missing")?;

    let mut code = String::from("const APPS: &[AppResource] = &[\n");
    let registered = [
        ("nession_agent_session_capture", "session-capture"),
        ("nession_agent_list_sessions", "session-list"),
        ("nession_server_list_agents", "agent-list"),
        ("nession_chrome_list", "chrome-list"),
        ("nession_chrome_tabs", "chrome-tabs"),
        ("nession_chrome_screenshot", "chrome-view"),
        ("nession_chrome_auth_status", "chrome-auth"),
    ];
    assert_eq!(
        entries.len(),
        registered.len(),
        "MCP App inventory mismatch"
    );
    for (tool, slug) in registered {
        let filename = format!("{slug}.html");
        let uri = format!("ui://nession/{filename}");
        let entry = entries
            .iter()
            .find(|entry| {
                entry.get("file").and_then(serde_json::Value::as_str) == Some(filename.as_str())
                    && entry.get("uri").and_then(serde_json::Value::as_str) == Some(uri.as_str())
            })
            .ok_or("missing registered MCP App")?;
        let path = dir.join(&filename);
        println!("cargo:rerun-if-changed={}", path.display());
        let bytes = fs::read(&path)?;
        assert!(
            bytes.len() <= 4 * 1024 * 1024 && !bytes.is_empty(),
            "MCP App size"
        );
        let digest = format!("{:x}", Sha256::digest(&bytes));
        assert_eq!(
            entry.get("sha256").and_then(serde_json::Value::as_str),
            Some(digest.as_str()),
            "MCP App digest mismatch"
        );
        let html = std::str::from_utf8(&bytes)?;
        assert!(
            html.starts_with("<!doctype html>")
                && html.contains("<script")
                && !html.contains("<script src=")
                && !html.contains("<link rel=\"stylesheet\""),
            "invalid MCP App HTML"
        );
        // Embed the verified copy, not a subsequently replaced input file.
        let verified_path = output.with_file_name(filename);
        fs::write(&verified_path, bytes)?;
        let uri = format!("{uri}?sha256={digest}");
        code.push_str(&format!(
            "AppResource {{ tool: {tool:?}, uri: {uri:?}, html: include_str!({verified_path:?}) }},\n"
        ));
    }
    code.push_str("];");
    fs::write(output, code)?;
    Ok(())
}
