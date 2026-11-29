//! PostgreSQL type OID names and text-format cell decoding. (DB-004)

use crate::backend::Value;

// Standard built-in PostgreSQL type OIDs (from `pg_type.dat`).
pub const OID_BOOL: u32 = 16;
pub const OID_BYTEA: u32 = 17;
pub const OID_INT8: u32 = 20;
pub const OID_INT2: u32 = 21;
pub const OID_INT4: u32 = 23;
pub const OID_TEXT: u32 = 25;
pub const OID_OID: u32 = 26;
pub const OID_JSON: u32 = 114;
pub const OID_XML: u32 = 142;
pub const OID_FLOAT4: u32 = 700;
pub const OID_FLOAT8: u32 = 701;
pub const OID_MONEY: u32 = 790;
pub const OID_BPCHAR: u32 = 1042;
pub const OID_VARCHAR: u32 = 1043;
pub const OID_DATE: u32 = 1082;
pub const OID_TIME: u32 = 1083;
pub const OID_TIMESTAMP: u32 = 1114;
pub const OID_TIMESTAMPTZ: u32 = 1184;
pub const OID_INTERVAL: u32 = 1186;
pub const OID_TIMETZ: u32 = 1266;
pub const OID_NUMERIC: u32 = 1700;
pub const OID_UUID: u32 = 2950;
pub const OID_JSONB: u32 = 3802;

/// Human-readable type name for a PostgreSQL type OID, used for shape-only
/// `run_query` responses in `gridpnt mcp`.
pub fn type_name(oid: u32) -> &'static str {
    match oid {
        OID_BOOL => "boolean",
        OID_BYTEA => "bytea",
        OID_INT8 => "bigint",
        OID_INT2 => "smallint",
        OID_INT4 => "integer",
        OID_TEXT => "text",
        OID_OID => "oid",
        OID_JSON => "json",
        OID_XML => "xml",
        OID_FLOAT4 => "real",
        OID_FLOAT8 => "double precision",
        OID_MONEY => "money",
        OID_BPCHAR => "character",
        OID_VARCHAR => "character varying",
        OID_DATE => "date",
        OID_TIME => "time",
        OID_TIMESTAMP => "timestamp",
        OID_TIMESTAMPTZ => "timestamptz",
        OID_INTERVAL => "interval",
        OID_TIMETZ => "timetz",
        OID_NUMERIC => "numeric",
        OID_UUID => "uuid",
        OID_JSONB => "jsonb",
        1000 => "boolean[]",
        1005 => "smallint[]",
        1007 => "integer[]",
        1009 => "text[]",
        1015 => "character varying[]",
        1016 => "bigint[]",
        1021 => "real[]",
        1022 => "double precision[]",
        1231 => "numeric[]",
        2951 => "uuid[]",
        3807 => "jsonb[]",
        _ => "",
    }
}

/// Decode one PostgreSQL text-format column value into a gridpnt `Value`.
pub fn decode_text(oid: u32, raw: Option<&[u8]>) -> Value {
    let Some(bytes) = raw else {
        return Value::Null;
    };
    let text = String::from_utf8_lossy(bytes);
    match oid {
        OID_INT2 | OID_INT4 | OID_INT8 | OID_OID => text
            .parse::<i64>()
            .map(Value::Integer)
            .unwrap_or_else(|_| Value::Text(text.into_owned())),
        OID_FLOAT4 | OID_FLOAT8 => parse_pg_float(&text)
            .map(Value::Real)
            .unwrap_or_else(|_| Value::Text(text.into_owned())),
        OID_NUMERIC => match text.as_ref() {
            "NaN" => Value::Real(f64::NAN),
            "Infinity" => Value::Real(f64::INFINITY),
            "-Infinity" => Value::Real(f64::NEG_INFINITY),
            _ => Value::Decimal(text.into_owned()),
        },
        OID_BYTEA => Value::Blob(bytea_len(&text)),
        _ => Value::Text(text.into_owned()),
    }
}

fn parse_pg_float(s: &str) -> Result<f64, std::num::ParseFloatError> {
    match s {
        "NaN" => Ok(f64::NAN),
        "Infinity" => Ok(f64::INFINITY),
        "-Infinity" => Ok(f64::NEG_INFINITY),
        other => other.parse::<f64>(),
    }
}

/// Count decoded raw bytes in a PostgreSQL `bytea` text representation
/// (`\xDEADBEEF` hex format, or legacy escape format).
fn bytea_len(text: &str) -> usize {
    if let Some(hex) = text.strip_prefix("\\x").or_else(|| text.strip_prefix("\\X")) {
        return hex.len() / 2;
    }
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut count = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if bytes.get(i + 1) == Some(&b'\\') {
                i += 2;
            } else if i + 3 < bytes.len() && bytes[i + 1..i + 4].iter().all(|b| matches!(b, b'0'..=b'7')) {
                i += 4;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
        count += 1;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_core_postgres_types() {
        assert_eq!(decode_text(OID_INT4, None), Value::Null);
        assert_eq!(decode_text(OID_INT8, Some(b"42")), Value::Integer(42));
        assert_eq!(decode_text(OID_FLOAT8, Some(b"3.5")), Value::Real(3.5));
        assert_eq!(decode_text(OID_FLOAT8, Some(b"Infinity")), Value::Real(f64::INFINITY));
        assert_eq!(
            decode_text(OID_FLOAT8, Some(b"-Infinity")),
            Value::Real(f64::NEG_INFINITY)
        );
        assert_eq!(
            decode_text(OID_NUMERIC, Some(b"12345.6789")),
            Value::Decimal("12345.6789".into())
        );
        assert_eq!(decode_text(OID_BYTEA, Some(b"\\xdeadbeef")), Value::Blob(4));
        assert_eq!(decode_text(OID_BYTEA, Some(b"\\000\\377\\\\a")), Value::Blob(4));
        assert_eq!(
            decode_text(OID_JSONB, Some(b"{\"a\":1}")),
            Value::Text("{\"a\":1}".into())
        );
    }
}
