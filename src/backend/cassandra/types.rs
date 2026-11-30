//! CQL column types as the protocol describes them, and their values.
//!
//! Numbers keep their exact value: `varint` beyond 64 bits and `decimal` are
//! shown as decimal text. Collections, tuples and user types are shown the
//! way cqlsh shows them (`['a', 'b']`, `{'k': 1}`, `(1, 'x')`). A value that
//! does not decode is shown as hex rather than guessed at.

use std::net::{Ipv4Addr, Ipv6Addr};

use super::frame::Reader;
use crate::backend::{Result, Value};

#[derive(Debug, Clone, PartialEq)]
pub(super) enum CqlType {
    Custom(String),
    Ascii,
    Bigint,
    Blob,
    Boolean,
    Counter,
    Decimal,
    Double,
    Float,
    Int,
    Timestamp,
    Uuid,
    Varchar,
    Varint,
    Timeuuid,
    Inet,
    Date,
    Time,
    Smallint,
    Tinyint,
    Duration,
    List(Box<CqlType>),
    Map(Box<CqlType>, Box<CqlType>),
    Set(Box<CqlType>),
    Udt {
        name: String,
        fields: Vec<(String, CqlType)>,
    },
    Tuple(Vec<CqlType>),
}

impl CqlType {
    /// Read an `[option]` type description.
    pub fn read(r: &mut Reader) -> Result<CqlType> {
        Ok(match r.short()? {
            0x0000 => {
                let class = r.string()?;
                if class == "org.apache.cassandra.db.marshal.DurationType" {
                    CqlType::Duration
                } else {
                    CqlType::Custom(class)
                }
            }
            0x0001 => CqlType::Ascii,
            0x0002 => CqlType::Bigint,
            0x0003 => CqlType::Blob,
            0x0004 => CqlType::Boolean,
            0x0005 => CqlType::Counter,
            0x0006 => CqlType::Decimal,
            0x0007 => CqlType::Double,
            0x0008 => CqlType::Float,
            0x0009 => CqlType::Int,
            0x000B => CqlType::Timestamp,
            0x000C => CqlType::Uuid,
            0x000D => CqlType::Varchar,
            0x000E => CqlType::Varint,
            0x000F => CqlType::Timeuuid,
            0x0010 => CqlType::Inet,
            0x0011 => CqlType::Date,
            0x0012 => CqlType::Time,
            0x0013 => CqlType::Smallint,
            0x0014 => CqlType::Tinyint,
            0x0015 => CqlType::Duration,
            0x0020 => CqlType::List(Box::new(CqlType::read(r)?)),
            0x0021 => CqlType::Map(Box::new(CqlType::read(r)?), Box::new(CqlType::read(r)?)),
            0x0022 => CqlType::Set(Box::new(CqlType::read(r)?)),
            0x0030 => {
                let _keyspace = r.string()?;
                let name = r.string()?;
                let count = r.short()?;
                let mut fields = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    let field = r.string()?;
                    fields.push((field, CqlType::read(r)?));
                }
                CqlType::Udt { name, fields }
            }
            0x0031 => {
                let count = r.short()?;
                CqlType::Tuple((0..count).map(|_| CqlType::read(r)).collect::<Result<_>>()?)
            }
            other => return Err(format!("the server sent unknown CQL type 0x{other:04x}")),
        })
    }

    /// The type as CQL writes it, such as `list<text>`.
    pub fn name(&self) -> String {
        let simple = match self {
            CqlType::Ascii => "ascii",
            CqlType::Bigint => "bigint",
            CqlType::Blob => "blob",
            CqlType::Boolean => "boolean",
            CqlType::Counter => "counter",
            CqlType::Decimal => "decimal",
            CqlType::Double => "double",
            CqlType::Float => "float",
            CqlType::Int => "int",
            CqlType::Timestamp => "timestamp",
            CqlType::Uuid => "uuid",
            CqlType::Varchar => "text",
            CqlType::Varint => "varint",
            CqlType::Timeuuid => "timeuuid",
            CqlType::Inet => "inet",
            CqlType::Date => "date",
            CqlType::Time => "time",
            CqlType::Smallint => "smallint",
            CqlType::Tinyint => "tinyint",
            CqlType::Duration => "duration",
            CqlType::List(t) => return format!("list<{}>", t.name()),
            CqlType::Set(t) => return format!("set<{}>", t.name()),
            CqlType::Map(k, v) => return format!("map<{}, {}>", k.name(), v.name()),
            CqlType::Tuple(ts) => {
                return format!("tuple<{}>", ts.iter().map(CqlType::name).collect::<Vec<_>>().join(", "));
            }
            CqlType::Udt { name, .. } => return name.clone(),
            CqlType::Custom(class) => {
                return match vector(class) {
                    Some((element, n)) => format!("vector<{}, {n}>", element.name()),
                    None => class.rsplit('.').next().unwrap_or(class).to_string(),
                };
            }
        };
        simple.to_string()
    }
}

