//! GNUWorld's time texts: `convertToAscTime` (ccontrol.cc:2615-2621), C's `asctime` of the UTC time without its
//! newline.

/// The day names `asctime` uses, Sunday first.
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// The month names `asctime` uses.
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `asctime(gmtime(&secs))` without the newline: `Www Mmm dd hh:mm:ss yyyy`, the day of the month padded with a
/// space. Times before 1970 are shown as 1970-01-01 00:00:00.
pub fn asc_time(secs: i64) -> String {
    let secs = u64::try_from(secs).unwrap_or(0);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days);
    // 1970-01-01 was a Thursday.
    let weekday = DAYS[usize::try_from((days + 4) % 7).unwrap_or(0)];
    let month = MONTHS[usize::try_from(m - 1).unwrap_or(0)];
    format!(
        "{weekday} {month} {d:>2} {:02}:{:02}:{:02} {y}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian (Howard Hinnant's `civil_from_days`).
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
mod tests {
    use super::*;

    /// C's asctime: `Thu Jan  1 00:00:00 1970`, the day padded to two places.
    #[test]
    fn asc_time_is_cs_asctime() {
        assert_eq!(asc_time(0), "Thu Jan  1 00:00:00 1970");
        // 2026-12-15 12:34:56 UTC, a Tuesday.
        assert_eq!(asc_time(1_797_338_096), "Tue Dec 15 12:34:56 2026");
        assert_eq!(asc_time(951_782_400), "Tue Feb 29 00:00:00 2000");
        assert_eq!(asc_time(-5), "Thu Jan  1 00:00:00 1970");
    }
}
