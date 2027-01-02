//! The event database against a real server: the stored rows and the answers must stay the same.
//! `TEST_DATABASE_URL` names a TiDB server, such as `mysql://root@localhost:4000`. Each run makes a database of its own.

#[path = "../../../testing/golden.rs"]
mod golden;

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use golden::{Golden, TestResult};
use proto::event::Event as Kind;
use proto::silvana_rpc_service_server::SilvanaRpcService as _;
use proto::*;
use rpc::{EventDatabase, SilvanaRpcServiceImpl, entities};
use sea_orm::{ConnectionTrait as _, EntityTrait as _};
use tonic::{Request, Response, Status};

const APP: &str = "a1b2c3";
/// The tables that the two searches by sequence expect; today's schema has other ones.
const TABLES_BY_SEQUENCE: &str = "
CREATE TABLE agent_transaction_event (id BIGINT AUTO_INCREMENT PRIMARY KEY, coordinator_id VARCHAR(255), tx_type VARCHAR(255),
  developer VARCHAR(255), agent VARCHAR(255), app VARCHAR(255), job_sequence VARCHAR(255), event_timestamp BIGINT, tx_hash VARCHAR(255),
  chain VARCHAR(255), network VARCHAR(255), memo TEXT, metadata TEXT, created_at TIMESTAMP NULL);
CREATE TABLE agent_transaction_event_sequences (agent_transaction_event_id BIGINT, sequence BIGINT);
CREATE TABLE agent_message_event (id BIGINT AUTO_INCREMENT PRIMARY KEY, coordinator_id VARCHAR(255), developer VARCHAR(255),
  agent VARCHAR(255), app VARCHAR(255), job_sequence VARCHAR(255), event_timestamp BIGINT, level INT, message TEXT, created_at DATETIME(6));
CREATE TABLE agent_message_event_sequences (agent_message_event_id BIGINT, sequence BIGINT);
INSERT INTO agent_transaction_event VALUES
  (1, 'co-1', 'type', 'dev-1', 'agent-1', 'app-1', '5', 1700000000, 'hash-1', 'sui', 'devnet', 'memo', '{}', '2026-01-02 03:04:05'),
  (2, 'co-2', 'type', 'dev-2', 'agent-2', 'app-2', '6', -1, 'hash-2', 'sui', 'devnet', 'memo', '{}', '2026-01-02 03:04:06'),
  (3, 'co-1', 'type', 'dev-1', 'agent-1', 'app-1', '7', 1700000002, 'hash-3', 'sui', 'devnet', NULL, '{}', NULL);
INSERT INTO agent_transaction_event_sequences VALUES (1, 10), (1, 11), (2, 10), (3, 10);
INSERT INTO agent_message_event VALUES
  (1, 'co-1', 'dev-1', 'agent-1', 'app-1', '5', 1700000000, 3, 'first', '2026-01-02 03:04:05.678901'),
  (2, 'co-2', 'dev-2', 'agent-2', 'app-2', '6', 1700000001, -3, 'second', '1969-12-31 23:59:59');
INSERT INTO agent_message_event_sequences VALUES (1, 10), (2, 10), (2, 9223372036854775807);";

type Error = Box<dyn std::error::Error>;

/// A new database with the given tables.
async fn new_database(name: &str, tables: &str) -> Result<Arc<EventDatabase>, Error> {
    let server = std::env::var("TEST_DATABASE_URL").map_err(|_| "TEST_DATABASE_URL must name a test server")?;
    let server = server.trim_end_matches('/');
    let name = format!("{name}_{}", SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos());
    let connection = sea_orm::Database::connect(server).await?;
    connection.execute_unprepared(&format!("CREATE DATABASE {name}")).await?;
    let database = EventDatabase::new(&format!("{server}/{name}")).await?;
    database.get_connection().await.execute_unprepared(tables).await?;
    Ok(Arc::new(database))
}

fn event(kind: Kind) -> Event {
    Event { event: Some(kind) }
}

fn job(number: u64, sequences: [&[u64]; 3]) -> Event {
    event(Kind::JobCreated(JobCreatedEvent {
        coordinator_id: "co-7".to_string(),
        session_id: format!("session-{number}"),
        app_instance_id: APP.to_string(),
        app_method: "add".to_string(),
        job_sequence: number,
        sequences: sequences[0].to_vec(),
        merged_sequences_1: sequences[1].to_vec(),
        merged_sequences_2: sequences[2].to_vec(),
        job_id: format!("job-{number}"),
        event_timestamp: 1_700_000_000 + number,
    }))
}

