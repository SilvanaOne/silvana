//! Logging configuration and initialization for Silvana services
//!
//! This module provides centralized logging functionality with:
//! - Daily rotating file logging or console logging
//! - Configurable log directories and file prefixes
//! - Safe error handling for logging setup
//! - Environment variable configuration
//! - OpenTelemetry integration for sending logs to BetterStack

use anyhow::Result;
use std::env;
use tracing::{info, warn, Event, Level, Subscriber};
use tracing_appender::rolling;
use tracing_subscriber::{Layer, layer::SubscriberExt, util::SubscriberInitExt};

// Import OpenTelemetry config checker
use crate::opentelemetry::OpenTelemetryConfig;

/// Maximum length for log messages (999 characters)
const MAX_LOG_MESSAGE_LENGTH: usize = 999;

/// Truncate a message to the maximum allowed length
fn truncate_message(message: &str) -> String {
    if message.len() <= MAX_LOG_MESSAGE_LENGTH {
        message.to_string()
    } else {
        format!("{}...[truncated]", &message[..MAX_LOG_MESSAGE_LENGTH - 14])
    }
}

/// Custom layer for sending logs to BetterStack via OpenTelemetry
struct OpenTelemetryLayer;

impl<S> Layer<S> for OpenTelemetryLayer
where
    S: Subscriber,
{
    fn on_event(&self, event: &Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        // Only send warn and error level logs to BetterStack to avoid spam
        let level = *event.metadata().level();

        // CRITICAL: Prevent recursive loop by excluding logs from monitoring module
        let target = event.metadata().target();
        if target.starts_with("monitoring::") || target.contains("opentelemetry") {
            return; // Skip logs from our own monitoring/OpenTelemetry code
        }

        if level <= Level::WARN {
            // Extract the log message
            let mut visitor = LogVisitor::default();
            event.record(&mut visitor);

            if let Some(message) = visitor.get_message() {
                let level_str = match level {
                    Level::ERROR => "error",
                    Level::WARN => "warn",
                    Level::INFO => "info",
                    Level::DEBUG => "debug",
                    Level::TRACE => "trace",
                };

                // Send to BetterStack asynchronously (don't block logging)
                tokio::spawn(async move {
                    crate::opentelemetry::log(level_str, &message).await;
                });
            }
        }
    }
}

/// Visitor to extract log message from tracing events
#[derive(Default)]
struct LogVisitor {
    message: Option<String>,
    fields: Vec<String>,
}

impl tracing::field::Visit for LogVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let field_str = format!("{}={:?}", field.name(), value);
        if field.name() == "message" {
            self.message = Some(format!("{:?}", value).trim_matches('"').to_string());
        } else {
            self.fields.push(field_str);
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields.push(format!("{}={}", field.name(), value));
        }
    }

    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        self.fields.push(format!("{}={}", field.name(), value));
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.fields.push(format!("{}={}", field.name(), value));
    }

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        self.fields.push(format!("{}={}", field.name(), value));
    }
}

impl LogVisitor {
    fn get_message(&self) -> Option<String> {
        let full_message = match &self.message {
            Some(msg) => {
                if self.fields.is_empty() {
                    msg.clone()
                } else {
                    format!("{} ({})", msg, self.fields.join(", "))
                }
            }
            None => {
                if !self.fields.is_empty() {
                    self.fields.join(", ")
                } else {
                    return None;
                }
            }
        };

        // Always truncate messages before returning
        Some(truncate_message(&full_message))
    }
}

