//! Runs the program of an agent against a small server that plays the coordinator, and notes each call as text.

use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::to_bytes;
use axum::extract::Request;
use axum::response::Response;
use prost::Message;
use tokio::process::Command;

pub type Error = Box<dyn std::error::Error>;

const TIME_LIMIT: Duration = Duration::from_secs(40);

/// The fields of `coordinator.proto` that an agent reads.
#[derive(Clone, PartialEq, Message)]
struct Job {
    #[prost(uint64, tag = "1")]
    job_sequence: u64,
    #[prost(string, tag = "8")]
    app_instance_method: String,
    #[prost(string, tag = "14")]
    job_id: String,
}

/// All answers begin with these two fields. Only the one to `GetJob` has a job.
#[derive(Clone, PartialEq, Message)]
struct Answer {
    #[prost(bool, tag = "1")]
    success: bool,
    #[prost(string, tag = "2")]
    message: String,
    #[prost(message, optional, tag = "3")]
    job: Option<Job>,
}

/// Starts a gRPC server and returns its address. `answer` gets the name of the method and the message.
pub async fn serve(answer: impl Fn(&str, &[u8]) -> Vec<u8> + Clone + Send + Sync + 'static) -> Result<String, Error> {
    let app = Router::new().fallback(move |request: Request| {
        let answer = answer.clone();
        async move {
            let method = request.uri().path().rsplit('/').next().unwrap_or_default().to_string();
            let body = to_bytes(request.into_body(), 1024 * 1024).await.unwrap_or_default();
            // A message has 5 bytes in front of it: whether it is compressed, and its length.
            let message = answer(&method, body.get(5..).unwrap_or_default());
            let mut frame = vec![0];
            frame.extend(u32::try_from(message.len()).unwrap_or_default().to_be_bytes());
            frame.extend(message);
            Response::builder()
                .header("content-type", "application/grpc")
                .header("grpc-status", "0")
                .body(axum::body::Body::from(frame))
                .unwrap_or_default()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(url)
}

/// What the agent did with these jobs: each call to the coordinator, and how the program ended.
/// With `stop`, it gets SIGTERM as soon as it works on its first job.
pub async fn work(mut agent: Command, jobs: &[&str], stop: bool) -> Result<String, Error> {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (started, mut first_job) = tokio::sync::mpsc::unbounded_channel();
    let waiting = Arc::new(Mutex::new(jobs.iter().map(ToString::to_string).zip(1..).collect::<VecDeque<_>>()));
    let noted = calls.clone();
    let url = serve(move |method, message| {
        noted.lock().unwrap_or_else(PoisonError::into_inner).push(format!("{method} {}", message.escape_ascii()));
        let job = match method {
            "GetJob" => waiting.lock().unwrap_or_else(PoisonError::into_inner).pop_front(),
            _ => None,
        };
        if String::from_utf8_lossy(message).contains("Starting job") {
            let _ = started.send(());
        }
        let success = match method {
            "GetJob" => job.is_some(),
            "CompleteJob" => !String::from_utf8_lossy(message).contains("refused"),
            _ => true,
        };
        let job = job.map(|(name, number)| {
            let (method, id) = name.split_once(' ').unwrap_or((&name, "job"));
            Job { job_sequence: number, app_instance_method: method.to_string(), job_id: format!("{id}-{number}") }
        });
        Answer { success, message: "an answer".to_string(), job }.encode_to_vec()
    })
    .await?;

    let mut agent = agent.env("COORDINATOR_URL", url).stdout(Stdio::null()).kill_on_drop(true).spawn()?;
    if stop {
        tokio::time::timeout(TIME_LIMIT, first_job.recv()).await?;
        let id = agent.id().ok_or("the agent has ended")?;
        Command::new("kill").arg(id.to_string()).status().await?;
    }
    let status = tokio::time::timeout(TIME_LIMIT, agent.wait()).await??;
    let calls = calls.lock().unwrap_or_else(PoisonError::into_inner).join(" | ");
    Ok(format!("{calls} | {status}"))
}

/// All kinds of jobs, each in a run of its own, because every job takes 10 seconds.
pub async fn scenarios(agent: impl Fn() -> Command) -> Result<Vec<(&'static str, String)>, Error> {
    let with_session = || {
        let mut agent = agent();
        agent.env("SESSION_ID", "session-1");
        agent
    };
    let (none, init, settle, unknown, refused, stopped, no_session) = tokio::try_join!(
        work(with_session(), &[], false),
        work(with_session(), &["init"], false),
        work(with_session(), &["settle"], false),
        work(with_session(), &["something", "add"], false),
        work(with_session(), &["add refused"], false),
        work(with_session(), &["add", "add"], true),
        work(agent(), &["add"], false),
    )?;
    Ok(vec![
        ("no job", none),
        ("init", init),
        ("settle", settle),
        ("unknown method, then add", unknown),
        ("the coordinator refuses the result", refused),
        ("stopped during the first of two jobs", stopped),
        ("no session", no_session),
    ])
}
