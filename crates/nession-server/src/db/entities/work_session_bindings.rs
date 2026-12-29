//! SeaORM entity for the `work_session_bindings` table (#2541).
//!
//! Pure-reference M:N binding between a canonical `WorkRef` and a Session
//! incarnation `(agent_id, session_id, instance_id)`. Zero external content.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "work_session_bindings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub binding_id: String,
    pub work_ref_kind: String,
    pub work_ref_key: String,
    pub agent_id: String,
    pub session_id: String,
    pub instance_id: String,
    pub relation_state: String,
    pub sort_order: Option<i32>,
    /// Optional JSON-encoded `WorkDispatchMeta`.
    pub dispatch_meta_json: Option<String>,
    pub bound_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
