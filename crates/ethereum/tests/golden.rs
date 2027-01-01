//! Addresses, signatures and contract calls of the AVS operator must stay the same byte for byte.

#[path = "../../../testing/golden.rs"]
mod golden;
#[path = "../../../testing/pretend_ethereum.rs"]
mod pretend_ethereum;

use alloy::primitives::{Bytes, U256, keccak256};
use ethereum::{
    AvsConfig, AvsContracts, AvsOperatorClient, SignatureWithSaltAndExpiry, Task,
    encode_task_response, generate_operator_signature, keypair_from_private_key,
};
use golden::{Golden, TestResult};
use pretend_ethereum::{CHAIN_ID, Call, PretendEthereum, address, secret_key};

fn only_call(name: &str, node: &PretendEthereum) -> Result<Call, String> {
    match node.take_calls().as_slice() {
        [call] => Ok(call.clone()),
        calls => Err(format!("{name}: {} calls instead of one", calls.len())),
    }
}

#[tokio::test]
async fn operator_values_are_unchanged() -> TestResult {
    let mut golden = Golden::default();
    let node = PretendEthereum::default();
    let url = node.start().await.map_err(|e| e.to_string())?;
    let secret = secret_key("silvana golden avs key");
    let contracts = AvsContracts {
        delegation_manager: address("delegation manager"),
        avs_directory: address("avs directory"),
        silvana_service_manager: address("service manager"),
        stake_registry: address("stake registry"),
    };
    let config = AvsConfig {
        rpc_url: url.clone(),
        ws_url: url,
        private_key: secret.clone(),
        chain_id: CHAIN_ID,
    };
    let client = AvsOperatorClient::new(config, contracts.clone()).await?;

    golden.text("address", client.address())?;
    golden.text(
        "keypair_address",
        keypair_from_private_key(&secret)?.address,
    )?;

    let (salt, expiry) = (keccak256("salt"), U256::from(1_800_000_000u64));
    let digest =
        client.calculate_digest_hash(client.address(), contracts.stake_registry, salt, expiry);
    golden.text("digest", digest)?;
    golden.bytes("signature/hash", &client.sign_hash(&digest).await?)?;
    golden.bytes("signature/task", &client.sign_task_message("task 1").await?)?;
    let registration = generate_operator_signature(&client.signer, digest, salt, 3600).await?;
    golden.bytes("signature/registration", &registration.signature)?;
    golden.bytes(
        "task_response",
        &encode_task_response(
            vec![address("operator 1"), address("operator 2")],
            vec![Bytes::from(vec![1; 65]), Bytes::from(vec![2; 65])],
            U256::from(1234),
        ),
    )?;

    let task = Task {
        name: "task 1".to_string(),
        task_created_block: 1234,
    };
    let signature = SignatureWithSaltAndExpiry {
        signature: registration.signature,
        salt,
        expiry,
    };
    macro_rules! send {
        ($name:literal, $contract:ident, $call:expr) => {
            let answer = $call.await.map_err(|e| format!("{}: {e}", $name))?;
            let call = only_call($name, &node)?;
            assert_eq!(
                (call.from, call.to),
                (client.address(), contracts.$contract),
                $name
            );
            golden.bytes(format!("call/{}/input", $name), &call.input)?;
            golden.text(format!("call/{}/gas", $name), call.gas)?;
            let _ = answer;
        };
    }

    send!(
        "register_as_operator",
        delegation_manager,
        client.register_as_operator()
    );
    send!(
        "register_with_signature",
        stake_registry,
        client.register_operator_with_signature(signature)
    );
    send!(
        "create_new_task",
        silvana_service_manager,
        client.create_new_task("task 1".to_string())
    );
    send!(
        "respond_to_task",
        silvana_service_manager,
        client.respond_to_task(task, 3, Bytes::from(vec![7; 65]))
    );
    send!(
        "is_operator",
        delegation_manager,
        client.is_operator(client.address())
    );
    send!(
        "digest_from_contract",
        avs_directory,
        client.calculate_operator_avs_registration_digest_hash(
            client.address(),
            contracts.silvana_service_manager,
            salt,
            expiry,
        )
    );

    golden.check("avs.txt")
}
