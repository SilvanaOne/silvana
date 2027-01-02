//! The names of the metrics must stay the same, because dashboards and alerts use them. The values must fit the system.

#[path = "../../../testing/golden.rs"]
mod golden;

use std::collections::HashMap;
use std::time::Duration;

use golden::{Golden, TestResult};
use monitoring::metrics::{init_monitoring, record_grpc_request, start_metrics_server, update_system_metrics};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

async fn page(address: std::net::SocketAddr) -> Result<String, Box<dyn std::error::Error>> {
    let mut stream = tokio::net::TcpStream::connect(address).await?;
    stream.write_all(b"GET /metrics HTTP/1.0\r\n\r\n").await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    Ok(answer)
}

/// A value of `/proc/meminfo`, in bytes.
#[cfg(target_os = "linux")]
fn memory(name: &str) -> Result<f64, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string("/proc/meminfo")?;
    let line = text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':')).ok_or_else(|| format!("no {name}"))?;
    Ok(line.trim().trim_end_matches(" kB").parse::<f64>()? * 1024.0)
}

/// What came in through all network interfaces, in bytes.
#[cfg(target_os = "linux")]
fn received() -> Result<f64, Box<dyn std::error::Error>> {
    let mut sum = 0.0;
    for line in std::fs::read_to_string("/proc/net/dev")?.lines().skip(2) {
        sum += line.split_once(':').and_then(|(_, rest)| rest.split_whitespace().next()).ok_or("no number")?.parse::<f64>()?;
    }
    Ok(sum)
}

/// Sends 3 MB to ourselves, so that the network counters have something to count.
async fn traffic() -> TestResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let sender = tokio::spawn(async move {
        let mut stream = tokio::net::TcpStream::connect(address).await?;
        stream.write_all(&vec![1; 3_000_000]).await
    });
    let mut received = Vec::new();
    listener.accept().await?.0.read_to_end(&mut received).await?;
    sender.await??;
    assert_eq!(received.len(), 3_000_000);
    Ok(())
}

#[tokio::test]
async fn names_are_unchanged_and_values_fit() -> TestResult {
    init_monitoring()?;
    traffic().await?;
    record_grpc_request("GetJob", "ok", 0.02);
    let free = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = free.local_addr()?;
    drop(free);
    tokio::spawn(start_metrics_server(address));
    update_system_metrics().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    update_system_metrics().await;

    let page = page(address).await?;
    let mut golden = Golden::default();
    golden.text("content type", page.lines().find(|line| line.to_lowercase().starts_with("content-type")).ok_or("no content type")?)?;
    let mut values = HashMap::new();
    for line in page.lines() {
        if let Some((name, kind)) = line.strip_prefix("# TYPE ").and_then(|rest| rest.split_once(' ')) {
            // The process values come from `/proc`, so other systems don't have them.
            if !name.starts_with("process_") {
                golden.text(name, kind)?;
            }
        } else if let Some((name, value)) = line.split_once(' ')
            && let Ok(value) = value.parse::<f64>()
        {
            values.insert(name.to_string(), value);
        }
    }
    let value = |name: &str| values.get(name).copied().ok_or_else(|| format!("no value for {name} in {page}"));
    println!("{values:#?}");

    let total = value("node_memory_MemTotal_bytes")?;
    for name in ["node_memory_MemUsed_bytes", "node_memory_MemAvailable_bytes", "node_process_memory_bytes"] {
        assert!(value(name)? > 0.0 && value(name)? <= total, "{name}: {} of {total}", value(name)?);
    }
    assert!((0.0..=100.0).contains(&value("node_cpu_seconds_total")?));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs_f64();
    assert!((1_700_000_000.0..=now).contains(&value("node_boot_time_seconds")?));
    assert!(value("node_processes_pids")? >= 1.0);
    #[cfg(target_os = "linux")]
    {
        assert_eq!(total, memory("MemTotal")?);
        let near = |name: &str, expected: f64, tolerance: f64| -> TestResult {
            let found = value(name)?;
            if (found - expected).abs() > tolerance {
                return Err(format!("{name}: {found}, the system says {expected}").into());
            }
            Ok(())
        };
        near("node_memory_MemAvailable_bytes", memory("MemAvailable")?, total / 10.0)?;
        near("node_memory_MemFree_bytes", memory("MemFree")?, total / 10.0)?;
        assert!((3_000_000.0..=received()?).contains(&value("node_network_receive_bytes_total")?));
        let load = std::fs::read_to_string("/proc/loadavg")?;
        near("node_load15", load.split_whitespace().nth(2).ok_or("no load")?.parse()?, 0.2)?;
    }
    golden.check("metrics.txt")
}