/// Initialize tracing with configurable output destination
///
/// ## Environment Variables
///
/// - `LOG_DESTINATION`: Output destination - "console" or "file" (default: "file")
/// - `LOG_DIR`: Directory for log files (default: "./logs") - only used when LOG_DESTINATION=file
/// - `LOG_FILE_PREFIX`: Prefix for log file names (default: "silvana") - only used when LOG_DESTINATION=file
///
/// ## Example
///
/// ```rust
/// use monitoring::init_logging;
/// use anyhow::Result;
///
/// #[tokio::main]
/// async fn main() -> Result<()> {
///     // Initialize logging with configurable destination
///     // Uses LOG_DESTINATION env var: "console" for stdout, "file" for daily rotating files
///     init_logging().await?;
///     
///     // Your application code here...
///     Ok(())
/// }
/// ```
pub async fn init_logging() -> Result<()> {
    let log_destination = env::var("LOG_DESTINATION").unwrap_or_else(|_| "file".to_string());

    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        warn!("Failed to parse RUST_LOG environment variable, defaulting to 'info' level");
        "info".into()
    });

    match log_destination.to_lowercase().as_str() {
        "console" => {
            // Console logging - output to stdout
            let subscriber_result = std::panic::catch_unwind(|| {
                let subscriber = tracing_subscriber::registry().with(env_filter).with(
                    tracing_subscriber::fmt::layer()
                        .with_writer(std::io::stdout)
                        .with_ansi(true) // Enable ANSI colors for console output
                        .with_target(true) // Include target (crate::module) in logs
                        .compact()
                        .with_line_number(false)
                        .with_file(false)
                        .with_thread_ids(false)
                        .with_thread_names(false),
                );

                // Add OpenTelemetry layer if configured
                if OpenTelemetryConfig::is_configured() {
                    subscriber.with(OpenTelemetryLayer).init()
                } else {
                    subscriber.init()
                }
            });

            if subscriber_result.is_err() {
                return Err(anyhow::anyhow!(
                    "Failed to initialize console tracing subscriber"
                ));
            }

            info!("📺 Logging to console (stdout)");
        }
        _ => {
            // File logging (default) - daily rotating files
            let log_dir = env::var("LOG_DIR").unwrap_or_else(|_| "./logs".to_string());
            let log_file_prefix =
                env::var("LOG_FILE_PREFIX").unwrap_or_else(|_| "silvana".to_string());

            // FIXED: Safe directory creation with proper error handling
            if let Err(e) = std::fs::create_dir_all(&log_dir) {
                return Err(anyhow::anyhow!(
                    "Failed to create log directory '{}': {}",
                    log_dir,
                    e
                ));
            }

            // FIXED: Safe file appender creation with error handling
            let file_appender =
                match std::panic::catch_unwind(|| rolling::daily(&log_dir, &log_file_prefix)) {
                    Ok(appender) => appender,
                    Err(_) => {
                        return Err(anyhow::anyhow!(
                            "Failed to create daily rolling file appender for directory '{}'",
                            log_dir
                        ));
                    }
                };

            // FIXED: Safe non-blocking wrapper with error handling
            let (non_blocking, _guard) =
                match std::panic::catch_unwind(|| tracing_appender::non_blocking(file_appender)) {
                    Ok(result) => result,
                    Err(_) => {
                        return Err(anyhow::anyhow!(
                            "Failed to create non-blocking file appender"
                        ));
                    }
                };

            // FIXED: Safe tracing subscriber initialization with error handling
            let subscriber_result = std::panic::catch_unwind(|| {
                let subscriber = tracing_subscriber::registry().with(env_filter).with(
                    tracing_subscriber::fmt::layer()
                        .with_writer(non_blocking)
                        .with_ansi(false) // Disable ANSI colors for file output
                        .with_target(true), // Include target (crate::module) in logs
                );

                // Add OpenTelemetry layer if configured
                if OpenTelemetryConfig::is_configured() {
                    subscriber.with(OpenTelemetryLayer).init()
                } else {
                    subscriber.init()
                }
            });

            if subscriber_result.is_err() {
                return Err(anyhow::anyhow!(
                    "Failed to initialize file tracing subscriber"
                ));
            }

            // Log file information
            info!("📝 Logging to daily rotating files in: {}/", log_dir);
            info!(
                "📂 Log file pattern: {}/{}.<YYYY-MM-DD>",
                log_dir, log_file_prefix
            );
            info!("🔄 Rotation: Daily at midnight UTC");

            // CRITICAL: Store guard to prevent dropping - this keeps the logging thread alive!
            // We intentionally "leak" this guard for the lifetime of the application
            std::mem::forget(_guard);
        }
    }

    // Check and report BetterStack OpenTelemetry connection status
    if OpenTelemetryConfig::is_configured() {
        match OpenTelemetryConfig::from_env() {
            Ok(config) => {
                info!("🔗 BetterStack OpenTelemetry: ✅ CONFIGURED");
                info!("📡 Host: {}", config.ingesting_host);
                info!("🏷️  Source ID: {}", config.source_id);
                info!("📤 Logs will be sent to BetterStack (WARN level and above)");
            }
            Err(e) => {
                warn!(
                    "🔗 BetterStack OpenTelemetry: ⚠️  CONFIGURATION ERROR - {}",
                    e
                );
            }
        }
    } else {
        info!("🔗 BetterStack OpenTelemetry: ❌ NOT CONFIGURED");
        info!(
            "   Set OPENTELEMETRY_INGESTING_HOST, OPENTELEMETRY_SOURCE_ID, and OPENTELEMETRY_SOURCE_TOKEN to enable"
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path, process::Command};

    #[test]
    fn test_truncate_message() {
        // Test that short messages are not truncated
        let short_message = "This is a short message";
        assert_eq!(truncate_message(short_message), short_message);

        // Test that long messages are truncated to 999 characters
        let long_message = "a".repeat(1500); // 1500 characters
        let truncated = truncate_message(&long_message);
        assert_eq!(truncated.len(), 999);
        assert!(truncated.ends_with("...[truncated]"));
        assert!(truncated.starts_with("aaa"));

        // Test with a realistic SQL query example
        let long_sql = format!(
            "SELECT * FROM users WHERE id IN ({}) AND status = 'active' AND created_at > '2023-01-01'",
            (1..200)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        let truncated_sql = truncate_message(&long_sql);
        assert!(truncated_sql.len() <= 999);
        if long_sql.len() > 999 {
            assert!(truncated_sql.ends_with("...[truncated]"));
        }

        // Test that exactly 999 characters are not truncated
        let exactly_999 = "b".repeat(999);
        assert_eq!(truncate_message(&exactly_999), exactly_999);

        // Test that 1000 characters get truncated
        let exactly_1000 = "c".repeat(1000);
        let truncated_1000 = truncate_message(&exactly_1000);
        assert_eq!(truncated_1000.len(), 999);
        assert!(truncated_1000.ends_with("...[truncated]"));
    }

    #[test]
    fn test_log_visitor_truncation() {
        let mut visitor = LogVisitor::default();

        // Test with a long message
        let long_message = "x".repeat(1200);
        visitor.message = Some(long_message.clone());

        let result = visitor.get_message();
        assert!(result.is_some());
        let message = result.unwrap();
        assert_eq!(message.len(), 999);
        assert!(message.ends_with("...[truncated]"));

        // Test with fields as well
        let mut visitor_with_fields = LogVisitor::default();
        visitor_with_fields.message = Some("A short message".to_string());
        visitor_with_fields.fields.push("field1=value1".to_string());
        visitor_with_fields
            .fields
            .push("field2=very_long_value_that_makes_the_total_length_exceed_the_limit".repeat(20));

        let result_with_fields = visitor_with_fields.get_message();
        assert!(result_with_fields.is_some());
        let message_with_fields = result_with_fields.unwrap();
        assert!(message_with_fields.len() <= 999);
    }

    /// Logging can only be started once per process, so each of these tests runs again in its own.
    /// Returns true inside that process.
    fn in_own_process(name: &str, destination: Option<&str>, log_dir: &Path) -> bool {
        if env::var("SILVANA_LOGGING_TEST").is_ok_and(|test| test == name) {
            return true;
        }
        let mut command = Command::new(env::current_exe().expect("the path of this test program"));
        command
            .args(["--exact", &format!("logging::tests::{name}")])
            .env("SILVANA_LOGGING_TEST", name)
            .env("LOG_DIR", log_dir)
            .env("LOG_FILE_PREFIX", "test-log")
            .env_remove("LOG_DESTINATION");
        if let Some(destination) = destination {
            command.env("LOG_DESTINATION", destination);
        }
        let output = command.output().expect("the test program starts");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && text.contains("1 passed"), "{name}, {destination:?}: {text}");
        false
    }

    #[tokio::test]
    async fn test_logging_to_files() {
        let log_dir = env::temp_dir().join(format!("silvana-logging-test-{}", std::process::id()));
        // Without a destination, and with an unknown one, the logs go to files too.
        for destination in [Some("file"), None, Some("invalid_value")] {
            if in_own_process("test_logging_to_files", destination, &log_dir) {
                init_logging().await.expect("logging to files starts");
                return;
            }
            assert!(log_dir.is_dir(), "Log directory should exist for {destination:?}");
            fs::remove_dir_all(&log_dir).expect("the log directory can be removed");
        }
    }

    #[tokio::test]
    async fn test_logging_init_with_invalid_directory() {
        // A folder inside a file can't be created, whoever runs the test.
        let log_dir = env::current_exe().expect("the path of this test program").join("logs");
        if in_own_process("test_logging_init_with_invalid_directory", Some("file"), &log_dir) {
            let error = init_logging().await.expect_err("logging must not start").to_string();
            assert!(error.contains("Failed to create log directory"), "{error}");
            assert!(error.contains(&log_dir.display().to_string()), "{error}");
        }
    }

    #[tokio::test]
    async fn test_console_logging_case_insensitive() {
        let log_dir = env::current_exe().expect("the path of this test program").join("logs");
        for destination in ["console", "CONSOLE", "Console", "CoNsOlE"] {
            if in_own_process("test_console_logging_case_insensitive", Some(destination), &log_dir) {
                init_logging().await.expect("logging to the console needs no directory");
                return;
            }
        }
    }

    #[test]
    fn test_environment_variable_fallbacks() {
        // Save current values
        let original_log_dir = env::var("LOG_DIR").ok();
        let original_log_prefix = env::var("LOG_FILE_PREFIX").ok();
        let original_log_destination = env::var("LOG_DESTINATION").ok();

        // Remove environment variables to test fallbacks
        unsafe {
            env::remove_var("LOG_DESTINATION");
            env::remove_var("LOG_DIR");
            env::remove_var("LOG_FILE_PREFIX");
        }

        // Test that fallbacks work without panicking
        let log_destination = env::var("LOG_DESTINATION").unwrap_or_else(|_| "file".to_string());
        let log_dir = env::var("LOG_DIR").unwrap_or_else(|_| "./logs".to_string());
        let log_file_prefix = env::var("LOG_FILE_PREFIX").unwrap_or_else(|_| "silvana".to_string());

        assert_eq!(log_destination, "file");
        assert_eq!(log_dir, "./logs");
        assert_eq!(log_file_prefix, "silvana");

        // Restore original values
        if let Some(val) = original_log_destination {
            unsafe {
                env::set_var("LOG_DESTINATION", val);
            }
        }
        if let Some(val) = original_log_dir {
            unsafe {
                env::set_var("LOG_DIR", val);
            }
        }
        if let Some(val) = original_log_prefix {
            unsafe {
                env::set_var("LOG_FILE_PREFIX", val);
            }
        }
    }

    #[test]
    fn test_directory_path_safety() {
        // Test various potentially problematic directory paths
        let test_paths = vec![
            "./test_empty",       // Test with created path
            ".",                  // Current directory
            "./",                 // Current directory with slash
            "./test_logs_safety", // Test relative path
        ];

        for path in test_paths {
            // This should not panic, even with edge case paths
            let result = std::fs::create_dir_all(path);
            // We don't assert success because some paths might fail due to permissions,
            // but we verify it doesn't panic
            match result {
                Ok(_) => {
                    // Clean up if successful (only clean up our test directories)
                    if path.starts_with("./test_") {
                        let _ = std::fs::remove_dir_all(path);
                    }
                }
                Err(_) => {
                    // Expected for some paths - this is fine as long as it doesn't panic
                }
            }
        }
    }

    #[test]
    fn test_panic_catching_behavior() {
        // Test that our panic catching actually works
        let panic_result = std::panic::catch_unwind(|| panic!("Test panic"));

        assert!(panic_result.is_err(), "Panic should be caught");

        // Test with a non-panicking operation
        let no_panic_result = std::panic::catch_unwind(|| "success");

        assert!(
            no_panic_result.is_ok(),
            "Non-panicking operation should succeed"
        );
        assert_eq!(no_panic_result.unwrap(), "success");
    }

    #[test]
    fn test_error_handling_safety() {
        // Test that directory creation error handling works
        let test_result = std::fs::create_dir_all("");

        // This might succeed or fail depending on the system, but should not panic
        match test_result {
            Ok(_) => {
                // Empty path might be interpreted as current directory on some systems
            }
            Err(e) => {
                // This is expected behavior and should not panic
                assert!(
                    !e.to_string().is_empty(),
                    "Error message should not be empty"
                );
            }
        }
    }
}
