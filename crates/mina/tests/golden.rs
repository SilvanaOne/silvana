//! Addresses and signatures must stay the same: Mina contracts check them.

#[path = "../../../testing/golden.rs"]
mod golden;

use golden::{Golden, TestResult};
use mina::keypair::keypair_from_private_key;
use mina::{create_signature, signature_to_base58, signature_to_strings, verify_signature};
use mina_signer::BaseField;
use sha2::{Digest, Sha256};

/// Computes a secret key from a label, in Mina's text format, so that no key is stored in the repo.
fn secret_key(label: &str) -> String {
    let mut bytes = vec![0x5a, 0x01];
    bytes.extend_from_slice(&Sha256::digest(label));
    if let Some(top) = bytes.last_mut() {
        *top &= 0x3f;
    }
    let checksum = Sha256::digest(Sha256::digest(&bytes));
    bytes.extend_from_slice(&checksum[..4]);
    bs58::encode(bytes).into_string()
}

#[test]
fn addresses_and_signatures_are_unchanged() -> TestResult {
    let mut golden = Golden::default();
    let messages: [(&str, Vec<BaseField>); 4] = [
        ("one_field", vec![BaseField::from(42u64)]),
        ("three_fields", [1u64, 2, 3].map(BaseField::from).to_vec()),
        (
            "large_fields",
            vec![
                -BaseField::from(1u64),
                BaseField::from(u64::MAX),
                BaseField::from(0u64),
            ],
        ),
        ("many_fields", (0..25u64).map(BaseField::from).collect()),
    ];

    for key in ["first", "second"] {
        let keypair =
            keypair_from_private_key(&secret_key(&format!("silvana golden mina key: {key}")))?;
        let address = keypair.public.into_address();
        golden.text(format!("{key}/address"), &address)?;
        for (name, fields) in &messages {
            let signature = create_signature(&keypair, fields);
            let text = signature_to_base58(&signature);
            assert!(verify_signature(&text, &address, fields));
            let parts = signature_to_strings(&signature);
            golden.text(format!("{key}/{name}/signature"), &text)?;
            golden.text(format!("{key}/{name}/r"), parts.r)?;
            golden.text(format!("{key}/{name}/s"), parts.s)?;
        }
    }

    golden.check("signatures.txt")
}
