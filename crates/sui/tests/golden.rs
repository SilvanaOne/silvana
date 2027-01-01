//! Every Sui transaction silvana sends, and every object it reads, must stay the same byte for byte.

#[path = "../../../testing/golden.rs"]
mod golden;
mod pretend_sui;

use golden::{Golden, TestResult};
use pretend_sui::{PretendSui, hash, id, package_id, reference};
use serde_json::json;
use sui::app_instance as app;
use sui::{BuildResult, CoinInfo, MulticallOperations, SharedSuiState, SilvanaSuiInterface};

const APP: &str = "app instance";
const SUI: u64 = 1_000_000_000;

/// Writes Sui's binary format by hand, in the order of the Move structs.
#[derive(Default)]
struct Move(Vec<u8>);

impl Move {
    fn raw(mut self, bytes: &[u8]) -> Self {
        self.0.extend_from_slice(bytes);
        self
    }
    fn u64(self, value: u64) -> Self {
        self.raw(&value.to_le_bytes())
    }
    fn u8(self, value: u8) -> Self {
        self.raw(&[value])
    }
    fn uid(self, label: &str) -> Self {
        self.raw(&hash(label))
    }
    /// Length of a list or text; one byte is enough here.
    fn len(self, length: u8) -> Self {
        assert!(length < 128);
        self.u8(length)
    }
    fn text(self, text: &str) -> Self {
        self.len(text.len() as u8).raw(text.as_bytes())
    }
    fn table(self, label: &str, size: u64) -> Self {
        self.uid(label).u64(size)
    }
    fn element(self, label: &str) -> Self {
        self.len(32).raw(&hash(label))
    }
}

fn app_instance_bytes() -> Vec<u8> {
    Move::default()
        .uid(APP)
        .text("add")
        .u8(1)
        .text("adds numbers")
        .len(1)
        .text("color")
        .text("blue")
        .len(1)
        .text("key")
        .text("value")
        .len(1)
        .text("init")
        .u8(1)
        .text("first call")
        .text("dev")
        .text("agent")
        .text("prove")
        // state
        .uid("state")
        .u64(41)
        .uid("actions commitment")
        .u64(42)
        .element("r power")
        .element("actions")
        .table("state table", 3)
        .element("state commitment")
        .uid("rollback")
        .u64(5)
        .u64(6)
        .u64(7)
        .table("rollback table", 2)
        .table("blocks", 4)
        .table("proof calculations", 5)
        // sequence states
        .uid("sequence manager")
        .table("sequence states", 6)
        .u8(1)
        .u64(11)
        .u8(0)
        // jobs
        .uid("jobs")
        .table("jobs table", 7)
        .u64(2)
        .len(2)
        .u64(21)
        .u64(22)
        .len(3)
        .u64(23)
        .u64(24)
        .u64(25)
        .u64(3)
        .len(1)
        .text("dev")
        .len(1)
        .text("agent")
        .len(1)
        .text("prove")
        .len(2)
        .u64(23)
        .u64(24)
        .u64(26)
        .u8(3)
        .u64(100)
        .uid("admin")
        .u64(9)
        .u64(1_700_000_000_001)
        .u64(99)
        .element("previous actions")
        .u64(8)
        .u64(7)
        .u64(77)
        .u64(66)
        // settlements
        .len(1)
        .text("mina:devnet")
        .text("mina:devnet")
        .u64(7)
        .u8(1)
        .text("B62settle")
        .table("settlements", 1)
        .u8(1)
        .u64(31)
        .u8(1)
        .u64(60_000)
        .u64(1_700_000_000_002)
        .u64(1_700_000_000_003)
        .0
}

