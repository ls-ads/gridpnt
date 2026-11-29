//! MySQL / MariaDB wire column types and text-protocol cell decoding. (DB-006)

use crate::backend::Value;

pub const BINARY_COLLATION: u16 = 63;

pub const FLAG_UNSIGNED: u16 = 0x0020;
pub const FLAG_ENUM: u16 = 0x0100;
pub const FLAG_SET: u16 = 0x0800;

pub const TYPE_DECIMAL: u8 = 0x00;
pub const TYPE_TINY: u8 = 0x01;
pub const TYPE_SHORT: u8 = 0x02;
pub const TYPE_LONG: u8 = 0x03;
pub const TYPE_FLOAT: u8 = 0x04;
pub const TYPE_DOUBLE: u8 = 0x05;
pub const TYPE_NULL: u8 = 0x06;
pub const TYPE_TIMESTAMP: u8 = 0x07;
pub const TYPE_LONGLONG: u8 = 0x08;
pub const TYPE_INT24: u8 = 0x09;
pub const TYPE_DATE: u8 = 0x0A;
pub const TYPE_TIME: u8 = 0x0B;
pub const TYPE_DATETIME: u8 = 0x0C;
pub const TYPE_YEAR: u8 = 0x0D;
pub const TYPE_NEWDATE: u8 = 0x0E;
pub const TYPE_VARCHAR: u8 = 0x0F;
pub const TYPE_BIT: u8 = 0x10;
pub const TYPE_TIMESTAMP2: u8 = 0x11;
pub const TYPE_DATETIME2: u8 = 0x12;
pub const TYPE_TIME2: u8 = 0x13;
pub const TYPE_VECTOR: u8 = 0xF2;
pub const TYPE_JSON: u8 = 0xF5;
pub const TYPE_NEWDECIMAL: u8 = 0xF6;
pub const TYPE_ENUM: u8 = 0xF7;
pub const TYPE_SET: u8 = 0xF8;
pub const TYPE_TINY_BLOB: u8 = 0xF9;
pub const TYPE_MEDIUM_BLOB: u8 = 0xFA;
pub const TYPE_LONG_BLOB: u8 = 0xFB;
pub const TYPE_BLOB: u8 = 0xFC;
pub const TYPE_VAR_STRING: u8 = 0xFD;
pub const TYPE_STRING: u8 = 0xFE;
pub const TYPE_GEOMETRY: u8 = 0xFF;

/// Column metadata decoded from a `ColumnDefinition41` wire packet.
#[derive(Debug, Clone)]
pub struct ColumnDef {
    pub name: String,
    pub charset: u16,
    pub col_type: u8,
    pub flags: u16,
}

impl ColumnDef {
    pub fn is_binary(&self) -> bool {
        self.charset == BINARY_COLLATION
    }

    pub fn is_unsigned(&self) -> bool {
        self.flags & FLAG_UNSIGNED != 0
    }

    pub fn type_name(&self) -> String {
        let unsigned = self.is_unsigned();
        let binary = self.is_binary();
        match self.col_type {
            TYPE_DECIMAL | TYPE_NEWDECIMAL => "decimal".into(),
            TYPE_TINY => int_name("tinyint", unsigned),
            TYPE_SHORT => int_name("smallint", unsigned),
            TYPE_INT24 => int_name("mediumint", unsigned),
            TYPE_LONG => int_name("int", unsigned),
            TYPE_LONGLONG => int_name("bigint", unsigned),
            TYPE_FLOAT => "float".into(),
            TYPE_DOUBLE => "double".into(),
            TYPE_NULL => "null".into(),
            TYPE_TIMESTAMP | TYPE_TIMESTAMP2 => "timestamp".into(),
            TYPE_DATE | TYPE_NEWDATE => "date".into(),
            TYPE_TIME | TYPE_TIME2 => "time".into(),
            TYPE_DATETIME | TYPE_DATETIME2 => "datetime".into(),
            TYPE_YEAR => "year".into(),
            TYPE_BIT => "bit".into(),
            TYPE_JSON => "json".into(),
            TYPE_VECTOR => "vector".into(),
            TYPE_ENUM => "enum".into(),
            TYPE_SET => "set".into(),
            TYPE_TINY_BLOB => (if binary { "tinyblob" } else { "tinytext" }).into(),
            TYPE_MEDIUM_BLOB => (if binary { "mediumblob" } else { "mediumtext" }).into(),
            TYPE_LONG_BLOB => (if binary { "longblob" } else { "longtext" }).into(),
            TYPE_BLOB => (if binary { "blob" } else { "text" }).into(),
            TYPE_VARCHAR | TYPE_VAR_STRING => (if binary { "varbinary" } else { "varchar" }).into(),
            TYPE_STRING => {
                if self.flags & FLAG_ENUM != 0 {
                    "enum".into()
                } else if self.flags & FLAG_SET != 0 {
                    "set".into()
                } else if binary {
                    "binary".into()
                } else {
                    "char".into()
                }
            }
            TYPE_GEOMETRY => "geometry".into(),
            other => format!("type(0x{other:02x})"),
        }
    }
}

fn int_name(base: &str, unsigned: bool) -> String {
    if unsigned {
        format!("{base} unsigned")
    } else {
        base.into()
    }
}

