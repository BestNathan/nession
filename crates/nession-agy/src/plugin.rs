//! Nession-owned Antigravity CLI (`agy`) observation plugin (#5691).
//!
//! Writes a namespaced `nession-agy-observation` plugin bundle containing:
//! - `plugin.json`
//! - `hooks.json` (`SessionStart`, `PreInvocation`, `PostInvocation`, `Stop` as
//!   flat handler arrays, plus matcher-wrapped `PreToolUse` and `PostToolUse`)
//! - `scripts/record-binding.sh` (inert outside a Nession Session)
//!
//! Never mutates user/global `hooks.json` entries directly. Registration runs
//! non-fatally through the native `agy plugin install` / `enable` commands.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::binding::{render_observation_hook_script, OBSERVATION_HOOK_NAME};

/// Canonical plugin name owned by Nession inside AGY.
pub const PLUGIN_NAME: &str = OBSERVATION_HOOK_NAME;

/// Workspace-synced version so AGY refreshes the plugin on every upgrade.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// One rendered file inside the plugin bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginFile {
    pub path: PathBuf,
    pub contents: String,
}

/// Render the plugin manifest, lifecycle hooks config, and observation hook
/// script. Matches the `agy 1.6.4` schema verified by `agy plugin validate --strict`.
pub fn render(version: &str, hook_command: &Path) -> Vec<PluginFile> {
    let manifest = json!({
        "$schema": "https://antigravity.google/schemas/v1/plugin.json",
        "name": PLUGIN_NAME,
        "displayName": "Nession AGY Observation",
        "version": version,
        "description": "Reports AGY lifecycle observation events to the owning Nession Agent. Inert outside a Nession Session."
    });

    let command_str = hook_command.to_string_lossy().to_string();
    let handler = json!([{
        "type": "command",
        "command": command_str,
        "timeout": 5
    }]);
    let tool_handler = json!([{
        "matcher": "*",
        "hooks": handler
    }]);
    let hooks = json!({
        PLUGIN_NAME: {
            "enabled": true,
            "SessionStart": handler,
            "PreInvocation": handler,
            "PostInvocation": handler,
            "PreToolUse": tool_handler,
            "PostToolUse": tool_handler,
            "Stop": handler,
        }
    });

    vec![
        PluginFile {
            path: PathBuf::from("plugin.json"),
            contents: format!(
                "{}\n",
                serde_json::to_string_pretty(&manifest).unwrap_or_default()
            ),
        },
        PluginFile {
            path: PathBuf::from("hooks.json"),
            contents: format!(
                "{}\n",
                serde_json::to_string_pretty(&hooks).unwrap_or_default()
            ),
        },
        PluginFile {
            path: PathBuf::from("scripts/record-binding.sh"),
            contents: render_observation_hook_script().to_string(),
        },
    ]
}

/// Canonical plugin directory inside `agent_state_dir`.
pub fn root_in(agent_state_dir: &Path) -> PathBuf {
    agent_state_dir.join("agy-integration")
}

