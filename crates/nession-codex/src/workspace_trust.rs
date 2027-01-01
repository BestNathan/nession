//! Codex Workspace Trust adapter (#5787).
//!
//! Manages `[projects."<canonical_cwd>"] trust_level = "trusted"` inside
//! `$CODEX_HOME/config.toml` (default `$HOME/.codex/config.toml`) under an
//! advisory `flock` + atomic temp-file rename (`0600` for new files), leaving
//! every other table, key, and comment intact.

use std::fs;
use std::path::PathBuf;

use async_trait::async_trait;
use nession_coding_agent::workspace_trust::{
    atomic_write_file, authorize_trust_path, resolve_config_file, with_advisory_flock,
    TrustOutcome, UntrustOutcome, WorkspaceTrustAdapter, WorkspaceTrustContext,
    WorkspaceTrustError,
};
use toml_edit::{DocumentMut, Item, Table, Value};

pub const CODEX_PROVIDER_ID: &str = nession_coding_agent::CodingAgentProviderId::Codex.as_str();

/// Codex implementation of [`WorkspaceTrustAdapter`].
#[derive(Debug, Default, Clone)]
pub struct CodexWorkspaceTrustAdapter;

impl CodexWorkspaceTrustAdapter {
    pub fn new() -> Self {
        Self
    }

    fn resolve_config_path(ctx: &WorkspaceTrustContext) -> Result<PathBuf, WorkspaceTrustError> {
        if let Some(codex_home) = ctx.env_var("CODEX_HOME") {
            let p = PathBuf::from(codex_home);
            if !p.is_absolute() {
                return Err(WorkspaceTrustError::Invalid(
                    "CODEX_HOME must be an absolute path".to_string(),
                ));
            }
            return Ok(p.join("config.toml"));
        }
        let home = ctx.resolved_home().ok_or_else(|| {
            WorkspaceTrustError::Unavailable("neither CODEX_HOME nor HOME is set".to_string())
        })?;
        if !home.is_absolute() {
            return Err(WorkspaceTrustError::Invalid(
                "HOME must be an absolute path".to_string(),
            ));
        }
        Ok(home.join(".codex").join("config.toml"))
    }
}

#[async_trait]
impl WorkspaceTrustAdapter for CodexWorkspaceTrustAdapter {
    fn provider_id(&self) -> &'static str {
        CODEX_PROVIDER_ID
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
        let config_path = Self::resolve_config_path(ctx)?;
        let key = canonical.to_string_lossy().into_owned();
        let key_clone = key.clone();

        tokio::task::spawn_blocking(move || trust_sync(&config_path, &key_clone))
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
        let config_path = Self::resolve_config_path(ctx)?;
        let key = canonical.to_string_lossy().into_owned();
        if ctx.active_sessions_on_key > 0 {
            return Ok(UntrustOutcome::RetainedSharedKey {
                provider_id: CODEX_PROVIDER_ID,
                config_file: config_path,
                key,
                reason: format!(
                    "{} active Session(s) remain bound to this workspace",
                    ctx.active_sessions_on_key
                ),
            });
        }
        let key_clone = key.clone();
        tokio::task::spawn_blocking(move || untrust_sync(&config_path, &key_clone))
            .await
            .map_err(|e| WorkspaceTrustError::WriteFailed(format!("untrust task failed: {e}")))?
    }
}

