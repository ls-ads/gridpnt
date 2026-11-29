//! Decoding Snowflake SQL API v2 (`jsonv2`) typed values into `gridpnt::backend::Value`.
//!
//! In `jsonv2`, every non-null cell arrives as a JSON string accompanied by
//! `resultSetMetaData.rowType` (`type`, `precision`, `scale`):
//!
//! - `fixed` with `scale == 0` -> `Integer(i64)` (or `Decimal` for 38-digit ints)
//! - `fixed` with `scale > 0` or `decfloat` -> `Decimal`
//! - `real` -> `Real(f64)`
//! - `date` -> integer days since `1970-01-01` -> `YYYY-MM-DD`
//! - `time` -> seconds[.nanos] since midnight -> `HH:MM:SS[.fff]`
//! - `timestamp_ntz` / `timestamp_ltz` -> epoch seconds[.nanos] -> `YYYY-MM-DD HH:MM:SS[.fff]`
//! - `timestamp_tz` -> `<epoch_secs>[.<nanos>] <offset_mins + 1440>` -> `YYYY-MM-DD HH:MM:SS[.fff] +HH:MM`
//! - `binary` -> uppercase hex string -> `X'<HEX>'`
//! - `variant` / `object` / `array` -> compact single-line JSON text

use crate::backend::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnKind {
    FixedInt,
    Decimal,
    Real,
    Boolean,
    Date,
    Time,
    TimestampNtz,
    TimestampLtz,
    TimestampTz,
    Binary,
    Json,
    Text,
}

impl ColumnKind {
    pub fn of(type_name: &str, scale: Option<i64>) -> Self {
        match type_name.to_ascii_lowercase().as_str() {
            "fixed" => {
                if scale.unwrap_or(0) == 0 {
                    ColumnKind::FixedInt
                } else {
                    ColumnKind::Decimal
                }
            }
            "decfloat" | "decimal" | "numeric" => ColumnKind::Decimal,
            "real" | "float" | "double" => ColumnKind::Real,
            "boolean" => ColumnKind::Boolean,
            "date" => ColumnKind::Date,
            "time" => ColumnKind::Time,
            "timestamp_ntz" => ColumnKind::TimestampNtz,
            "timestamp_ltz" => ColumnKind::TimestampLtz,
            "timestamp_tz" => ColumnKind::TimestampTz,
            "binary" => ColumnKind::Binary,
            "variant" | "object" | "array" => ColumnKind::Json,
            _ => ColumnKind::Text,
        }
    }

    /// Format a displayable declared type string for MCP / metadata.
    pub fn type_label(type_name: &str, precision: Option<i64>, scale: Option<i64>) -> String {
        let lower = type_name.to_ascii_lowercase();
        match lower.as_str() {
            "fixed" => match (precision, scale) {
                (Some(p), Some(s)) if p > 0 => format!("NUMBER({p},{s})"),
                _ => "NUMBER".into(),
            },
            "text" => "VARCHAR".into(),
            "real" => "FLOAT".into(),
            other => other.to_ascii_uppercase(),
        }
    }

    pub fn value(&self, raw: Option<String>) -> Value {
        let Some(text) = raw else { return Value::Null };
        match self {
            ColumnKind::FixedInt => {
                if let Ok(n) = text.parse::<i64>() {
                    Value::Integer(n)
                } else if is_decimal_digits(&text) {
                    Value::Decimal(text)
                } else {
                    Value::Text(text)
                }
            }
            ColumnKind::Decimal => {
                if is_decimal_digits(&text) {
                    Value::Decimal(text)
                } else {
                    Value::Text(text)
                }
            }
            ColumnKind::Real => text.parse::<f64>().map(Value::Real).unwrap_or(Value::Text(text)),
            ColumnKind::Boolean => match text.as_str() {
                "1" | "true" | "TRUE" => Value::Text("true".into()),
                "0" | "false" | "FALSE" => Value::Text("false".into()),
                _ => Value::Text(text),
            },
            ColumnKind::Date => Value::Text(format_epoch_days(&text).unwrap_or(text)),
            ColumnKind::Time => Value::Text(format_time_seconds(&text).unwrap_or(text)),
            ColumnKind::TimestampNtz => Value::Text(format_epoch_timestamp(&text, None).unwrap_or(text)),
            ColumnKind::TimestampLtz => Value::Text(format_epoch_timestamp(&text, Some(0)).unwrap_or(text)),
            ColumnKind::TimestampTz => Value::Text(format_timestamp_tz(&text).unwrap_or(text)),
            ColumnKind::Binary => Value::Text(format_binary_hex(&text)),
            ColumnKind::Json => Value::Text(compact_json(&text)),
            ColumnKind::Text => Value::Text(text),
        }
    }
}

