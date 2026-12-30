//! AGY Workspace Trust adapter (#5787).
//!
//! Manages exact `<canonical_cwd>` entries in `trustedWorkspaces` inside
//! `$AGY_CONFIG_DIR/settings.json` (default
//! `$HOME/.gemini/antigravity-cli/settings.json`) under an advisory `flock` +
//! atomic temp-file rename (`0600` for new files).
//!
//! Retains `AgyPtyLaunchSpec`'s inline `--settings` (`altScreenMode: "never"`)
//! untouched as defense-in-depth for managed launches.

use std::fs;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use nession_coding_agent::workspace_trust::{
    atomic_write_file, authorize_trust_path, resolve_config_file, with_advisory_flock,
    TrustOutcome, UntrustOutcome, WorkspaceTrustAdapter, WorkspaceTrustContext,
    WorkspaceTrustError,
};
use serde_json::{Map, Value};

pub const AGY_TRUST_PROVIDER_ID: &str = "agy";
const TRUSTED_WORKSPACES_KEY: &str = "trustedWorkspaces";

/// AGY implementation of [`WorkspaceTrustAdapter`].
#[derive(Debug, Default, Clone)]
pub struct AgyWorkspaceTrustAdapter;

impl AgyWorkspaceTrustAdapter {
    pub fn new() -> Self {
        Self
    }

    fn resolve_settings_path(ctx: &WorkspaceTrustContext) -> Result<PathBuf, WorkspaceTrustError> {
        if let Some(dir) = ctx.env_var("AGY_CONFIG_DIR") {
            let p = PathBuf::from(dir);
            if !p.is_absolute() {
                return Err(WorkspaceTrustError::Invalid(
                    "AGY_CONFIG_DIR must be an absolute path".to_string(),
                ));
            }
            return Ok(p.join("settings.json"));
        }
        let home = ctx.resolved_home().ok_or_else(|| {
            WorkspaceTrustError::Unavailable("neither AGY_CONFIG_DIR nor HOME is set".to_string())
        })?;
        if !home.is_absolute() {
            return Err(WorkspaceTrustError::Invalid(
                "HOME must be an absolute path".to_string(),
            ));
        }
        Ok(home
            .join(".gemini")
            .join("antigravity-cli")
            .join("settings.json"))
    }
}

#[async_trait]
impl WorkspaceTrustAdapter for AgyWorkspaceTrustAdapter {
    fn provider_id(&self) -> &'static str {
        AGY_TRUST_PROVIDER_ID
    }

    async fn trust_workspace(
        &self,
        ctx: &WorkspaceTrustContext,
    ) -> Result<TrustOutcome, WorkspaceTrustError> {
        let home = ctx.resolved_home();
        let canonical = authorize_trust_path(
            &ctx.canonical_working_dir,
            home.as_deref(),
            ctx.worktree_base_root.as_deref(),
            true,
        )?;
        let settings_path = Self::resolve_settings_path(ctx)?;
        let key = canonical.to_string_lossy().into_owned();
        let key_clone = key.clone();

        tokio::task::spawn_blocking(move || trust_sync(&settings_path, &key_clone))
            .await
            .map_err(|e| WorkspaceTrustError::WriteFailed(format!("trust task failed: {e}")))?
    }

    async fn untrust_workspace(
        &self,
        ctx: &WorkspaceTrustContext,
    ) -> Result<UntrustOutcome, WorkspaceTrustError> {
        let home = ctx.resolved_home();
        let canonical = authorize_trust_path(
            &ctx.canonical_working_dir,
            home.as_deref(),
            ctx.worktree_base_root.as_deref(),
            false,
        )?;
        let settings_path = Self::resolve_settings_path(ctx)?;
        let key = canonical.to_string_lossy().into_owned();
        if ctx.active_sessions_on_key > 0 {
            return Ok(UntrustOutcome::RetainedSharedKey {
                provider_id: AGY_TRUST_PROVIDER_ID,
                config_file: settings_path,
                key,
                reason: format!(
                    "{} active Session(s) remain bound to this workspace",
                    ctx.active_sessions_on_key
                ),
            });
        }
        let key_clone = key.clone();
        tokio::task::spawn_blocking(move || untrust_sync(&settings_path, &key_clone))
            .await
            .map_err(|e| WorkspaceTrustError::WriteFailed(format!("untrust task failed: {e}")))?
    }
}

fn read_settings(path: &Path) -> Result<(Value, Option<fs::Permissions>), WorkspaceTrustError> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            let perms = fs::metadata(path).ok().map(|m| m.permissions());
            let doc: Value = serde_json::from_str(&raw).map_err(|e| {
                WorkspaceTrustError::Malformed(format!("invalid JSON in {}: {e}", path.display()))
            })?;
            if !doc.is_object() {
                return Err(WorkspaceTrustError::Malformed(format!(
                    "{} top-level value is not a JSON object",
                    path.display()
                )));
            }
            Ok((doc, perms))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok((Value::Object(Map::new()), None))
        }
        Err(err) => Err(WorkspaceTrustError::Unreadable(format!(
            "{}: {err}",
            path.display()
        ))),
    }
}

