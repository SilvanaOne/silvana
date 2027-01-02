//! JobCreatedEvent entity
//! Generated from proto definition: JobCreatedEvent

use sea_orm::entity::prelude::*;
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
#[sea_orm(table_name = "jobs")]
pub struct Model {
    pub coordinator_id: String,
    pub session_id: String,
    pub app_instance_id: String,
    pub app_method: String,
    pub job_sequence: i64,
    #[sea_orm(column_type = "JsonBinary")]
    pub sequences: Option<Json>, // JSON array of u64
    #[sea_orm(column_type = "JsonBinary")]
    pub merged_sequences_1: Option<Json>, // JSON array of u64
    #[sea_orm(column_type = "JsonBinary")]
    pub merged_sequences_2: Option<Json>, // JSON array of u64
    #[sea_orm(primary_key, auto_increment = false)]
    pub job_id: String,
    pub event_timestamp: i64,
    pub created_at: Option<TimeDateTimeWithTimeZone>,
    pub updated_at: Option<TimeDateTimeWithTimeZone>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
