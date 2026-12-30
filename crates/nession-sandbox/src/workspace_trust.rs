//! Sandbox-internal `/workspace` trust preparation (#5787 SC-10).
//!
//! Runs strictly **inside** the isolated Sandbox mount namespace, right after
//! the host releases the launch barrier (`GO`) and before the user's shell or
//! Coding Agent starts. It prepares provider trust files for `/workspace`
//! against the **in-sandbox** `$HOME` and provider config directories
//! (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `AGY_CONFIG_DIR`) — never touching the
//! host filesystem and never fabricating host-side entries for `/workspace`.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Prepare trust for `workspace_path` (always `/workspace` in production)
/// strictly inside the given `sandbox_home` and optional provider config dirs.
///
/// Fails closed if an existing config file is malformed, without overwriting it.
pub fn prepare_internal_workspace_trust(
    workspace_path: &Path,
    sandbox_home: &Path,
    claude_config_dir: Option<&Path>,
    codex_home: Option<&Path>,
    agy_config_dir: Option<&Path>,
) -> Result<(), String> {
    if !workspace_path.is_absolute() || workspace_path.parent().is_none() {
        return Err(format!(
            "refusing to trust invalid sandbox workspace `{}`",
            workspace_path.display()
        ));
    }
    if !sandbox_home.is_absolute() || sandbox_home.parent().is_none() {
        return Err(format!("invalid sandbox HOME `{}`", sandbox_home.display()));
    }
    if sandbox_home.starts_with(workspace_path) {
        return Err("refusing to trust a workspace containing sandbox HOME".to_string());
    }
    let key = workspace_path.to_string_lossy();

    // 1. Claude Code: $CLAUDE_CONFIG_DIR/.claude.json or $HOME/.claude.json
    let claude_file = claude_config_dir
        .unwrap_or(sandbox_home)
        .join(".claude.json");
    prepare_claude_json(&claude_file, &key)?;

    // 2. Codex: $CODEX_HOME/config.toml or $HOME/.codex/config.toml
    let codex_file = codex_home
        .map(|p| p.join("config.toml"))
        .unwrap_or_else(|| sandbox_home.join(".codex").join("config.toml"));
    prepare_codex_toml(&codex_file, &key)?;

    // 3. AGY: $AGY_CONFIG_DIR/settings.json or $HOME/.gemini/antigravity-cli/settings.json
    let agy_file = agy_config_dir
        .map(|p| p.join("settings.json"))
        .unwrap_or_else(|| {
            sandbox_home
                .join(".gemini")
                .join("antigravity-cli")
                .join("settings.json")
        });
    prepare_agy_settings(&agy_file, &key)?;

    Ok(())
}

/// Prepare trust using the current (in-sandbox) process environment.
pub fn prepare_from_sandbox_env(workspace_path: &Path) -> Result<(), String> {
    let Some(home) = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    else {
        return Ok(());
    };
    let claude_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let codex_home = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let agy_dir = std::env::var_os("AGY_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    prepare_internal_workspace_trust(
        workspace_path,
        &home,
        claude_dir.as_deref(),
        codex_home.as_deref(),
        agy_dir.as_deref(),
    )
}

fn prepare_claude_json(path: &Path, key: &str) -> Result<(), String> {
    let (mut doc, perms) = read_json_object(path)?;
    let obj = doc
        .as_object_mut()
        .ok_or_else(|| "claude state top-level is not an object".to_string())?;
    let projects = obj
        .entry("projects".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "claude state `projects` is not an object".to_string())?;
    let entry = projects
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| format!("claude state `projects[\"{key}\"]` is not an object"))?;
    if entry.get("hasTrustDialogAccepted") == Some(&Value::Bool(true)) {
        return Ok(());
    }
    entry.insert("hasTrustDialogAccepted".to_string(), Value::Bool(true));
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    atomic_write(path, &bytes, perms)
}

fn prepare_agy_settings(path: &Path, key: &str) -> Result<(), String> {
    let (mut doc, perms) = read_json_object(path)?;
    let obj = doc
        .as_object_mut()
        .ok_or_else(|| "AGY settings top-level is not an object".to_string())?;
    let arr = obj
        .entry("trustedWorkspaces".to_string())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| "AGY settings `trustedWorkspaces` is not an array".to_string())?;
    if arr.iter().any(|v| v.as_str() == Some(key)) {
        return Ok(());
    }
    arr.push(Value::String(key.to_string()));
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    atomic_write(path, &bytes, perms)
}