fn app_instance_json() -> serde_json::Value {
    let table =
        |label: &str, size: u64| json!({ "id": id(label).to_string(), "size": size.to_string() });
    json!({
        "id": id(APP).to_string(),
        "silvana_app_name": "add",
        "description": "adds numbers",
        "metadata": { "contents": [{ "key": "color", "value": "blue" }] },
        "kv": { "contents": [{ "key": "key", "value": "value" }] },
        "methods": { "contents": [{ "key": "init", "value": {
            "description": "first call", "developer": "dev", "agent": "agent", "agent_method": "prove"
        } }] },
        "state": { "id": id("state").to_string(), "sequence": "41", "state": table("state table", 3) },
        "blocks": table("blocks", 4),
        "proof_calculations": table("proof calculations", 5),
        "sequence_state_manager": {
            "id": id("sequence manager").to_string(),
            "sequence_states": table("sequence states", 6),
            "lowest_sequence": "11",
            "highest_sequence": null
        },
        "jobs": {
            "id": id("jobs").to_string(),
            "jobs": table("jobs table", 7),
            "failed_jobs_count": "2",
            "failed_jobs_index": { "contents": ["21", "22"] },
            "pending_jobs": { "contents": ["23", "24", 25] },
            "pending_jobs_count": "3",
            "pending_jobs_indexes": { "contents": [{ "key": "dev", "value": { "contents": [
                { "key": "agent", "value": { "contents": [
                    { "key": "prove", "value": { "contents": ["23", "24"] } }
                ] } }
            ] } }] },
            "next_job_sequence": "26",
            "max_attempts": 3
        },
        "sequence": "100",
        "admin": id("admin").to_string(),
        "block_number": "9",
        "previous_block_timestamp": "1700000000001",
        "previous_block_last_sequence": "99",
        "previous_block_actions_state": { "bytes": "AQID" },
        "last_proved_block_number": "8",
        "last_settled_block_number": "7",
        "last_settled_sequence": "77",
        "last_purged_sequence": "66",
        "settlements": { "contents": [{ "key": "mina:devnet", "value": {
            "chain": "mina:devnet",
            "last_settled_block_number": "7",
            "settlement_address": "B62settle",
            "block_settlements": table("settlements", 1),
            "settlement_job": "31"
        } }] },
        "isPaused": true,
        "min_time_between_blocks": "60000",
        "created_at": "1700000000002",
        "updated_at": "1700000000003"
    })
}

fn add_table_entries(node: &PretendSui) {
    let job = |sequence: u64, status: serde_json::Value| {
        json!({
            "id": id("job").to_string(),
            "job_sequence": sequence.to_string(),
            "description": "a job", "developer": "dev", "agent": "agent", "agent_method": "prove",
            "app": "add", "app_instance": id(APP).to_string(), "app_instance_method": "init",
            "block_number": "9", "sequences": ["1", "2"], "sequences1": ["1"], "sequences2": null,
            "data": "AAECAw==", "status": status, "attempts": 2,
            "interval_ms": "60000", "next_scheduled_at": null,
            "created_at": "1700000000004", "updated_at": "1700000000005"
        })
    };
    node.add_entry("jobs table", 23, &job(23, json!({ "@variant": "Pending" })));
    node.add_entry("jobs table", 24, &job(24, json!({ "@variant": "Running" })));
    node.add_entry(
        "jobs table",
        21,
        &job(21, json!({ "@variant": "Failed", "fields": ["no memory"] })),
    );
    node.add_entry("blocks", 9, &json!({
        "name": "block 9", "block_number": "9", "start_sequence": "90", "end_sequence": "99",
        "actions_commitment": { "bytes": "AQ==" }, "state_commitment": { "bytes": "AgI=" },
        "time_since_last_block": "1000", "number_of_transactions": "10",
        "start_actions_commitment": { "bytes": "Aw==" }, "end_actions_commitment": { "bytes": "BA==" },
        "state_data_availability": "walrus:state", "proof_data_availability": null,
        "created_at": "1700000000006", "state_calculated_at": "1700000000007", "proved_at": null
    }));
    node.add_entry("proof calculations", 9, &json!({
        "id": id("proof calculation").to_string(), "block_number": "9",
        "start_sequence": "90", "end_sequence": "99", "is_finished": false, "block_proof": null,
        "proofs": { "contents": [{ "key": ["90", "91"], "value": {
            "status": 2, "da_hash": "walrus:proof", "sequence1": ["90"], "sequence2": ["91"],
            "rejected_count": 1, "timestamp": "1700000000008", "prover": id("prover").to_string(),
            "user": null, "job_id": "job 23"
        } }] }
    }));
    node.add_entry(
        "sequence states",
        11,
        &json!({
            "sequence": "11", "state": "AAEC", "data_availability": "walrus:sequence",
            "optimistic_state": "AwQF", "transition_data": "BgcI"
        }),
    );
}

