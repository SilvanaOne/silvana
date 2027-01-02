//! Times of Sui as text. Sui counts the milliseconds since 1970.

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;

fn from_millis(unix_millis: u64) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(unix_millis) * 1_000_000).ok()
}

/// Such as `2026-01-02T03:04:05.678Z`. Nothing for a time after the year 9999.
pub fn iso(unix_millis: u64) -> Option<String> {
    from_millis(unix_millis)?.format(&Rfc3339).ok()
}

/// Such as `2026-01-02 03:04:05 UTC`. Nothing for a time after the year 9999.
pub fn readable(unix_millis: u64) -> Option<String> {
    from_millis(unix_millis)?
        .format(format_description!("[year]-[month]-[day] [hour]:[minute]:[second] UTC"))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_readable() {
        assert_eq!(iso(1_767_323_045_678).as_deref(), Some("2026-01-02T03:04:05.678Z"));
        assert_eq!(iso(0).as_deref(), Some("1970-01-01T00:00:00Z"));
        assert_eq!(readable(1_767_323_045_678).as_deref(), Some("2026-01-02 03:04:05 UTC"));
    }

    #[test]
    fn impossible_times_give_nothing() {
        for unix_millis in [253_402_300_800_000, u64::MAX] {
            assert_eq!(iso(unix_millis), None);
            assert_eq!(readable(unix_millis), None);
        }
    }
}
