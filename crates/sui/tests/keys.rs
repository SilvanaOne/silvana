//! Which texts are accepted as a Sui secret key.

mod key_text;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use blake2::{Blake2s256, Digest as _};
use key_text::{BECH32, encode, key_text};
use sui::chain::{derive_address_from_secret_key, load_sender_from_env_or_key};
use sui::parse_sui_private_key;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn secret(label: &str) -> [u8; 32] {
    Blake2s256::digest(label.as_bytes()).into()
}

#[test]
fn each_form_of_a_key_gives_the_same_address() -> TestResult {
    for label in ["first", "second", "third"] {
        let secret = secret(label);
        let address = derive_address_from_secret_key(&secret);
        assert!(parse_sui_private_key(&key_text(&secret))? == secret);
        for text in [
            key_text(&secret),
            STANDARD.encode([&[0], &secret[..]].concat()),
            format!("0x{}", hex::encode(secret)),
        ] {
            assert_eq!(load_sender_from_env_or_key(Some(text))?.0, address);
        }
    }
    Ok(())
}

#[test]
fn texts_that_are_no_ed25519_key_are_refused() {
    let secret = secret("refused");
    let good = key_text(&secret);
    let with_flag = |flag: u8| [&[flag], &secret[..]].concat();
    let last = if good.ends_with('q') { "p" } else { "q" };

    for (what, text) in [
        ("another prefix", encode("suipubkey", &with_flag(0), BECH32)),
        ("a secp256k1 key", encode("suiprivkey", &with_flag(1), BECH32)),
        ("no flag", encode("suiprivkey", &secret, BECH32)),
        ("one byte more", encode("suiprivkey", &[&with_flag(0)[..], &[0]].concat(), BECH32)),
        ("no key", encode("suiprivkey", &[], BECH32)),
        ("another checksum", encode("suiprivkey", &with_flag(0), 2)),
        ("a wrong last letter", format!("{}{last}", &good[..good.len() - 1])),
        ("a letter less", good[..good.len() - 1].to_string()),
        ("a swapped case", good.replacen("suiprivkey1", "suiprivkey1Q", 1)),
        ("only the prefix", "suiprivkey".to_string()),
    ] {
        assert!(parse_sui_private_key(&text).is_err(), "{what}");
        assert!(text.starts_with("suiprivkey") || what == "another prefix");
        assert!(load_sender_from_env_or_key(Some(text)).is_err(), "{what}");
    }
}
