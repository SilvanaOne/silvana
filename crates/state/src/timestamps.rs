//! Times of the messages and of the database. A time that does not fit is an error for the caller, never a panic.

use prost_types::Timestamp;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::{Duration, OffsetDateTime};
use tonic::Status;

pub(crate) fn to_proto(time: OffsetDateTime) -> Timestamp {
    Timestamp {
        seconds: time.unix_timestamp(),
        nanos: time.nanosecond() as i32,
    }
}

/// `name` is the field that the error names.
pub(crate) fn from_proto(timestamp: &Timestamp, name: &str) -> Result<OffsetDateTime, Status> {
    OffsetDateTime::from_unix_timestamp(timestamp.seconds)
        .ok()
        .zip(u32::try_from(timestamp.nanos).ok())
        .and_then(|(time, nanos)| time.replace_nanosecond(nanos).ok())
        .ok_or_else(|| Status::invalid_argument(format!("Invalid {name} timestamp")))
}

/// Like `from_proto`, without the part of a second that is smaller than a millisecond.
pub(crate) fn from_proto_millis(timestamp: &Timestamp, name: &str) -> Result<OffsetDateTime, Status> {
    Ok(from_proto(timestamp, name)?.truncate_to_millisecond())
}

pub(crate) fn unix_millis() -> u64 {
    u64::try_from(OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000).unwrap_or(0)
}

/// When a job runs again.
pub(crate) fn next_run(now: OffsetDateTime, interval_ms: u64) -> Result<OffsetDateTime, Status> {
    i64::try_from(interval_ms)
        .ok()
        .and_then(|interval| now.checked_add(Duration::milliseconds(interval)))
        .ok_or_else(|| Status::invalid_argument(format!("The interval of {interval_ms} ms is too long")))
}

/// A Unix time in seconds as text, such as `2026-01-02 03:04:05 UTC`.
pub(crate) fn readable(unix_seconds: u64) -> String {
    i64::try_from(unix_seconds)
        .ok()
        .and_then(|seconds| OffsetDateTime::from_unix_timestamp(seconds).ok())
        .and_then(|time| time.format(format_description!("[year]-[month]-[day] [hour]:[minute]:[second] UTC")).ok())
        .unwrap_or_else(|| "invalid".to_string())
}

/// For messages and logs, such as `2026-01-02T03:04:05.678Z`.
pub(crate) fn text(time: OffsetDateTime) -> String {
    time.format(&Rfc3339).unwrap_or_else(|_| time.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn times_of_messages_are_kept() -> TestResult {
        for (seconds, nanos, expected) in [
            (0, 0, "1970-01-01T00:00:00Z"),
            (1_767_323_045, 678_901_234, "2026-01-02T03:04:05.678901234Z"),
            (-1, 999_999_999, "1969-12-31T23:59:59.999999999Z"),
            (253_402_300_799, 999_999_999, "9999-12-31T23:59:59.999999999Z"),
        ] {
            let timestamp = Timestamp { seconds, nanos };
            let time = from_proto(&timestamp, "test")?;
            assert_eq!(text(time), expected);
            assert_eq!(to_proto(time), timestamp);
        }
        let timestamp = Timestamp { seconds: 1_767_323_045, nanos: 678_999_999 };
        assert_eq!(text(from_proto_millis(&timestamp, "test")?), "2026-01-02T03:04:05.678Z");
        Ok(())
    }

    #[test]
    fn impossible_times_are_refused() {
        for (seconds, nanos) in [
            (253_402_300_800, 0),
            (i64::MAX, 0),
            (i64::MIN, 0),
            (0, -1),
            (0, 1_000_000_000),
            (59, 1_000_000_000),
        ] {
            let timestamp = Timestamp { seconds, nanos };
            for result in [from_proto(&timestamp, "proof_time"), from_proto_millis(&timestamp, "proof_time")] {
                let error = result.expect_err("the time must be refused");
                assert_eq!(error.code(), tonic::Code::InvalidArgument);
                assert_eq!(error.message(), "Invalid proof_time timestamp");
            }
        }
    }

    #[test]
    fn unix_seconds_are_readable() {
        assert_eq!(readable(1_767_323_045), "2026-01-02 03:04:05 UTC");
        assert_eq!(readable(u64::MAX), "invalid");
    }

    #[test]
    fn a_job_runs_again_after_its_interval() -> TestResult {
        let now = OffsetDateTime::from_unix_timestamp(1_767_323_045)?;
        assert_eq!(text(next_run(now, 1500)?), "2026-01-02T03:04:06.5Z");
        for interval in [u64::MAX, i64::MAX as u64, 300_000_000_000_000] {
            let error = next_run(now, interval).expect_err("the interval must be refused");
            assert_eq!(error.code(), tonic::Code::InvalidArgument);
        }
        Ok(())
    }
}