/// One cell as a gridpnt value.
pub(super) fn value(bytes: Option<&[u8]>, ty: &CqlType) -> Value {
    let Some(b) = bytes else { return Value::Null };
    match ty {
        CqlType::Int | CqlType::Smallint | CqlType::Tinyint | CqlType::Bigint | CqlType::Counter => match signed(b) {
            Some(n) => Value::Integer(n),
            None => Value::Text(hex(b)),
        },
        CqlType::Varint => {
            let text = varint(b);
            text.parse().map_or(Value::Decimal(text), Value::Integer)
        }
        CqlType::Decimal => decimal(b).map_or_else(|| Value::Text(hex(b)), Value::Decimal),
        CqlType::Float => b
            .try_into()
            .map_or(Value::Text(hex(b)), |a| Value::Real(f32::from_be_bytes(a) as f64)),
        CqlType::Double => b
            .try_into()
            .map_or(Value::Text(hex(b)), |a| Value::Real(f64::from_be_bytes(a))),
        CqlType::Ascii | CqlType::Varchar => Value::Text(String::from_utf8_lossy(b).into_owned()),
        CqlType::Blob => Value::Blob(b.len()),
        CqlType::Custom(class) if vector(class).is_none() => Value::Blob(b.len()),
        _ => Value::Text(render(b, ty, false)),
    }
}

/// A value as text. `nested` values are inside a collection, where text is
/// quoted as cqlsh does.
fn render(b: &[u8], ty: &CqlType, nested: bool) -> String {
    let text = |b: &[u8]| {
        let s = String::from_utf8_lossy(b);
        if nested {
            format!("'{}'", s.replace('\'', "''"))
        } else {
            s.into_owned()
        }
    };
    let rendered = match ty {
        CqlType::Ascii | CqlType::Varchar => Some(text(b)),
        CqlType::Int | CqlType::Smallint | CqlType::Tinyint | CqlType::Bigint | CqlType::Counter => {
            signed(b).map(|n| n.to_string())
        }
        CqlType::Varint => Some(varint(b)),
        CqlType::Decimal => decimal(b),
        CqlType::Float => b.try_into().ok().map(|a| f32::from_be_bytes(a).to_string()),
        CqlType::Double => b.try_into().ok().map(|a| f64::from_be_bytes(a).to_string()),
        CqlType::Boolean => b.first().map(|&v| (v != 0).to_string()),
        CqlType::Blob => Some(format!("0x{}", hex_digits(b))),
        CqlType::Timestamp => b.try_into().ok().map(|a| timestamp(i64::from_be_bytes(a))),
        CqlType::Date => b.try_into().ok().map(|a| date(u32::from_be_bytes(a))),
        CqlType::Time => b.try_into().ok().map(|a| time(i64::from_be_bytes(a))),
        CqlType::Uuid | CqlType::Timeuuid => uuid(b),
        CqlType::Inet => inet(b),
        CqlType::Duration => duration(b),
        CqlType::List(t) => elements(b, t).map(|e| format!("[{}]", e.join(", "))),
        CqlType::Set(t) => elements(b, t).map(|e| format!("{{{}}}", e.join(", "))),
        CqlType::Map(k, v) => map(b, k, v),
        CqlType::Tuple(ts) => fields(b, ts.iter()).map(|f| format!("({})", f.join(", "))),
        CqlType::Udt { fields: names, .. } => fields(b, names.iter().map(|(_, t)| t)).map(|values| {
            let pairs: Vec<String> = names
                .iter()
                .zip(values)
                .map(|((n, _), v)| format!("{n}: {v}"))
                .collect();
            format!("{{{}}}", pairs.join(", "))
        }),
        CqlType::Custom(class) => vector(class).and_then(|(element, n)| vector_values(b, &element, n)),
    };
    rendered.unwrap_or_else(|| hex(b))
}

fn elements(b: &[u8], ty: &CqlType) -> Option<Vec<String>> {
    let mut r = Reader::new(b);
    let n = r.int().ok()?;
    let mut out = Vec::new();
    for _ in 0..n.max(0) {
        out.push(nested(r.bytes().ok()?, ty));
    }
    r.is_empty().then_some(out)
}

