//! Migration m025 — unified `project_locations` table, lossless legacy
//! `{agent_id, path}` backfill via deterministic `loc-<uuidv5>`, and additive
//! `SessionWorkspaceBinding` / `location_id` columns on
//! `session_project_bindings` and `native_works` (#5787).

use nession_protocol::contracts::project::v1::{
    derive_location_name_from_path, deterministic_legacy_location_id, LegacyProjectLocation,
    LocationCheckoutPolicy, LocationKind,
};
use sea_orm::{DbBackend, Statement};
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();

        conn.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS project_locations (
                location_id TEXT NOT NULL PRIMARY KEY,
                project_id TEXT NOT NULL,
                name TEXT NOT NULL,
                is_default INTEGER NOT NULL DEFAULT 0,
                kind TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                path TEXT NULL,
                workspace_id TEXT NULL,
                managed_config_json TEXT NULL,
                checkout_policy_json TEXT NOT NULL DEFAULT '{}',
                created_at BIGINT NOT NULL,
                updated_at BIGINT NOT NULL
            )",
        )
        .await?;

        conn.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS idx_project_locations_project
             ON project_locations (project_id)",
        )
        .await?;
        conn.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS idx_project_locations_agent
             ON project_locations (agent_id)",
        )
        .await?;

        // Backfill legacy `projects.locations_json` rows deterministically.
        let projects = conn
            .query_all_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT project_id, locations_json, created_at, updated_at FROM projects",
            ))
            .await?;
        let default_policy_json = serde_json::to_string(&LocationCheckoutPolicy::default())
            .unwrap_or_else(|_| "{}".into());

        for row in projects {
            let project_id: String = row.try_get("", "project_id")?;
            let locations_json: String = row.try_get("", "locations_json")?;
            let created_at: i64 = row.try_get("", "created_at")?;
            let updated_at: i64 = row.try_get("", "updated_at")?;
            let Ok(legacy) = serde_json::from_str::<Vec<LegacyProjectLocation>>(&locations_json)
            else {
                continue;
            };
            let single = legacy.len() == 1;
            for loc in legacy {
                let loc_id =
                    deterministic_legacy_location_id(&project_id, &loc.agent_id, &loc.path);
                let name = derive_location_name_from_path(&loc.path);
                let is_default = i32::from(single);
                let _ = LocationKind::Existing {
                    agent_id: loc.agent_id.clone(),
                    path: loc.path.clone(),
                };
                conn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO project_locations
                     (location_id, project_id, name, is_default, kind, agent_id, path, workspace_id, managed_config_json, checkout_policy_json, created_at, updated_at)
                     VALUES (?, ?, ?, ?, 'existing', ?, ?, NULL, NULL, ?, ?, ?)",
                    [
                        loc_id.into(),
                        project_id.clone().into(),
                        name.into(),
                        is_default.into(),
                        loc.agent_id.into(),
                        loc.path.into(),
                        default_policy_json.clone().into(),
                        created_at.into(),
                        updated_at.into(),
                    ],
                ))
                .await?;
            }
        }

        for (name, sql_type) in [
            ("location_id", "TEXT"),
            ("checkout_mode", "TEXT"),
            ("effective_working_dir", "TEXT"),
            ("worktree_json", "TEXT"),
        ] {
            conn.execute_unprepared(&format!(
                "ALTER TABLE session_project_bindings ADD COLUMN {name} {sql_type} NULL"
            ))
            .await?;
        }
        conn.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS idx_session_project_bindings_location
             ON session_project_bindings (location_id)",
        )
        .await?;

        for (name, sql_type) in [("location_id", "TEXT"), ("checkout_mode", "TEXT")] {
            conn.execute_unprepared(&format!(
                "ALTER TABLE native_works ADD COLUMN {name} {sql_type} NULL"
            ))
            .await?;
        }

        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}