fn proof(number: u64, kind: ProofEventType, settlement: Option<&str>, sequences: [&[u64]; 3]) -> Event {
    event(Kind::ProofEvent(ProofEvent {
        coordinator_id: "co-7".to_string(),
        session_id: format!("session-{number}"),
        app_instance_id: APP.to_string(),
        job_id: format!("job-{number}"),
        data_availability: format!("walrus:{number}"),
        block_number: 7,
        block_proof: (number != 1).then_some(number == 2),
        settlement_proof: settlement.map(|_| true),
        settlement_proof_chain: settlement.map(str::to_string),
        proof_event_type: kind.into(),
        sequences: sequences[0].to_vec(),
        merged_sequences_1: sequences[1].to_vec(),
        merged_sequences_2: sequences[2].to_vec(),
        event_timestamp: 1_700_000_100 + number,
    }))
}

/// At least one event of each kind.
fn all_events() -> Vec<Event> {
    let coordinator_id = "co-7".to_string();
    let session_id = "session-1".to_string();
    let app_instance_id = APP.to_string();
    let job_id = "job-1".to_string();
    let mut events = vec![
        event(Kind::CoordinatorStarted(CoordinatorStartedEvent {
            coordinator_id: coordinator_id.clone(),
            ethereum_address: "0xabc".to_string(),
            event_timestamp: 1,
        })),
        event(Kind::CoordinatorStarted(CoordinatorStartedEvent {
            coordinator_id: "co-8 'quoted' Ünïcode 🦀".to_string(),
            ethereum_address: String::new(),
            event_timestamp: u64::MAX,
        })),
        event(Kind::CoordinatorActive(CoordinatorActiveEvent { coordinator_id: coordinator_id.clone(), event_timestamp: 2 })),
        event(Kind::CoordinatorShutdown(CoordinatorShutdownEvent { coordinator_id: coordinator_id.clone(), event_timestamp: 3 })),
        event(Kind::AgentSessionStarted(AgentSessionStartedEvent {
            coordinator_id: coordinator_id.clone(),
            developer: "dev".to_string(),
            agent: "agent".to_string(),
            agent_method: "prove".to_string(),
            session_id: session_id.clone(),
            event_timestamp: 4,
        })),
        event(Kind::AgentSessionFinished(AgentSessionFinishedEvent {
            coordinator_id: coordinator_id.clone(),
            session_id: session_id.clone(),
            session_log: "line 1\nline 2 'quoted' \\ 🦀".to_string(),
            duration: 1234,
            cost: 99,
            event_timestamp: 5,
        })),
        job(1, [&[1, 2, 3], &[], &[]]),
        job(2, [&[3], &[1, 2], &[3]]),
        job(3, [&[], &[], &[]]),
        event(Kind::JobStarted(JobStartedEvent {
            coordinator_id: coordinator_id.clone(),
            session_id: session_id.clone(),
            app_instance_id: app_instance_id.clone(),
            job_id: job_id.clone(),
            event_timestamp: 6,
        })),
        event(Kind::CoordinationTx(CoordinationTxEvent {
            coordinator_id: coordinator_id.clone(),
            tx_hash: "hash-1".to_string(),
            event_timestamp: 8,
        })),
        proof(1, ProofEventType::ProofSubmitted, None, [&[1, 2, 3], &[], &[]]),
        proof(2, ProofEventType::ProofVerified, Some("ethereum"), [&[3], &[1, 2], &[3]]),
        proof(3, ProofEventType::ProofRejected, Some("mina"), [&[], &[], &[]]),
        event(Kind::SettlementTransaction(SettlementTransactionEvent {
            coordinator_id: coordinator_id.clone(),
            session_id: session_id.clone(),
            app_instance_id: app_instance_id.clone(),
            chain: "mina".to_string(),
            job_id: job_id.clone(),
            block_number: 7,
            tx_hash: "hash-2".to_string(),
            event_timestamp: 9,
        })),
        event(Kind::SettlementTransactionIncluded(SettlementTransactionIncludedInBlockEvent {
            coordinator_id: coordinator_id.clone(),
            session_id: session_id.clone(),
            app_instance_id,
            chain: "mina".to_string(),
            job_id: job_id.clone(),
            block_number: 7,
            event_timestamp: 10,
        })),
    ];
    for (number, result) in [JobResult::Completed, JobResult::Failed, JobResult::Terminated].into_iter().enumerate() {
        events.push(event(Kind::JobFinished(JobFinishedEvent {
            coordinator_id: coordinator_id.clone(),
            job_id: format!("job-{}", number + 1),
            duration: 1000,
            cost: 5,
            event_timestamp: 7,
            result: result.into(),
        })));
    }
    for (number, level) in [LogLevel::Debug, LogLevel::Fatal].into_iter().enumerate() {
        events.push(event(Kind::CoordinatorMessage(CoordinatorMessageEvent {
            coordinator_id: coordinator_id.clone(),
            event_timestamp: 11,
            level: level.into(),
            message: format!("coordinator message {number}"),
        })));
        events.push(event(Kind::AgentMessage(AgentMessageEvent {
            coordinator_id: coordinator_id.clone(),
            session_id: session_id.clone(),
            job_id: (number == 0).then(|| job_id.clone()),
            event_timestamp: 12,
            level: level.into(),
            message: format!("agent message {number}"),
        })));
    }
    events
}