/// Atomically write the plugin tree into `agent_state_dir/agy-integration`.
pub fn write_into(agent_state_dir: &Path, version: &str) -> std::io::Result<PathBuf> {
    let root = root_in(agent_state_dir);
    let staging = agent_state_dir.join(format!(".{PLUGIN_NAME}.staging"));
    let hook_abs = root.join("scripts/record-binding.sh");

    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }

    for file in render(version, &hook_abs) {
        let target = staging.join(&file.path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, file.contents)?;
    }

    make_executable(&staging.join("scripts/record-binding.sh"))?;

    if root.exists() {
        std::fs::remove_dir_all(&root)?;
    }
    if let Some(parent) = root.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&staging, &root)?;
    Ok(root)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms)
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Outcome of attempting to register the observation plugin with local `agy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    Ready,
    Unavailable(String),
}

/// Non-fatal registration via `agy plugin install` and `agy plugin enable`.
/// Missing `agy` or unsupported CLI subcommands degrade cleanly without failing
/// Agent startup.
pub async fn reconcile(plugin_root: &Path) -> Installed {
    let install = tokio::process::Command::new("agy")
        .args(["plugin", "install"])
        .arg(plugin_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await;

    match install {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Installed::Unavailable("agy binary not found on PATH".to_string());
        }
        Err(err) => {
            return Installed::Unavailable(format!("failed to execute agy plugin install: {err}"));
        }
        Ok(out) if !out.status.success() => {
            let detail = String::from_utf8_lossy(&out.stderr);
            return Installed::Unavailable(format!(
                "agy plugin install exited {}: {}",
                out.status,
                detail.trim()
            ));
        }
        Ok(_) => {}
    }

    let enable = tokio::process::Command::new("agy")
        .args(["plugin", "enable", PLUGIN_NAME])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await;

    match enable {
        Ok(out) if out.status.success() => Installed::Ready,
        Ok(out) => Installed::Unavailable(format!(
            "agy plugin enable exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(err) => Installed::Unavailable(format!("failed to execute agy plugin enable: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_expected_plugin_manifest_hooks_and_inert_script() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = write_into(dir.path(), "1.6.0").expect("write plugin");
        assert!(root.join("plugin.json").is_file());
        assert!(root.join("hooks.json").is_file());
        let script_path = root.join("scripts/record-binding.sh");
        assert!(script_path.is_file());

        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("plugin.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["name"], PLUGIN_NAME);
        assert_eq!(manifest["version"], "1.6.0");

        let hooks: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("hooks.json")).unwrap())
                .unwrap();
        let entry = &hooks[PLUGIN_NAME];
        assert_eq!(entry["enabled"], true);
        for event in ["SessionStart", "PreInvocation", "PostInvocation", "Stop"] {
            assert_eq!(entry[event][0]["type"], "command");
            assert_eq!(
                entry[event][0]["command"],
                script_path.to_string_lossy().as_ref()
            );
        }
        for event in ["PreToolUse", "PostToolUse"] {
            assert_eq!(entry[event][0]["matcher"], "*");
            assert_eq!(entry[event][0]["hooks"][0]["type"], "command");
            assert_eq!(
                entry[event][0]["hooks"][0]["command"],
                script_path.to_string_lossy().as_ref()
            );
        }

        let script = std::fs::read_to_string(&script_path).unwrap();
        assert!(script.contains("umask 077"));
        assert!(script.contains("NESSION_SESSION_ID"));
        assert!(script.contains("NESSION_SESSION_INSTANCE_ID"));
        assert!(script.contains("NESSION_AGY_BINDING_HISTORY"));
    }

    #[cfg(unix)]
    #[test]
    fn observation_hook_script_is_inert_outside_session_and_appends_single_line_inside() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let dir = tempfile::tempdir().expect("tempdir");
        let root = write_into(dir.path(), "1.6.0").expect("write plugin");
        let script_path = root.join("scripts/record-binding.sh");
        let log_path = dir.path().join("history.jsonl");

        // 1. Outside a Nession Session -> does nothing, does not create file.
        let mut outside = Command::new(&script_path)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn outside");
        outside
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"{\"hookEventName\":\"SessionStart\"}")
            .unwrap();
        let out = outside.wait_with_output().expect("wait outside");
        assert!(out.status.success());
        assert!(out.stdout.is_empty());
        assert!(!log_path.exists());

        // 2. Inside a Nession Session -> appends exactly one JSONL line, empty stdout.
        let mut inside = Command::new(&script_path)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("NESSION_SESSION_ID", "s1")
            .env("NESSION_SESSION_INSTANCE_ID", "inst-1")
            .env("NESSION_AGY_BINDING_HISTORY", &log_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn inside");
        inside
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"{\"hookEventName\":\"SessionStart\",\n\"conversationId\":\"11111111-2222-3333-4444-555555555555\"}")
            .unwrap();
        let out = inside.wait_with_output().expect("wait inside");
        assert!(out.status.success());
        assert!(out.stdout.is_empty());

        let content = std::fs::read_to_string(&log_path).expect("read log");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 1);
        let parsed: serde_json::Value = serde_json::from_str(lines[0]).expect("valid json line");
        assert_eq!(
            parsed["conversationId"],
            "11111111-2222-3333-4444-555555555555"
        );
        assert_eq!(parsed["nession_session_instance_id"], "inst-1");
        assert!(parsed["hook_pid"].as_u64().is_some());
        assert!(parsed["ppid"].as_u64().is_some());
        assert!(parsed["observed_at_ms"].as_u64().is_some());
        assert!(content.len() <= 4096);
    }
}