/// Writes JSON with sorted keys, whatever features `serde_json` was built with.
fn sorted(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let mut fields: Vec<_> = map.iter().collect();
            fields.sort_by_key(|(key, _)| key.as_str());
            let fields: Vec<_> = fields
                .iter()
                .map(|(key, value)| format!("{key:?}:{}", sorted(value)))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        serde_json::Value::Array(list) => format!(
            "[{}]",
            list.iter().map(sorted).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

/// Stores the one transaction the node got since the last call.
fn record(golden: &mut Golden, node: &PretendSui, name: &str) -> TestResult {
    let sent = node.take_sent();
    let [sent] = sent.as_slice() else {
        return Err(format!(
            "{name}: the node got {} transactions instead of one",
            sent.len()
        )
        .into());
    };
    golden.bytes(format!("transaction/{name}/bytes"), &sent.transaction)?;
    golden.bytes(format!("transaction/{name}/signature"), &sent.signature)
}

async fn app_instance_transactions(
    golden: &mut Golden,
    node: &PretendSui,
    app_id: &str,
    other_id: &str,
) -> TestResult {
    let text = |value: &str| value.to_string();
    macro_rules! send {
        ($name:literal, $call:expr) => {
            $call.await.map_err(|e| format!("{}: {e}", $name))?;
            record(golden, node, $name)?;
        };
    }

    if !SilvanaSuiInterface::new().start_job(app_id, 7).await {
        return Err("start_job failed".into());
    }
    record(golden, node, "start_job")?;
    send!("complete_job", app::complete_job_tx(app_id, 7));
    send!("fail_job", app::fail_job_tx(app_id, 7, "out of memory: ü"));
    send!("terminate_job", app::terminate_job_tx(app_id, 7, None));
    send!(
        "terminate_job_with_budget",
        app::terminate_job_tx(app_id, 7, Some(100_000_000))
    );
    send!(
        "restart_failed_jobs_all",
        app::restart_failed_jobs_with_sequences_tx(app_id, None, None)
    );
    send!(
        "restart_failed_jobs_some",
        app::restart_failed_jobs_with_sequences_tx(app_id, Some(vec![1, 2]), Some(200_000_000))
    );
    send!(
        "remove_failed_jobs",
        app::remove_failed_jobs_tx(app_id, Some(vec![3]), None)
    );
    send!(
        "submit_proof",
        app::submit_proof_tx(
            app_id,
            9,
            vec![1, 2, 3],
            Some(vec![1]),
            None,
            text("job"),
            text("walrus:hash"),
            8,
            text("arm64"),
            64,
            12_345,
        )
    );
    send!(
        "update_state_for_sequence",
        app::update_state_for_sequence_tx(
            app_id,
            5,
            Some(vec![1, 2, 3]),
            Some(text("walrus:state"))
        )
    );
    send!(
        "update_state_for_sequence_empty",
        app::update_state_for_sequence_tx(app_id, 5, None, None)
    );
    send!(
        "create_app_job",
        app::create_app_job_tx(
            app_id,
            text("settle"),
            Some(text("settles")),
            Some(9),
            Some(vec![1, 2]),
            Some(vec![1]),
            Some(vec![2]),
            vec![0, 255, 7],
            Some(60_000),
            Some(1_700_000_000_000),
            Some(text("mina:devnet")),
        )
    );
    send!(
        "create_app_job_empty",
        app::create_app_job_tx(
            app_id,
            text("init"),
            None,
            None,
            None,
            None,
            None,
            vec![],
            None,
            None,
            None,
        )
    );
    send!("reject_proof", app::reject_proof_tx(app_id, 9, vec![1, 2]));
    send!(
        "start_proving",
        app::start_proving_tx(app_id, 9, vec![1, 2], Some(vec![1]), Some(vec![2]))
    );
    send!(
        "create_merge_job",
        app::create_merge_job_with_proving_tx(
            app_id,
            9,
            vec![1, 2],
            vec![1],
            vec![2],
            Some(text("merge")),
        )
    );
    send!(
        "update_block_proof_data_availability",
        app::update_block_proof_data_availability_tx(app_id, 9, text("walrus:proof"))
    );
    send!(
        "update_block_state_data_availability",
        app::update_block_state_data_availability_tx(app_id, 9, text("walrus:state"))
    );
    send!(
        "increase_sequence",
        app::increase_sequence_tx(app_id, vec![1, 2], vec![3; 200])
    );
    send!("terminate_app_job", app::terminate_app_job_tx(app_id, 7));
    send!(
        "update_block_settlement_tx_hash",
        app::update_block_settlement_tx_hash_tx(app_id, 9, text("mina:devnet"), text("5Jhash"))
    );
    send!(
        "update_block_settlement_tx_included_in_block",
        app::update_block_settlement_tx_included_in_block_tx(
            app_id,
            9,
            text("mina:devnet"),
            1_700_000_000_000,
        )
    );
    send!("try_create_block", app::try_create_block_tx(app_id));
    send!("purge", app::purge_tx(app_id, 10, None, None));
    send!("set_kv", app::set_kv_tx(app_id, text("key"), text("value")));
    send!("delete_kv", app::delete_kv_tx(app_id, text("key")));
    send!(
        "add_metadata",
        app::add_metadata_tx(app_id, text("key"), text("value"))
    );

    let mut first = MulticallOperations::new(text(app_id), 32);
    first.complete_job_sequences = vec![1, 2];
    first.fail_job_sequences = vec![3];
    first.fail_errors = vec![text("broken")];
    first.terminate_job_sequences = vec![4];
    first.start_job_sequences = vec![5, 6];
    first.start_job_memory_requirements = vec![8, 16];
    first.update_state_for_sequences = vec![
        (5, Some(vec![1, 2]), Some(text("walrus:state"))),
        (6, None, None),
    ];
    first.submit_proofs = vec![(
        9,
        vec![1, 2],
        Some(vec![1]),
        Some(vec![2]),
        text("job"),
        text("walrus:hash"),
        8,
        text("arm64"),
        64,
        12_345,
    )];
    first.create_jobs = vec![(
        text("settle"),
        None,
        Some(9),
        None,
        None,
        None,
        vec![1],
        Some(60_000),
        Some(1_700_000_000_000),
        Some(text("mina:devnet")),
    )];
    first.create_merge_jobs = vec![(9, vec![1, 2], vec![1], vec![2], Some(text("merge")))];
    let mut second = MulticallOperations::new(text(other_id), 64);
    second.start_job_sequences = vec![1];
    second.start_job_memory_requirements = vec![4];
    send!(
        "multicall_two_apps",
        app::multicall_job_operations_tx(vec![first, second], Some(300_000_000), Some(100_000_000))
    );
    Ok(())
}

async fn registry_transactions(
    golden: &mut Golden,
    node: &PretendSui,
    registry: &str,
) -> TestResult {
    let text = |value: &str| value.to_string();
    let some = |value: &str| Some(value.to_string());
    let mut sui = SilvanaSuiInterface::new();
    macro_rules! send {
        ($name:literal, $call:expr) => {
            $call.await.map_err(|e| format!("{}: {e}", $name))?;
            record(golden, node, $name)?;
        };
    }

    send!(
        "add_developer",
        sui.add_developer_to_registry(
            registry,
            id("developer"),
            text("dev"),
            some("github"),
            some("image"),
            None,
            some("https://silvana.dev"),
        )
    );
    send!(
        "update_developer",
        sui.update_developer_in_registry(registry, text("dev"), None, None, some("text"), None)
    );
    send!(
        "remove_developer",
        sui.remove_developer_from_registry(registry, text("dev"), vec![text("a"), text("b")])
    );
    send!(
        "add_agent",
        sui.add_agent_to_developer(
            registry,
            text("dev"),
            text("agent"),
            some("image"),
            some("text"),
            None,
            vec![text("sui"), text("mina")],
        )
    );
    send!(
        "update_agent",
        sui.update_agent_in_registry(
            registry,
            text("dev"),
            text("agent"),
            None,
            None,
            some("site"),
            vec![]
        )
    );
    send!(
        "remove_agent",
        sui.remove_agent_from_developer(registry, text("dev"), text("agent"))
    );
    send!(
        "add_method",
        sui.add_method_to_agent(
            registry,
            text("dev"),
            text("agent"),
            text("prove"),
            text("docker/image:1"),
            some("sha256"),
            16,
            8,
            true,
        )
    );
    send!(
        "update_method",
        sui.update_method_on_agent(
            registry,
            text("dev"),
            text("agent"),
            text("prove"),
            text("docker/image:2"),
            None,
            32,
            16,
            false,
        )
    );
    send!(
        "remove_method",
        sui.remove_method_from_agent(registry, text("dev"), text("agent"), text("prove"))
    );
    send!(
        "set_default_method",
        sui.set_default_method_on_agent(registry, text("dev"), text("agent"), text("prove"))
    );
    send!(
        "remove_default_method",
        sui.remove_default_method_from_agent(registry, text("dev"), text("agent"))
    );
    send!(
        "add_app",
        sui.add_app_to_registry(registry, text("app"), id("owner"), some("text"))
    );
    send!(
        "update_app",
        sui.update_app_in_registry(registry, text("app"), None)
    );
    send!(
        "remove_app",
        sui.remove_app_from_registry(registry, text("app"))
    );

    // The node names no created registry, so only the transaction counts here.
    let _ = sui.create_silvana_registry(text("registry"), None).await;
    record(golden, node, "create_registry")
}

async fn coin_and_publish_transactions(golden: &mut Golden, node: &PretendSui) -> TestResult {
    let coin = |label: &str, balance: u64| CoinInfo {
        object_ref: reference(label),
        balance,
    };
    sui::split_gas_coins(coin("large coin", 9 * SUI), 3, 2 * SUI).await?;
    record(golden, node, "split_coins")?;
    sui::merge_gas_coins(vec![
        coin("large coin", 9 * SUI),
        coin("small coin", SUI / 2),
        coin("gas coin", 6 * SUI),
    ])
    .await?;
    record(golden, node, "merge_coins")?;

    let package = BuildResult {
        modules: vec!["oRzrCwYAAAA=".to_string(), "AAECAw==".to_string()],
        dependencies: vec!["0x1".to_string(), id("dependency").to_string()],
        digest: vec![],
    };
    let published = sui::publish_move_package(package, Some(400_000_000)).await?;
    assert_eq!(published.package_id, package_id().to_string());
    record(golden, node, "publish")
}

async fn objects(golden: &mut Golden, app_id: &str) -> TestResult {
    let bytes = app_instance_bytes();
    golden.bytes("object/app_instance/bytes", &bytes)?;
    let from_bytes = sui::fetch::app_instance_bcs::fetch_app_instance_bcs(app_id).await?;
    golden.text(
        "object/app_instance/from_bytes",
        sorted(&serde_json::to_value(&from_bytes)?),
    )?;
    let app = sui::fetch::fetch_app_instance(app_id).await?;
    golden.text(
        "object/app_instance/from_json",
        sorted(&serde_json::to_value(&app)?),
    )?;

    for sequence in [21, 23, 24] {
        let job = sui::fetch::fetch_job_by_id(&id("jobs table").to_string(), sequence)
            .await?
            .ok_or("no job")?;
        golden.text(format!("object/job_{sequence}"), format!("{job:?}"))?;
    }
    let block = sui::fetch::fetch_block_info(&app, 9)
        .await?
        .ok_or("no block")?;
    golden.text("object/block", format!("{block:?}"))?;
    let blocks = sui::fetch::fetch_blocks_range(&app, 1, 20).await?;
    assert_eq!(blocks.len(), 1);
    golden.text("object/block_from_range", format!("{:?}", blocks.get(&9)))?;
    let proofs = sui::fetch::fetch_proof_calculation(&app, 9)
        .await?
        .ok_or("no proof calculation")?;
    golden.text("object/proof_calculation", format!("{proofs:?}"))?;
    let states =
        sui::fetch::fetch_sequence_state_by_id(&id("sequence states").to_string(), 11).await?;
    golden.text("object/sequence_state", format!("{states:?}"))
}

/// Encodes a secret key as `suiprivkey1...` without the library under test.
fn key_text(secret: &[u8; 32]) -> String {
    const LETTERS: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    let prefix = "suiprivkey";
    let (mut bits, mut count, mut data) = (0u32, 0, Vec::new());
    for byte in std::iter::once(0).chain(*secret) {
        bits = (bits << 8 | u32::from(byte)) & 0xffff;
        count += 8;
        while count >= 5 {
            count -= 5;
            data.push((bits >> count) as u8 & 31);
        }
    }
    data.push((bits << (5 - count)) as u8 & 31);

    let mut input: Vec<u8> = prefix.bytes().map(|b| b >> 5).collect();
    input.push(0);
    input.extend(prefix.bytes().map(|b| b & 31));
    input.extend(&data);
    input.extend([0; 6]);
    let mut sum = 1u32;
    for value in input {
        let top = sum >> 25;
        sum = (sum & 0x1ff_ffff) << 5 ^ u32::from(value);
        for (i, step) in [
            0x3b6a57b2u32,
            0x26508e6d,
            0x1ea119fa,
            0x3d4233dd,
            0x2a1462b3,
        ]
        .iter()
        .enumerate()
        {
            if top >> i & 1 == 1 {
                sum ^= step;
            }
        }
    }
    sum ^= 1;
    data.extend((0..6).map(|i| (sum >> (5 * (5 - i))) as u8 & 31));
    let letters: String = data
        .iter()
        .map(|&value| LETTERS[usize::from(value)] as char)
        .collect();
    format!("{prefix}1{letters}")
}

fn keys(golden: &mut Golden, secret: &[u8; 32]) -> TestResult {
    assert_eq!(sui::parse_sui_private_key(&key_text(secret))?, *secret);
    let made = sui::generate_ed25519()?;
    assert!(
        made.sui_private_key == key_text(&made.secret_key),
        "the key text has another form"
    );

    let address = sui::chain::derive_address_from_secret_key(secret);
    let signature = sui::sign_message(secret, b"silvana");
    assert!(sui::verify_with_address(&address, b"silvana", &signature));
    assert!(!sui::verify_with_address(&address, b"Silvana", &signature));
    golden.text("key/address", address)?;
    golden.bytes("key/message_signature", &signature)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transactions_and_objects_are_unchanged() -> TestResult {
    let mut golden = Golden::default();
    let secret = hash("silvana golden sui key");
    let sender = sui::chain::derive_address_from_secret_key(&secret);

    let node = PretendSui::default();
    node.add_coin("large coin", 9 * SUI);
    node.add_coin("gas coin", 6 * SUI);
    node.add_coin("small coin", SUI / 2);
    let app_id = node.add_shared(APP, app_instance_bytes(), &app_instance_json());
    let other_id = node.add_shared("other app instance", vec![], &json!({}));
    let registry_id = node.add_shared("registry", vec![], &json!({}));
    add_table_entries(&node);
    let url = node.start().await?;

    // Safety: this is the only test of this program, and nothing else reads the environment yet.
    unsafe {
        std::env::set_var("SUI_ADDRESS", sender.to_string());
        std::env::set_var("SUI_CHAIN", "devnet");
        std::env::set_var(
            "SILVANA_REGISTRY_PACKAGE",
            id("coordination package").to_string(),
        );
    }
    SharedSuiState::initialize_with_optional_key(&url, Some(&key_text(&secret))).await?;

    keys(&mut golden, &secret)?;
    app_instance_transactions(&mut golden, &node, &app_id, &other_id).await?;
    registry_transactions(&mut golden, &node, &registry_id).await?;
    coin_and_publish_transactions(&mut golden, &node).await?;
    objects(&mut golden, &app_id).await?;
    golden.check("sui.txt")
}
