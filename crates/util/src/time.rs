//! Wall-clock reading, duration parsing and formatting, and human-readable times.

use std::time::Duration;

/// Why [`parse_duration`] rejected its input.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DurationError {
    /// The input was empty.
    #[error("empty duration")]
    Empty,
    /// The input is not a duration; the string says what is wrong with it.
    #[error("invalid duration: {0}")]
    Invalid(String),
    /// The duration overflows or exceeds the longest accepted duration.
    #[error("duration too long (at most {MAX_DAYS} days)")]
    TooLong,
}

/// The longest duration [`parse_duration`] accepts, in days (about ten years).
pub const MAX_DAYS: u64 = 3650;

/// The wall clock in unix ms, for display and for stored timestamps. The workspace bans `SystemTime::now` so that
/// wall-clock reads stay in one place; this is the only call site, used by the core and by modules.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Seconds in one unit of a duration suffix (`s m h d w`, either case), or `None` for an unknown suffix.
fn unit_secs(c: char) -> Option<u64> {
    match c.to_ascii_lowercase() {
        's' => Some(1),
        'm' => Some(60),
        'h' => Some(3600),
        'd' => Some(86_400),
        'w' => Some(7 * 86_400),
        _ => None,
    }
}

/// Parses a duration: a bare number of seconds (`"90"`), or one or more `<number><unit>` groups with units `s`
/// (seconds), `m` (minutes), `h` (hours), `d` (days) and `w` (weeks), case-insensitive (`"30m"`, `"1d2h"`, `"2W"`).
///
/// A number without a unit after a group (`"1d1"`), a unit without a number (`"d"`), any other character, and a
/// total over [`MAX_DAYS`] days are rejected.
///
/// # Errors
///
/// [`DurationError::Empty`] for an empty input, [`DurationError::Invalid`] for a malformed one and
/// [`DurationError::TooLong`] when the total overflows or exceeds [`MAX_DAYS`].
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use rustworld_util::time::parse_duration;
///
/// assert_eq!(parse_duration("90"), Ok(Duration::from_secs(90)));
/// assert_eq!(parse_duration("1d2h"), Ok(Duration::from_secs(26 * 3600)));
/// assert!(parse_duration("1d1").is_err());
/// ```
pub fn parse_duration(s: &str) -> Result<Duration, DurationError> {
    if s.is_empty() {
        return Err(DurationError::Empty);
    }
    let max_secs = MAX_DAYS * 86_400;
    let mut total: u64 = 0;
    let mut num: Option<u64> = None;
    let mut groups = 0usize;
    for c in s.chars() {
        if let Some(digit) = c.to_digit(10) {
            let n = num
                .unwrap_or(0)
                .checked_mul(10)
                .and_then(|n| n.checked_add(u64::from(digit)))
                .ok_or(DurationError::TooLong)?;
            num = Some(n);
        } else if let Some(unit) = unit_secs(c) {
            let n = num
                .take()
                .ok_or_else(|| DurationError::Invalid(format!("unit '{c}' without a number")))?;
            total = n
                .checked_mul(unit)
                .and_then(|secs| total.checked_add(secs))
                .ok_or(DurationError::TooLong)?;
            groups += 1;
        } else {
            return Err(DurationError::Invalid(format!("unexpected '{c}'")));
        }
    }
    match num {
        // A bare number is seconds.
        Some(n) if groups == 0 => total = n,
        Some(_) => {
            return Err(DurationError::Invalid(
                "number without a unit after a unit group".to_owned(),
            ));
        }
        None => {}
    }
    if total > max_secs {
        return Err(DurationError::TooLong);
    }
    Ok(Duration::from_secs(total))
}

/// Whether `word` has the shape of a duration: ASCII digits, optionally followed by a unit, then any number of
/// `<digits><unit>` groups (`"90"`, `"30m"`, `"1d2h"`, `"9999d"`). Unlike [`parse_duration`] it ignores the value, so
/// a command can tell an over-long duration (an error) from a plain word that starts a reason.
pub fn looks_like_duration(word: &str) -> bool {
    let mut chars = word.chars().peekable();
    let mut first = true;
    loop {
        let mut digits = 0usize;
        while chars.next_if(char::is_ascii_digit).is_some() {
            digits += 1;
        }
        if digits == 0 {
            return false;
        }
        match chars.next() {
            // Only a leading bare number (seconds) may go without a unit.
            None => return first,
            Some(c) if unit_secs(c).is_some() => {
                first = false;
                if chars.peek().is_none() {
                    return true;
                }
            }
            Some(_) => return false,
        }
    }
}

/// `1d2h3m4s` for a duration: units `d h m s`, zero units omitted, `"0s"` for less than a second. Sub-second parts
/// are truncated.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use rustworld_util::time::format_duration;
///
/// assert_eq!(format_duration(Duration::from_secs(93_784)), "1d2h3m4s");
/// assert_eq!(format_duration(Duration::from_secs(3600)), "1h");
/// assert_eq!(format_duration(Duration::from_millis(999)), "0s");
/// ```
pub fn format_duration(d: Duration) -> String {
    let s = d.as_secs();
    let parts = [
        (s / 86_400, 'd'),
        (s % 86_400 / 3600, 'h'),
        (s % 3600 / 60, 'm'),
        (s % 60, 's'),
    ];
    let out: String = parts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, u)| format!("{n}{u}"))
        .collect();
    if out.is_empty() { "0s".to_owned() } else { out }
}

/// How long before `now_ms` the time `then_ms` was (both unix ms), as [`format_duration`]; `"0s"` if `then_ms` is in
/// the future.
pub fn format_ago(then_ms: u64, now_ms: u64) -> String {
    format_duration(Duration::from_millis(now_ms.saturating_sub(then_ms)))
}

