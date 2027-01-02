//! The state service against a real database: its answers and the stored times must stay the same.
//! `TEST_DATABASE_URL` names a TiDB server with TLS, such as `mysql://root@localhost:4000`. Each run makes a database of its own.

#[path = "../../../testing/golden.rs"]
mod golden;

use std::sync::{Arc, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signer as _, SigningKey};
use golden::{Golden, TestResult};
use prost_types::{Struct, Timestamp, Value, value::Kind};
use sea_orm::{ConnectionTrait as _, DatabaseBackend, DatabaseConnection, FromQueryResult, Statement};
use sha2::{Digest as _, Sha256};
use state::proto::coordinator_job_request::Operation;
use state::proto::state_service_server::StateService as _;
use state::proto::*;
use state::{ConcurrencyController, Database, StateServiceImpl, auth::create_jwt};
use tokio_stream::StreamExt as _;
use tonic::{Code, Request, Response, Status};

const APP: &str = "app-1";
const AUDIENCE: &str = "database-test";
/// 1 January 2030, and later moments that have a fraction.
const IN_2030: i64 = 1_893_456_000;

type Error = Box<dyn std::error::Error>;

fn unix_now() -> Result<i64, Error> {
    Ok(i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?)
}

fn key(label: &str) -> SigningKey {
    SigningKey::from_bytes(&Sha256::digest(label).into())
}

fn public_key(key: &SigningKey) -> String {
    hex::encode(key.verifying_key().as_bytes())
}

fn token(label: &str, scope: &str) -> Result<Option<JwtAuth>, Error> {
    let key = key(label);
    let token = create_jwt(&key.to_bytes(), &public_key(&key), 600, AUDIENCE, scope)?;
    Ok(Some(JwtAuth { token }))
}

fn time(seconds: i64, nanos: i32) -> Option<Timestamp> {
    Some(Timestamp { seconds, nanos })
}

fn details(name: &str, number: f64) -> Option<Struct> {
    let value = |kind| Value { kind: Some(kind) };
    Some(Struct {
        fields: [
            ("name".to_string(), value(Kind::StringValue(name.to_string()))),
            ("number".to_string(), value(Kind::NumberValue(number))),
            ("ready".to_string(), value(Kind::BoolValue(true))),
        ]
        .into(),
    })
}

fn server() -> Result<String, Error> {
    Ok(std::env::var("TEST_DATABASE_URL")
        .map_err(|_| "TEST_DATABASE_URL must name a test server")?
        .trim_end_matches('/')
        .to_string())
}

/// The tables of `state.sql`, with the two columns of `jobs` that the service can't use yet as it expects them:
/// it reads `attempts` as a signed number and writes `status` in small letters.
fn tables() -> Result<String, Error> {
    let mut tables = include_str!("../../../state/state.sql").to_string();
    for (column, expected) in [
        ("`attempts` TINYINT UNSIGNED", "`attempts` SMALLINT"),
        ("`status` ENUM('PENDING', 'RUNNING', 'COMPLETED', 'FAILED')", "`status` VARCHAR(20)"),
    ] {
        if tables.matches(column).count() != 1 {
            return Err(format!("state.sql has changed: {column}").into());
        }
        tables = tables.replace(column, expected);
    }
    Ok(tables)
}

/// A new database with these tables, and its address.
async fn new_database(name: &str) -> Result<(Database, String), Error> {
    static ENVIRONMENT: Once = Once::new();
    // SAFETY: this is the only write, and every test passes here before it reads the environment.
    ENVIRONMENT.call_once(|| unsafe { std::env::set_var("SILVANA_AUD", AUDIENCE) });
    let name = format!("{name}_{}", SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos());
    let connection = sea_orm::Database::connect(server()?).await?;
    connection.execute_unprepared(&format!("CREATE DATABASE {name}")).await?;
    let address = format!("{}/{name}", server()?);
    let database = Database::new(&address).await?;
    database.execute_raw(&tables()?).await?;
    Ok((database, address))
}

#[derive(FromQueryResult)]
struct Row {
    line: Option<String>,
}

/// The rows of a query with one text column `line`, read as plain text.
async fn lines(connection: &DatabaseConnection, sql: &str) -> Result<String, Error> {
    let rows = Row::find_by_statement(Statement::from_string(DatabaseBackend::MySql, sql))
        .all(connection)
        .await?;
    let lines: Vec<_> = rows.into_iter().map(|row| row.line.unwrap_or("NULL".to_string())).collect();
    Ok(lines.join(" | "))
}

/// Replaces what stands between `start` and `end`, after `check` has accepted it.
fn mask(text: &str, start: &str, end: &str, check: impl Fn(&str) -> Option<String>) -> Result<String, Error> {
    let (mut masked, mut rest) = (String::new(), text);
    while let Some((before, after)) = rest.split_once(start) {
        let (value, after) = after.split_once(end).ok_or("the end is missing")?;
        let name = check(value).ok_or_else(|| format!("{start}{value}{end} in {text}"))?;
        masked += &format!("{before}{start}{name}{end}");
        rest = after;
    }
    Ok(masked + rest)
}

