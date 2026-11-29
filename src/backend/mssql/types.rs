//! MS-TDS 7.4 `COLMETADATA` type descriptors and row value decoding. (DB-003, D-026)

use crate::backend::Value;

// Fixed-length TDS type IDs
pub const TYPE_NULL: u8 = 0x1F;
pub const TYPE_INT1: u8 = 0x30;
pub const TYPE_BIT: u8 = 0x32;
pub const TYPE_INT2: u8 = 0x34;
pub const TYPE_INT4: u8 = 0x38;
pub const TYPE_DATETIM4: u8 = 0x3A;
pub const TYPE_FLT4: u8 = 0x3B;
pub const TYPE_MONEY: u8 = 0x3C;
pub const TYPE_DATETIME: u8 = 0x3D;
pub const TYPE_FLT8: u8 = 0x3E;
pub const TYPE_MONEY4: u8 = 0x7A;
pub const TYPE_INT8: u8 = 0x7F;

// Variable-length (1-byte length prefix) TDS type IDs
pub const TYPE_GUID: u8 = 0x24;
pub const TYPE_INTN: u8 = 0x26;
pub const TYPE_DECIMAL: u8 = 0x37;
pub const TYPE_NUMERIC: u8 = 0x3F;
pub const TYPE_BITN: u8 = 0x68;
pub const TYPE_DECIMALN: u8 = 0x6A;
pub const TYPE_NUMERICN: u8 = 0x6C;
pub const TYPE_FLTN: u8 = 0x6D;
pub const TYPE_MONEYN: u8 = 0x6E;
pub const TYPE_DATETIMN: u8 = 0x6F;
pub const TYPE_DATEN: u8 = 0x28;
pub const TYPE_TIMEN: u8 = 0x29;
pub const TYPE_DATETIME2N: u8 = 0x2A;
pub const TYPE_DATETIMEOFFSETN: u8 = 0x2B;
pub const TYPE_VARBINARY_LEGACY: u8 = 0x25;
pub const TYPE_VARCHAR_LEGACY: u8 = 0x27;
pub const TYPE_BINARY_LEGACY: u8 = 0x2D;
pub const TYPE_CHAR_LEGACY: u8 = 0x2F;

// 2-byte length-prefixed / PLP TDS type IDs
pub const TYPE_BIGVARBIN: u8 = 0xA5;
pub const TYPE_BIGVARCHR: u8 = 0xA7;
pub const TYPE_BIGBINARY: u8 = 0xAD;
pub const TYPE_BIGCHAR: u8 = 0xAF;
pub const TYPE_NVARCHAR: u8 = 0xE7;
pub const TYPE_NCHAR: u8 = 0xEF;
pub const TYPE_XML: u8 = 0xF1;
pub const TYPE_UDT: u8 = 0xF0;

// Legacy LOB and sql_variant types
pub const TYPE_IMAGE: u8 = 0x22;
pub const TYPE_TEXT: u8 = 0x23;
pub const TYPE_SSVARIANT: u8 = 0x62;
pub const TYPE_NTEXT: u8 = 0x63;

const PLP_NULL: u64 = 0xFFFF_FFFF_FFFF_FFFF;
const USHORT_MAX: u16 = 0xFFFF;

/// One column's metadata parsed from a `COLMETADATA` (`0x81`) token.
#[derive(Debug, Clone)]
pub struct ColumnMeta {
    pub name: String,
    pub type_id: u8,
    pub max_len: u32,
    pub precision: u8,
    pub scale: u8,
    pub is_plp: bool,
    pub udt_name: String,
}