fn is_decimal_digits(text: &str) -> bool {
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    !whole.is_empty() && whole.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit())
}

fn format_binary_hex(text: &str) -> String {
    if text.bytes().all(|b| b.is_ascii_hexdigit()) && text.len().is_multiple_of(2) {
        format!("X'{}'", text.to_ascii_uppercase())
    } else {
        text.to_string()
    }
}

fn compact_json(text: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(val) => serde_json::to_string(&val).unwrap_or_else(|_| text.to_string()),
        // Snowflake serializes SQL NULL inside ARRAY as `undefined`, which is
        // not strict JSON; collapse pretty-printed whitespace outside quotes.
        Err(_) => collapse_whitespace_outside_quotes(text),
    }
}

fn collapse_whitespace_outside_quotes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_str = false;
    let mut escaped = false;
    let mut pending_space = false;
    for ch in text.chars() {
        if in_str {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch == '"' {
            if pending_space && !out.ends_with(['[', '{', '(']) {
                out.push(' ');
            }
            pending_space = false;
            in_str = true;
            out.push(ch);
        } else if ch.is_whitespace() {
            pending_space = !out.is_empty();
        } else {
            if pending_space && !matches!(ch, ',' | ']' | '}' | ')' | ':') && !out.ends_with(['[', '{', '(']) {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
        }
    }
    out
}

/// Convert integer days since `1970-01-01` into `YYYY-MM-DD` (Howard Hinnant's
/// proleptic Gregorian algorithm, exact for both positive and negative dates).
pub fn format_epoch_days(text: &str) -> Option<String> {
    let days: i64 = text.trim().parse().ok()?;
    let (y, m, d) = civil_from_days(days);
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// Format Snowflake `jsonv2` `TIME` (`seconds[.nanos]` since midnight) into `HH:MM:SS[.fff]`.
pub fn format_time_seconds(text: &str) -> Option<String> {
    let (secs, frac) = parse_epoch_parts(text.trim())?;
    if secs < 0 {
        return None;
    }
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    Some(match frac {
        Some(f) => format!("{h:02}:{m:02}:{s:02}.{f}"),
        None => format!("{h:02}:{m:02}:{s:02}"),
    })
}

/// Format Snowflake `jsonv2` `TIMESTAMP_TZ` (`"<epoch_secs>[.<nanos>] <offset_mins + 1440>"`).
pub fn format_timestamp_tz(text: &str) -> Option<String> {
    let (ts_part, offset_part) = text.trim().split_once(' ')?;
    let encoded: i64 = offset_part.trim().parse().ok()?;
    let offset_mins = encoded - 1440;
    format_epoch_timestamp(ts_part, Some(offset_mins))
}

/// Format epoch seconds + optional fractional digits into `YYYY-MM-DD HH:MM:SS[.fff]`
/// (plus UTC offset `+HH:MM` / `-HH:MM` when `offset_mins` is `Some`).
pub fn format_epoch_timestamp(text: &str, offset_mins: Option<i64>) -> Option<String> {
    let (secs, frac) = parse_epoch_parts(text.trim())?;
    let adjusted = secs.checked_add(offset_mins.unwrap_or(0) * 60)?;
    let days = adjusted.div_euclid(86_400);
    let rem = adjusted.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    let mut out = format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}");
    if let Some(f) = frac {
        out.push('.');
        out.push_str(&f);
    }
    if let Some(off) = offset_mins {
        if off == 0 {
            out.push_str(" +00:00");
        } else {
            let sign = if off < 0 { '-' } else { '+' };
            let abs = off.unsigned_abs();
            out.push_str(&format!(" {sign}{:02}:{:02}", abs / 60, abs % 60));
        }
    }
    Some(out)
}

/// Parse `"1616173619.123456000"` or `"-0.500000000"` into `(floor_seconds, trimmed_frac)`.
/// Snowflake encodes pre-1970 timestamps as signed decimal seconds from epoch
/// (e.g. `1969-12-31 23:59:59.5` arrives as `-0.500000000`), so a negative value
/// with non-zero fraction maps to `(whole - 1, 10^k - frac)`.
fn parse_epoch_parts(text: &str) -> Option<(i64, Option<String>)> {
    let (whole_str, frac_raw) = match text.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (text, None),
    };
    let negative = whole_str.starts_with('-');
    let secs: i64 = whole_str.parse().ok()?;
    let Some(frac_digits) = frac_raw else {
        return Some((secs, None));
    };
    if frac_digits.is_empty() || !frac_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = frac_digits.trim_end_matches('0');
    if trimmed.is_empty() {
        return Some((secs, None));
    }
    if !negative {
        return Some((secs, Some(trimmed.to_string())));
    }
    // Complement `trimmed` against 10^len (exact arbitrary-width decimal subtraction).
    let mut comp = vec![b'0'; trimmed.len()];
    let mut borrow = false;
    for (idx, b) in trimmed.bytes().enumerate().rev() {
        let d = (b - b'0') + u8::from(borrow);
        if d == 0 {
            comp[idx] = b'0';
            borrow = false;
        } else {
            comp[idx] = b'0' + (10 - d);
            borrow = true;
        }
    }
    let comp_str = String::from_utf8(comp).ok()?;
    let comp_trimmed = comp_str.trim_end_matches('0').to_string();
    Some((secs.checked_sub(1)?, (!comp_trimmed.is_empty()).then_some(comp_trimmed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_snowflake_jsonv2_types() {
        assert_eq!(
            ColumnKind::of("fixed", Some(0)).value(Some("42".into())),
            Value::Integer(42)
        );
        assert_eq!(
            ColumnKind::of("fixed", Some(0)).value(Some("99999999999999999999999999999999999999".into())),
            Value::Decimal("99999999999999999999999999999999999999".into())
        );
        assert_eq!(
            ColumnKind::of("fixed", Some(2)).value(Some("19.95".into())),
            Value::Decimal("19.95".into())
        );
        assert_eq!(ColumnKind::of("real", None).value(Some("9.5".into())), Value::Real(9.5));
        assert_eq!(
            ColumnKind::of("boolean", None).value(Some("true".into())),
            Value::Text("true".into())
        );
        assert_eq!(
            ColumnKind::of("boolean", None).value(Some("1".into())),
            Value::Text("true".into())
        );
        assert_eq!(
            ColumnKind::of("date", None).value(Some("17982".into())),
            Value::Text("2019-03-27".into())
        );
        assert_eq!(
            ColumnKind::of("date", None).value(Some("-1".into())),
            Value::Text("1969-12-31".into())
        );
        assert_eq!(
            ColumnKind::of("time", Some(6)).value(Some("45296.123000000".into())),
            Value::Text("12:34:56.123".into())
        );
        assert_eq!(
            ColumnKind::of("timestamp_ntz", Some(9)).value(Some("1700000000.000000000".into())),
            Value::Text("2023-11-14 22:13:20".into())
        );
        assert_eq!(
            ColumnKind::of("timestamp_ntz", Some(9)).value(Some("-0.500000000".into())),
            Value::Text("1969-12-31 23:59:59.5".into())
        );
        assert_eq!(
            ColumnKind::of("timestamp_ntz", Some(9)).value(Some("-10.250000000".into())),
            Value::Text("1969-12-31 23:59:49.75".into())
        );
        assert_eq!(
            ColumnKind::of("array", None).value(Some("[\n  1,\n  \"two  spaces\",\n  undefined\n]".into())),
            Value::Text("[1, \"two  spaces\", undefined]".into())
        );
        // 1500 - 1440 = +60 min (+01:00)
        assert_eq!(
            ColumnKind::of("timestamp_tz", Some(9)).value(Some("1616173619.250000000 1500".into())),
            Value::Text("2021-03-19 18:06:59.25 +01:00".into())
        );
        // 960 - 1440 = -480 min (-08:00)
        assert_eq!(
            ColumnKind::of("timestamp_tz", Some(9)).value(Some("1616173619.000000000 960".into())),
            Value::Text("2021-03-19 09:06:59 -08:00".into())
        );
        assert_eq!(
            ColumnKind::of("binary", None).value(Some("deadbeef".into())),
            Value::Text("X'DEADBEEF'".into())
        );
        assert_eq!(
            ColumnKind::of("variant", None).value(Some("{\n  \"a\": 1\n}".into())),
            Value::Text("{\"a\":1}".into())
        );
        assert_eq!(ColumnKind::of("text", None).value(None), Value::Null);
    }
}
