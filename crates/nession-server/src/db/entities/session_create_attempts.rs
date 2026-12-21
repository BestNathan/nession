use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "session_create_attempts")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub attempt_id: String,
    pub intent_hash: String,
    pub pending_session_id: Option<String>,
    pub agent_id: String,
    pub command_id: String,
    pub agent_receipt: Option<String>,
    pub binding_baseline: String,
    pub bindings_committed: bool,
    pub effective_hash: String,
    pub outcome: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