struct Answers {
    golden: Golden,
    count: usize,
    start: i64,
}

impl Answers {
    /// Times of this run become `now` or `now+300`, with the precision that the database kept.
    fn add(&mut self, name: &str, text: String) -> TestResult {
        let text = mask(&text, "Timestamp { ", " }", |value| {
            let (seconds, nanos) = value.strip_prefix("seconds: ")?.split_once(", nanos: ")?;
            let (seconds, nanos): (i64, i32) = (seconds.parse().ok()?, nanos.parse().ok()?);
            let fraction = match nanos {
                0 => "",
                nanos if nanos % 1_000_000 == 0 => ".milliseconds",
                nanos if nanos % 1000 == 0 => ".microseconds",
                _ => ".nanoseconds",
            };
            match seconds - self.start {
                -1..60 => Some(format!("now{fraction}")),
                later @ 60..86_400 => Some(format!("now+{}{fraction}", later / 60 * 60)),
                _ => Some(format!("{seconds}.{nanos:09}")),
            }
        })?;
        let text = mask(&text, "wait_time_ms: Some(", ")", |value| {
            (value.parse::<u64>().ok()? < 5000).then(|| "short".to_string())
        })?;
        let text = mask(&text, "time_since_last_block: Some(", ")", |value| {
            (500..60_000).contains(&value.parse::<u64>().ok()?).then(|| "seconds".to_string())
        })?;
        let text = mask(&text, "rescheduled for ", "\"", |value| {
            let parts = (value.get(..2)?, value.get(10..11)?, value.ends_with('Z'));
            (parts == ("20", "T", true)).then(|| "a time".to_string())
        })?;
        self.count += 1;
        self.golden.text(format!("{:03} {name}", self.count), text)
    }
}

/// Calls a method of the service, records the answer and returns it.
macro_rules! call {
    ($answers:ident, $service:ident.$method:ident, $request:expr) => {{
        let answer: Result<_, Status> = $service.$method(Request::new($request)).await;
        let answer = answer.map(Response::into_inner);
        let text = match &answer {
            Ok(answer) => format!("{answer:?}"),
            Err(status) => format!("{:?}: {}", status.code(), status.message()),
        };
        $answers.add(stringify!($method), text)?;
        answer
    }};
}

