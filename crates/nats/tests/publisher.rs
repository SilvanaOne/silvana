//! The publisher against NATS servers. The variables `TEST_NATS_…` name them.

#[path = "../../../testing/golden.rs"]
mod golden;

use std::time::{Duration, Instant};

use async_nats::jetstream;
use buffer::EventPublisher as _;
use golden::{Golden, TestResult};
use nats::EventNatsPublisher;
use prost::Message as _;
use proto::{AgentMessageEvent, CoordinatorStartedEvent, Event, LogLevel, event};
use serde_json::Value;

type Error = Box<dyn std::error::Error>;

fn server(name: &str) -> Result<String, Error> {
    std::env::var(name).map_err(|_| format!("{name} is not set").into())
}

fn started(id: &str) -> Event {
    Event {
        event: Some(event::Event::CoordinatorStarted(CoordinatorStartedEvent {
            coordinator_id: id.to_string(),
            ethereum_address: "0x1".to_string(),
            event_timestamp: 1_700_000_000_000,
        })),
    }
}

fn message(size: usize) -> Event {
    Event {
        event: Some(event::Event::AgentMessage(AgentMessageEvent {
            coordinator_id: "c".to_string(),
            level: LogLevel::Error.into(),
            message: "ü".repeat(size / 2),
            ..Default::default()
        })),
    }
}

/// The settings of the stream as the server tells them, so they don't depend on the client's own types. `metadata` holds the server's version.
async fn settings(client: &async_nats::Client) -> Result<String, Error> {
    let answer = client.request("$JS.API.STREAM.INFO.silvana", "".into()).await?;
    let mut answer: Value = serde_json::from_slice(&answer.payload)?;
    let settings = answer.get_mut("config").and_then(Value::as_object_mut).ok_or("no settings in the answer")?;
    settings.remove("metadata");
    Ok(serde_json::to_string(settings)?)
}

#[tokio::test]
#[ignore = "live: needs a NATS server with JetStream in TEST_NATS_URL"]
async fn stream_and_messages_are_unchanged() -> TestResult {
    let url = server("TEST_NATS_URL")?;
    let client = async_nats::connect(&url).await?;
    let context = jetstream::new(client.clone());
    // The server is for this test alone, so a stream that is left from an earlier run may go.
    let _ = context.delete_stream("silvana").await;
    let mut golden = Golden::default();

    let publisher = EventNatsPublisher::connect(&url).await?;
    golden.text("new stream", settings(&client).await?)?;
    let none: [Event; 0] = [];
    golden.text("no events", format!("{:?}", publisher.publish_batch(&none).await?))?;
    let events = [started("first"), message(10), started(""), message(900_000)];
    golden.text("four events", format!("{:?}", publisher.publish_batch(&events).await?))?;

    let again = EventNatsPublisher::connect(&url).await?;
    golden.text("existing stream", settings(&client).await?)?;
    let many = (0..500).map(|number| started(&number.to_string())).collect::<Vec<_>>();
    golden.text("500 events", format!("{:?}", again.publish_batch(&many).await?))?;
    let mut stream = context.get_stream("silvana").await?;
    golden.text("messages in the stream", stream.info().await?.state.messages)?;
    for (number, event) in events.iter().chain(&many).enumerate() {
        let sequence = u64::try_from(number)? + 1;
        let stored = stream.get_raw_message(sequence).await?;
        assert!(stored.payload == event.encode_to_vec(), "message {sequence} has another content");
        if number < 3 {
            golden.text(format!("message {sequence}"), stored.subject)?;
            golden.bytes(format!("message {sequence}, content"), &stored.payload)?;
        }
    }

    // An older release used other subjects.
    let old = jetstream::stream::Config { name: "silvana".to_string(), subjects: vec!["old.>".to_string()], ..Default::default() };
    context.update_stream(&old).await?;
    EventNatsPublisher::connect(&url).await?;
    golden.text("stream with other subjects", settings(&client).await?)?;
    context.delete_stream("silvana").await?;
    golden.check("stream.txt")
}

#[tokio::test]
#[ignore = "live: needs a NATS server that asks for a login in TEST_NATS_LOGIN_URL, and one without JetStream in TEST_NATS_PLAIN_URL"]
async fn servers_that_cannot_be_used_are_refused() -> TestResult {
    for refused in [server("TEST_NATS_LOGIN_URL")?, server("TEST_NATS_PLAIN_URL")?] {
        let start = Instant::now();
        let error = EventNatsPublisher::connect(&refused).await.err().ok_or_else(|| format!("{refused} was accepted"))?;
        println!("{refused}: {error}");
        assert!(start.elapsed() < Duration::from_secs(15), "{refused} took {:?}", start.elapsed());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "live: needs a NATS server with TLS in TEST_NATS_TLS_URL, whose certificate is valid for its name and not for its address"]
async fn certificates_are_checked() -> TestResult {
    // As the RPC server does at its start.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let url = server("TEST_NATS_TLS_URL")?;
    let host = url.split_once("://").ok_or("no scheme")?.1;
    for accepted in [url.clone(), format!("nats://{host}")] {
        let client = async_nats::connect(&accepted).await?;
        assert!(client.server_info().tls_required, "{accepted} has no TLS");
        EventNatsPublisher::connect(&accepted).await?;
    }
    let address = tokio::net::lookup_host(host).await?.next().ok_or("no address")?;
    for refused in [format!("tls://{address}"), format!("nats://{address}")] {
        let error = EventNatsPublisher::connect(&refused).await.err().ok_or_else(|| format!("{refused} was accepted"))?;
        let text = format!("{error:?}");
        assert!(text.to_lowercase().contains("certificate"), "{refused}: {text}");
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_silent_server_is_given_up() -> TestResult {
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let start = tokio::time::Instant::now();
    let connect = EventNatsPublisher::connect(&format!("nats://{}", silent.local_addr()?)).await;
    assert!(connect.is_err());
    assert!(start.elapsed() <= Duration::from_secs(6), "{:?}", start.elapsed());
    Ok(())
}