impl ColumnMeta {
    /// Human-readable SQL Server type name for `ResultSet.column_types`
    /// (used by shape-only `run_query` in `gridpnt mcp`).
    pub fn type_name(&self) -> String {
        match self.type_id {
            TYPE_NULL => "null".into(),
            TYPE_INT1 => "tinyint".into(),
            TYPE_INT2 => "smallint".into(),
            TYPE_INT4 => "int".into(),
            TYPE_INT8 => "bigint".into(),
            TYPE_INTN => match self.max_len {
                1 => "tinyint".into(),
                2 => "smallint".into(),
                4 => "int".into(),
                8 => "bigint".into(),
                _ => "int".into(),
            },
            TYPE_BIT | TYPE_BITN => "bit".into(),
            TYPE_FLT4 => "real".into(),
            TYPE_FLT8 => "float".into(),
            TYPE_FLTN => if self.max_len <= 4 { "real" } else { "float" }.into(),
            TYPE_MONEY => "money".into(),
            TYPE_MONEY4 => "smallmoney".into(),
            TYPE_MONEYN => if self.max_len <= 4 { "smallmoney" } else { "money" }.into(),
            TYPE_DECIMAL | TYPE_DECIMALN => format!("decimal({},{})", self.precision, self.scale),
            TYPE_NUMERIC | TYPE_NUMERICN => format!("numeric({},{})", self.precision, self.scale),
            TYPE_DATETIM4 => "smalldatetime".into(),
            TYPE_DATETIME => "datetime".into(),
            TYPE_DATETIMN => if self.max_len <= 4 { "smalldatetime" } else { "datetime" }.into(),
            TYPE_DATEN => "date".into(),
            TYPE_TIMEN => "time".into(),
            TYPE_DATETIME2N => "datetime2".into(),
            TYPE_DATETIMEOFFSETN => "datetimeoffset".into(),
            TYPE_GUID => "uniqueidentifier".into(),
            TYPE_BIGVARCHR | TYPE_VARCHAR_LEGACY => {
                if self.is_plp {
                    "varchar(max)".into()
                } else {
                    "varchar".into()
                }
            }
            TYPE_BIGCHAR | TYPE_CHAR_LEGACY => "char".into(),
            TYPE_NVARCHAR => {
                if self.is_plp {
                    "nvarchar(max)".into()
                } else {
                    "nvarchar".into()
                }
            }
            TYPE_NCHAR => "nchar".into(),
            TYPE_BIGVARBIN | TYPE_VARBINARY_LEGACY => {
                if self.is_plp {
                    "varbinary(max)".into()
                } else {
                    "varbinary".into()
                }
            }
            TYPE_BIGBINARY | TYPE_BINARY_LEGACY => "binary".into(),
            TYPE_XML => "xml".into(),
            TYPE_TEXT => "text".into(),
            TYPE_NTEXT => "ntext".into(),
            TYPE_IMAGE => "image".into(),
            TYPE_SSVARIANT => "sql_variant".into(),
            TYPE_UDT => {
                if self.udt_name.is_empty() {
                    "udt".into()
                } else {
                    self.udt_name.clone()
                }
            }
            _ => String::new(),
        }
    }
}

