use chrono::{DateTime, FixedOffset, Local, NaiveDateTime, TimeZone, Utc};
use serde::ser::Serializer;

/// Format a timestamp the way Go's `encoding/json` formats `time.Time`.
///
/// The stored offset is preserved, so timestamps read from an existing
/// database keep the timezone they were written with. Fractional seconds are
/// trimmed like Go's RFC3339Nano, and a zero offset is written as `Z`.
pub fn rfc3339_string(dt: &DateTime<FixedOffset>) -> String {
    let base = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = dt.timestamp_subsec_nanos();
    let fraction = if nanos == 0 {
        String::new()
    } else {
        let digits = format!("{nanos:09}");
        format!(".{}", digits.trim_end_matches('0'))
    };
    let offset = if dt.offset().local_minus_utc() == 0 {
        "Z".to_string()
    } else {
        dt.format("%:z").to_string()
    };
    format!("{base}{fraction}{offset}")
}

/// Format a timestamp for SQLite storage, matching the layout the Go backend
/// used for `created_at`-style columns.
pub fn to_db_time(dt: &DateTime<FixedOffset>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S%.9f%:z").to_string()
}

/// The zero value Go uses for a missing `time.Time`.
pub fn zero_time() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339("0001-01-01T00:00:00Z")
        .expect("the Go zero time is a valid RFC 3339 timestamp")
}

/// Current local time with its fixed offset, as GORM wrote into SQLite.
pub fn local_now() -> DateTime<FixedOffset> {
    Local::now().fixed_offset()
}

/// Parse timestamps written by this backend or by a legacy database.
pub fn parse_db_time(s: &str) -> Option<DateTime<FixedOffset>> {
    // Rows written by older versions use a space separator and may omit the
    // offset. Accepting them is what lets an existing database boot.
    const LEGACY_FORMATS: &[&str] = &[
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%.f%#z",
        "%Y-%m-%d %H:%M:%S%.f",
    ];
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt);
    }
    for format in LEGACY_FORMATS {
        if let Ok(dt) = DateTime::parse_from_str(s, format) {
            return Some(dt);
        }
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, format) {
            return Some(Utc.from_utc_datetime(&naive).fixed_offset());
        }
    }
    None
}

pub fn serialize_time<S>(dt: &DateTime<FixedOffset>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&rfc3339_string(dt))
}

#[allow(clippy::ref_option)]
pub fn serialize_optional_time<S>(
    dt: &Option<DateTime<FixedOffset>>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match dt {
        Some(dt) => serializer.serialize_some(&rfc3339_string(dt)),
        None => serializer.serialize_none(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use chrono::Timelike;

    #[test]
    fn formats_rfc3339_with_trimmed_nanos() {
        let dt = FixedOffset::west_opt(5 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 11, 14, 11, 15, 15)
            .unwrap()
            .with_nanosecond(127_656_750)
            .unwrap();
        assert_eq!(rfc3339_string(&dt), "2026-11-14T11:15:15.12765675-05:00");
        assert_eq!(to_db_time(&dt), "2026-11-14 11:15:15.127656750-05:00");
        assert_eq!(rfc3339_string(&zero_time()), "0001-01-01T00:00:00Z");
    }

    #[test]
    fn parses_legacy_and_current_db_times() {
        let dt = parse_db_time("2026-11-14 16:15:15.151284955+00:00").unwrap();
        assert_eq!(rfc3339_string(&dt), "2026-11-14T16:15:15.151284955Z");
        let offset = parse_db_time("2026-11-14 16:15:15.151284955-06:00").unwrap();
        assert_eq!(
            rfc3339_string(&offset),
            "2026-11-14T16:15:15.151284955-06:00"
        );
        assert!(parse_db_time("not a time").is_none());
    }

    #[test]
    fn db_times_round_trip() {
        let dt = FixedOffset::east_opt(2 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 11, 14, 16, 15, 15)
            .unwrap()
            .with_nanosecond(127_656_750)
            .unwrap();
        assert_eq!(parse_db_time(&to_db_time(&dt)), Some(dt));
    }
}
