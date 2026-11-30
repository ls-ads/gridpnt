//! Lossless MongoDB scalar conversions shared by query literals and displayed cells.

use crate::backend::cloud_auth::{base64_decode, base64_encode, civil_from_days};

pub(crate) fn base64(text: &str) -> Option<Vec<u8>> {
    let bytes = base64_decode(text).ok()?;
    (base64_encode(&bytes) == text).then_some(bytes)
}

pub(crate) fn hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

const SIGN: u128 = 1 << 127;
const INF: u128 = 0x78 << 120;
const NAN: u128 = 0x7c << 120;
const BIAS: i32 = 6176;

/// BSON uses the little-endian binary integer significand (BID) encoding.
pub(crate) fn decimal_text(bits: u128) -> String {
    let sign = if bits & SIGN != 0 { "-" } else { "" };
    if bits & NAN == NAN {
        return "NaN".into();
    }
    if bits & INF == INF {
        return format!("{sign}Infinity");
    }
    // The alternate combination encodes a coefficient outside decimal128 precision.
    let (shift, mut coefficient) = if bits >> 125 & 3 == 3 {
        (111, 0)
    } else {
        (113, bits & ((1 << 113) - 1))
    };
    if coefficient >= 10u128.pow(34) {
        coefficient = 0;
    }
    let exponent = ((bits >> shift) & 0x3fff) as i32 - BIAS;
    let digits = coefficient.to_string();
    let adjusted = exponent + digits.len() as i32 - 1;
    if exponent > 0 || adjusted < -6 {
        let (first, tail) = digits.split_at(1);
        let point = if tail.is_empty() { "" } else { "." };
        format!("{sign}{first}{point}{tail}E{adjusted:+}")
    } else if exponent == 0 {
        format!("{sign}{digits}")
    } else if adjusted < 0 {
        format!("{sign}0.{}{digits}", "0".repeat((-adjusted - 1) as usize))
    } else {
        let (whole, fraction) = digits.split_at((adjusted + 1) as usize);
        format!("{sign}{whole}.{fraction}")
    }
}

pub(crate) fn decimal(text: &str) -> Option<u128> {
    let sign = if text.starts_with('-') { SIGN } else { 0 };
    let s = text.strip_prefix(['-', '+']).unwrap_or(text);
    if s.eq_ignore_ascii_case("nan") {
        return Some(sign | NAN);
    }
    if s.eq_ignore_ascii_case("infinity") || s.eq_ignore_ascii_case("inf") {
        return Some(sign | INF);
    }
    let (mantissa, mut exponent) = match s.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().ok()?),
        None => (s, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if (whole.is_empty() && fraction.is_empty()) || !whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    exponent = exponent.checked_sub(i32::try_from(fraction.len()).ok()?)?;
    let digits = format!("{whole}{fraction}");
    let mut digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        exponent = exponent.clamp(-6176, 6111);
        return Some(sign | (((exponent + BIAS) as u128) << 113));
    }
    while (digits.len() > 34 || exponent < -6176) && digits.ends_with('0') {
        digits = &digits[..digits.len() - 1];
        exponent = exponent.checked_add(1)?;
    }
    if digits.len() > 34 || exponent < -6176 {
        return None;
    }
    let mut coefficient = digits.parse::<u128>().ok()?;
    if exponent > 6111 {
        let extra = (exponent - 6111) as usize;
        if extra > 34 - digits.len() {
            return None;
        }
        coefficient *= 10u128.pow(extra as u32);
        exponent = 6111;
    }
    Some(sign | (((exponent + BIAS) as u128) << 113) | coefficient)
}

pub(crate) fn date_text(ms: i64) -> String {
    let (year, month, day) = civil_from_days(ms.div_euclid(86_400_000));
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{year:+07}")
    };
    let t = ms.rem_euclid(86_400_000);
    format!(
        "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        t / 3_600_000,
        t / 60_000 % 60,
        t / 1000 % 60,
        t % 1000
    )
}

