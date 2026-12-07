//! Timestamps in the one format Heron stores (RFC 3339, UTC, millisecond precision).

use std::time::{SystemTime, UNIX_EPOCH};

/// Current UTC time as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn now_rfc3339() -> String {
    format_epoch_millis(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0),
    )
}

/// Format milliseconds since the Unix epoch. Pure function so it can be tested exactly.
pub fn format_epoch_millis(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Parse an RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ` or `YYYY-MM-DDTHH:MM:SS.mmmZ`,
/// also accepting `-` in place of `:` / `.` as used in directory names) into Unix epoch millis.
pub fn parse_rfc3339_epoch_millis(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' {
        return None;
    }
    if !(b[13] == b':' || b[13] == b'-') || !(b[16] == b':' || b[16] == b'-') {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let minute: i64 = s[14..16].parse().ok()?;
    let second: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }
    let rest = &s[19..];
    let millis: i64 = if rest == "Z" {
        0
    } else if (rest.starts_with('.') || rest.starts_with('-')) && rest.ends_with('Z') {
        let frac = &rest[1..rest.len() - 1];
        if frac.is_empty() || frac.len() > 9 || !frac.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let mut padded = [b'0'; 3];
        for (i, ch) in frac.bytes().take(3).enumerate() {
            padded[i] = ch;
        }
        std::str::from_utf8(&padded).ok()?.parse().ok()?
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second;
    Some(secs * 1000 + millis)
}

/// Howard Hinnant's civil-to-days algorithm (inverse of [`civil_from_days`]).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_the_epoch() {
        assert_eq!(format_epoch_millis(0), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn formats_a_known_timestamp() {
        // 2026-11-19T08:00:00.000Z
        let ms = 1_795_075_200_000;
        assert_eq!(format_epoch_millis(ms), "2026-11-19T08:00:00.000Z");
    }

    #[test]
    fn keeps_milliseconds() {
        assert_eq!(
            format_epoch_millis(1_795_075_200_123),
            "2026-11-19T08:00:00.123Z"
        );
    }

    #[test]
    fn now_looks_like_rfc3339() {
        let now = now_rfc3339();
        assert_eq!(now.len(), 24, "{now}");
        assert!(now.ends_with('Z'));
        assert_eq!(&now[4..5], "-");
    }

    #[test]
    fn parses_rfc3339_and_dir_format() {
        let ms = 1_795_075_200_123;
        assert_eq!(
            parse_rfc3339_epoch_millis("2026-11-19T08:00:00.123Z"),
            Some(ms)
        );
        assert_eq!(
            parse_rfc3339_epoch_millis("2026-11-19T08-00-00-123Z"),
            Some(ms)
        );
        assert_eq!(
            parse_rfc3339_epoch_millis("2026-11-19T08:00:00Z"),
            Some(1_795_075_200_000)
        );
        assert_eq!(parse_rfc3339_epoch_millis("not-a-date"), None);
    }
}
