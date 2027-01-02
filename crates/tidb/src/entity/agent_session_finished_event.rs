//! AgentSessionFinishedEvent entity
//! Generated from proto definition: AgentSessionFinishedEvent

use sea_orm::entity::prelude::*;
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
#[sea_orm(table_name = "agent_session_finished_event")]
pub struct Model {
    pub coordinator_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub session_id: String,
    pub session_log: String,
    pub duration: i64,
    pub cost: i64,
    pub event_timestamp: i64,
    pub created_at: Option<TimeDateTimeWithTimeZone>,
    pub updated_at: Option<TimeDateTimeWithTimeZone>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
