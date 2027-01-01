//! Database migrations for the nession server.
//!
//! Uses the sea-orm-migration `MigratorTrait` / `MigrationTrait` contract.
//! Each migration is a single file; the migrator orders them by the order
//! returned from `migrations()`.

use sea_orm_migration::prelude::*;

mod m001_initial;
mod m002_env_files;
mod m003_quick_commands;
mod m004_session_env_bindings;
mod m005_projects;
mod m006_session_project_bindings;
mod m007_erofs_images;
mod m008_session_managed_context;
mod m009_image_access_grants_consumers;
mod m010_session_managed_manifest;
mod m011_session_project_binding_tombstones;
mod m012_session_scoped_identity;
mod m013_session_parent;
mod m014_session_create_attempts;
mod m015_session_events;
mod m016_event_subscriptions;
mod m017_timers;
mod m018_timer_runs;
mod m019_timer_run_session_fields;
mod m020_agent_lifecycle_tombstones;
mod m021_session_binding_projection;
mod m022_work_v1;
mod m023_workers;
mod m024_timer_multi_execution;
mod m025_project_locations_and_workspace_bindings;
mod m026_project_revision_and_idempotency;
mod m027_agy_accounts;
mod m028_memory_policies;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m001_initial::Migration),
            Box::new(m002_env_files::Migration),
            Box::new(m003_quick_commands::Migration),
            Box::new(m004_session_env_bindings::Migration),
            Box::new(m005_projects::Migration),
            Box::new(m006_session_project_bindings::Migration),
            Box::new(m007_erofs_images::Migration),
            Box::new(m008_session_managed_context::Migration),
            Box::new(m009_image_access_grants_consumers::Migration),
            Box::new(m010_session_managed_manifest::Migration),
            Box::new(m011_session_project_binding_tombstones::Migration),
            Box::new(m012_session_scoped_identity::Migration),
            Box::new(m013_session_parent::Migration),
            Box::new(m014_session_create_attempts::Migration),
            Box::new(m015_session_events::Migration),
            Box::new(m016_event_subscriptions::Migration),
            Box::new(m017_timers::Migration),
            Box::new(m018_timer_runs::Migration),
            Box::new(m019_timer_run_session_fields::Migration),
            Box::new(m020_agent_lifecycle_tombstones::Migration),
            Box::new(m021_session_binding_projection::Migration),
            Box::new(m022_work_v1::Migration),
            Box::new(m023_workers::Migration),
            Box::new(m024_timer_multi_execution::Migration),
            Box::new(m025_project_locations_and_workspace_bindings::Migration),
            Box::new(m026_project_revision_and_idempotency::Migration),
            Box::new(m027_agy_accounts::Migration),
            Box::new(m028_memory_policies::Migration),
        ]
    }
}