fn read_toml(
    config_file: &std::path::Path,
) -> Result<(DocumentMut, Option<fs::Permissions>), WorkspaceTrustError> {
    match fs::read_to_string(config_file) {
        Ok(raw) => {
            let perms = fs::metadata(config_file).ok().map(|m| m.permissions());
            let doc = raw.parse::<DocumentMut>().map_err(|e| {
                WorkspaceTrustError::Malformed(format!(
                    "invalid TOML in {}: {e}",
                    config_file.display()
                ))
            })?;
            Ok((doc, perms))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok((DocumentMut::new(), None)),
        Err(err) => Err(WorkspaceTrustError::Unreadable(format!(
            "{}: {err}",
            config_file.display()
        ))),
    }
}

fn trust_sync(
    config_file: &std::path::Path,
    key: &str,
) -> Result<TrustOutcome, WorkspaceTrustError> {
    let resolved = resolve_config_file(config_file)?;
    with_advisory_flock(&resolved, || {
        let (mut doc, perms) = read_toml(&resolved)?;
        let projects_item = doc.entry("projects").or_insert(Item::Table(Table::new()));
        let projects = projects_item.as_table_mut().ok_or_else(|| {
            WorkspaceTrustError::Malformed("`projects` in config.toml is not a table".to_string())
        })?;

        let entry_item = projects.entry(key).or_insert(Item::Table(Table::new()));
        let entry = entry_item.as_table_mut().ok_or_else(|| {
            WorkspaceTrustError::Malformed(format!("`projects.\"{key}\"` is not a table"))
        })?;

        let already_trusted = entry
            .get("trust_level")
            .and_then(Item::as_str)
            .is_some_and(|v| v == "trusted");
        if already_trusted {
            return Ok(TrustOutcome {
                provider_id: CODEX_PROVIDER_ID,
                config_file: resolved.clone(),
                key: key.to_string(),
                changed: false,
            });
        }
        entry.insert("trust_level", Item::Value(Value::from("trusted")));
        atomic_write_file(&resolved, doc.to_string().as_bytes(), perms)?;
        Ok(TrustOutcome {
            provider_id: CODEX_PROVIDER_ID,
            config_file: resolved.clone(),
            key: key.to_string(),
            changed: true,
        })
    })
}

fn untrust_sync(
    config_file: &std::path::Path,
    key: &str,
) -> Result<UntrustOutcome, WorkspaceTrustError> {
    let resolved = resolve_config_file(config_file)?;
    if !resolved.exists() {
        return Ok(UntrustOutcome::NotPresent {
            provider_id: CODEX_PROVIDER_ID,
            config_file: resolved,
            key: key.to_string(),
        });
    }
    with_advisory_flock(&resolved, || {
        let (mut doc, perms) = read_toml(&resolved)?;
        let Some(projects_item) = doc.get_mut("projects") else {
            return Ok(UntrustOutcome::NotPresent {
                provider_id: CODEX_PROVIDER_ID,
                config_file: resolved.clone(),
                key: key.to_string(),
            });
        };
        let projects = projects_item.as_table_mut().ok_or_else(|| {
            WorkspaceTrustError::Malformed("`projects` in config.toml is not a table".to_string())
        })?;
        if projects.remove(key).is_none() {
            return Ok(UntrustOutcome::NotPresent {
                provider_id: CODEX_PROVIDER_ID,
                config_file: resolved.clone(),
                key: key.to_string(),
            });
        }
        atomic_write_file(&resolved, doc.to_string().as_bytes(), perms)?;
        Ok(UntrustOutcome::Removed {
            provider_id: CODEX_PROVIDER_ID,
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
    async fn trust_and_untrust_preserve_unrelated_toml_and_are_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let codex_home = tmp.path().join("codex-home");
        let wt = tmp.path().join("wt-a");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&codex_home).unwrap();
        fs::create_dir_all(&wt).unwrap();

        let config = codex_home.join("config.toml");
        fs::write(
            &config,
            "# keep comment\nmodel = \"o3\"\n\n[projects.\"/other\"]\ntrust_level = \"trusted\"\n",
        )
        .unwrap();

        let mut env = BTreeMap::new();
        env.insert(
            "CODEX_HOME".to_string(),
            codex_home.to_string_lossy().into_owned(),
        );
        let ctx = WorkspaceTrustContext {
            canonical_working_dir: wt.clone(),
            home_dir: Some(home),
            env,
            worktree_base_root: None,
            is_linked_worktree: true,
            active_sessions_on_key: 0,
            sandbox_internal: false,
        };
        let adapter = CodexWorkspaceTrustAdapter::new();

        let first = adapter.trust_workspace(&ctx).await.unwrap();
        assert!(first.changed);
        let second = adapter.trust_workspace(&ctx).await.unwrap();
        assert!(!second.changed);

        let content = fs::read_to_string(&config).unwrap();
        assert!(content.contains("# keep comment"));
        assert!(content.contains("model = \"o3\""));
        let canonical = fs::canonicalize(&wt)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let doc: DocumentMut = content.parse().unwrap();
        assert_eq!(
            doc["projects"][canonical.as_str()]["trust_level"].as_str(),
            Some("trusted")
        );
        assert_eq!(
            doc["projects"]["/other"]["trust_level"].as_str(),
            Some("trusted")
        );

        let removed = adapter.untrust_workspace(&ctx).await.unwrap();
        assert!(matches!(removed, UntrustOutcome::Removed { .. }));
        let again = adapter.untrust_workspace(&ctx).await.unwrap();
        assert!(matches!(again, UntrustOutcome::NotPresent { .. }));

        let after: DocumentMut = fs::read_to_string(&config).unwrap().parse().unwrap();
        assert!(after["projects"].get(canonical.as_str()).is_none());
        assert_eq!(
            after["projects"]["/other"]["trust_level"].as_str(),
            Some("trusted")
        );
    }

    #[tokio::test]
    async fn malformed_config_fails_closed_without_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let wt = tmp.path().join("wt-a");
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::create_dir_all(&wt).unwrap();
        let config = home.join(".codex/config.toml");
        fs::write(&config, "not valid = [toml").unwrap();

        let ctx = WorkspaceTrustContext {
            canonical_working_dir: wt,
            home_dir: Some(home),
            env: BTreeMap::new(),
            worktree_base_root: None,
            is_linked_worktree: false,
            active_sessions_on_key: 0,
            sandbox_internal: false,
        };
        let err = CodexWorkspaceTrustAdapter::new()
            .trust_workspace(&ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, WorkspaceTrustError::Malformed(_)));
        assert_eq!(fs::read_to_string(&config).unwrap(), "not valid = [toml");
    }

    #[tokio::test]
    async fn refuses_home_and_ancestors() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let ctx = WorkspaceTrustContext {
            canonical_working_dir: home.clone(),
            home_dir: Some(home),
            env: BTreeMap::new(),
            worktree_base_root: None,
            is_linked_worktree: false,
            active_sessions_on_key: 0,
            sandbox_internal: false,
        };
        let err = CodexWorkspaceTrustAdapter::new()
            .trust_workspace(&ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, WorkspaceTrustError::Unauthorized(_)));
    }
}
