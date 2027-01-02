//! System health metrics collection

use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use serde::{Deserialize, Serialize};
use sysinfo::{Disks, System};

/// Health metrics structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthMetrics {
    pub timestamp: String,
    pub cpu: CpuMetrics,
    pub memory: MemoryMetrics,
    pub disks: Vec<DiskMetrics>,
    /// External endpoint responses (populated if health.toml is configured)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<EndpointResponse>,
}

/// Response from fetching an external endpoint
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndpointResponse {
    /// Name/identifier of this endpoint
    pub name: String,
    /// URL that was fetched
    pub url: String,
    /// Whether the fetch was successful
    pub success: bool,
    /// The JSON response body (if successful)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<serde_json::Value>,
    /// Error message (if failed)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Response latency in milliseconds
    pub latency_ms: u64,
}

/// CPU metrics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuMetrics {
    pub usage_percent: f32,
}

/// Memory metrics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryMetrics {
    pub used_bytes: u64,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub usage_percent: f64,
}

/// Disk metrics for a single disk
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskMetrics {
    pub name: String,        // Disk name/identifier
    pub mount_point: String, // Mount point path
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub usage_percent: f64,
}

/// Collect system health metrics
///
/// Collects CPU, memory, and disk usage metrics from the system.
/// Collects metrics for all available disks.
///
/// # Returns
/// HealthMetrics struct with all collected metrics, or an error on a system that can't be measured
///
/// # Example
/// ```no_run
/// use health::collect_health_metrics;
///
/// # fn example() -> anyhow::Result<()> {
/// let metrics = collect_health_metrics()?;
/// println!("CPU usage: {:.2}%", metrics.cpu.usage_percent);
/// println!("Memory usage: {:.2}%", metrics.memory.usage_percent);
/// println!("Number of disks: {}", metrics.disks.len());
/// # Ok(())
/// # }
/// ```
pub fn collect_health_metrics() -> anyhow::Result<HealthMetrics> {
    let mut system = System::new_all()?;
    system.refresh_all();

    // CPU usage (global average)
    let cpu_usage = system.global_cpu_usage();

    // Memory metrics
    let memory_used = system.used_memory();
    let memory_total = system.total_memory();
    let memory_available = system.available_memory();
    let memory_usage_percent = if memory_total > 0 {
        (memory_used as f64 / memory_total as f64) * 100.0
    } else {
        0.0
    };

    // Collect metrics for all disks
    let disks = Disks::new_with_refreshed_list()?;
    let mut disk_metrics = Vec::new();

    for disk in disks.iter() {
        let total = disk.total_space();
        let available = disk.available_space();
        let used = total.saturating_sub(available);
        let usage_pct = if total > 0 {
            (used as f64 / total as f64) * 100.0
        } else {
            0.0
        };

        disk_metrics.push(DiskMetrics {
            name: disk.name().to_string_lossy().to_string(),
            mount_point: disk.mount_point().to_string_lossy().to_string(),
            total_bytes: total,
            used_bytes: used,
            available_bytes: available,
            usage_percent: usage_pct,
        });
    }

    // Log warning if no disks found (may be normal in some containerized environments)
    if disk_metrics.is_empty() {
        tracing::debug!("No disks found when collecting health metrics");
    }

    Ok(HealthMetrics {
        timestamp: OffsetDateTime::now_utc().format(&Rfc3339).unwrap_or_default(),
        cpu: CpuMetrics {
            usage_percent: cpu_usage,
        },
        memory: MemoryMetrics {
            used_bytes: memory_used,
            total_bytes: memory_total,
            available_bytes: memory_available,
            usage_percent: memory_usage_percent,
        },
        disks: disk_metrics,
        endpoints: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn measured_values_fit_the_system() -> TestResult {
        let metrics = collect_health_metrics()?;
        println!("{metrics:?}");
        OffsetDateTime::parse(&metrics.timestamp, &Rfc3339)?;
        assert!((0.0..=100.0).contains(&metrics.cpu.usage_percent));
        let memory = &metrics.memory;
        assert!(memory.used_bytes > 0 && memory.used_bytes <= memory.total_bytes);
        assert!(memory.available_bytes > 0 && memory.available_bytes <= memory.total_bytes);
        assert!((0.0..=100.0).contains(&memory.usage_percent));
        for disk in &metrics.disks {
            assert!(!disk.name.is_empty() && !disk.mount_point.is_empty(), "{disk:?}");
            assert!(disk.total_bytes > 0 && disk.used_bytes + disk.available_bytes == disk.total_bytes, "{disk:?}");
            assert!((0.0..=100.0).contains(&disk.usage_percent), "{disk:?}");
        }
        #[cfg(target_os = "linux")]
        {
            let text = std::fs::read_to_string("/proc/meminfo")?;
            let total = text.lines().find_map(|line| line.strip_prefix("MemTotal:")).ok_or("no MemTotal")?;
            assert_eq!(memory.total_bytes, total.trim().trim_end_matches(" kB").parse::<u64>()? * 1024);
        }
        Ok(())
    }

    #[test]
    fn the_names_in_the_report_are_unchanged() -> TestResult {
        let metrics = HealthMetrics {
            timestamp: "2030-01-01T00:00:00Z".to_string(),
            cpu: CpuMetrics { usage_percent: 1.5 },
            memory: MemoryMetrics { used_bytes: 1, total_bytes: 2, available_bytes: 1, usage_percent: 50.0 },
            disks: vec![DiskMetrics {
                name: "d".to_string(),
                mount_point: "/".to_string(),
                total_bytes: 4,
                used_bytes: 1,
                available_bytes: 3,
                usage_percent: 25.0,
            }],
            endpoints: vec![],
        };
        assert_eq!(
            serde_json::to_string(&metrics)?,
            concat!(
                r#"{"timestamp":"2030-01-01T00:00:00Z","cpu":{"usage_percent":1.5},"#,
                r#""memory":{"used_bytes":1,"total_bytes":2,"available_bytes":1,"usage_percent":50.0},"#,
                r#""disks":[{"name":"d","mount_point":"/","total_bytes":4,"used_bytes":1,"available_bytes":3,"usage_percent":25.0}]}"#,
            )
        );
        Ok(())
    }
}