/// `YYYY-MM-DD HH:MM:SS UTC` for a unix time in ms (sub-second part dropped).
pub fn format_time(unix_ms: u64) -> String {
    let secs = unix_ms / 1000;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// `<time> (<age> ago)` for `unix_ms` seen at `now_ms`: [`format_time`] and [`format_ago`].
pub fn time_and_age(unix_ms: u64, now_ms: u64) -> String {
    format!(
        "{} ({} ago)",
        format_time(unix_ms),
        format_ago(unix_ms, now_ms)
    )
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian (Howard Hinnant's `civil_from_days`, restricted
/// to non-negative days so it stays in unsigned arithmetic).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn parses_bare_seconds_and_unit_groups() {
        assert_eq!(parse_duration("90"), Ok(secs(90)));
        assert_eq!(parse_duration("30m"), Ok(secs(30 * 60)));
        assert_eq!(parse_duration("1d2h"), Ok(secs(86_400 + 2 * 3600)));
        assert_eq!(parse_duration("2W"), Ok(secs(2 * 7 * 86_400)));
        assert_eq!(parse_duration("2w"), Ok(secs(2 * 7 * 86_400)));
        assert_eq!(parse_duration("1h1M1s"), Ok(secs(3661)));
    }

    #[test]
    fn rejects_malformed_durations() {
        assert_eq!(parse_duration(""), Err(DurationError::Empty));
        assert!(matches!(
            parse_duration("5x"),
            Err(DurationError::Invalid(_))
        ));
        assert!(matches!(
            parse_duration("d"),
            Err(DurationError::Invalid(_))
        ));
        assert!(matches!(
            parse_duration("1d1"),
            Err(DurationError::Invalid(_))
        ));
        assert!(matches!(
            parse_duration("-5"),
            Err(DurationError::Invalid(_))
        ));
        assert!(matches!(
            parse_duration("1 d"),
            Err(DurationError::Invalid(_))
        ));
    }

    #[test]
    fn rejects_overflow_and_over_long_durations() {
        assert_eq!(
            parse_duration("99999999999999999999999"),
            Err(DurationError::TooLong)
        );
        assert_eq!(
            parse_duration("9999999999999999999w"),
            Err(DurationError::TooLong)
        );
        assert_eq!(parse_duration("3651d"), Err(DurationError::TooLong));
        assert_eq!(parse_duration("3650d"), Ok(secs(3650 * 86_400)));
        assert_eq!(parse_duration("3650d1s"), Err(DurationError::TooLong));
    }

    #[test]
    fn error_messages_are_readable() {
        assert_eq!(DurationError::Empty.to_string(), "empty duration");
        assert_eq!(
            DurationError::TooLong.to_string(),
            "duration too long (at most 3650 days)"
        );
        assert!(
            parse_duration("5x")
                .unwrap_err()
                .to_string()
                .starts_with("invalid duration: ")
        );
    }

    #[test]
    fn recognises_words_shaped_like_durations() {
        for word in [
            "90",
            "30m",
            "1d2h",
            "2W",
            "9999d",
            "1h1M1s",
            "99999999999999999999999",
        ] {
            assert!(looks_like_duration(word), "{word}");
        }
        for word in [
            "", "d", "spam", "5x", "-5", "1 d", "1d1", "1dd", "d1", "1.5h", "１",
        ] {
            assert!(!looks_like_duration(word), "{word}");
        }
    }

    #[test]
    fn formats_durations_omitting_zero_units() {
        assert_eq!(format_duration(Duration::ZERO), "0s");
        assert_eq!(format_duration(Duration::from_millis(999)), "0s");
        assert_eq!(format_duration(secs(59)), "59s");
        assert_eq!(format_duration(secs(3661)), "1h1m1s");
        assert_eq!(format_duration(secs(90_061)), "1d1h1m1s");
        assert_eq!(format_duration(secs(86_400)), "1d");
        assert_eq!(format_duration(secs(86_400 + 4)), "1d4s");
    }

    #[test]
    fn format_ago_saturates_in_the_future() {
        assert_eq!(format_ago(0, 61_000), "1m1s");
        assert_eq!(format_ago(5000, 0), "0s");
    }

    #[test]
    fn epoch_zero() {
        assert_eq!(format_time(0), "1970-01-01 00:00:00 UTC");
    }

    #[test]
    fn known_dates() {
        // 2026-12-15 12:34:56 UTC.
        assert_eq!(format_time(1_797_338_096_000), "2026-12-15 12:34:56 UTC");
        assert_eq!(format_time(1_797_338_096_999), "2026-12-15 12:34:56 UTC");
        // Leap day and the day after.
        assert_eq!(format_time(951_782_400_000), "2000-02-29 00:00:00 UTC");
        assert_eq!(format_time(951_868_800_000), "2000-03-01 00:00:00 UTC");
        // 2100 is not a leap year: 28 February is followed by 1 March.
        assert_eq!(format_time(4_107_542_399_000), "2100-02-28 23:59:59 UTC");
        assert_eq!(format_time(4_107_542_400_000), "2100-03-01 00:00:00 UTC");
    }

    #[test]
    fn time_and_age_combines_both() {
        assert_eq!(
            time_and_age(0, 61_000),
            "1970-01-01 00:00:00 UTC (1m1s ago)"
        );
        assert_eq!(time_and_age(5000, 0), "1970-01-01 00:00:05 UTC (0s ago)");
    }

    #[test]
    fn now_is_after_2026() {
        assert!(now_unix_ms() > 1_767_225_600_000);
    }
}