/// Decode one cell from a MySQL text resultset row into a `Value`.
pub fn decode_text_cell(col: &ColumnDef, raw: Option<&[u8]>) -> Value {
    let Some(bytes) = raw else {
        return Value::Null;
    };

    match col.col_type {
        TYPE_NULL => Value::Null,
        TYPE_TINY | TYPE_SHORT | TYPE_INT24 | TYPE_LONG | TYPE_LONGLONG | TYPE_YEAR => {
            let text = String::from_utf8_lossy(bytes);
            if let Ok(n) = text.parse::<i64>() {
                Value::Integer(n)
            } else {
                // Preserves exact lossless digits for `BIGINT UNSIGNED` > i64::MAX.
                Value::Decimal(text.into_owned())
            }
        }
        TYPE_FLOAT | TYPE_DOUBLE => {
            let text = String::from_utf8_lossy(bytes);
            match text.parse::<f64>() {
                Ok(x) => Value::Real(x),
                Err(_) => Value::Text(text.into_owned()),
            }
        }
        TYPE_DECIMAL | TYPE_NEWDECIMAL => Value::Decimal(String::from_utf8_lossy(bytes).into_owned()),
        TYPE_BIT => {
            // In MySQL's text protocol, BIT(M) values arrive as raw big-endian bytes.
            if bytes.len() <= 8 {
                let mut acc = 0u64;
                for &b in bytes {
                    acc = (acc << 8) | u64::from(b);
                }
                if acc <= i64::MAX as u64 {
                    Value::Integer(acc as i64)
                } else {
                    Value::Decimal(acc.to_string())
                }
            } else {
                Value::Blob(bytes.len())
            }
        }
        // JSON is always UTF-8 text even when the server tags it with binary collation (63).
        TYPE_JSON => Value::Text(String::from_utf8_lossy(bytes).into_owned()),
        TYPE_GEOMETRY | TYPE_VECTOR => Value::Blob(bytes.len()),
        TYPE_TINY_BLOB | TYPE_MEDIUM_BLOB | TYPE_LONG_BLOB | TYPE_BLOB | TYPE_VARCHAR | TYPE_VAR_STRING
        | TYPE_STRING
            if col.is_binary() && (col.flags & (FLAG_ENUM | FLAG_SET) == 0) =>
        {
            Value::Blob(bytes.len())
        }
        _ => Value::Text(String::from_utf8_lossy(bytes).into_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(col_type: u8, charset: u16, flags: u16) -> ColumnDef {
        ColumnDef {
            name: "c".into(),
            charset,
            col_type,
            flags,
        }
    }

    #[test]
    fn decodes_scalars_unsigned_bigints_bits_json_and_blobs() {
        assert_eq!(decode_text_cell(&col(TYPE_LONG, 63, 0), None), Value::Null);
        assert_eq!(
            decode_text_cell(&col(TYPE_LONG, 63, 0), Some(b"-42")),
            Value::Integer(-42)
        );
        // BIGINT UNSIGNED > i64::MAX stays lossless as Decimal.
        assert_eq!(
            decode_text_cell(&col(TYPE_LONGLONG, 63, FLAG_UNSIGNED), Some(b"18446744073709551615")),
            Value::Decimal("18446744073709551615".into())
        );
        assert_eq!(
            decode_text_cell(&col(TYPE_NEWDECIMAL, 63, 0), Some(b"1234567890.12345")),
            Value::Decimal("1234567890.12345".into())
        );
        assert_eq!(
            decode_text_cell(&col(TYPE_DOUBLE, 63, 0), Some(b"3.5")),
            Value::Real(3.5)
        );
        assert_eq!(
            decode_text_cell(&col(TYPE_BIT, 63, 0), Some(&[0x01])),
            Value::Integer(1)
        );
        assert_eq!(
            decode_text_cell(&col(TYPE_BIT, 63, 0), Some(&[0x01, 0x05])),
            Value::Integer(261)
        );
        // JSON decodes as Text even with charset == 63.
        assert_eq!(
            decode_text_cell(&col(TYPE_JSON, BINARY_COLLATION, 0), Some(br#"{"ok":true}"#)),
            Value::Text(r#"{"ok":true}"#.into())
        );
        // True BLOB / VARBINARY / GEOMETRY decode as Blob(len).
        assert_eq!(
            decode_text_cell(&col(TYPE_BLOB, BINARY_COLLATION, 0), Some(&[0xde, 0xad, 0xbe, 0xef])),
            Value::Blob(4)
        );
        assert_eq!(
            decode_text_cell(&col(TYPE_GEOMETRY, BINARY_COLLATION, 0), Some(&[0u8; 25])),
            Value::Blob(25)
        );
        // TEXT (TYPE_BLOB with utf8mb4 charset 45) decodes as Text.
        assert_eq!(
            decode_text_cell(&col(TYPE_BLOB, 45, 0), Some("hello 🚀".as_bytes())),
            Value::Text("hello 🚀".into())
        );
    }

    #[test]
    fn reports_accurate_type_names() {
        assert_eq!(col(TYPE_LONGLONG, 63, FLAG_UNSIGNED).type_name(), "bigint unsigned");
        assert_eq!(col(TYPE_STRING, 45, FLAG_ENUM).type_name(), "enum");
        assert_eq!(col(TYPE_STRING, 45, FLAG_SET).type_name(), "set");
        assert_eq!(col(TYPE_BLOB, BINARY_COLLATION, 0).type_name(), "blob");
        assert_eq!(col(TYPE_BLOB, 45, 0).type_name(), "text");
        assert_eq!(col(TYPE_VAR_STRING, BINARY_COLLATION, 0).type_name(), "varbinary");
        assert_eq!(col(TYPE_VAR_STRING, 45, 0).type_name(), "varchar");
        assert_eq!(col(TYPE_JSON, BINARY_COLLATION, 0).type_name(), "json");
        assert_eq!(col(TYPE_GEOMETRY, BINARY_COLLATION, 0).type_name(), "geometry");
    }
}