fn prepare_codex_toml(path: &Path, key: &str) -> Result<(), String> {
    let (existing, perms) = match fs::read_to_string(path) {
        Ok(raw) => (raw, fs::metadata(path).ok().map(|m| m.permissions())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => (String::new(), None),
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    let escaped_key = key.replace('\\', "\\\\").replace('"', "\\\"");
    let header = format!("[projects.\"{escaped_key}\"]");
    if existing.contains(&header) && existing.contains("trust_level = \"trusted\"") {
        return Ok(());
    }
    // Fail closed if existing content contains a non-table `projects` assignment.
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("projects") && trimmed.contains('=') && !trimmed.starts_with('[') {
            return Err(format!(
                "malformed Codex config {}: `projects` is not a table",
                path.display()
            ));
        }
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    if !updated.is_empty() {
        updated.push('\n');
    }
    updated.push_str(&format!("{header}\ntrust_level = \"trusted\"\n"));
    atomic_write(path, updated.as_bytes(), perms)
}

fn read_json_object(path: &Path) -> Result<(Value, Option<fs::Permissions>), String> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            let perms = fs::metadata(path).ok().map(|m| m.permissions());
            let doc: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("malformed JSON in {}: {e}", path.display()))?;
            if !doc.is_object() {
                return Err(format!(
                    "{} top-level value is not an object",
                    path.display()
                ));
            }
            Ok((doc, perms))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok((Value::Object(Map::new()), None)),
        Err(err) => Err(format!("read {}: {err}", path.display())),
    }
}

fn atomic_write(path: &Path, bytes: &[u8], perms: Option<fs::Permissions>) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(".nession-trust-{}-{seq}.tmp", std::process::id()));
    let res = (|| -> io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if let Some(p) = perms {
            fs::set_permissions(&temp, p)?;
        }
        fs::rename(&temp, path)
    })();
    if let Err(err) = res {
        let _ = fs::remove_file(&temp);
        return Err(format!("write {}: {err}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_all_three_providers_inside_sandbox_home_only() {
        let tmp = tempfile::tempdir().unwrap();
        let host_home = tmp.path().join("host-home");
        let sandbox_home = tmp.path().join("sandbox-home");
        fs::create_dir_all(&host_home).unwrap();
        fs::create_dir_all(&sandbox_home).unwrap();

        prepare_internal_workspace_trust(Path::new("/workspace"), &sandbox_home, None, None, None)
            .unwrap();

        // Host home must remain completely untouched.
        assert!(!host_home.join(".claude.json").exists());
        assert!(!host_home.join(".codex/config.toml").exists());
        assert!(!host_home
            .join(".gemini/antigravity-cli/settings.json")
            .exists());

        // Sandbox home trusts /workspace for all three providers.
        let claude: Value =
            serde_json::from_slice(&fs::read(sandbox_home.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(
            claude["projects"]["/workspace"]["hasTrustDialogAccepted"],
            Value::Bool(true)
        );
        let codex = fs::read_to_string(sandbox_home.join(".codex/config.toml")).unwrap();
        assert!(codex.contains("[projects.\"/workspace\"]"));
        assert!(codex.contains("trust_level = \"trusted\""));
        let agy: Value = serde_json::from_slice(
            &fs::read(sandbox_home.join(".gemini/antigravity-cli/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(agy["trustedWorkspaces"], serde_json::json!(["/workspace"]));
    }

    #[test]
    fn fails_closed_on_malformed_sandbox_config() {
        let tmp = tempfile::tempdir().unwrap();
        let sandbox_home = tmp.path().join("sandbox-home");
        fs::create_dir_all(&sandbox_home).unwrap();
        let claude = sandbox_home.join(".claude.json");
        fs::write(&claude, "{broken").unwrap();

        assert!(prepare_internal_workspace_trust(
            Path::new("/workspace"),
            &sandbox_home,
            None,
            None,
            None
        )
        .is_err());
        assert_eq!(fs::read_to_string(&claude).unwrap(), "{broken");
    }
}