fn trust_sync(settings_file: &Path, key: &str) -> Result<TrustOutcome, WorkspaceTrustError> {
    let resolved = resolve_config_file(settings_file)?;
    with_advisory_flock(&resolved, || {
        let (mut doc, perms) = read_settings(&resolved)?;
        let obj = doc.as_object_mut().ok_or_else(|| {
            WorkspaceTrustError::Malformed("settings.json top level is not an object".to_string())
        })?;
        let arr = obj
            .entry(TRUSTED_WORKSPACES_KEY.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| {
                WorkspaceTrustError::Malformed(format!(
                    "`{TRUSTED_WORKSPACES_KEY}` in settings.json is not an array"
                ))
            })?;
        if arr.iter().any(|v| v.as_str() == Some(key)) {
            return Ok(TrustOutcome {
                provider_id: AGY_TRUST_PROVIDER_ID,
                config_file: resolved.clone(),
                key: key.to_string(),
                changed: false,
            });
        }
        arr.push(Value::String(key.to_string()));
        let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|e| {
            WorkspaceTrustError::WriteFailed(format!("serialize settings.json: {e}"))
        })?;
        bytes.push(b'\n');
        atomic_write_file(&resolved, &bytes, perms)?;
        Ok(TrustOutcome {
            provider_id: AGY_TRUST_PROVIDER_ID,
            config_file: resolved.clone(),
            key: key.to_string(),
            changed: true,
        })
    })
}

fn untrust_sync(settings_file: &Path, key: &str) -> Result<UntrustOutcome, WorkspaceTrustError> {
    let resolved = resolve_config_file(settings_file)?;
    if !resolved.exists() {
        return Ok(UntrustOutcome::NotPresent {
            provider_id: AGY_TRUST_PROVIDER_ID,
            config_file: resolved,
            key: key.to_string(),
        });
    }
    with_advisory_flock(&resolved, || {
        let (mut doc, perms) = read_settings(&resolved)?;
        let Some(obj) = doc.as_object_mut() else {
            return Err(WorkspaceTrustError::Malformed(
                "settings.json top level is not an object".to_string(),
            ));
        };
        let Some(raw_arr) = obj.get_mut(TRUSTED_WORKSPACES_KEY) else {
            return Ok(UntrustOutcome::NotPresent {
                provider_id: AGY_TRUST_PROVIDER_ID,
                config_file: resolved.clone(),
                key: key.to_string(),
            });
        };
        let arr = raw_arr.as_array_mut().ok_or_else(|| {
            WorkspaceTrustError::Malformed(format!(
                "`{TRUSTED_WORKSPACES_KEY}` in settings.json is not an array"
            ))
        })?;
        let before = arr.len();
        arr.retain(|v| v.as_str() != Some(key));
        if arr.len() == before {
            return Ok(UntrustOutcome::NotPresent {
                provider_id: AGY_TRUST_PROVIDER_ID,
                config_file: resolved.clone(),
                key: key.to_string(),
            });
        }
        let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|e| {
            WorkspaceTrustError::WriteFailed(format!("serialize settings.json: {e}"))
        })?;
        bytes.push(b'\n');
        atomic_write_file(&resolved, &bytes, perms)?;
        Ok(UntrustOutcome::Removed {
            provider_id: AGY_TRUST_PROVIDER_ID,
            config_file: resolved.clone(),
            key: key.to_string(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn trust_and_untrust_preserve_unrelated_settings_and_are_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let wt = tmp.path().join("wt-a");
        let settings_dir = home.join(".gemini/antigravity-cli");
        fs::create_dir_all(&settings_dir).unwrap();
        fs::create_dir_all(&wt).unwrap();
        let settings = settings_dir.join("settings.json");
        fs::write(
            &settings,
            r#"{"altScreenMode":"never","trustedWorkspaces":["/keep"]}"#,
        )
        .unwrap();

        let ctx = WorkspaceTrustContext {
            canonical_working_dir: wt.clone(),
            home_dir: Some(home),
            env: BTreeMap::new(),
            worktree_base_root: None,
            is_linked_worktree: true,
            active_sessions_on_key: 0,
            sandbox_internal: false,
        };
        let adapter = AgyWorkspaceTrustAdapter::new();

        let first = adapter.trust_workspace(&ctx).await.unwrap();
        assert!(first.changed);
        let second = adapter.trust_workspace(&ctx).await.unwrap();
        assert!(!second.changed);

        let canonical = fs::canonicalize(&wt)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let doc: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(doc["altScreenMode"], "never");
        let list = doc["trustedWorkspaces"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert!(list.iter().any(|v| v.as_str() == Some("/keep")));
        assert!(list.iter().any(|v| v.as_str() == Some(canonical.as_str())));

        let removed = adapter.untrust_workspace(&ctx).await.unwrap();
        assert!(matches!(removed, UntrustOutcome::Removed { .. }));
        let again = adapter.untrust_workspace(&ctx).await.unwrap();
        assert!(matches!(again, UntrustOutcome::NotPresent { .. }));

        let after: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(after["trustedWorkspaces"], serde_json::json!(["/keep"]));
    }

    #[tokio::test]
    async fn malformed_or_non_array_trusted_workspaces_fails_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let wt = tmp.path().join("wt-a");
        let settings_dir = home.join(".gemini/antigravity-cli");
        fs::create_dir_all(&settings_dir).unwrap();
        fs::create_dir_all(&wt).unwrap();
        let settings = settings_dir.join("settings.json");
        fs::write(&settings, r#"{"trustedWorkspaces":"not-an-array"}"#).unwrap();

        let ctx = WorkspaceTrustContext {
            canonical_working_dir: wt,
            home_dir: Some(home),
            env: BTreeMap::new(),
            worktree_base_root: None,
            is_linked_worktree: false,
            active_sessions_on_key: 0,
            sandbox_internal: false,
        };
        let err = AgyWorkspaceTrustAdapter::new()
            .trust_workspace(&ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, WorkspaceTrustError::Malformed(_)));
    }
}