#[tokio::test]
#[ignore = "live: needs a database server"]
async fn answers_are_unchanged() -> TestResult {
    let (database, _) = new_database("state_answers").await?;
    let database = Arc::new(database);
    let connection = database.connection_arc();
    let locks = Arc::new(ConcurrencyController::new(connection.clone()));
    let service = StateServiceImpl::new(database.clone(), None, locks.clone());
    let mut answers = Answers { golden: Golden::default(), count: 0, start: unix_now()? };
    let auth = token("owner", "app_instance app-1")?;
    let app_instance_id = APP.to_string();

    // App instances
    let create = |id: &str, scope: &str| -> Result<_, Error> {
        Ok(CreateAppInstanceRequest {
            auth: token("owner", scope)?,
            app_instance_id: id.to_string(),
            name: "Zähler 数".to_string(),
            description: Some("first".to_string()),
            metadata: details("app", 1.5),
        })
    };
    call!(answers, service.create_app_instance, create(APP, "app_instance app-1")?)?;
    call!(answers, service.create_app_instance, create(APP, "app_instance app-1")?).err();
    call!(answers, service.create_app_instance, create("app-2", "app_instance app-1")?).err();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    call!(answers, service.create_app_instance, create("app-2", "app_instance app-2")?)?;
    call!(answers, service.get_app_instance, GetAppInstanceRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
    })?;
    call!(answers, service.get_app_instance, GetAppInstanceRequest {
        auth: token("stranger", "app_instance app-1")?,
        app_instance_id: app_instance_id.clone(),
    })
    .err();
    for offset in [0, 1] {
        call!(answers, service.list_app_instances, ListAppInstancesRequest {
            auth: auth.clone(),
            limit: Some(1),
            offset: Some(offset),
        })?;
    }

    // Actions and states
    for number in 1..=3_u8 {
        call!(answers, service.submit_user_action, SubmitUserActionRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            action_type: "add".to_string(),
            action_data: vec![number, 0, 255],
            action_da: (number == 2).then(|| "da-2".to_string()),
            metadata: if number == 3 { details("action", -2.0) } else { None },
        })?;
    }
    call!(answers, service.get_user_actions, GetUserActionsRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        from_sequence: 2,
        to_sequence: 3,
    })?;
    let state_data = vec![0, 1, 2];
    let state_hash = Sha256::digest(&state_data).to_vec();
    for (sequence, state_hash) in [(1, vec![1; 32]), (1, state_hash.clone()), (1, state_hash.clone()), (2, state_hash)] {
        call!(answers, service.update_optimistic_state, UpdateOptimisticStateRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            sequence,
            state_hash,
            state_data: state_data.clone(),
            state_da: None,
            transition_data: Some(vec![9]),
            transition_da: Some("transition".to_string()),
            commitment: Some(vec![2; 32]),
            metadata: details("optimistic", 0.0),
        })
        .err();
    }
    for sequence in [Some(1), None] {
        call!(answers, service.get_optimistic_state, GetOptimisticStateRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            sequence,
        })?;
    }
    for sequence in [1, 2] {
        call!(answers, service.submit_proved_state, SubmitProvedStateRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            sequence,
            state_hash: vec![3; 32],
            state_data: Some(vec![4, 5]),
            state_da: None,
            proof_data: Some(vec![6]),
            proof_da: Some("proof".to_string()),
            proof_hash: Some(vec![7; 32]),
            commitment: None,
            metadata: None,
        })?;
    }
    for state_type in [StateType::Action, StateType::Optimistic, StateType::Proved] {
        call!(answers, service.get_state, GetStateRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            sequence: 2,
            state_type: state_type.into(),
        })
        .err();
    }
    for sequence in [2, 3] {
        call!(answers, service.update_state_for_sequence, UpdateStateForSequenceRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            sequence,
            new_state_data: Some(vec![8, 8]),
            new_data_availability_hash: Some("new".to_string()),
        })?;
    }
    call!(answers, service.get_latest_state, GetLatestStateRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
    })?;
    call!(answers, service.get_state_range, GetStateRangeRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        from_sequence: 1,
        to_sequence: 3,
        include_proofs: true,
    })?;

    // Keys and values
    let text = |key: &str, value: &str| SetKvStringRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        key: key.to_string(),
        value: value.to_string(),
    };
    for (key, value) in [("user:1", "one"), ("user:1", "eins"), ("User:1", "upper"), ("user%", "ü'\"\\")] {
        call!(answers, service.set_kv_string, text(key, value))?;
    }
    call!(answers, service.batch_kv_string, BatchKvStringRequest {
        auth: auth.clone(),
        sets: vec![text("user:2", "two"), text("other", "")],
        deletes: vec![DeleteKvStringRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            key: "User:1".to_string(),
        }],
    })?;
    for key in ["user:1", "User:1", "user%", "other"] {
        call!(answers, service.get_kv_string, GetKvStringRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            key: key.to_string(),
        })?;
    }
    for (prefix, limit) in [(Some("user:"), None), (None, Some(2))] {
        call!(answers, service.list_kv_string_keys, ListKvStringKeysRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            prefix: prefix.map(str::to_string),
            limit,
        })?;
    }
    call!(answers, service.delete_kv_string, DeleteKvStringRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        key: "user:1".to_string(),
    })?;
    let binary = |key: &[u8], value: &[u8]| SetKvBinaryRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        key: key.to_vec(),
        value: value.to_vec(),
        value_da: Some("da".to_string()),
    };
    for (key, value) in [(&[1, 0][..], &[1][..]), (&[1, 0], &[2, 255]), (&[1, 255], &[0]), (&[2], &[])] {
        call!(answers, service.set_kv_binary, binary(key, value))?;
    }
    call!(answers, service.batch_kv_binary, BatchKvBinaryRequest {
        auth: auth.clone(),
        sets: vec![binary(&[255, 255], &[3])],
        deletes: vec![DeleteKvBinaryRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            key: vec![2],
        }],
    })?;
    for key in [vec![1, 0], vec![2]] {
        call!(answers, service.get_kv_binary, GetKvBinaryRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            key,
        })?;
    }
    for prefix in [Some(vec![1]), Some(vec![255]), None] {
        call!(answers, service.list_kv_binary_keys, ListKvBinaryKeysRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            prefix,
            limit: None,
        })?;
    }
    call!(answers, service.delete_kv_binary, DeleteKvBinaryRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        key: vec![1, 0],
    })?;

    // Objects
    let objects = token("owner", "app_instance app-1 object o-1 object o-2")?;
    for id in ["o-1", "o-2", "o-1"] {
        call!(answers, service.create_object, CreateObjectRequest {
            auth: objects.clone(),
            object_id: id.to_string(),
            object_type: "coin".to_string(),
            object_data: Some(vec![1, 2, 3]),
            object_da: None,
            shared: id == "o-2",
            metadata: details(id, 7.0),
        })
        .err();
    }
    for expected_version in [1, 1] {
        call!(answers, service.update_object, UpdateObjectRequest {
            auth: objects.clone(),
            object_id: "o-1".to_string(),
            object_data: Some(vec![4]),
            object_da: Some("object".to_string()),
            expected_version,
        })
        .err();
    }
    let versions = || GetObjectVersionsRequest {
        auth: objects.clone(),
        object_id: "o-1".to_string(),
        limit: Some(10),
        offset: None,
    };
    call!(answers, service.get_object_versions, versions())?;
    call!(answers, service.transfer_object, TransferObjectRequest {
        auth: objects.clone(),
        object_id: "o-1".to_string(),
        new_owner: public_key(&key("new owner")),
    })?;
    for version in [None, Some(1), Some(9)] {
        call!(answers, service.get_object, GetObjectRequest {
            auth: objects.clone(),
            object_id: "o-1".to_string(),
            version,
        })
        .err();
    }
    call!(answers, service.get_object_versions, versions()).err();

    // Locks through the service
    let lock = |req_id: &str, object_ids: &[&str]| RequestLocksRequest {
        auth: auth.clone(),
        req_id: req_id.to_string(),
        object_ids: object_ids.iter().map(ToString::to_string).collect(),
        transaction_type: Some("move".to_string()),
        timeout_seconds: 1,
    };
    call!(answers, service.request_locks, lock("req-1", &["o-2", "o-1"]))?;
    call!(answers, service.request_locks, lock("req-2", &["o-1"]))?;
    call!(answers, service.get_lock_queue, GetLockQueueRequest {
        auth: auth.clone(),
        object_id: "o-1".to_string(),
    })?;
    call!(answers, service.release_locks, ReleaseLocksRequest {
        auth: auth.clone(),
        req_id: "req-1".to_string(),
    })?;
    call!(answers, service.request_locks, lock("req-3", &["o-1"]))?;
    for req_id in ["req-1", "req-2", "req-3", "req-4"] {
        call!(answers, service.get_lock_status, GetLockStatusRequest {
            auth: auth.clone(),
            req_id: req_id.to_string(),
        })
        .err();
    }

    // Jobs
    for (method, interval_ms) in [("once", None), ("hourly", Some(3_600_000)), ("fails", None)] {
        call!(answers, service.create_job, CreateJobRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            description: Some("job".to_string()),
            developer: "dev".to_string(),
            agent: "agent".to_string(),
            agent_method: method.to_string(),
            block_number: Some(1),
            sequences: vec![1, u64::MAX],
            sequences1: vec![],
            sequences2: vec![2],
            data: Some(vec![0, 255]),
            data_da: None,
            interval_ms,
            metadata: details(method, 1e20),
            agent_jwt: Some("text".to_string()),
            jwt_expires_at: time(IN_2030, 400_000_000),
        })
        .err();
    }
    for job_sequence in [1, 9] {
        call!(answers, service.start_job, StartJobRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            job_sequence,
        })
        .err();
    }
    for job_sequence in [1, 2] {
        call!(answers, service.complete_job, CompleteJobRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            job_sequence,
        })
        .err();
    }
    call!(answers, service.fail_job, FailJobRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        job_sequence: 3,
        error_message: "no memory".to_string(),
    })
    .err();
    for job_sequence in [1, 2, 3, 9] {
        call!(answers, service.get_job, GetJobRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            job_sequence,
        })
        .err();
    }
    for status in [None, Some(JobStatus::Failed.into())] {
        call!(answers, service.list_jobs, ListJobsRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            status,
            limit: Some(2),
            offset: None,
        })
        .err();
    }
    call!(answers, service.get_pending_jobs, GetPendingJobsRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        developer: Some("dev".to_string()),
        agent: None,
        agent_method: None,
        limit: 10,
    })
    .err();

    // Proofs: the time keeps whole seconds only
    for (number, proof_time) in [(1, None), (2, time(IN_2030, 499_000_000)), (3, time(IN_2030, 501_000_000))] {
        call!(answers, service.submit_proof, SubmitProofRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            proof_type: "price".to_string(),
            claim_json: details("claim", f64::from(number)),
            claim_hash: Some(vec![1; 32]),
            claim_data: None,
            claim_da: Some("claim".to_string()),
            proof_data: Some(vec![2]),
            proof_da: None,
            proof_hash: None,
            proof_time,
            metadata: None,
        })?;
    }
    let first = call!(answers, service.get_proof, GetProofRequest { auth: auth.clone(), proof_id: 1 })?;
    call!(answers, service.get_proof, GetProofRequest { auth: auth.clone(), proof_id: 9 }).err();
    let first = first.proof.ok_or("no proof")?;
    for (after, limit) in [(None, 2), (Some(first), 1)] {
        call!(answers, service.list_proofs, ListProofsRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            proof_type: Some("price".to_string()),
            last_proved_at: after.as_ref().and_then(|proof| proof.proved_at),
            last_app_instance_id: after.as_ref().map(|proof| proof.app_instance_id.clone()),
            last_id: after.as_ref().map(|proof| proof.id),
            limit: Some(limit),
        })?;
    }

    // Blocks
    for sequence in [4, 5] {
        call!(answers, service.try_create_block, TryCreateBlockRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
        })?;
        tokio::time::sleep(Duration::from_millis(2000)).await;
        call!(answers, service.update_state_for_sequence, UpdateStateForSequenceRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            sequence,
            new_state_data: Some(vec![8]),
            new_data_availability_hash: None,
        })?;
    }
    call!(answers, service.update_block_state_da, UpdateBlockStateDaRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        block_number: 1,
        state_da: "state".to_string(),
    })?;
    call!(answers, service.update_block_proof_da, UpdateBlockProofDaRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        block_number: 1,
        proof_da: "proof".to_string(),
    })?;
    call!(answers, service.get_block, GetBlockRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        block_number: 1,
    })?;
    call!(answers, service.get_blocks_range, GetBlocksRangeRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        from_block: 1,
        to_block: 5,
    })?;

    // Proving. No method creates this row.
    connection
        .execute_unprepared(
            "INSERT INTO proof_calculations (app_instance_id, id, block_number, start_sequence, end_sequence, proofs)
             VALUES ('app-1', 'calculation', 1, 1, 2, '[]')",
        )
        .await?;
    for (sequences, merged) in [(vec![1], false), (vec![2], false), (vec![1, 2], true)] {
        let (merged_sequences_1, merged_sequences_2) = if merged { (vec![1], vec![2]) } else { (vec![], vec![]) };
        call!(answers, service.start_proving, StartProvingRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            block_number: 1,
            sequences: sequences.clone(),
            merged_sequences_1: merged_sequences_1.clone(),
            merged_sequences_2: merged_sequences_2.clone(),
        })?;
        call!(answers, service.submit_calculated_proof, SubmitCalculatedProofRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            block_number: 1,
            sequences,
            merged_sequences_1,
            merged_sequences_2,
            job_id: "job".to_string(),
            da_hash: "hash".to_string(),
            cpu_cores: 1,
            prover_architecture: "arm64".to_string(),
            prover_memory: 1,
            cpu_time: 1,
        })?;
    }
    call!(answers, service.reject_proof, RejectProofRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        block_number: 1,
        sequences: vec![1],
    })
    .err();
    let calculation = service
        .get_proof_calculation(Request::new(GetProofCalculationRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            block_number: 1,
        }))
        .await?
        .into_inner()
        .proof_calculation
        .ok_or("no calculation")?;
    for proof in &calculation.proofs {
        let age = unix_now()? - i64::try_from(proof.timestamp / 1000)?;
        assert!((-1..10).contains(&age), "the time of a calculated proof: {proof:?}");
    }
    let proofs = calculation.proofs.into_iter().map(|proof| ProofInCalculation { timestamp: 0, ..proof }).collect();
    answers.add("get_proof_calculation", format!("{:?}", ProofCalculation { proofs, ..calculation }))?;

    // Settlement
    let chain = "ethereum:holesky".to_string();
    for address in [None, Some("0x01".to_string())] {
        call!(answers, service.set_settlement_address, SetSettlementAddressRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            chain: chain.clone(),
            settlement_address: address,
        })?;
    }
    call!(answers, service.get_settlement_chains, GetSettlementChainsRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
    })?;
    call!(answers, service.get_settlement_address, GetSettlementAddressRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        chain: chain.clone(),
    })?;
    call!(answers, service.get_settlement_job_for_chain, GetSettlementJobForChainRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        chain: chain.clone(),
    })?;
    for hash in ["0x02", "0x03"] {
        call!(answers, service.update_block_settlement_tx_hash, UpdateBlockSettlementTxHashRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            block_number: 1,
            chain: chain.clone(),
            settlement_tx_hash: Some(hash.to_string()),
            sent_to_settlement_at: time(IN_2030 + 60, 0),
        })?;
    }
    call!(
        answers,
        service.update_block_settlement_tx_included_in_block,
        UpdateBlockSettlementTxIncludedInBlockRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            block_number: 1,
            chain: chain.clone(),
            settlement_tx_included_in_block: Some(77),
            settled_at: time(IN_2030 + 120, 999_000_000),
        }
    )?;
    call!(answers, service.get_block_settlement, GetBlockSettlementRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        block_number: 1,
        chain: chain.clone(),
    })?;

    // Small ones
    for value in ["value", "again"] {
        call!(answers, service.add_metadata, AddMetadataRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            key: "key".to_string(),
            value: value.to_string(),
        })
        .err();
    }
    call!(answers, service.get_metadata, GetMetadataRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        key: "key".to_string(),
    })?;
    call!(answers, service.is_app_paused, IsAppPausedRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
    })?;
    call!(answers, service.get_min_time_between_blocks, GetMinTimeBetweenBlocksRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
    })?;

    // Access of a coordinator
    let coordinator = key("coordinator");
    let coordinator_id = public_key(&coordinator);
    connection
        .execute_unprepared(&format!(
            "INSERT INTO coordinator_groups (group_id, group_name) VALUES ('group-1', 'Group');
             INSERT INTO coordinator_group_members (group_id, coordinator_public_key, added_by)
             VALUES ('group-1', '{coordinator_id}', 'test')"
        ))
        .await?;
    let operation = |name: &str, operation: Operation| -> Result<_, Error> {
        let timestamp = unix_now()?;
        let message = format!("{coordinator_id}:{APP}:{name}:{timestamp}:nonce");
        Ok(CoordinatorJobRequest {
            coordinator_auth: Some(CoordinatorAuth {
                coordinator_public_key: coordinator_id.clone(),
                signature: hex::encode(coordinator.sign(message.as_bytes()).to_bytes()),
                timestamp,
                nonce: "nonce".to_string(),
            }),
            app_instance_id: APP.to_string(),
            operation: Some(operation),
        })
    };
    let count = || operation("get_total_count", Operation::GetTotalCount(GetTotalJobsCountOperation {}));
    let grant = |group: &str, level: &str, seconds: i64| GrantCoordinatorAccessRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        group_id: group.to_string(),
        access_level: level.to_string(),
        expires_at: time(seconds, 0),
    };
    call!(answers, service.coordinator_job_operation, count()?).err();
    call!(answers, service.grant_coordinator_access, grant("group-9", "FULL", IN_2030)).err();
    call!(answers, service.grant_coordinator_access, grant("group-1", "FULL", 1_000_000_000))?;
    call!(answers, service.coordinator_job_operation, count()?).err();
    call!(answers, service.grant_coordinator_access, grant("group-1", "FULL", IN_2030))?;
    call!(answers, service.list_coordinator_access, ListCoordinatorAccessRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
    })?;
    let create = CreateJobOperation {
        description: None,
        developer: "dev".to_string(),
        agent: "agent".to_string(),
        agent_method: "coordinated".to_string(),
        block_number: None,
        sequences: vec![3],
        sequences1: vec![],
        sequences2: vec![],
        data: None,
        data_da: None,
        interval_ms: None,
        agent_jwt: None,
        jwt_expires_at: time(IN_2030, 0),
    };
    let merge = CreateMergeJobOperation {
        block_number: 1,
        sequences: vec![1, 2],
        sequences1: vec![1],
        sequences2: vec![2],
        job_description: None,
    };
    let settle = CreateSettleJobOperation { block_number: 1, chain, job_description: None };
    let all_jobs = GetPendingJobSequencesOperation { developer: None, agent: None, agent_method: None };
    for (name, request) in [
        ("create_job", Operation::Create(create)),
        ("start_job", Operation::Start(StartJobOperation { job_sequence: 2 })),
        ("complete_job", Operation::Complete(CompleteJobOperation { job_sequence: 2 })),
        ("fail_job", Operation::Fail(FailJobOperation { job_sequence: 4, error_message: "no".to_string() })),
        ("get_job", Operation::Get(GetJobOperation { job_sequence: 4 })),
        ("create_merge_job", Operation::CreateMergeJob(merge)),
        ("create_settle_job", Operation::CreateSettleJob(settle)),
        ("get_pending_sequences", Operation::GetPendingSequences(all_jobs)),
        ("get_pending_count", Operation::GetPendingCount(GetPendingJobsCountOperation {})),
        ("get_failed_count", Operation::GetFailedCount(GetFailedJobsCountOperation {})),
        ("get_total_count", Operation::GetTotalCount(GetTotalJobsCountOperation {})),
        ("get_pending_jobs", Operation::GetPendingJobs(GetPendingJobsOperation {})),
        ("get_failed_jobs", Operation::GetFailedJobs(GetFailedJobsOperation {})),
        ("get_jobs_batch", Operation::GetJobsBatch(GetJobsBatchOperation { job_sequences: vec![1, 3] })),
        ("restart_failed_jobs", Operation::RestartFailedJobs(RestartFailedJobsOperation { job_sequences: vec![3] })),
        ("remove_failed_jobs", Operation::RemoveFailedJobs(RemoveFailedJobsOperation { job_sequences: vec![] })),
        ("terminate_job", Operation::Terminate(TerminateJobOperation { job_sequence: 1 })),
    ] {
        call!(answers, service.coordinator_job_operation, operation(name, request)?).err();
    }
    let audit = "SELECT CONCAT_WS(' ', action, success, IFNULL(job_sequence, '-'), IFNULL(error_message, '-'),
                 TIMESTAMPDIFF(SECOND, timestamp, NOW()) BETWEEN -1 AND 30) AS line
                 FROM coordinator_audit_log ORDER BY id";
    answers.add("audit log", lines(&connection, audit).await?)?;
    for _ in 0..2 {
        call!(answers, service.revoke_coordinator_access, RevokeCoordinatorAccessRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            group_id: "group-1".to_string(),
        })
        .err();
    }

    // Events of jobs
    let request = SubscribeJobEventsRequest {
        auth: None,
        app_instance_id: app_instance_id.clone(),
        from_job_sequence: Some(1),
    };
    let mut events = service.subscribe_job_events(Request::new(request)).await?.into_inner();
    let event = tokio::time::timeout(Duration::from_secs(10), events.next()).await;
    answers.add("job event", format!("{:?}", event.map_err(|_| "no event").transpose()))?;

    // Stored times, as the database sees them
    for (table, column) in [
        ("jobs", "jwt_expires_at"),
        ("proofs", "proof_time"),
        ("block_settlements", "sent_to_settlement_at"),
        ("block_settlements", "settled_at"),
    ] {
        let sql = format!("SELECT CAST(UNIX_TIMESTAMP({column}) AS CHAR) AS line FROM {table} ORDER BY created_at");
        let sql = if table == "proofs" { sql.replace("created_at", "id") } else { sql };
        answers.add(&format!("stored {table}.{column}"), lines(&connection, &sql).await?)?;
    }

    for sequences_to_purge in [2, 100] {
        call!(answers, service.purge, PurgeRequest {
            auth: auth.clone(),
            app_instance_id: app_instance_id.clone(),
            sequences_to_purge,
        })
        .err();
    }
    answers.golden.check("database.txt")
}

