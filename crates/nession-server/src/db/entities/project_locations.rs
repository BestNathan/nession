//! SeaORM entity for the unified `project_locations` table (#5787).
//!
//! Stores both user-owned `existing` locations and Agent-owned `managed`
//! workspaces under `loc-<uuid>`. A `managed` row NEVER stores a host cache path.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "project_locations")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub location_id: String,
    pub project_id: String,
    pub name: String,
    pub is_default: bool,
    /// `existing` | `managed`.
    pub kind: String,
    pub agent_id: String,
    /// Present only for `existing`; strictly `None` for `managed`.
    pub path: Option<String>,
    /// Present only for `managed`; opaque `ws_<uuid>`.
    pub workspace_id: Option<String>,
    /// JSON-encoded managed config (`lower_digests`, `base_digest`, `toolchains`).
    pub managed_config_json: Option<String>,
    /// JSON-encoded `LocationCheckoutPolicy`.
    pub checkout_policy_json: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
