//! The signed messages and tokens of the state service must stay the same.
//! Both are built by hand here, so a change of the format turns these tests red.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey};
use sha2::{Digest as _, Sha256};
use state::auth::{create_jwt, verify_jwt};
use state::{proto::CoordinatorAuth, verify_coordinator_signature};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn key() -> SigningKey {
    SigningKey::from_bytes(&Sha256::digest("silvana golden state key").into())
}

fn now() -> Result<u64, std::time::SystemTimeError> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

#[test]
fn coordinator_message_is_unchanged() -> TestResult {
    let public_key = hex::encode(key().verifying_key().as_bytes());
    let now = i64::try_from(now()?)?;
    let sign = |time: i64| CoordinatorAuth {
        coordinator_public_key: public_key.clone(),
        signature: hex::encode(
            key()
                .sign(format!("{public_key}:app-1:start_job:{time}:n1").as_bytes())
                .to_bytes(),
        ),
        timestamp: time,
        nonce: "n1".to_string(),
    };

    verify_coordinator_signature(&sign(now), "app-1", "start_job")?;
    verify_coordinator_signature(&sign(now - 200), "app-1", "start_job")?;
    assert!(verify_coordinator_signature(&sign(now - 400), "app-1", "start_job").is_err());
    assert!(verify_coordinator_signature(&sign(now + 400), "app-1", "start_job").is_err());
    assert!(verify_coordinator_signature(&sign(now), "app-2", "start_job").is_err());
    assert!(verify_coordinator_signature(&sign(now), "app-1", "fail_job").is_err());
    let changed = CoordinatorAuth {
        nonce: "n2".to_string(),
        ..sign(now)
    };
    assert!(verify_coordinator_signature(&changed, "app-1", "start_job").is_err());
    Ok(())
}

#[test]
fn token_format_is_unchanged() -> TestResult {
    // SAFETY: no other test of this program reads or writes the environment.
    unsafe { std::env::set_var("SILVANA_AUD", "golden-service") };
    let public_key = hex::encode(key().verifying_key().as_bytes());
    let token = |header: &str, expires: u64, audience: &str| {
        let claims = format!(
            r#"{{"sub":"{public_key}","exp":{expires},"iat":1700000000,"aud":"{audience}","scope":"app_instance app-1 object o-1"}}"#
        );
        let message = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header),
            URL_SAFE_NO_PAD.encode(claims)
        );
        let signature = URL_SAFE_NO_PAD.encode(key().sign(message.as_bytes()).to_bytes());
        format!("{message}.{signature}")
    };
    let (header, later) = (r#"{"alg":"EdDSA","typ":"JWT"}"#, now()? + 600);

    let good = token(header, later, "golden-service");
    let info = verify_jwt(&good)?;
    assert_eq!(info.public_key, public_key);
    assert!(info.has_app_instance_permission("app-1") && info.has_object_permission("o-1"));
    assert!(!info.has_app_instance_permission("app-2") && !info.has_object_permission("app-1"));

    assert!(verify_jwt(&token(header, now()? - 1, "golden-service")).is_err());
    assert!(verify_jwt(&token(header, later, "other-service")).is_err());
    assert!(
        verify_jwt(&token(
            r#"{"alg":"HS256","typ":"JWT"}"#,
            later,
            "golden-service"
        ))
        .is_err()
    );
    let other = token(header, later + 1, "golden-service");
    let (message, _) = good.rsplit_once('.').ok_or("no signature")?;
    let (_, signature) = other.rsplit_once('.').ok_or("no signature")?;
    assert!(verify_jwt(&format!("{message}.{signature}")).is_err());

    let made = create_jwt(
        &key().to_bytes(),
        &public_key,
        600,
        "golden-service",
        "app_instance app-1",
    )?;
    assert_eq!(
        made.split('.').next(),
        Some(URL_SAFE_NO_PAD.encode(header).as_str())
    );
    verify_jwt(&made)?;
    Ok(())
}