/// Callers choose these times. One that can't exist is an error for them: nothing is stored, and the service goes on.
#[tokio::test]
#[ignore = "live: needs a database server"]
async fn impossible_times_are_refused() -> TestResult {
    let (database, _) = new_database("state_times").await?;
    let database = Arc::new(database);
    let connection = database.connection_arc();
    let service = StateServiceImpl::new(database, None, Arc::new(ConcurrencyController::new(connection.clone())));
    let (auth, app_instance_id) = (token("owner", "app_instance app-1")?, APP.to_string());
    let chain = "ethereum:holesky".to_string();

    let app = CreateAppInstanceRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        name: "app".to_string(),
        description: None,
        metadata: None,
    };
    service.create_app_instance(Request::new(app)).await?;
    connection
        .execute_unprepared("INSERT INTO coordinator_groups (group_id, group_name) VALUES ('group-1', 'Group')")
        .await?;

    let job = |jwt_expires_at, interval_ms| CreateJobRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        description: None,
        developer: "dev".to_string(),
        agent: "agent".to_string(),
        agent_method: "method".to_string(),
        block_number: None,
        sequences: vec![],
        sequences1: vec![],
        sequences2: vec![],
        data: None,
        data_da: None,
        interval_ms,
        metadata: None,
        agent_jwt: None,
        jwt_expires_at,
    };
    let proof = |proof_time| SubmitProofRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        proof_type: "price".to_string(),
        claim_json: None,
        claim_hash: None,
        claim_data: None,
        claim_da: Some("claim".to_string()),
        proof_data: Some(vec![2]),
        proof_da: None,
        proof_hash: None,
        proof_time,
        metadata: None,
    };
    let proofs_after = |last_proved_at| ListProofsRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        proof_type: None,
        last_proved_at,
        last_app_instance_id: Some(app_instance_id.clone()),
        last_id: Some(1),
        limit: None,
    };
    let sent = |sent_to_settlement_at| UpdateBlockSettlementTxHashRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        block_number: 1,
        chain: chain.clone(),
        settlement_tx_hash: None,
        sent_to_settlement_at,
    };
    let settled = |settled_at| UpdateBlockSettlementTxIncludedInBlockRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        block_number: 1,
        chain: chain.clone(),
        settlement_tx_included_in_block: Some(77),
        settled_at,
    };
    let access = |expires_at| GrantCoordinatorAccessRequest {
        auth: auth.clone(),
        app_instance_id: app_instance_id.clone(),
        group_id: "group-1".to_string(),
        access_level: "FULL".to_string(),
        expires_at,
    };
    service.update_block_settlement_tx_hash(Request::new(sent(time(IN_2030, 0)))).await?;

    for (seconds, nanos) in [(i64::MAX, 0), (i64::MIN, 0), (253_402_300_800, 0), (0, -1), (0, i32::MAX)] {
        let bad = time(seconds, nanos);
        for (name, answer) in [
            ("jwt_expires_at", service.create_job(Request::new(job(bad, None))).await.err()),
            ("proof_time", service.submit_proof(Request::new(proof(bad))).await.err()),
            ("last_proved_at", service.list_proofs(Request::new(proofs_after(bad))).await.err()),
            ("sent_to_settlement_at", service.update_block_settlement_tx_hash(Request::new(sent(bad))).await.err()),
            ("settled_at", service.update_block_settlement_tx_included_in_block(Request::new(settled(bad))).await.err()),
            ("expires_at", service.grant_coordinator_access(Request::new(access(bad))).await.err()),
        ] {
            let status = answer.ok_or_else(|| format!("{name} of {seconds} s and {nanos} ns was accepted"))?;
            assert_eq!((status.code(), status.message()), (Code::InvalidArgument, &*format!("Invalid {name} timestamp")));
        }
    }
    for interval_ms in [u64::MAX, 1 << 62] {
        let status = service.create_job(Request::new(job(None, Some(interval_ms)))).await.err().ok_or("accepted")?;
        assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
    }

    let stored = "SELECT CONCAT_WS(' ', (SELECT COUNT(*) FROM jobs), (SELECT COUNT(*) FROM proofs),
                  (SELECT COUNT(*) FROM app_instance_coordinator_access),
                  (SELECT COUNT(*) FROM block_settlements WHERE settled_at IS NULL)) AS line";
    assert_eq!(lines(&connection, stored).await?, "0 0 0 1");
    let job = service.create_job(Request::new(job(time(IN_2030, 0), Some(1000)))).await?.into_inner();
    assert_eq!(job.job_sequence, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "live: needs a database server"]
