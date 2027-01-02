//! Addresses and signatures must stay the same: Mina contracts check them.

#[path = "../../../testing/golden.rs"]
mod golden;

use golden::{Golden, TestResult};
use mina::keypair::{keypair_from_private_key, verify_keypair};
use mina::{create_signature, signature_from_base58, signature_to_base58, signature_to_strings, verify_signature};
use mina_signer::{BaseField, ScalarField, Signature};
use o1_utils::FieldHelpers;
use sha2::{Digest, Sha256};

/// The text format of Mina: two bytes for the kind and version, the content and a checksum.
fn text_of(version: [u8; 2], content: &[u8]) -> String {
    let mut bytes = version.to_vec();
    bytes.extend_from_slice(content);
    let checksum = Sha256::digest(Sha256::digest(&bytes));
    bytes.extend_from_slice(&checksum[..4]);
    bs58::encode(bytes).into_string()
}

fn key_text(key: &[u8]) -> String {
    text_of([0x5a, 0x01], key)
}

/// Computes a secret key from a label, so that no key is stored in the repo.
fn secret_key(label: &str) -> String {
    let mut bytes = <[u8; 32]>::from(Sha256::digest(label));
    bytes[31] &= 0x3f;
    key_text(&bytes)
}

/// The largest possible key. It does not fit into a field element, which signing has to reduce it to.
fn largest_key() -> String {
    key_text(&(-ScalarField::from(1u64)).to_bytes())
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

    for (key, secret) in [
        ("first", secret_key("silvana golden mina key: first")),
        ("second", secret_key("silvana golden mina key: second")),
        ("largest", largest_key()),
    ] {
        let keypair = keypair_from_private_key(&secret)?;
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

#[test]
fn changed_signatures_and_wrong_keys_are_refused() -> TestResult {
    let secret = secret_key("silvana test key: signer");
    let keypair = keypair_from_private_key(&secret)?;
    let address = keypair.public.into_address();
    let fields = [1u64, 2].map(BaseField::from);
    let signature = create_signature(&keypair, &fields);
    let text = signature_to_base58(&signature);
    assert!(verify_signature(&text, &address, &fields));

    let (r, s) = (signature.rx, signature.s);
    for changed in [
        Signature::new(r + BaseField::from(1u64), s),
        Signature::new(r, s + ScalarField::from(1u64)),
        Signature::new(r, -s),
        Signature::new(BaseField::from(0u64), ScalarField::from(0u64)),
    ] {
        let changed = signature_to_base58(&changed);
        assert!(signature_from_base58(&changed).is_some());
        assert!(!verify_signature(&changed, &address, &fields));
    }
    let content = [r.to_bytes(), s.to_bytes()].concat();
    assert_eq!(text_of([154, 1], &content), text);
    for version in [[153, 1], [154, 2]] {
        assert!(signature_from_base58(&text_of(version, &content)).is_none());
    }
    for place in 66..70 {
        let mut bytes = bs58::decode(&text).into_vec()?;
        bytes[place] ^= 1;
        assert!(signature_from_base58(&bs58::encode(bytes).into_string()).is_none(), "checksum, byte {place}");
    }
    for wrong in ["", "1", &text[1..], &text.replace('7', "8"), &address] {
        assert!(signature_from_base58(wrong).is_none(), "{wrong}");
        assert!(!verify_signature(wrong, &address, &fields));
    }
    for wrong in ["", "B62", &address[1..], &address.replace("B62q", "B62r"), &secret] {
        assert!(!verify_signature(&text, wrong, &fields), "{wrong}");
    }

    let other = keypair_from_private_key(&secret_key("silvana test key: other"))?;
    assert!(verify_keypair(&secret, &address)?);
    assert!(!verify_keypair(&secret, &other.public.into_address())?);
    // Too short, too large, zero, and a wrong checksum.
    for wrong in [key_text(&[1; 31]), key_text(&[0xff; 32]), key_text(&[0; 32]), secret.replace('E', "F"), String::new()] {
        assert!(keypair_from_private_key(&wrong).is_err());
    }
    Ok(())
}
