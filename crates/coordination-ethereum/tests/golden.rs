//! Every contract call of the coordination layer must stay the same byte for byte.

#[path = "../../../testing/golden.rs"]
mod golden;
#[path = "../../../testing/pretend_ethereum.rs"]
mod pretend_ethereum;

use alloy::signers::local::PrivateKeySigner;
use golden::{Golden, TestResult};
use pretend_ethereum::{CHAIN_ID, PretendEthereum, address, secret_key};
use silvana_coordination_ethereum::{EthereumCoordination, EthereumCoordinationConfig};
use silvana_coordination_trait::Coordination;

const APP: &str = "app-1";

#[tokio::test]
async fn contract_calls_are_unchanged() -> TestResult {
    let mut golden = Golden::default();
    let node = PretendEthereum::default();
    let url = node.start().await.map_err(|e| e.to_string())?;
    let secret = secret_key("silvana golden ethereum key");
    let signer = secret.parse::<PrivateKeySigner>()?.address();
    let contract = address("coordination contract");
    golden.text("signer", signer)?;
    let layer = EthereumCoordination::new(EthereumCoordinationConfig {
        rpc_url: url,
        ws_url: None,
        chain_id: CHAIN_ID,
        contract_address: contract.to_string(),
        private_key: Some(secret),
        ..Default::default()
    })?;

    let text = |value: &str| value.to_string();
    macro_rules! send {
        ($name:literal, $call:expr) => {
            // `createJob` reports an error, because the node returns no event. Only the call counts here.
            let result = $call.await;
            let calls = node.take_calls();
            let [call] = calls.as_slice() else {
                return Err(format!("{}: {} calls instead of one, {:?}", $name, calls.len(), result.err()).into());
            };
            assert_eq!((call.from, call.to), (signer, contract), $name);
            golden.bytes(format!("{}/input", $name), &call.input)?;
            golden.text(format!("{}/gas", $name), call.gas)?;
        };
    }

    send!("start_job", layer.start_job(APP, 7));
    send!("complete_job", layer.complete_job(APP, 7));
    send!("fail_job", layer.fail_job(APP, 7, "out of memory: ü"));
    send!("terminate_job", layer.terminate_job(APP, 7));
    send!(
        "create_app_job",
        layer.create_app_job(
            APP,
            text("prove"),
            Some(text("a job")),
            Some(9),
            Some(vec![1]),
            None,
            None,
            vec![0, 255, 7],
            Some(60_000),
            None,
            None,
        )
    );
    send!(
        "create_app_job_empty",
        layer.create_app_job(
            APP,
            text("prove"),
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
    send!(
        "create_merge_job",
        layer.create_merge_job_with_proving(APP, 9, vec![1, 2, 3], vec![1], vec![2, 3], None)
    );
    send!(
        "create_settle_job",
        layer.create_settle_job(APP, 9, text("mina:devnet"), Some(text("settle")))
    );
    send!("terminate_app_job", layer.terminate_app_job(APP, 7));
    send!("restart_failed_jobs", layer.restart_failed_jobs(APP, None));
    send!(
        "update_state_with_data",
        layer.update_state_for_sequence(APP, 5, Some(vec![1, 2, 3]), None)
    );
    send!(
        "update_state_with_hash",
        layer.update_state_for_sequence(APP, 5, Some(vec![1, 2, 3]), Some("ab".repeat(32)))
    );
    send!(
        "update_state_empty",
        layer.update_state_for_sequence(APP, 5, None, None)
    );
    send!(
        "update_block_state_da",
        layer.update_block_state_data_availability(APP, 9, text("walrus:state"))
    );
    send!(
        "update_block_proof_da",
        layer.update_block_proof_data_availability(APP, 9, text("walrus:proof"))
    );
    send!(
        "start_proving",
        layer.start_proving(APP, 9, vec![1, 2], Some(vec![1]), Some(vec![2]))
    );
    send!(
        "submit_proof",
        layer.submit_proof(
            APP,
            9,
            vec![1, 2],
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
    send!("reject_proof", layer.reject_proof(APP, 9, vec![1, 2]));
    send!(
        "set_settlement_address",
        layer.set_settlement_address(APP, text("mina:devnet"), Some(text("B62settle")))
    );
    send!(
        "update_settlement_tx_hash",
        layer.update_block_settlement_tx_hash(APP, 9, text("mina:devnet"), text("5Jhash"))
    );
    send!(
        "update_settlement_included",
        layer.update_block_settlement_tx_included_in_block(APP, 9, text("mina:devnet"), 1)
    );
    send!(
        "set_kv_string",
        layer.set_kv_string(APP, text("key"), text("value"))
    );
    send!("delete_kv_string", layer.delete_kv_string(APP, "key"));
    send!(
        "set_kv_binary",
        layer.set_kv_binary(APP, vec![1, 2], vec![3; 40])
    );
    send!("delete_kv_binary", layer.delete_kv_binary(APP, &[1, 2]));

    golden.check("contract_calls.txt")
}