fn map(b: &[u8], key: &CqlType, val: &CqlType) -> Option<String> {
    let mut r = Reader::new(b);
    let n = r.int().ok()?;
    let mut pairs = Vec::new();
    for _ in 0..n.max(0) {
        let k = nested(r.bytes().ok()?, key);
        let v = nested(r.bytes().ok()?, val);
        pairs.push(format!("{k}: {v}"));
    }
    r.is_empty().then(|| format!("{{{}}}", pairs.join(", ")))
}

/// Tuple and user-type values: one `[bytes]` per field, though a user type
/// written before a field was added has fewer.
fn fields<'t>(b: &[u8], types: impl Iterator<Item = &'t CqlType>) -> Option<Vec<String>> {
    let mut r = Reader::new(b);
    let mut out = Vec::new();
    for ty in types {
        if r.is_empty() {
            out.push("null".into());
            continue;
        }
        out.push(nested(r.bytes().ok()?, ty));
    }
    r.is_empty().then_some(out)
}

fn nested(bytes: Option<&[u8]>, ty: &CqlType) -> String {
    match bytes {
        None => "null".into(),
        Some(b) => render(b, ty, true),
    }
}

/// `VectorType(org.apache.cassandra.db.marshal.FloatType, 3)` as (float, 3),
/// for the element types with a fixed size.
fn vector(class: &str) -> Option<(CqlType, usize)> {
    let inner = class
        .strip_prefix("org.apache.cassandra.db.marshal.VectorType(")?
        .strip_suffix(')')?;
    let (element, n) = inner.rsplit_once(',')?;
    let element = match element.trim().rsplit('.').next()? {
        "FloatType" => CqlType::Float,
        "DoubleType" => CqlType::Double,
        "Int32Type" => CqlType::Int,
        "LongType" => CqlType::Bigint,
        _ => return None,
    };
    Some((element, n.trim().parse().ok()?))
}

fn vector_values(b: &[u8], element: &CqlType, n: usize) -> Option<String> {
    let size = match element {
        CqlType::Float | CqlType::Int => 4,
        _ => 8,
    };
    if n == 0 || b.len() != size * n {
        return None;
    }
    let values: Vec<String> = b.chunks(size).map(|chunk| render(chunk, element, true)).collect();
    Some(format!("[{}]", values.join(", ")))
}

/// A big-endian two's complement integer of 1, 2, 4 or 8 bytes.
fn signed(b: &[u8]) -> Option<i64> {
    Some(match b.len() {
        1 => b[0] as i8 as i64,
        2 => i16::from_be_bytes(b.try_into().ok()?) as i64,
        4 => i32::from_be_bytes(b.try_into().ok()?) as i64,
        8 => i64::from_be_bytes(b.try_into().ok()?),
        _ => return None,
    })
}

/// A `varint` (big-endian two's complement of any length) in decimal.
fn varint(b: &[u8]) -> String {
    if b.is_empty() {
        return "0".into();
    }
    let negative = b[0] & 0x80 != 0;
    if b.len() <= 16 {
        let mut n: i128 = if negative { -1 } else { 0 };
        for &byte in b {
            n = (n << 8) | byte as i128;
        }
        return n.to_string();
    }
    // Longer than 128 bits: take the magnitude and divide by 10^9 repeatedly.
    let mut magnitude: Vec<u8> = b.to_vec();
    if negative {
        for byte in magnitude.iter_mut() {
            *byte = !*byte;
        }
        for byte in magnitude.iter_mut().rev() {
            let (sum, carry) = byte.overflowing_add(1);
            *byte = sum;
            if !carry {
                break;
            }
        }
    }
    let mut chunks = Vec::new();
    while magnitude.iter().any(|&d| d != 0) {
        let mut remainder: u64 = 0;
        for digit in magnitude.iter_mut() {
            let current = (remainder << 8) | *digit as u64;
            *digit = (current / 1_000_000_000) as u8;
            remainder = current % 1_000_000_000;
        }
        chunks.push(remainder);
    }
    let mut text = chunks.pop().map(|c| c.to_string()).unwrap_or_else(|| "0".into());
    for chunk in chunks.iter().rev() {
        text.push_str(&format!("{chunk:09}"));
    }
    if negative { format!("-{text}") } else { text }
}

/// A `decimal`: an int scale, then the unscaled `varint`.
fn decimal(b: &[u8]) -> Option<String> {
    let scale = i32::from_be_bytes(b.get(..4)?.try_into().ok()?);
    let unscaled = varint(&b[4..]);
    let (sign, digits) = match unscaled.strip_prefix('-') {
        Some(digits) => ("-", digits.to_string()),
        None => ("", unscaled),
    };
    let text = if scale <= 0 {
        if digits == "0" {
            digits
        } else {
            format!("{digits}{}", "0".repeat(scale.unsigned_abs().min(1000) as usize))
        }
    } else {
        let scale = scale as usize;
        let padded = format!("{digits:0>width$}", width = scale + 1);
        let (whole, fraction) = padded.split_at(padded.len() - scale);
        format!("{whole}.{fraction}")
    };
    Some(format!("{sign}{text}"))
}

