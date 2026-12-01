//! Splunk's `_time` as UTC. The REST API writes it in the searching user's
//! time zone, such as `2023-11-14T14:13:20.000-08:00`; gridpnt shows every
//! log store's time as ISO 8601 UTC, `2023-11-14T22:13:20.000Z`, keeping
//! the fraction as sent.

use crate::backend::cloud_auth::civil_from_days;

/// `time` in UTC, or as sent when it is neither ISO 8601 with a zone nor
/// seconds since the epoch.
pub(super) fn utc(time: &str) -> String {
    match iso(time).or_else(|| epoch(time)) {
        Some((seconds, fraction)) => format(seconds, fraction),
        None => time.to_string(),
    }
}

/// Seconds since the epoch, and the fraction's digits, of
/// `YYYY-MM-DDTHH:MM:SS[.fff](Z|+HH:MM|-HH:MM|+HHMM|-HHMM)`.
fn iso(time: &str) -> Option<(i64, &str)> {
    let b = time.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let number = |from: usize, to: usize| -> Option<i64> {
        let digits = time.get(from..to)?;
        digits
            .bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| digits.parse().ok())?
    };
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let rest = &time[19..];
    let (fraction, zone) = match rest.strip_prefix('.') {
        Some(after) => after.split_at(after.bytes().take_while(u8::is_ascii_digit).count()),
        None => ("", rest),
    };
    let offset = match zone.as_bytes() {
        [b'Z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] | [sign @ (b'+' | b'-'), h1, h2, m1, m2] => {
            let digits = [*h1, *h2, *m1, *m2];
            if !digits.iter().all(u8::is_ascii_digit) {
                return None;
            }
            let [h1, h2, m1, m2] = digits.map(|d| i64::from(d - b'0'));
            let minutes = (h1 * 10 + h2) * 60 + m1 * 10 + m2;
            if *sign == b'-' { -minutes } else { minutes }
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    Some((
        days * 86_400 + hour * 3600 + minute * 60 + second - offset * 60,
        fraction,
    ))
}

/// Seconds since the epoch, `1700000000` or `1700000000.123`.
fn epoch(time: &str) -> Option<(i64, &str)> {
    let (seconds, fraction) = time.split_once('.').unwrap_or((time, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if seconds.is_empty() || seconds.len() > 12 || !digits(seconds) || !digits(fraction) {
        return None;
    }
    Some((seconds.parse().ok()?, fraction))
}

fn format(seconds: i64, fraction: &str) -> String {
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    let dot = if fraction.is_empty() { "" } else { "." };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}{dot}{fraction}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Days since 1970-01-01 of a civil date (the inverse of `civil_from_days`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_in_any_zone_become_utc() {
        assert_eq!(utc("2023-11-14T14:13:20.000-08:00"), "2023-11-14T22:13:20.000Z");
        assert_eq!(utc("2023-11-14T22:13:20.000+00:00"), "2023-11-14T22:13:20.000Z");
        assert_eq!(utc("2024-01-01T05:30:00+0530"), "2024-01-01T00:00:00Z");
        assert_eq!(utc("2024-03-01T00:15:00.5+01:00"), "2024-02-29T23:15:00.5Z");
        assert_eq!(utc("1970-01-01T00:00:00Z"), "1970-01-01T00:00:00Z");
        assert_eq!(utc("1700000000"), "2023-11-14T22:13:20Z");
        assert_eq!(utc("1700000000.123456"), "2023-11-14T22:13:20.123456Z");
        for odd in [
            "",
            "yesterday",
            "2023-11-14",
            "2023-11-14T14:13:20",
            "2023-13-14T14:13:20Z",
            "12.ab",
        ] {
            assert_eq!(utc(odd), odd);
        }
        for days in [-1000, 0, 19_675, 60_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, i64::from(m), i64::from(d)), days);
        }
    }
}