fn answer<T: std::fmt::Debug>(result: Result<Response<T>, Status>) -> String {
    match result {
        Ok(response) => format!("{:?}", response.into_inner()),
        Err(status) => format!("{:?}: {}", status.code(), status.message()),
    }
}

/// Every row of the tables, after a check that the server filled in both times just now.
macro_rules! add_rows {
    ($golden:expr, $database:expr, $($table:ident)+) => {$(
        let mut rows = Vec::new();
        for mut row in entities::$table::Entity::find().all($database.get_connection().await).await? {
            for time in [row.created_at.take(), row.updated_at.take()] {
                let time = SystemTime::from(time.ok_or("a time is missing")?);
                let age = SystemTime::now().duration_since(time).unwrap_or_default();
                if age > Duration::from_secs(120) || time > SystemTime::now() + Duration::from_secs(5) {
                    return Err(format!("{}: {time:?} is not now", stringify!($table)).into());
                }
            }
            rows.push(format!("{row:?}"));
        }
        rows.sort();
        for (number, row) in rows.into_iter().enumerate() {
            $golden.text(format!("rows.{}.{number}", stringify!($table)), row)?;
        }
    )+};
}

#[tokio::test]
#[ignore = "live: needs a database server"]
async fn rows_and_answers_are_unchanged() -> TestResult {
    let messages = proto_to_ddl::parse_proto_file(include_str!("../../../proto/silvana/rpc/v1/rpc.proto"))?;
    let tables = proto_to_ddl::parser::generate_mysql_ddl(&messages, "")?;
    let database = new_database("rpc_events", &tables).await?;
    let mut golden = Golden::default();

    golden.text("insert.nothing", database.insert_events_batch(&[]).await?)?;
    golden.text("insert.all", database.insert_events_batch(&all_events()).await?)?;
    let twice = database.insert_events_batch(&[job(4, [&[9], &[], &[]]), job(1, [&[9], &[], &[]])]).await;
    golden.text("insert.a known job id is refused", twice.is_err())?;
    add_rows!(golden, database,
        coordinator_started_event coordinator_active_event coordinator_shutdown_event agent_session_started_event
        agent_session_finished_event jobs job_started_event job_finished_event coordination_tx_event coordinator_message_event
        proof_event settlement_transaction_event settlement_transaction_included_in_block_event agent_message_event
        job_sequences proof_event_sequences);

    let buffer = rpc::create_event_buffer(database.clone(), 10, Duration::from_millis(20), 100).await;
    let service = SilvanaRpcServiceImpl::new(buffer, database.clone());
    for (sequence, limit, offset) in [(1, None, None), (3, None, None), (3, Some(2), Some(1)), (99, None, None)] {
        for app_instance_id in [APP.to_string(), format!("0x{APP}")] {
            let name = format!("by sequence.{app_instance_id}.{sequence}.{limit:?}.{offset:?}");
            let request = GetEventsByAppInstanceSequenceRequest { app_instance_id, sequence, limit, offset };
            golden.text(name, answer(service.get_events_by_app_instance_sequence(Request::new(request)).await))?;
        }
    }
    for (block_number, chain) in [(7, "mina"), (7, "ethereum"), (8, "mina"), (7, "")] {
        let request = GetSettlementProofsRequest {
            app_instance_id: format!("0X{APP}"),
            block_number,
            settlement_chain: chain.to_string(),
        };
        let proofs = answer(service.get_settlement_proofs(Request::new(request)).await);
        golden.text(format!("settlement proofs.{block_number}.{chain}"), proofs)?;
    }
    for job_id in ["job-2", "job-99", ""] {
        let request = GetSessionByJobIdRequest { job_id: job_id.to_string() };
        golden.text(format!("session of {job_id}."), answer(service.get_session_by_job_id(Request::new(request)).await))?;
    }
    for session_id in ["session-1", "session-99"] {
        let request = GetSessionFinishedEventRequest { session_id: session_id.to_string() };
        let finished = answer(service.get_session_finished_event(Request::new(request)).await);
        golden.text(format!("end of {session_id}"), finished)?;
    }
    for (query, limit) in [("co-7", Some(100)), ("job-1", Some(100)), ("it's nowhere", None), ("  ", None)] {
        let request = SearchEventsRequest { search_query: query.to_string(), limit };
        let found = match service.search_events(Request::new(request)).await {
            Ok(found) => found.into_inner(),
            Err(status) => {
                golden.text(format!("search.{query}"), format!("{:?}: {}", status.code(), status.message()))?;
                continue;
            }
        };
        golden.text(format!("search.{query}"), format!("{} {} {}", found.success, found.message, found.events.len()))?;
        let mut events: Vec<_> = found.events.iter().map(|event| format!("{event:?}")).collect();
        events.sort();
        for (number, event) in events.into_iter().enumerate() {
            golden.text(format!("search.{query}.{number:02}"), event)?;
        }
    }

    let request = SubmitEventRequest { event: Some(job(5, [&[50], &[], &[]])) };
    golden.text("submit", answer(service.submit_event(Request::new(request)).await))?;
    let mut waited = 0;
    loop {
        let request = GetSessionByJobIdRequest { job_id: "job-5".to_string() };
        let found = service.get_session_by_job_id(Request::new(request)).await?.into_inner();
        if found.success {
            golden.text("submit.stored", format!("{found:?}"))?;
            break;
        }
        waited += 1;
        if waited > 200 {
            return Err("the submitted event was not stored within 10 seconds".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    golden.check("database.txt")
}

#[tokio::test]
#[ignore = "live: needs a database server"]
async fn answers_by_sequence_are_unchanged() -> TestResult {
    let database = new_database("rpc_sequences", TABLES_BY_SEQUENCE).await?;
    let mut golden = Golden::default();
    let text = |value: &str| Some(value.to_string());

    let filters = [
        (10, None, None, [None, None, None, None]),
        (10, Some(1), Some(1), [None, None, None, None]),
        (10, None, None, [text("co-1"), text("dev-1"), text("agent-1"), text("app-1")]),
        (10, None, None, [text("co-1' OR '1'='1"), None, None, None]),
        (11, Some(5), None, [None, None, None, None]),
        (u64::MAX, None, None, [None, None, None, None]),
    ];
    for (number, (sequence, limit, offset, [coordinator, developer, agent, app])) in filters.into_iter().enumerate() {
        let (mut events, total) = database
            .get_agent_transaction_events_by_sequence(
                sequence, limit, offset, coordinator.clone(), developer.clone(), agent.clone(), app.clone(),
            )
            .await?;
        events.iter_mut().for_each(|event| event.sequences.sort());
        golden.text(format!("transactions.{number}"), format!("{total} {events:?}"))?;
        let (mut events, total) = database
            .get_agent_message_events_by_sequence(sequence, limit, offset, coordinator, developer, agent, app)
            .await?;
        events.iter_mut().for_each(|event| event.sequences.sort());
        golden.text(format!("messages.{number}"), format!("{total} {events:?}"))?;
    }

    golden.check("database_by_sequence.txt")
}
