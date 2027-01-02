//! The commands `setup` and `add` against a server that plays the state service.
//! It checks their tokens with the code of the real one.

#[allow(dead_code)]
#[path = "../../../../testing/agent.rs"]
mod agent;

use std::collections::HashMap;
use std::process::Output;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use prost::Message as _;
use state::proto::{AppInstance, CreateAppInstanceRequest, CreateAppInstanceResponse, SubmitUserActionRequest, SubmitUserActionResponse};
use tokio::process::Command;

type TestResult = Result<(), agent::Error>;

/// Runs a command in an empty folder, so that it finds no `.env` of a developer.
async fn run(name: &str, settings: &[(&str, &str)]) -> Result<Output, agent::Error> {
    let folder = tempfile::tempdir()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_add-private-agent"));
    command.arg(name).env_clear().envs(settings.iter().copied()).current_dir(folder.path()).kill_on_drop(true);
    Ok(tokio::time::timeout(std::time::Duration::from_secs(30), command.output()).await??)
}

/// The real check of the state service, and how many seconds the token is valid.
fn check_token(token: &str, key: &str) -> Result<u64, agent::Error> {
    let info = state::verify_jwt(token)?;
    assert_eq!(info.public_key, key);
    assert!(info.has_app_instance_permission(key));
    let claims = token.split('.').nth(1).ok_or("no claims")?;
    let claims: serde_json::Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims)?)?;
    let time = |name: &str| claims.get(name).and_then(serde_json::Value::as_u64).ok_or_else(|| format!("no {name}"));
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    assert!(now.abs_diff(time("iat")?) < 60);
    Ok(time("exp")?.saturating_sub(time("iat")?))
}

#[test]
fn setup_and_add_are_accepted() -> TestResult {
    // SAFETY: this is the only test of the program and no other thread runs yet.
    unsafe { std::env::set_var("SILVANA_AUD", "private") };
    tokio::runtime::Runtime::new()?.block_on(async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let noted = requests.clone();
        let url = agent::serve(move |method, message| {
            noted.lock().unwrap_or_else(PoisonError::into_inner).push((method.to_string(), message.to_vec()));
            match method {
                "CreateAppInstance" => {
                    let app_instance = AppInstance { owner: "the owner".to_string(), ..Default::default() };
                    CreateAppInstanceResponse { success: true, message: "created".to_string(), app_instance: Some(app_instance) }.encode_to_vec()
                }
                _ => SubmitUserActionResponse { success: true, message: "submitted".to_string(), action_sequence: 7 }.encode_to_vec(),
            }
        })
        .await?;
        let take = || requests.lock().unwrap_or_else(PoisonError::into_inner).pop();

        let setup = run("setup", &[("STATE_SERVICE_URL", &url)]).await?;
        let text = String::from_utf8(setup.stdout)?;
        assert!(setup.status.success() && text.contains("Owner: the owner"), "{text}");
        let printed = text.lines().filter_map(|line| line.split_once('=')).collect::<HashMap<_, _>>();
        let value = |name: &str| printed.get(name).copied().ok_or_else(|| format!("no {name}"));
        let (private_key, key) = (value("SILVANA_PRIVATE_KEY")?, value("SILVANA_PUBLIC_KEY")?);
        assert_eq!(value("APP_INSTANCE_ID")?, key);

        let (method, request) = take().ok_or("no request")?;
        let request = CreateAppInstanceRequest::decode(request.as_slice())?;
        assert_eq!((method.as_str(), request.app_instance_id.as_str(), request.name.as_str()), ("CreateAppInstance", key, "add_private_app"));
        assert_eq!(check_token(&request.auth.ok_or("no token")?.token, key)?, 365 * 24 * 60 * 60);

        let settings = [
            ("STATE_SERVICE_URL", url.as_str()),
            ("SILVANA_PRIVATE_KEY", private_key),
            ("SILVANA_PUBLIC_KEY", key),
            ("APP_INSTANCE_ID", key),
        ];
        let add = run("add", &settings).await?;
        let text = String::from_utf8(add.stdout)?;
        assert!(add.status.success() && text.contains("Action Sequence: 7"), "{text}");
        let (method, request) = take().ok_or("no request")?;
        let request = SubmitUserActionRequest::decode(request.as_slice())?;
        assert_eq!((method.as_str(), request.app_instance_id.as_str(), request.action_type.as_str()), ("SubmitUserAction", key, "add"));
        assert_eq!(request.action_data, [1, 1]);
        assert_eq!(check_token(&request.auth.ok_or("no token")?.token, key)?, 24 * 60 * 60);

        // Two keys must never be the same.
        let other = String::from_utf8(run("setup", &[("STATE_SERVICE_URL", &url)]).await?.stdout)?;
        assert!(other.contains("SILVANA_PRIVATE_KEY=") && !other.contains(private_key));
        take().ok_or("no request")?;

        for (left_out, expected) in [("SILVANA_PRIVATE_KEY", "SILVANA_PRIVATE_KEY not set"), ("APP_INSTANCE_ID", "APP_INSTANCE_ID not set")] {
            let some = settings.iter().filter(|(name, _)| *name != left_out).copied().collect::<Vec<_>>();
            let refused = run("add", &some).await?;
            let text = String::from_utf8(refused.stderr)?;
            assert!(!refused.status.success() && text.contains(expected), "{text}");
        }
        let nobody = run("setup", &[("STATE_SERVICE_URL", "http://127.0.0.1:1")]).await?;
        assert!(!nobody.status.success() && String::from_utf8(nobody.stderr)?.contains("Failed to connect"));
        assert!(take().is_none());
        Ok(())
    })
}
