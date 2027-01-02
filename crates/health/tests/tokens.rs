//! Which health tokens are refused, and why. They are built by hand, without the library that reads them.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey};
use health::{
    create_health_jwt, decode_health_jwt, generate_ed25519_keypair, verify_health_jwt,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HEADER: &str = r#"{"typ":"JWT","alg":"EdDSA"}"#;

struct Maker(SigningKey);

impl Maker {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let keypair = generate_ed25519_keypair()?;
        let secret = <[u8; 32]>::try_from(hex::decode(&keypair.private_key_hex)?)
            .map_err(|_| "the secret key is not 32 bytes long")?;
        let key = SigningKey::from_bytes(&secret);
        assert_eq!(
            keypair.public_key_hex,
            hex::encode(key.verifying_key().as_bytes())
        );
        Ok(Self(key))
    }

    fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    fn claims(&self) -> Result<Value, std::time::SystemTimeError> {
        Ok(json!({
            "url": "https://health.example/report",
            "id": "node-1",
            "sub": hex::encode(self.public()),
            "exp": now()? + 600,
            "iat": now()?,
        }))
    }

    fn sign(&self, header: &str, claims: &str) -> String {
        let message = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header),
            URL_SAFE_NO_PAD.encode(claims)
        );
        let signature = self.0.sign(message.as_bytes()).to_bytes();
        format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}

fn now() -> Result<u64, std::time::SystemTimeError> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn refused(what: &str, result: anyhow::Result<health::HealthClaims>, reason: &str) -> TestResult {
    match result {
        Ok(_) => Err(format!("{what}: accepted").into()),
        Err(e) if e.to_string().contains(reason) => Ok(()),
        Err(e) => Err(format!("{what}: refused for another reason: {e}").into()),
    }
}

#[test]
fn our_own_tokens_have_the_known_form() -> TestResult {
    let (maker, later) = (Maker::new()?, now()? + 600);
    let public = hex::encode(maker.public());
    let token = create_health_jwt(
        maker.0.as_bytes(),
        &public,
        "https://health.example/report",
        "node-1",
        later,
    )?;
    let (header, _) = token.split_once('.').ok_or("no header")?;
    assert_eq!(header, URL_SAFE_NO_PAD.encode(HEADER));
    for claims in [
        verify_health_jwt(&token, &maker.public())?,
        decode_health_jwt(&token)?,
    ] {
        assert_eq!(claims.url, "https://health.example/report");
        assert_eq!(claims.id, "node-1");
        assert_eq!(claims.sub, public);
        assert_eq!(claims.exp, later);
        assert!(claims.iat <= now()? && claims.iat + 60 > now()?);
    }

    let another = Maker::new()?;
    assert_ne!(another.public(), maker.public());
    refused(
        "a token of another key",
        verify_health_jwt(&token, &another.public()),
        "Invalid signature",
    )
}

#[test]
fn claims_that_are_missing_or_of_a_wrong_type_are_refused() -> TestResult {
    let maker = Maker::new()?;
    let (good, later) = (maker.claims()?, now()? + 600);
    verify_health_jwt(&maker.sign(HEADER, &good.to_string()), &maker.public())?;

    let mut bad = Vec::new();
    for name in ["url", "id", "sub", "exp", "iat"] {
        let mut claims = good.clone();
        claims.as_object_mut().ok_or("no object")?.remove(name);
        bad.push((format!("no {name}"), claims.to_string()));
    }
    for (name, value) in [
        ("exp", json!(later.to_string())),
        ("exp", json!(null)),
        ("exp", json!([later])),
        ("exp", json!(-1)),
        ("exp", json!(1e30)),
        ("iat", json!("now")),
        ("url", json!(1)),
        ("id", json!(null)),
        ("sub", json!(1)),
    ] {
        let mut claims = good.clone();
        claims[name] = value.clone();
        bad.push((format!("{name} = {value}"), claims.to_string()));
    }
    bad.push((
        "exp twice".to_string(),
        good.to_string().replacen('{', r#"{"exp":1,"#, 1),
    ));
    bad.push(("no JSON".to_string(), "claims".to_string()));

    for (what, claims) in bad {
        let token = maker.sign(HEADER, &claims);
        let reason = "Failed to decode JWT claims";
        refused(&what, verify_health_jwt(&token, &maker.public()), reason)?;
        refused(&what, decode_health_jwt(&token), reason)?;
    }
    Ok(())
}

#[test]
fn expired_foreign_and_broken_tokens_are_refused() -> TestResult {
    let maker = Maker::new()?;
    let good = maker.claims()?;
    let changed = |name: &str, value: Value| {
        let mut claims = good.clone();
        claims[name] = value;
        maker.sign(HEADER, &claims.to_string())
    };
    for (what, token, reason) in [
        ("expired", changed("exp", json!(now()? - 1)), "Token expired"),
        ("exp = 0", changed("exp", json!(0)), "Token expired"),
        (
            "for another service",
            changed("aud", json!("another-service")),
            "Invalid audience",
        ),
        (
            "for other services",
            changed("aud", json!(["another-service", "health"])),
            "Invalid audience",
        ),
        (
            "with an audience that is no text",
            changed("aud", json!(1)),
            "Invalid audience",
        ),
    ] {
        refused(what, verify_health_jwt(&token, &maker.public()), reason)?;
        decode_health_jwt(&token)?;
    }

    for (header, reason) in [
        (r#"{"alg":"HS256","typ":"JWT"}"#, "Invalid algorithm"),
        (r#"{"alg":"ES256","typ":"JWT"}"#, "Invalid algorithm"),
        (r#"{"alg":"none","typ":"JWT"}"#, "none"),
        (r#"{"typ":"JWT"}"#, "alg"),
        ("header", ""),
    ] {
        let token = maker.sign(header, &good.to_string());
        refused(header, verify_health_jwt(&token, &maker.public()), reason)?;
        refused(header, decode_health_jwt(&token), reason)?;
    }

    let token = maker.sign(HEADER, &good.to_string());
    let (message, signature) = token.rsplit_once('.').ok_or("no signature")?;
    for (what, token, reason) in [
        (
            "no signature",
            format!("{message}."),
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
        ("four parts", format!("{token}.{signature}"), ""),
    ] {
        refused(what, verify_health_jwt(&token, &maker.public()), reason)?;
    }
    Ok(())
}