async fn locks_end_in_time() -> TestResult {
    let (database, _) = new_database("state_locks").await?;
    let connection = database.connection_arc();
    let app = format!("INSERT INTO app_instances (app_instance_id, owner, name) VALUES ('{APP}', 'owner', 'app')");
    connection.execute_unprepared(&app).await?;
    let locks = Arc::new(ConcurrencyController::new(connection.clone()));
    let lease = "SELECT CONCAT_WS(' ', object_id, status, TIMESTAMPDIFF(MINUTE, queued_at, lease_until)) AS line
                 FROM object_lock_queue ORDER BY object_id, queued_at, status";

    let first = locks.acquire_lock(APP, "o-1", "holder", None).await?;
    assert!(locks.is_locked(APP, "o-1").await?);
    assert!(!locks.is_locked(APP, "o-2").await?);
    assert!(locks.acquire_lock(APP, "o-1", "other", None).await.is_err());
    assert_eq!(lines(&connection, lease).await?, "o-1 GRANTED 5");
    locks.extend_lock(&first, 600).await?;
    assert_eq!(lines(&connection, lease).await?, "o-1 GRANTED 15");

    let waiting = locks.queue_lock_request(APP, "o-1", "other").await?;
    locks.release_lock(&first).await?;
    assert_eq!(lines(&connection, lease).await?, "o-1 RELEASED 15 | o-1 GRANTED 5");
    locks.release_lock(&waiting).await?;
    assert!(!locks.is_locked(APP, "o-1").await?);

    let objects = || vec!["o-3".to_string(), "o-2".to_string(), "o-3".to_string()];
    let bundle = locks.acquire_lock_bundle(APP, objects(), "holder").await?;
    assert!(locks.acquire_lock_bundle(APP, objects(), "other").await.is_err());
    assert_eq!(locks.get_all_active_locks().await.len(), 2);
    locks.release_lock_bundle(&bundle).await?;
    let bundle = locks.acquire_lock_bundle(APP, objects(), "other").await?;

    // A lease that has ended no longer counts, and the cleanup marks it.
    let end = "UPDATE object_lock_queue SET lease_until = NOW() - INTERVAL 2 SECOND WHERE status = 'GRANTED'";
    connection.execute_unprepared(end).await?;
    assert!(!locks.is_locked(APP, "o-2").await?);
    let third = locks.acquire_lock_bundle(APP, objects(), "third").await?;
    assert_ne!(third, bundle);
    connection.execute_unprepared(end).await?;
    locks.clone().start_cleanup_task();
    let open = "SELECT CAST(COUNT(*) AS CHAR) AS line FROM object_lock_queue WHERE status = 'GRANTED'";
    for attempt in 0.. {
        if lines(&connection, open).await? == "0" {
            break;
        }
        assert!(attempt < 50, "the cleanup does not mark locks that have ended");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

#[derive(FromQueryResult)]
struct Setting {
    #[sea_orm(from_alias = "Value")]
    value: String,
}

#[tokio::test]
#[ignore = "live: needs a database server"]
async fn connections_are_encrypted() -> TestResult {
    // Without a word about TLS in the address, the connection is encrypted too when the server can do it.
    let (_, address) = new_database("state_tls").await?;
    for (address, encrypted) in [
        (format!("{address}?ssl-mode=REQUIRED"), true),
        (address.clone(), true),
        (format!("{address}?ssl-mode=DISABLED"), false),
    ] {
        let database = Database::new(&address).await?;
        let cipher = Statement::from_string(DatabaseBackend::MySql, "SHOW STATUS LIKE 'Ssl_cipher'");
        let cipher = Setting::find_by_statement(cipher).one(database.connection()).await?.ok_or("no answer")?.value;
        assert_eq!(cipher.starts_with("TLS_"), encrypted, "{address} uses {cipher:?}");
    }
    Ok(())
}