/// Bounds-checked little-endian byte reader for TDS token streams.
pub struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Cursor { buf, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    pub fn read_u8(&mut self) -> Result<u8, String> {
        let b = *self
            .buf
            .get(self.pos)
            .ok_or_else(|| "unexpected end of TDS stream".to_string())?;
        self.pos += 1;
        Ok(b)
    }

    pub fn read_u16(&mut self) -> Result<u16, String> {
        let bytes = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub fn read_i16(&mut self) -> Result<i16, String> {
        let bytes = self.read_bytes(2)?;
        Ok(i16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub fn read_u32(&mut self) -> Result<u32, String> {
        let bytes = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn read_i32(&mut self) -> Result<i32, String> {
        let bytes = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn read_u64(&mut self) -> Result<u64, String> {
        let bytes = self.read_bytes(8)?;
        Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub fn read_i64(&mut self) -> Result<i64, String> {
        let bytes = self.read_bytes(8)?;
        Ok(i64::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.buf.len())
            .ok_or_else(|| "unexpected end of TDS stream".to_string())?;
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    pub fn skip(&mut self, n: usize) -> Result<(), String> {
        let _ = self.read_bytes(n)?;
        Ok(())
    }

    /// `B_VARCHAR`: 1-byte UTF-16 character count followed by UTF-16LE bytes.
    pub fn read_b_varchar(&mut self) -> Result<String, String> {
        let chars = self.read_u8()? as usize;
        let bytes = self.read_bytes(chars * 2)?;
        Ok(decode_utf16le(bytes))
    }

    /// `US_VARCHAR`: 2-byte UTF-16 character count followed by UTF-16LE bytes.
    pub fn read_us_varchar(&mut self) -> Result<String, String> {
        let chars = self.read_u16()? as usize;
        let bytes = self.read_bytes(chars * 2)?;
        Ok(decode_utf16le(bytes))
    }
}

/// Parse one column's `TYPE_INFO` and trailing `B_VARCHAR` column name.
pub fn parse_column_meta(cur: &mut Cursor<'_>) -> Result<ColumnMeta, String> {
    let _user_type = cur.read_u32()?;
    let _flags = cur.read_u16()?;
    let type_id = cur.read_u8()?;

    let mut max_len = 0u32;
    let mut precision = 0u8;
    let mut scale = 0u8;
    let mut is_plp = false;
    let mut udt_name = String::new();

    match type_id {
        TYPE_NULL | TYPE_INT1 | TYPE_BIT | TYPE_INT2 | TYPE_INT4 | TYPE_INT8 | TYPE_FLT4 | TYPE_FLT8
        | TYPE_DATETIM4 | TYPE_DATETIME | TYPE_MONEY | TYPE_MONEY4 | TYPE_DATEN => {}

        TYPE_TIMEN | TYPE_DATETIME2N | TYPE_DATETIMEOFFSETN => {
            scale = cur.read_u8()?;
        }

        TYPE_GUID
        | TYPE_INTN
        | TYPE_BITN
        | TYPE_FLTN
        | TYPE_MONEYN
        | TYPE_DATETIMN
        | TYPE_VARBINARY_LEGACY
        | TYPE_VARCHAR_LEGACY
        | TYPE_BINARY_LEGACY
        | TYPE_CHAR_LEGACY => {
            max_len = cur.read_u8()? as u32;
        }

        TYPE_DECIMAL | TYPE_NUMERIC | TYPE_DECIMALN | TYPE_NUMERICN => {
            max_len = cur.read_u8()? as u32;
            precision = cur.read_u8()?;
            scale = cur.read_u8()?;
        }

        TYPE_BIGVARBIN | TYPE_BIGBINARY => {
            let len = cur.read_u16()?;
            max_len = len as u32;
            is_plp = len == USHORT_MAX && type_id == TYPE_BIGVARBIN;
        }

        TYPE_BIGVARCHR | TYPE_BIGCHAR | TYPE_NVARCHAR | TYPE_NCHAR => {
            let len = cur.read_u16()?;
            max_len = len as u32;
            is_plp = len == USHORT_MAX && matches!(type_id, TYPE_BIGVARCHR | TYPE_NVARCHAR);
            cur.skip(5)?; // 5-byte SQL collation
        }

        TYPE_XML => {
            let schema_present = cur.read_u8()?;
            if schema_present != 0 {
                let _db = cur.read_b_varchar()?;
                let _schema = cur.read_b_varchar()?;
                let _collection = cur.read_us_varchar()?;
            }
            is_plp = true;
        }

        TYPE_TEXT | TYPE_NTEXT | TYPE_IMAGE => {
            max_len = cur.read_u32()?;
            if type_id != TYPE_IMAGE {
                cur.skip(5)?; // 5-byte collation
            }
            let num_parts = cur.read_u8()?;
            for _ in 0..num_parts {
                let _ = cur.read_us_varchar()?;
            }
        }

        TYPE_SSVARIANT => {
            max_len = cur.read_u32()?;
        }

        TYPE_UDT => {
            let _max = cur.read_u16()?;
            let _db = cur.read_b_varchar()?;
            let _schema = cur.read_b_varchar()?;
            udt_name = cur.read_b_varchar()?;
            let _assembly = cur.read_us_varchar()?;
            is_plp = true;
        }

        other => {
            return Err(format!("unsupported SQL Server TDS type 0x{other:02X}"));
        }
    }

    let name = cur.read_b_varchar()?;
    Ok(ColumnMeta {
        name,
        type_id,
        max_len,
        precision,
        scale,
        is_plp,
        udt_name,
    })
}

/// Decode one cell from a `ROW` (`0xD1`) or non-null `NBCROW` (`0xD2`) stream.
pub fn decode_cell(cur: &mut Cursor<'_>, col: &ColumnMeta) -> Result<Value, String> {
    match col.type_id {
        TYPE_NULL => Ok(Value::Null),
        TYPE_INT1 => Ok(Value::Integer(cur.read_u8()? as i64)),
        TYPE_BIT => Ok(decode_bit(cur.read_u8()?)),
        TYPE_INT2 => Ok(Value::Integer(cur.read_i16()? as i64)),
        TYPE_INT4 => Ok(Value::Integer(cur.read_i32()? as i64)),
        TYPE_INT8 => Ok(Value::Integer(cur.read_i64()?)),
        TYPE_FLT4 => Ok(Value::Real(f32::from_bits(cur.read_u32()?) as f64)),
        TYPE_FLT8 => Ok(Value::Real(f64::from_bits(cur.read_u64()?))),
        TYPE_MONEY4 => Ok(decode_money4(cur.read_i32()?)),
        TYPE_MONEY => {
            let hi = cur.read_i32()? as i64;
            let lo = cur.read_u32()? as i64;
            Ok(decode_money8((hi << 32) | lo))
        }
        TYPE_DATETIM4 => {
            let days = cur.read_u16()? as i32;
            let mins = cur.read_u16()?;
            Ok(Value::Text(format_smalldatetime(days, mins)))
        }
        TYPE_DATETIME => {
            let days = cur.read_i32()?;
            let ticks = cur.read_u32()?;
            Ok(Value::Text(format_datetime(days, ticks)))
        }

        TYPE_INTN => {
            let len = cur.read_u8()?;
            match len {
                0 => Ok(Value::Null),
                1 => Ok(Value::Integer(cur.read_u8()? as i64)),
                2 => Ok(Value::Integer(cur.read_i16()? as i64)),
                4 => Ok(Value::Integer(cur.read_i32()? as i64)),
                8 => Ok(Value::Integer(cur.read_i64()?)),
                _ => Err(format!("invalid INTN length {len}")),
            }
        }
        TYPE_BITN => {
            let len = cur.read_u8()?;
            match len {
                0 => Ok(Value::Null),
                1 => Ok(decode_bit(cur.read_u8()?)),
                _ => Err(format!("invalid BITN length {len}")),
            }
        }
        TYPE_FLTN => {
            let len = cur.read_u8()?;
            match len {
                0 => Ok(Value::Null),
                4 => Ok(Value::Real(f32::from_bits(cur.read_u32()?) as f64)),
                8 => Ok(Value::Real(f64::from_bits(cur.read_u64()?))),
                _ => Err(format!("invalid FLTN length {len}")),
            }
        }
        TYPE_MONEYN => {
            let len = cur.read_u8()?;
            match len {
                0 => Ok(Value::Null),
                4 => Ok(decode_money4(cur.read_i32()?)),
                8 => {
                    let hi = cur.read_i32()? as i64;
                    let lo = cur.read_u32()? as i64;
                    Ok(decode_money8((hi << 32) | lo))
                }
                _ => Err(format!("invalid MONEYN length {len}")),
            }
        }
        TYPE_DATETIMN => {
            let len = cur.read_u8()?;
            match len {
                0 => Ok(Value::Null),
                4 => {
                    let days = cur.read_u16()? as i32;
                    let mins = cur.read_u16()?;
                    Ok(Value::Text(format_smalldatetime(days, mins)))
                }
                8 => {
                    let days = cur.read_i32()?;
                    let ticks = cur.read_u32()?;
                    Ok(Value::Text(format_datetime(days, ticks)))
                }
                _ => Err(format!("invalid DATETIMN length {len}")),
            }
        }
        TYPE_DECIMAL | TYPE_NUMERIC | TYPE_DECIMALN | TYPE_NUMERICN => {
            let len = cur.read_u8()? as usize;
            if len == 0 {
                return Ok(Value::Null);
            }
            let raw = cur.read_bytes(len)?;
            Ok(decode_decimal(raw, col.scale))
        }
        TYPE_GUID => {
            let len = cur.read_u8()? as usize;
            match len {
                0 => Ok(Value::Null),
                16 => Ok(Value::Text(format_guid(cur.read_bytes(16)?))),
                _ => Err(format!("invalid GUID length {len}")),
            }
        }
        TYPE_DATEN => {
            let len = cur.read_u8()? as usize;
            match len {
                0 => Ok(Value::Null),
                3 => Ok(Value::Text(format_date(read_u24_le(cur.read_bytes(3)?)))),
                _ => Err(format!("invalid DATE length {len}")),
            }
        }
        TYPE_TIMEN => {
            let len = cur.read_u8()? as usize;
            if len == 0 {
                return Ok(Value::Null);
            }
            let raw = cur.read_bytes(len)?;
            Ok(Value::Text(format_time(read_le_uint(raw), col.scale)))
        }
        TYPE_DATETIME2N => {
            let len = cur.read_u8()? as usize;
            if len == 0 {
                return Ok(Value::Null);
            }
            if len < 4 {
                return Err(format!("invalid DATETIME2 length {len}"));
            }
            let raw = cur.read_bytes(len)?;
            let time_bytes = &raw[..len - 3];
            let date_bytes = &raw[len - 3..];
            let d = format_date(read_u24_le(date_bytes));
            let t = format_time(read_le_uint(time_bytes), col.scale);
            Ok(Value::Text(format!("{d} {t}")))
        }
        TYPE_DATETIMEOFFSETN => {
            let len = cur.read_u8()? as usize;
            if len == 0 {
                return Ok(Value::Null);
            }
            if len < 6 {
                return Err(format!("invalid DATETIMEOFFSET length {len}"));
            }
            let raw = cur.read_bytes(len)?;
            let time_bytes = &raw[..len - 5];
            let date_bytes = &raw[len - 5..len - 2];
            let offset_mins = i16::from_le_bytes([raw[len - 2], raw[len - 1]]);
            Ok(Value::Text(format_datetimeoffset(
                read_u24_le(date_bytes),
                read_le_uint(time_bytes),
                col.scale,
                offset_mins,
            )))
        }

        TYPE_VARBINARY_LEGACY | TYPE_BINARY_LEGACY => {
            let len = cur.read_u8()? as usize;
            if len == 0 {
                Ok(Value::Null)
            } else {
                cur.skip(len)?;
                Ok(Value::Blob(len))
            }
        }
        TYPE_VARCHAR_LEGACY | TYPE_CHAR_LEGACY => {
            let len = cur.read_u8()? as usize;
            if len == 0 {
                Ok(Value::Null)
            } else {
                Ok(Value::Text(decode_varchar(cur.read_bytes(len)?)))
            }
        }

        TYPE_BIGVARBIN | TYPE_BIGBINARY => {
            if col.is_plp {
                match read_plp(cur)? {
                    None => Ok(Value::Null),
                    Some(bytes) => Ok(Value::Blob(bytes.len())),
                }
            } else {
                let len = cur.read_u16()?;
                if len == USHORT_MAX {
                    Ok(Value::Null)
                } else {
                    cur.skip(len as usize)?;
                    Ok(Value::Blob(len as usize))
                }
            }
        }
        TYPE_BIGVARCHR | TYPE_BIGCHAR => {
            if col.is_plp {
                match read_plp(cur)? {
                    None => Ok(Value::Null),
                    Some(bytes) => Ok(Value::Text(decode_varchar(&bytes))),
                }
            } else {
                let len = cur.read_u16()?;
                if len == USHORT_MAX {
                    Ok(Value::Null)
                } else {
                    Ok(Value::Text(decode_varchar(cur.read_bytes(len as usize)?)))
                }
            }
        }
        TYPE_NVARCHAR | TYPE_NCHAR => {
            if col.is_plp {
                match read_plp(cur)? {
                    None => Ok(Value::Null),
                    Some(bytes) => Ok(Value::Text(decode_utf16le(&bytes))),
                }
            } else {
                let len = cur.read_u16()?;
                if len == USHORT_MAX {
                    Ok(Value::Null)
                } else {
                    Ok(Value::Text(decode_utf16le(cur.read_bytes(len as usize)?)))
                }
            }
        }
        TYPE_XML => match read_plp(cur)? {
            None => Ok(Value::Null),
            Some(bytes) => Ok(Value::Text(decode_utf16le(&bytes))),
        },
        TYPE_UDT => match read_plp(cur)? {
            None => Ok(Value::Null),
            Some(bytes) => Ok(Value::Blob(bytes.len())),
        },
        TYPE_TEXT | TYPE_NTEXT | TYPE_IMAGE => {
            let textptr_len = cur.read_u8()? as usize;
            if textptr_len == 0 {
                return Ok(Value::Null);
            }
            cur.skip(textptr_len)?;
            cur.skip(8)?; // 8-byte timestamp
            let data_len = cur.read_u32()? as usize;
            let bytes = cur.read_bytes(data_len)?;
            match col.type_id {
                TYPE_IMAGE => Ok(Value::Blob(bytes.len())),
                TYPE_NTEXT => Ok(Value::Text(decode_utf16le(bytes))),
                _ => Ok(Value::Text(decode_varchar(bytes))),
            }
        }
        TYPE_SSVARIANT => decode_variant(cur),
        other => Err(format!("unsupported SQL Server TDS type 0x{other:02X}")),
    }
}

/// Read a Partially Length-Prefixed (`PLP`) value (`MAX` types, `XML`, `UDT`).
fn read_plp(cur: &mut Cursor<'_>) -> Result<Option<Vec<u8>>, String> {
    let total_len = cur.read_u64()?;
    if total_len == PLP_NULL {
        return Ok(None);
    }
    let mut out = Vec::new();
    loop {
        let chunk_len = cur.read_u32()? as usize;
        if chunk_len == 0 {
            break;
        }
        let chunk = cur.read_bytes(chunk_len)?;
        out.extend_from_slice(chunk);
    }
    Ok(Some(out))
}

/// Decode a `sql_variant` (`0x62`) value (e.g. `SERVERPROPERTY(...)`, `sys.extended_properties.value`).
fn decode_variant(cur: &mut Cursor<'_>) -> Result<Value, String> {
    let total_len = cur.read_u32()? as usize;
    if total_len == 0 {
        return Ok(Value::Null);
    }
    let raw = cur.read_bytes(total_len)?;
    if raw.len() < 2 {
        return Err("truncated sql_variant value".into());
    }
    let base_type = raw[0];
    let prop_bytes = raw[1] as usize;
    if 2 + prop_bytes > raw.len() {
        return Err("truncated sql_variant header".into());
    }
    let prop = &raw[2..2 + prop_bytes];
    let val = &raw[2 + prop_bytes..];

    match base_type {
        TYPE_INT1 if val.len() == 1 => Ok(Value::Integer(val[0] as i64)),
        TYPE_INT2 if val.len() == 2 => Ok(Value::Integer(i16::from_le_bytes([val[0], val[1]]) as i64)),
        TYPE_INT4 if val.len() == 4 => Ok(Value::Integer(i32::from_le_bytes(val.try_into().unwrap()) as i64)),
        TYPE_INT8 if val.len() == 8 => Ok(Value::Integer(i64::from_le_bytes(val.try_into().unwrap()))),
        TYPE_BIT if val.len() == 1 => Ok(decode_bit(val[0])),
        TYPE_FLT4 if val.len() == 4 => Ok(Value::Real(
            f32::from_bits(u32::from_le_bytes(val.try_into().unwrap())) as f64
        )),
        TYPE_FLT8 if val.len() == 8 => Ok(Value::Real(f64::from_bits(u64::from_le_bytes(val.try_into().unwrap())))),
        TYPE_BIGVARCHR | TYPE_BIGCHAR => Ok(Value::Text(decode_varchar(val))),
        TYPE_NVARCHAR | TYPE_NCHAR => Ok(Value::Text(decode_utf16le(val))),
        TYPE_BIGVARBIN | TYPE_BIGBINARY => Ok(Value::Blob(val.len())),
        TYPE_GUID if val.len() == 16 => Ok(Value::Text(format_guid(val))),
        TYPE_DECIMALN | TYPE_NUMERICN if prop.len() >= 2 => Ok(decode_decimal(val, prop[1])),
        TYPE_MONEY4 if val.len() == 4 => Ok(decode_money4(i32::from_le_bytes(val.try_into().unwrap()))),
        TYPE_MONEY if val.len() == 8 => {
            let hi = i32::from_le_bytes(val[0..4].try_into().unwrap()) as i64;
            let lo = u32::from_le_bytes(val[4..8].try_into().unwrap()) as i64;
            Ok(decode_money8((hi << 32) | lo))
        }
        TYPE_DATETIM4 if val.len() == 4 => Ok(Value::Text(format_smalldatetime(
            u16::from_le_bytes([val[0], val[1]]) as i32,
            u16::from_le_bytes([val[2], val[3]]),
        ))),
        TYPE_DATEN if val.len() == 3 => Ok(Value::Text(format_date(read_u24_le(val)))),
        TYPE_TIMEN if !prop.is_empty() && !val.is_empty() => Ok(Value::Text(format_time(read_le_uint(val), prop[0]))),
        TYPE_DATETIME2N if !prop.is_empty() && val.len() >= 4 => {
            let time_bytes = &val[..val.len() - 3];
            let date_bytes = &val[val.len() - 3..];
            let d = format_date(read_u24_le(date_bytes));
            let t = format_time(read_le_uint(time_bytes), prop[0]);
            Ok(Value::Text(format!("{d} {t}")))
        }
        TYPE_DATETIMEOFFSETN if !prop.is_empty() && val.len() >= 6 => {
            let time_bytes = &val[..val.len() - 5];
            let date_bytes = &val[val.len() - 5..val.len() - 2];
            let offset_mins = i16::from_le_bytes([val[val.len() - 2], val[val.len() - 1]]);
            Ok(Value::Text(format_datetimeoffset(
                read_u24_le(date_bytes),
                read_le_uint(time_bytes),
                prop[0],
                offset_mins,
            )))
        }
        TYPE_DATETIME if val.len() == 8 => Ok(Value::Text(format_datetime(
            i32::from_le_bytes(val[0..4].try_into().unwrap()),
            u32::from_le_bytes(val[4..8].try_into().unwrap()),
        ))),
        _ => Ok(Value::Blob(val.len())),
    }
}

pub fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    String::from_utf16_lossy(&units)
}

pub fn encode_utf16le(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Decode `VARCHAR`/`CHAR`: prefer UTF-8 (SQL Server 2019+ UTF-8 collations and
/// pure ASCII), falling back to Windows-1252 (CP1252, SQL Server's default
/// `Latin1_General` single-byte codepage) for non-UTF-8 bytes.
fn decode_varchar(bytes: &[u8]) -> String {
    const CP1252_80_9F: [char; 32] = [
        '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{02C6}',
        '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}', '\u{0090}', '\u{2018}',
        '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}',
        '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
    ];
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    bytes
        .iter()
        .map(|&b| {
            if (0x80..=0x9F).contains(&b) {
                CP1252_80_9F[(b - 0x80) as usize]
            } else {
                b as char
            }
        })
        .collect()
}

fn decode_bit(v: u8) -> Value {
    Value::Text(if v == 0 { "false" } else { "true" }.into())
}

fn decode_money4(raw: i32) -> Value {
    decode_money8(raw as i64)
}

fn decode_money8(scaled: i64) -> Value {
    let neg = scaled < 0;
    let abs = scaled.unsigned_abs();
    let whole = abs / 10_000;
    let frac = abs % 10_000;
    let sign = if neg { "-" } else { "" };
    Value::Decimal(format!("{sign}{whole}.{frac:04}"))
}

fn decode_decimal(raw: &[u8], scale: u8) -> Value {
    if raw.is_empty() {
        return Value::Null;
    }
    let positive = raw[0] != 0;
    let mag_bytes = &raw[1..];
    let mut mag: u128 = 0;
    for (i, &b) in mag_bytes.iter().take(16).enumerate() {
        mag |= (b as u128) << (i * 8);
    }
    let digits = mag.to_string();
    let scale = scale as usize;
    let formatted = if scale == 0 {
        digits
    } else if digits.len() <= scale {
        format!("0.{}{}", "0".repeat(scale - digits.len()), digits)
    } else {
        let split = digits.len() - scale;
        format!("{}.{}", &digits[..split], &digits[split..])
    };
    if !positive && mag != 0 {
        Value::Decimal(format!("-{formatted}"))
    } else {
        Value::Decimal(formatted)
    }
}

/// Mixed-endian Microsoft GUID formatting (`Data1` LE, `Data2` LE, `Data3` LE, `Data4` BE).
fn format_guid(b: &[u8]) -> String {
    let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let d2 = u16::from_le_bytes([b[4], b[5]]);
    let d3 = u16::from_le_bytes([b[6], b[7]]);
    format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn read_u24_le(b: &[u8]) -> i32 {
    (b[0] as i32) | ((b[1] as i32) << 8) | ((b[2] as i32) << 16)
}

fn read_le_uint(b: &[u8]) -> u64 {
    let mut v = 0u64;
    for (i, &byte) in b.iter().take(8).enumerate() {
        v |= (byte as u64) << (i * 8);
    }
    v
}

/// Days since `0001-01-01` -> `YYYY-MM-DD`.
fn format_date(days_since_0001: i32) -> String {
    // 1970-01-01 is 719,162 days after 0001-01-01.
    let unix_days = days_since_0001 as i64 - 719_162;
    let (y, m, d) = civil_from_unix_days(unix_days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn format_time(units: u64, scale: u8) -> String {
    let scale = scale.min(7);
    let divisor = 10u64.pow(scale as u32);
    let total_secs = units / divisor;
    let frac = units % divisor;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if scale == 0 || frac == 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        let width = scale as usize;
        let frac_str = format!("{frac:0width$}");
        let trimmed = frac_str.trim_end_matches('0');
        format!("{h:02}:{m:02}:{s:02}.{trimmed}")
    }
}

/// Format TDS `DATETIMEOFFSET`: the wire stores UTC date and time plus a signed
/// minute offset, so we shift UTC by `offset_mins` to recover the local timestamp.
fn format_datetimeoffset(utc_days: i32, utc_units: u64, scale: u8, offset_mins: i16) -> String {
    let scale = scale.min(7);
    let divisor = 10u64.pow(scale as u32);
    let utc_secs = (utc_units / divisor) as i64;
    let frac = utc_units % divisor;
    let local_secs_raw = utc_secs + (offset_mins as i64) * 60;
    let day_delta = local_secs_raw.div_euclid(86_400);
    let local_secs = local_secs_raw.rem_euclid(86_400) as u64;
    let d = format_date(utc_days + day_delta as i32);
    let t = format_time(local_secs * divisor + frac, scale);
    let sign = if offset_mins < 0 { '-' } else { '+' };
    let abs = offset_mins.unsigned_abs();
    format!("{d} {t}{sign}{:02}:{:02}", abs / 60, abs % 60)
}

fn format_smalldatetime(days_since_1900: i32, mins: u16) -> String {
    let (y, m, d) = civil_from_unix_days(days_since_1900 as i64 - 25_567);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:00", mins / 60, mins % 60)
}

fn format_datetime(days_since_1900: i32, ticks_300: u32) -> String {
    let (y, m, d) = civil_from_unix_days(days_since_1900 as i64 - 25_567);
    // 300 ticks per second -> milliseconds rounded to nearest ms.
    let total_ms = ((ticks_300 as u64) * 1000 + 150) / 300;
    let total_secs = total_ms / 1000;
    let ms = total_ms % 1000;
    let h = total_secs / 3600;
    let min = (total_secs % 3600) / 60;
    let sec = total_secs % 60;
    if ms == 0 {
        format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{sec:02}")
    } else {
        format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{sec:02}.{ms:03}")
    }
}

/// Howard Hinnant's civil-from-days algorithm (Gregorian calendar).
fn civil_from_unix_days(days_since_1970: i64) -> (i64, u32, u32) {
    let z = days_since_1970 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_dates_times_decimals_money_and_guids() {
        assert_eq!(format_date(0), "0001-01-01");
        assert_eq!(format_date(719_162), "1970-01-01");
        assert_eq!(format_date(730_178), "2000-02-29");
        assert_eq!(format_smalldatetime(0, 90), "1900-01-01 01:30:00");
        assert_eq!(format_datetime(25_567, 300 * 3661 + 150), "1970-01-01 01:01:01.500");
        assert_eq!(format_time(123_456_700_000, 7), "03:25:45.67");
        // TDS DATETIMEOFFSET stores UTC on the wire + signed minute offset (incl. midnight rollover).
        assert_eq!(
            format_datetimeoffset(719_162, (18 * 3600 + 15 * 60 + 30) * 100 + 25, 2, -300),
            "1970-01-01 13:15:30.25-05:00"
        );
        assert_eq!(
            format_datetimeoffset(719_163, 3600, 0, -300),
            "1970-01-01 20:00:00-05:00"
        );
        assert_eq!(decode_money8(-123_456), Value::Decimal("-12.3456".into()));
        assert_eq!(decode_decimal(&[1, 0x9A, 0x02, 0, 0], 2), Value::Decimal("6.66".into()));
        assert_eq!(decode_decimal(&[0, 5, 0, 0, 0], 3), Value::Decimal("-0.005".into()));
        assert_eq!(
            format_guid(&[
                0x78, 0x56, 0x34, 0x12, 0xbc, 0x9a, 0xf0, 0xde, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88
            ]),
            "12345678-9abc-def0-1122-334455667788"
        );

        // Windows-1252 CP1252 bytes (0x80..=0x9F + Latin-1) decode properly instead of C1 controls.
        assert_eq!(
            decode_varchar(b"cafe \xe9 \x80 \x93hi\x94 \x97 \xa3"),
            "cafe é € “hi” — £"
        );
        // Valid UTF-8 (SQL Server 2019+ *_UTF8 collations) passes through untouched.
        assert_eq!(decode_varchar("café € 🚀".as_bytes()), "café € 🚀");

        // sql_variant decoding for MONEY, SMALLMONEY, SMALLDATETIME, TIME, DATETIME2, DATETIMEOFFSET.
        let mut var_money = Vec::new();
        var_money.extend_from_slice(&10u32.to_le_bytes()); // total_len = 2 + 8
        var_money.push(TYPE_MONEY);
        var_money.push(0); // prop_bytes
        // -99.5000 = -995000 -> hi = -1i32, lo = (-995000i64 as u32)
        let scaled: i64 = -995_000;
        var_money.extend_from_slice(&((scaled >> 32) as i32).to_le_bytes());
        var_money.extend_from_slice(&(scaled as u32).to_le_bytes());
        assert_eq!(
            decode_variant(&mut Cursor::new(&var_money)).unwrap(),
            Value::Decimal("-99.5000".into())
        );

        let mut var_dto = Vec::new();
        var_dto.extend_from_slice(&11u32.to_le_bytes()); // total_len = 2 + 1 prop + 8 val (3 time + 3 date + 2 offset)
        var_dto.push(TYPE_DATETIMEOFFSETN);
        var_dto.push(1); // prop_bytes = 1 (scale)
        var_dto.push(0); // scale = 0
        // UTC 1970-01-01 18:00:00 (64800s = 0x00FD20), days = 719162 (0x0AF93A), offset = -300 (-05:00)
        var_dto.extend_from_slice(&[0x20, 0xFD, 0x00]);
        var_dto.extend_from_slice(&[0x3A, 0xF9, 0x0A]);
        var_dto.extend_from_slice(&(-300i16).to_le_bytes());
        assert_eq!(
            decode_variant(&mut Cursor::new(&var_dto)).unwrap(),
            Value::Text("1970-01-01 13:00:00-05:00".into())
        );
    }
}
