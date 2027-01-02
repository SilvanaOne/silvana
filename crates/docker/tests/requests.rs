//! What the crate asks a Docker server for, and how it reads the answers. A small server in this test plays Docker.

#[path = "../../../testing/golden.rs"]
mod golden;

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use docker::{ContainerConfig, DockerManager};
use futures_util::stream;
use golden::{Golden, TestResult};
use serde_json::{Value, json};

const MIB: usize = 1024 * 1024;

#[derive(Clone, Default)]
struct PretendDocker {
    requests: Arc<Mutex<Vec<String>>>,
    versions: Arc<Mutex<Vec<String>>>,
    looks: Arc<Mutex<u32>>,
}

/// The id of a container names the scenario: `ok` in `/containers/ok000…/start`.
fn scenario(id: &str) -> &str {
    id.trim_end_matches('0')
}

/// The name of a new container ends with the time and a random number.
fn without_numbers(text: &str) -> String {
    text.split('&')
        .map(|part| match part.strip_prefix("name=") {
            Some(name) => {
                let numbers = name.rsplitn(3, '-').collect::<Vec<_>>();
                let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
                match numbers.as_slice() {
                    [random, time, name] if digits(random) && digits(time) => format!("name={name}-TIME-RANDOM"),
                    _ => part.to_string(),
                }
            }
            None => part.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn body_text(body: &Bytes) -> String {
    match serde_json::from_slice::<Value>(body) {
        Ok(mut value) => {
            if let Some(env) = value.get_mut("Env").and_then(Value::as_array_mut) {
                env.sort_by_key(ToString::to_string);
            }
            value.to_string()
        }
        Err(_) => String::from_utf8_lossy(body).into_owned(),
    }
}

/// The login, whichever of the two base64 alphabets it uses.
fn login(headers: &HeaderMap) -> Option<String> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE};
    let text = headers.get("x-registry-auth")?.to_str().ok()?;
    let text = URL_SAFE.decode(text.replace('+', "-").replace('/', "_")).ok()?;
    Some(serde_json::from_slice::<Value>(&text).ok()?.to_string())
}

fn answer(status: StatusCode, kind: &str, body: impl Into<Body>) -> Response {
    let mut answer = Response::new(body.into());
    *answer.status_mut() = status;
    if let Ok(kind) = kind.parse() {
        answer.headers_mut().insert("content-type", kind);
    }
    answer
}

fn json_answer(status: StatusCode, body: &Value) -> Response {
    answer(status, "application/json", body.to_string())
}

fn no_content() -> Response {
    answer(StatusCode::NO_CONTENT, "application/json", "")
}

fn failure(status: StatusCode, message: &str) -> Response {
    json_answer(status, &json!({ "message": message }))
}

/// Progress lines arrive in pieces that don't end where a line ends.
fn progress(lines: &[Value]) -> Response {
    let text: String = lines.iter().map(|line| format!("{line}\r\n")).collect();
    let pieces = text.as_bytes().chunks(7).map(|piece| Ok::<_, Infallible>(Bytes::copy_from_slice(piece))).collect::<Vec<_>>();
    answer(StatusCode::OK, "application/json", Body::from_stream(stream::iter(pieces)))
}

fn log_frames(frames: &[(u8, &str)]) -> Response {
    let mut bytes = Vec::new();
    for (stream, text) in frames {
        bytes.extend([*stream, 0, 0, 0]);
        bytes.extend(u32::try_from(text.len()).unwrap_or(0).to_be_bytes());
        bytes.extend(text.as_bytes());
    }
    answer(StatusCode::OK, "application/vnd.docker.multiplexed-stream", bytes)
}

impl PretendDocker {
    async fn handle(self, request: Request) -> Response {
        let (parts, body) = request.into_parts();
        let body = to_bytes(body, MIB).await.unwrap_or_default();
        let mut path = parts.uri.path().to_string();
        if let Some((version, rest)) = path.strip_prefix("/v1.").and_then(|rest| rest.split_once('/')) {
            self.versions.lock().unwrap_or_else(PoisonError::into_inner).push(format!("1.{version}"));
            path = format!("/{rest}");
        }
        let query = parts.uri.query().map(|query| format!("?{}", without_numbers(query))).unwrap_or_default();
        let login = login(&parts.headers).map(|login| format!(" login {login}")).unwrap_or_default();
        let content = if body.is_empty() { String::new() } else { format!(" {}", body_text(&body)) };
        // Where a file lies in a temporary folder is not the same in two runs.
        let shown = path.rsplit_once("image.tar").map_or(path.clone(), |(_, rest)| format!("/images/TAR{rest}"));
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(format!("{} {shown}{query}{login}{content}", parts.method));

        let steps = path.trim_start_matches('/').split('/').collect::<Vec<_>>();
        match (&parts.method, steps.as_slice()) {
            (&Method::POST, ["images", "create"]) if query.contains("missing") => progress(&[
                json!({ "status": "Pulling from missing" }),
                json!({ "errorDetail": { "message": "manifest unknown" }, "error": "manifest unknown" }),
            ]),
            (&Method::POST, ["images", "create"]) if query.contains("refused") => {
                failure(StatusCode::INTERNAL_SERVER_ERROR, "pull access denied")
            }
            (&Method::POST, ["images", "create"]) => progress(&[
                json!({ "status": "Pulling from agent", "id": "latest" }),
                json!({ "status": "Downloading", "progressDetail": { "current": 1, "total": 2 }, "progress": "[=> ]" }),
                json!({ "status": "Status: Downloaded newer image" }),
            ]),
            (&Method::POST, ["images", "load"]) => progress(&[json!({ "stream": "Loaded image: agent:1\n" })]),
            (&Method::GET, ["images", "json"]) => json_answer(
                StatusCode::OK,
                &json!([
                    image(&["agent:1", "agent:latest"]),
                    image(&["registry.example.com:5000/team/agent:2"]),
                    image(&[]),
                ]),
            ),
            (&Method::POST, ["images", "prune"] | ["containers", "prune"]) => json_answer(StatusCode::OK, &json!({ "SpaceReclaimed": 5 })),
            (&Method::GET, ["images", .., "json"]) if path.contains("no-digest") => {
                json_answer(StatusCode::OK, &json!({ "Id": format!("sha256:{}", "ab".repeat(32)), "RepoDigests": [] }))
            }
            (&Method::GET, ["images", .., "json"]) if path.contains("nowhere") => failure(StatusCode::NOT_FOUND, "No such image"),
            (&Method::GET, ["images", .., "json"]) => json_answer(
                StatusCode::OK,
                &json!({ "Id": format!("sha256:{}", "ab".repeat(32)), "RepoDigests": [format!("agent@sha256:{}", "cd".repeat(32))] }),
            ),
            (&Method::POST, ["containers", "create"]) => {
                let image = serde_json::from_slice::<Value>(&body).ok().and_then(|body| Some(body.get("Image")?.as_str()?.to_string()));
                match image.as_deref().and_then(|image| image.rsplit('/').next()?.split(':').next()) {
                    Some("unknown") => failure(StatusCode::NOT_FOUND, "No such image: unknown:1"),
                    Some(name) => json_answer(StatusCode::CREATED, &json!({ "Id": format!("{name:0<64}"), "Warnings": [] })),
                    None => failure(StatusCode::BAD_REQUEST, "no image"),
                }
            }
            (&Method::GET, ["containers", "json"]) => json_answer(
                StatusCode::OK,
                &json!([
                    { "Id": format!("{:0<64}", "ok"), "Names": ["/silvana-agent-1-2"], "State": "running" },
                    { "Id": format!("{:0<64}", "other"), "Names": ["/database"], "State": "running" },
                ]),
            ),
            (&Method::POST, ["containers", id, "start"]) if scenario(id) == "nostart" => {
                failure(StatusCode::INTERNAL_SERVER_ERROR, "driver failed programming external connectivity")
            }
            (&Method::POST, ["containers", _, "start"]) => no_content(),
            (&Method::GET, ["containers", id, "logs"]) => match scenario(id) {
                "silent" => log_frames(&[]),
                _ => log_frames(&[(1, "one line\n"), (2, "a warning: ü\n"), (1, "no line end")]),
            },
            (&Method::POST, ["containers", id, "wait"]) => match scenario(id) {
                "exit3" => json_answer(StatusCode::OK, &json!({ "StatusCode": 3 })),
                "hang" => {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    no_content()
                }
                "nowait" => failure(StatusCode::INTERNAL_SERVER_ERROR, "wait is broken"),
                _ => json_answer(StatusCode::OK, &json!({ "StatusCode": 0 })),
            },
            (&Method::GET, ["containers", id, "json"]) => {
                let running = scenario(id) == "slow" && {
                    let mut looks = self.looks.lock().unwrap_or_else(PoisonError::into_inner);
                    *looks += 1;
                    *looks == 1
                };
                let code = match scenario(id) {
                    "exit3" => 3,
                    "nowait" => 7,
                    _ => 0,
                };
                json_answer(
                    StatusCode::OK,
                    &json!({
                        "Id": id, "Config": { "Tty": false },
                        "State": { "Status": if running { "running" } else { "exited" }, "Running": running, "ExitCode": code, "Error": "" },
                    }),
                )
            }
            (&Method::POST, ["containers", id, "stop"]) if scenario(id) == "gone" => answer(StatusCode::NOT_MODIFIED, "application/json", ""),
            (&Method::POST, ["containers", _, "stop"]) | (&Method::DELETE, ["containers", _]) => no_content(),
            _ => failure(StatusCode::NOT_FOUND, "page not found"),
        }
    }

    fn take(&self) -> String {
        std::mem::take(&mut *self.requests.lock().unwrap_or_else(PoisonError::into_inner)).join(" | ")
    }
}

fn image(tags: &[&str]) -> Value {
    json!({
        "Id": "sha256:1", "ParentId": "", "RepoTags": tags, "RepoDigests": [], "Created": 1, "Size": 2,
        "SharedSize": -1, "VirtualSize": 2, "Labels": {}, "Containers": -1,
    })
}

fn container(image: &str) -> ContainerConfig {
    ContainerConfig {
        image_name: image.to_string(),
        image_source: image.to_string(),
        command: vec![],
        env_vars: HashMap::new(),
        port_bindings: HashMap::new(),
        volume_binds: vec![],
        timeout_seconds: 10,
        memory_limit_mb: None,
        cpu_cores: None,
        network_mode: None,
        requires_tee: false,
        extra_hosts: None,
    }
}

async fn run(docker: &DockerManager, config: &ContainerConfig) -> String {
    match docker.run_container(config).await {
        Ok(result) => format!("code {} logs {:?} id {}", result.exit_code, result.logs, scenario(&result.container_id)),
        Err(e) => format!("error {:?}", e.to_string()),
    }
}

#[test]
fn requests_and_answers_are_unchanged() -> TestResult {
    let folder = tempfile::tempdir()?;
    let socket = folder.path().join("d.sock");
    let host = format!("unix://{}", socket.display());
    // The base64 text of this password has characters that differ between the two alphabets.
    for (name, value) in [("DOCKER_HOST", host.as_str()), ("DOCKER_USERNAME", "somebody"), ("DOCKER_PASSWORD", "made up ???>>>~~~")] {
        // SAFETY: this is the only test of the program and no other thread runs yet.
        unsafe { std::env::set_var(name, value) };
    }
    tokio::runtime::Runtime::new()?.block_on(async {
        let server = PretendDocker::default();
        let handler = server.clone();
        let app = Router::new().fallback(move |request: Request| handler.clone().handle(request));
        let listener = tokio::net::UnixListener::bind(&socket)?;
        tokio::spawn(async move { axum::serve(listener, app).await });

        let mut golden = Golden::default();
        let docker = DockerManager::new(false)?;
        let mut note = |name: &str, result: String| -> TestResult {
            golden.text(format!("{name}, result"), result)?;
            golden.text(format!("{name}, requests"), server.take())
        };

        for image in ["agent:1", "registry.example.com:5000/team/agent:2", "no-digest:1", "nowhere:1", "missing:1", "refused:1"] {
            let result = docker.load_image(image, false).await;
            note(&format!("pull {image}"), format!("{:?}", result.map_err(|e| e.to_string())))?;
        }
        let tar = folder.path().join("image.tar");
        std::fs::write(&tar, "content of the image")?;
        let tar = tar.to_str().ok_or("the path is no text")?;
        note("load a file", format!("{:?}", docker.load_image(tar, true).await.map_err(|e| e.to_string())))?;
        note("list images", format!("{:?}", docker.list_images().await?))?;
        docker.prune_images().await?;
        note("prune images", String::new())?;
        docker.prune_containers().await?;
        note("prune containers", String::new())?;

        note("run, plain", run(&docker, &container("ok:1")).await)?;
        let full = ContainerConfig {
            command: vec!["npm".into(), "run".into(), "a b".into()],
            env_vars: [("SESSION_ID", "s-1"), ("EMPTY", ""), ("TEXT", "ü = \"x\"")].map(|(k, v)| (k.to_string(), v.to_string())).into(),
            port_bindings: [("8080/tcp".to_string(), 18080)].into(),
            volume_binds: vec!["/data:/data:ro".into()],
            memory_limit_mb: Some(2048),
            cpu_cores: Some(1.5),
            network_mode: Some("host".into()),
            extra_hosts: Some(vec!["host.docker.internal:host-gateway".into()]),
            ..container("registry.example.com/team/ok:1")
        };
        note("run, all settings", run(&docker, &full).await)?;
        note("run, exit code 3", run(&docker, &container("exit3:1")).await)?;
        note("run, no output", run(&docker, &container("silent:1")).await)?;
        note("run, waiting fails", run(&docker, &container("nowait:1")).await)?;
        note("run, unknown image", run(&docker, &container("unknown:1")).await)?;
        note("run, start fails", run(&docker, &container("nostart:1")).await)?;
        note("run, too slow", run(&docker, &ContainerConfig { timeout_seconds: 1, ..container("hang:1") }).await)?;

        let watcher = DockerManager::new(true)?;
        note("run, asking each second", run(&watcher, &container("slow:1")).await)?;
        note("run, asking each second, exit code 3", run(&watcher, &container("exit3:1")).await)?;

        note("running containers", format!("{:?}", docker.list_running_silvana_containers().await?))?;
        note("stop all", format!("{:?}", docker.fetch_and_stop_silvana_containers(true).await))?;
        let gone = format!("{:0<64}", "gone");
        note("stop a stopped one", format!("{:?}", docker.stop_container_with_timeout(&gone, 5).await.map_err(|e| e.to_string())))?;
        // A request that names a version is refused by each Docker server that doesn't know this version.
        assert_eq!(*server.versions.lock().unwrap_or_else(PoisonError::into_inner), [""; 0]);
        golden.check("requests.txt")
    })
}
