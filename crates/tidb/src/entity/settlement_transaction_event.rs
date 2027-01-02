//! SettlementTransactionEvent entity
//! Generated from proto definition: SettlementTransactionEvent

use sea_orm::entity::prelude::*;
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
#[sea_orm(table_name = "settlement_transaction_event")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub coordinator_id: String,
    pub session_id: String,
    pub app_instance_id: String,
    pub chain: String,
    pub job_id: String,
    pub block_number: i64,
    pub tx_hash: String,
    pub event_timestamp: i64,
    pub created_at: Option<TimeDateTimeWithTimeZone>,
    pub updated_at: Option<TimeDateTimeWithTimeZone>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
