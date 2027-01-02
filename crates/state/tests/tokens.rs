//! Which tokens the state service refuses, and why. They are built by hand, without the library that reads them.

use std::sync::Once;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use state::verify_jwt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HEADER: &str = r#"{"alg":"EdDSA","typ":"JWT"}"#;
const SERVICE: &str = "token-test-service";

fn key(label: &str) -> SigningKey {
    SigningKey::from_bytes(&Sha256::digest(label).into())
}

fn now() -> Result<u64, std::time::SystemTimeError> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn good_claims() -> Result<Value, Box<dyn std::error::Error>> {
    static AUDIENCE: Once = Once::new();
    // SAFETY: this is the only write, and every test passes here before it reads the environment.
    AUDIENCE.call_once(|| unsafe { std::env::set_var("SILVANA_AUD", SERVICE) });
    Ok(json!({
        "sub": hex::encode(key("token test").verifying_key().as_bytes()),
        "exp": now()? + 600,
        "iat": now()?,
        "aud": SERVICE,
        "scope": "app_instance app-1",
    }))
}

fn sign(header: &str, claims: &str) -> String {
    let message = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header),
        URL_SAFE_NO_PAD.encode(claims)
    );
    let signature = key("token test").sign(message.as_bytes()).to_bytes();
    format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature))
}

fn refused(what: &str, token: &str, reason: &str) -> TestResult {
    match verify_jwt(token) {
        Ok(_) => Err(format!("{what}: accepted").into()),
        Err(e) if e.to_string().contains(reason) => Ok(()),
        Err(e) => Err(format!("{what}: refused for another reason: {e}").into()),
    }
}

#[test]
fn claims_that_are_missing_or_of_a_wrong_type_are_refused() -> TestResult {
    let good = good_claims()?;
    verify_jwt(&sign(HEADER, &good.to_string()))?;

    for name in ["sub", "exp", "iat", "aud", "scope"] {
        let mut claims = good.clone();
        claims.as_object_mut().ok_or("no object")?.remove(name);
        let token = sign(HEADER, &claims.to_string());
        refused(&format!("no {name}"), &token, "Failed to decode JWT claims")?;
    }

    let later = now()? + 600;
    for (name, value) in [
        ("exp", json!(later.to_string())),
        ("exp", json!(null)),
        ("exp", json!([later])),
        ("exp", json!(true)),
        ("exp", json!(-1)),
        ("exp", json!(1e30)),
        ("iat", json!("now")),
        ("aud", json!([SERVICE])),
        ("aud", json!(1)),
        ("sub", json!(1)),
        ("scope", json!(["app_instance app-1"])),
    ] {
        let mut claims = good.clone();
        claims[name] = value.clone();
        let token = sign(HEADER, &claims.to_string());
        refused(
            &format!("{name} = {value}"),
            &token,
            "Failed to decode JWT claims",
        )?;
    }

    let twice = good.to_string().replacen('{', r#"{"exp":1,"#, 1);
    refused(
        "exp twice",
        &sign(HEADER, &twice),
        "Failed to decode JWT claims",
    )?;
    refused(
        "no JSON",
        &sign(HEADER, "claims"),
        "Failed to decode JWT claims",
    )
}

#[test]
fn claims_with_a_wrong_value_are_refused() -> TestResult {
    let good = good_claims()?;
    for (name, value, reason) in [
        ("exp", json!(now()? - 1), "Token expired"),
        ("exp", json!(0), "Token expired"),
        ("aud", json!("another-service"), "Invalid audience"),
        ("aud", json!(""), "Invalid audience"),
        ("scope", json!(""), "Invalid scope"),
        ("scope", json!("app_instance"), "Invalid scope"),
        ("scope", json!("admin app-1"), "Invalid scope"),
        ("sub", json!("no hex"), "Failed to decode public key"),
        ("sub", json!("00ff"), "Invalid public key length"),
        (
            "sub",
            json!(hex::encode(key("another key").verifying_key().as_bytes())),
            "Invalid signature",
        ),
    ] {
        let mut claims = good.clone();
        claims[name] = value.clone();
        let token = sign(HEADER, &claims.to_string());
        refused(&format!("{name} = {value}"), &token, reason)?;
    }
    Ok(())
}

#[test]
fn other_algorithms_and_broken_tokens_are_refused() -> TestResult {
    let claims = good_claims()?.to_string();
    for (header, reason) in [
        (r#"{"alg":"HS256","typ":"JWT"}"#, "Invalid algorithm"),
        (r#"{"alg":"ES256","typ":"JWT"}"#, "Invalid algorithm"),
        (r#"{"alg":"none","typ":"JWT"}"#, "none"),
        (r#"{"alg":"eddsa","typ":"JWT"}"#, "eddsa"),
        (r#"{"typ":"JWT"}"#, "alg"),
        ("header", ""),
    ] {
        refused(header, &sign(header, &claims), reason)?;
    }

    let good = sign(HEADER, &claims);
    let (message, signature) = good.rsplit_once('.').ok_or("no signature")?;
    for (what, token, reason) in [
        (
            "no signature",
            format!("{message}."),
            "Invalid signature length",
        ),
        (
            "half a signature",
            format!("{message}.{}", &signature[..40]),
            "Invalid signature length",
        ),
        (
            "padded signature",
            format!("{message}.{signature}=="),
            "Failed to decode signature",
        ),
        (
            "empty signature of 64 bytes",
            format!("{message}.{}", URL_SAFE_NO_PAD.encode([0; 64])),
            "Invalid signature",
        ),
        ("two parts", message.to_string(), ""),
        ("four parts", format!("{good}.{signature}"), ""),
        ("one part", "token".to_string(), ""),
        ("nothing", String::new(), ""),
    ] {
        refused(what, &token, reason)?;
    }
    Ok(())
}