/// Days since 1970-01-01 as (year, month, day) in the proleptic Gregorian
/// calendar (Howard Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn ymd(days: i64) -> String {
    let (y, m, d) = civil(days);
    // ISO 8601 keeps four digits and signs years before 1 AD.
    if y < 0 {
        format!("-{:04}-{m:02}-{d:02}", -y)
    } else {
        format!("{y:04}-{m:02}-{d:02}")
    }
}

/// Milliseconds since the epoch, in UTC.
fn timestamp(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let (days, of_day) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    format!(
        "{}T{:02}:{:02}:{:02}.{millis:03}Z",
        ymd(days),
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60
    )
}

/// Days counted from 2^31 at the epoch.
fn date(raw: u32) -> String {
    ymd(raw as i64 - (1 << 31))
}

/// Nanoseconds since midnight.
fn time(nanos: i64) -> String {
    let secs = nanos.div_euclid(1_000_000_000);
    format!(
        "{:02}:{:02}:{:02}.{:09}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60,
        nanos.rem_euclid(1_000_000_000)
    )
}

fn uuid(b: &[u8]) -> Option<String> {
    if b.len() != 16 {
        return None;
    }
    let h = hex_digits(b);
    Some(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

fn inet(b: &[u8]) -> Option<String> {
    match b.len() {
        4 => Some(Ipv4Addr::from(<[u8; 4]>::try_from(b).ok()?).to_string()),
        16 => Some(Ipv6Addr::from(<[u8; 16]>::try_from(b).ok()?).to_string()),
        _ => None,
    }
}

/// A `duration`: months, days and nanoseconds as zigzag variable-length ints.
fn duration(b: &[u8]) -> Option<String> {
    let mut at = 0;
    let mut next = || -> Option<i64> {
        // The leading one bits count the bytes that follow; after them and a
        // zero bit, the rest of the first byte starts the value.
        let first = *b.get(at)?;
        let extra = first.leading_ones() as usize;
        let mut value = if extra >= 7 {
            0
        } else {
            u64::from(first) & (0x7f >> extra)
        };
        for i in 1..=extra {
            value = (value << 8) | u64::from(*b.get(at + i)?);
        }
        at += 1 + extra;
        Some((value >> 1) as i64 ^ -((value & 1) as i64))
    };
    let (months, days, nanos) = (next()?, next()?, next()?);
    if at != b.len() {
        return None;
    }
    let negative = months < 0 || days < 0 || nanos < 0;
    let (months, days, nanos) = (months.unsigned_abs(), days.unsigned_abs(), nanos.unsigned_abs());
    let mut text = String::from(if negative { "-" } else { "" });
    for (amount, unit) in [
        (months / 12, "y"),
        (months % 12, "mo"),
        (days, "d"),
        (nanos / 3_600_000_000_000, "h"),
        (nanos / 60_000_000_000 % 60, "m"),
        (nanos / 1_000_000_000 % 60, "s"),
        (nanos / 1_000_000 % 1000, "ms"),
        (nanos / 1000 % 1000, "us"),
        (nanos % 1000, "ns"),
    ] {
        if amount > 0 {
            text.push_str(&format!("{amount}{unit}"));
        }
    }
    if text.is_empty() || text == "-" {
        text = "0s".into();
    }
    Some(text)
}

fn hex_digits(b: &[u8]) -> String {
    b.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hex(b: &[u8]) -> String {
    format!("0x{}", hex_digits(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[&[u8]]) -> Vec<u8> {
        let mut out = (items.len() as i32).to_be_bytes().to_vec();
        for item in items {
            out.extend_from_slice(&(item.len() as i32).to_be_bytes());
            out.extend_from_slice(item);
        }
        out
    }

    #[test]
    fn numbers_keep_their_exact_values() {
        assert_eq!(
            value(Some(&[0xff, 0xff, 0xff, 0xfe]), &CqlType::Int),
            Value::Integer(-2)
        );
        assert_eq!(value(Some(&[0x80]), &CqlType::Tinyint), Value::Integer(-128));
        assert_eq!(value(None, &CqlType::Int), Value::Null);
        // 2^64 needs more than an i64.
        assert_eq!(
            value(Some(&[0x01, 0, 0, 0, 0, 0, 0, 0, 0]), &CqlType::Varint),
            Value::Decimal("18446744073709551616".into())
        );
        assert_eq!(value(Some(&[0xff]), &CqlType::Varint), Value::Integer(-1));
        let big: Vec<u8> = std::iter::once(0x01).chain([0u8; 20]).collect();
        assert_eq!(varint(&big), "1461501637330902918203684832716283019655932542976");
        let mut negative_big = vec![0xff; 21];
        negative_big[0] = 0xfe;
        assert_eq!(
            varint(&negative_big),
            "-1461501637330902918203684832716283019655932542977"
        );
        // 123.45 = 12345 with scale 2; -0.05 = -5 with scale 2; 5E+3 = 5 with scale -3.
        assert_eq!(decimal(&[0, 0, 0, 2, 0x30, 0x39]).unwrap(), "123.45");
        assert_eq!(decimal(&[0, 0, 0, 2, 0xfb]).unwrap(), "-0.05");
        assert_eq!(decimal(&[0xff, 0xff, 0xff, 0xfd, 5]).unwrap(), "5000");
        assert_eq!(value(Some(&9.5f64.to_be_bytes()), &CqlType::Double), Value::Real(9.5));
    }

    #[test]
    fn times_dates_and_identifiers_read_as_cqlsh_shows_them() {
        assert_eq!(timestamp(1_704_164_645_678), "2024-01-02T03:04:05.678Z");
        assert_eq!(timestamp(-1), "1969-12-31T23:59:59.999Z");
        assert_eq!(date(1 << 31), "1970-01-01");
        assert_eq!(date((1u32 << 31) - 719_528), "0000-01-01");
        assert_eq!(date((1u32 << 31) - 719_529), "-0001-12-31");
        assert_eq!(time(3_723_000_000_123), "01:02:03.000000123");
        let id = [
            0x12, 0x3e, 0x45, 0x67, 0xe8, 0x9b, 0x12, 0xd3, 0xa4, 0x56, 0x42, 0x66, 0x14, 0x17, 0x40, 0x00,
        ];
        assert_eq!(uuid(&id).unwrap(), "123e4567-e89b-12d3-a456-426614174000");
        assert_eq!(inet(&[10, 0, 0, 1]).unwrap(), "10.0.0.1");
        assert_eq!(inet(&[0; 3]), None);
        // 1 month, 2 days, 3 hours: zigzag 2, 4 and 21600000000000 nanos (doubled).
        let mut d = vec![0x02, 0x04];
        let nanos: u64 = 3 * 3_600_000_000_000 * 2;
        d.push(0xfe);
        d.extend_from_slice(&nanos.to_be_bytes()[1..]);
        assert_eq!(duration(&d).unwrap(), "1mo2d3h");
    }

    #[test]
    fn collections_quote_text_inside_and_malformed_values_fall_back_to_hex() {
        let names = list(&[b"ada", b"it's"]);
        assert_eq!(
            value(Some(&names), &CqlType::List(Box::new(CqlType::Varchar))),
            Value::Text("['ada', 'it''s']".into())
        );
        let mut m = 1i32.to_be_bytes().to_vec();
        m.extend_from_slice(&[0, 0, 0, 1, b'k', 0, 0, 0, 4, 0, 0, 0, 7]);
        assert_eq!(
            value(
                Some(&m),
                &CqlType::Map(Box::new(CqlType::Varchar), Box::new(CqlType::Int))
            ),
            Value::Text("{'k': 7}".into())
        );
        let udt = CqlType::Udt {
            name: "address".into(),
            fields: vec![("city".into(), CqlType::Varchar), ("zip".into(), CqlType::Int)],
        };
        assert_eq!(
            value(Some(&[0, 0, 0, 2, b'N', b'Y']), &udt),
            Value::Text("{city: 'NY', zip: null}".into())
        );
        assert_eq!(
            value(Some(&[0, 0, 0, 9]), &CqlType::Set(Box::new(CqlType::Int))),
            Value::Text("0x00000009".into())
        );
        let vector = CqlType::Custom(
            "org.apache.cassandra.db.marshal.VectorType(org.apache.cassandra.db.marshal.FloatType, 2)".into(),
        );
        let mut v = 1.5f32.to_be_bytes().to_vec();
        v.extend_from_slice(&2.0f32.to_be_bytes());
        assert_eq!(value(Some(&v), &vector), Value::Text("[1.5, 2]".into()));
        assert_eq!(vector.name(), "vector<float, 2>");
        assert_eq!(
            value(Some(&[1, 2]), &CqlType::Custom("x.y.Unknown".into())),
            Value::Blob(2)
        );
    }
}