fn digits(s: &str, n: usize) -> Option<i64> {
    (s.len() == n && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

pub(crate) fn date(text: &str) -> Option<i64> {
    let (ymd, time) = text.split_once('T').map_or((text, None), |(d, t)| (d, Some(t)));
    let (ym, day) = ymd.rsplit_once('-')?;
    let (year, month) = ym.rsplit_once('-')?;
    let year = if let Some(v) = year.strip_prefix(['-', '+']) {
        if !(6..=9).contains(&v.len()) {
            return None;
        }
        digits(v, v.len())? * if year.starts_with('-') { -1 } else { 1 }
    } else {
        digits(year, 4)?
    };
    let m = digits(month, 2)?;
    let d = digits(day, 2)?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = year - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    if civil_from_days(days) != (year, m as u32, d as u32) {
        return None;
    }
    let mut ms = i128::from(days) * 86_400_000;
    if let Some(time) = time {
        let (time, offset) = if let Some(t) = time.strip_suffix('Z') {
            (t, 0)
        } else {
            let at = time.find(['+', '-'])?;
            let (t, zone) = time.split_at(at);
            let (h, m) = zone.get(1..)?.split_once(':')?;
            let (h, m) = (digits(h, 2)?, digits(m, 2)?);
            if h > 23 || m > 59 {
                return None;
            }
            (t, (h * 60 + m) * if zone.starts_with('-') { -1 } else { 1 })
        };
        let (hm, s) = time.rsplit_once(':')?;
        let (h, m) = hm.split_once(':')?;
        let (h, m) = (digits(h, 2)?, digits(m, 2)?);
        let (s, frac) = s.split_once('.').map_or((s, None), |(s, f)| (s, Some(f)));
        let s = digits(s, 2)?;
        if h > 23 || m > 59 || s > 59 {
            return None;
        }
        let frac = match frac {
            Some(f) if (1..=3).contains(&f.len()) => digits(f, f.len())? * 10i64.pow(3 - f.len() as u32),
            Some(_) => return None,
            None => 0,
        };
        ms += i128::from((((h * 60 + m - offset) * 60 + s) * 1000) + frac);
    }
    i64::try_from(ms).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal128_wire_values_preserve_precision_and_scale() {
        // Independent BID encodings from the MongoDB BSON corpus.
        for (wire, text) in [
            ("01000000000000000000000000003e30", "0.1"),
            ("00000000000000000000000000003eb0", "-0.0"),
            (
                "f2af967ed05c82de3297ff6fde3cfc2f",
                "0.1234567890123456789012345678901234",
            ),
            (
                "ffffffff638e8d37c087adbe09edff5f",
                "9.999999999999999999999999999999999E+6144",
            ),
            ("01000000000000000000000000000000", "1E-6176"),
        ] {
            let bits = u128::from_le_bytes(hex(wire).unwrap());
            assert_eq!(decimal_text(bits), text);
            assert_eq!(decimal(text), Some(bits));
        }
        for (s, t) in [
            ("1e6144", "1.000000000000000000000000000000000E+6144"),
            ("0e-9999", "0E-6176"),
            ("-100E-10", "-1.00E-8"),
            ("NaN", "NaN"),
            ("-Inf", "-Infinity"),
        ] {
            assert_eq!(decimal_text(decimal(s).unwrap()), t);
        }
        for bad in [
            "1e6145",
            "1e-6177",
            ".",
            "x",
            "1.2.3",
            "12345678901234567890123456789012345",
        ] {
            assert!(decimal(bad).is_none());
        }
        assert_eq!(
            decimal_text(u128::from_le_bytes(hex("ffffffffffffffffffffffffffff116c").unwrap())),
            "0E+3"
        );
    }

    #[test]
    fn dates_keep_utc_offsets_and_the_entire_bson_range() {
        for ms in [i64::MIN, -62_167_219_200_000, -1, 0, 951782400000, i64::MAX] {
            assert_eq!(date(&date_text(ms)), Some(ms));
        }
        assert_eq!(date("1970-01-01T01:30:00.002+01:30"), Some(2));
        assert_eq!(date_text(-1), "1969-12-31T23:59:59.999Z");
        for bad in ["2023-02-29", "2024-04-31", "2023-11-00", "2020-01-01T00:00:00+24:00"] {
            assert!(date(bad).is_none());
        }
    }
}
