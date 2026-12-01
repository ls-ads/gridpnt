//! Firebird's column descriptions and row values. (DB-054)
//!
//! After a statement is prepared the server describes each output column:
//! its SQL type (the low bit marks it nullable), subtype (the character set
//! for text, the kind for a blob), scale, length and names. gridpnt answers
//! with a message description in BLR, Firebird's binary request language,
//! that asks for every column exactly as described plus a null flag, and
//! the server then sends each row as a bitmap of nulls followed by the
//! values that are not null, each in XDR and padded to four bytes
//! (protocol 13 and later).
//!
//! Firebird 4 types with awkward encodings, DECFLOAT and the time zone
//! types, arrive as text when the server converts them (the connection asks
//! for that); INT128 and the scaled integers are exact decimals here.

use crate::backend::Value;

use super::xdr::{Failure, Outcome, Source};

// SQL types, as the server describes columns.
pub const SQL_VARYING: u32 = 448;
pub const SQL_TEXT: u32 = 452;
pub const SQL_DOUBLE: u32 = 480;
pub const SQL_FLOAT: u32 = 482;
pub const SQL_LONG: u32 = 496;
pub const SQL_SHORT: u32 = 500;
pub const SQL_TIMESTAMP: u32 = 510;
pub const SQL_BLOB: u32 = 520;
pub const SQL_D_FLOAT: u32 = 530;
pub const SQL_ARRAY: u32 = 540;
pub const SQL_QUAD: u32 = 550;
pub const SQL_TYPE_TIME: u32 = 560;
pub const SQL_TYPE_DATE: u32 = 570;
pub const SQL_INT64: u32 = 580;
pub const SQL_TIMESTAMP_TZ_EX: u32 = 32748;
pub const SQL_TIME_TZ_EX: u32 = 32750;
pub const SQL_INT128: u32 = 32752;
pub const SQL_TIMESTAMP_TZ: u32 = 32754;
pub const SQL_TIME_TZ: u32 = 32756;
pub const SQL_DEC16: u32 = 32760;
pub const SQL_DEC34: u32 = 32762;
pub const SQL_BOOLEAN: u32 = 32764;
pub const SQL_NULL: u32 = 32766;

// BLR codes for a message description.
const BLR_VERSION5: u8 = 5;
const BLR_BEGIN: u8 = 2;
const BLR_MESSAGE: u8 = 4;
const BLR_END: u8 = 255;
const BLR_EOC: u8 = 76;
const BLR_SHORT: u8 = 7;
const BLR_LONG: u8 = 8;
const BLR_QUAD: u8 = 9;
const BLR_FLOAT: u8 = 10;
const BLR_D_FLOAT: u8 = 11;
const BLR_SQL_DATE: u8 = 12;
const BLR_SQL_TIME: u8 = 13;
const BLR_TEXT: u8 = 14;
const BLR_TEXT2: u8 = 15;
const BLR_INT64: u8 = 16;
const BLR_BOOL: u8 = 23;
const BLR_DEC64: u8 = 24;
const BLR_DEC128: u8 = 25;
const BLR_INT128: u8 = 26;
const BLR_DOUBLE: u8 = 27;
const BLR_SQL_TIME_TZ: u8 = 28;
const BLR_TIMESTAMP_TZ: u8 = 29;
const BLR_EX_TIME_TZ: u8 = 30;
const BLR_EX_TIMESTAMP_TZ: u8 = 31;
const BLR_TIMESTAMP: u8 = 35;
const BLR_VARYING2: u8 = 38;

// Character sets that matter for decoding.
const CHARSET_OCTETS: i32 = 1;
const CHARSET_UNICODE_FSS: i32 = 3;
const CHARSET_UTF8: i32 = 4;

/// A blob subtype: text (as opposed to binary, 0, or anything else).
const BLOB_TEXT: i32 = 1;

/// Days from Firebird's day zero (1858-11-17) to 1970-01-01.
const UNIX_EPOCH_DAY: i64 = 40_587;
/// Firebird counts time of day in units of 100 microseconds.
const TIME_UNITS_PER_SECOND: u32 = 10_000;

/// One output column as the server described it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Column {
    /// The label: the alias when there is one, else the field name.
    pub name: String,
    /// The SQL type without the nullable bit.
    pub sql_type: u32,
    pub sub_type: i32,
    pub scale: i32,
    /// Bytes on the wire for text; the value's size for other types.
    pub length: u32,
}

/// A value read from a row, or a blob still to be read by its id.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Value(Value),
    Blob { id: [u8; 8], text: bool },
}

impl Column {
    /// The type's name as Firebird writes it, for result headers.
    pub fn type_name(&self) -> String {
        let scaled = |precision: u32| format!("NUMERIC({precision},{})", -self.scale);
        match self.sql_type {
            SQL_TEXT if self.charset() == CHARSET_OCTETS => "BINARY".into(),
            SQL_TEXT => "CHAR".into(),
            SQL_VARYING if self.charset() == CHARSET_OCTETS => "VARBINARY".into(),
            SQL_VARYING => "VARCHAR".into(),
            SQL_SHORT if self.scale < 0 => scaled(4),
            SQL_SHORT => "SMALLINT".into(),
            SQL_LONG if self.scale < 0 => scaled(9),
            SQL_LONG => "INTEGER".into(),
            SQL_INT64 if self.scale < 0 => scaled(18),
            SQL_INT64 => "BIGINT".into(),
            SQL_INT128 if self.scale < 0 => scaled(38),
            SQL_INT128 => "INT128".into(),
            SQL_FLOAT => "FLOAT".into(),
            SQL_DOUBLE | SQL_D_FLOAT => "DOUBLE PRECISION".into(),
            SQL_TIMESTAMP => "TIMESTAMP".into(),
            SQL_TYPE_DATE => "DATE".into(),
            SQL_TYPE_TIME => "TIME".into(),
            SQL_TIMESTAMP_TZ | SQL_TIMESTAMP_TZ_EX => "TIMESTAMP WITH TIME ZONE".into(),
            SQL_TIME_TZ | SQL_TIME_TZ_EX => "TIME WITH TIME ZONE".into(),
            SQL_BLOB if self.sub_type == BLOB_TEXT => "BLOB SUB_TYPE TEXT".into(),
            SQL_BLOB if self.sub_type == 0 => "BLOB SUB_TYPE BINARY".into(),
            SQL_BLOB => format!("BLOB SUB_TYPE {}", self.sub_type),
            SQL_ARRAY => "ARRAY".into(),
            SQL_QUAD => "QUAD".into(),
            SQL_BOOLEAN => "BOOLEAN".into(),
            SQL_DEC16 => "DECFLOAT(16)".into(),
            SQL_DEC34 => "DECFLOAT(34)".into(),
            SQL_NULL => "NULL".into(),
            other => format!("TYPE {other}"),
        }
    }

    /// Whether gridpnt can read this type.
    pub fn is_supported(&self) -> bool {
        matches!(
            self.sql_type,
            SQL_TEXT
                | SQL_VARYING
                | SQL_SHORT
                | SQL_LONG
                | SQL_INT64
                | SQL_INT128
                | SQL_FLOAT
                | SQL_DOUBLE
                | SQL_D_FLOAT
                | SQL_TIMESTAMP
                | SQL_TYPE_DATE
                | SQL_TYPE_TIME
                | SQL_TIMESTAMP_TZ
                | SQL_TIMESTAMP_TZ_EX
                | SQL_TIME_TZ
                | SQL_TIME_TZ_EX
                | SQL_BLOB
                | SQL_ARRAY
                | SQL_QUAD
                | SQL_BOOLEAN
                | SQL_DEC16
                | SQL_DEC34
                | SQL_NULL
        )
    }

    /// The character set of a text column.
    fn charset(&self) -> i32 {
        self.sub_type & 0xFF
    }

    /// Append this column's type and its null flag to a message description.
    fn blr(&self, out: &mut Vec<u8>) {
        // A text type names its exact text type (character set and
        // collation) so the server sends the bytes as described.
        let text_type = (self.sub_type as u16).to_le_bytes();
        let length = (self.length as u16).to_le_bytes();
        let scale = self.scale as i8 as u8;
        match self.sql_type {
            SQL_VARYING => {
                out.push(BLR_VARYING2);
                out.extend_from_slice(&text_type);
                out.extend_from_slice(&length);
            }
            SQL_TEXT => {
                out.push(BLR_TEXT2);
                out.extend_from_slice(&text_type);
                out.extend_from_slice(&length);
            }
            SQL_SHORT => out.extend_from_slice(&[BLR_SHORT, scale]),
            SQL_LONG => out.extend_from_slice(&[BLR_LONG, scale]),
            SQL_INT64 => out.extend_from_slice(&[BLR_INT64, scale]),
            SQL_INT128 => out.extend_from_slice(&[BLR_INT128, scale]),
            SQL_QUAD => out.extend_from_slice(&[BLR_QUAD, scale]),
            SQL_BLOB | SQL_ARRAY => out.extend_from_slice(&[BLR_QUAD, 0]),
            SQL_FLOAT => out.push(BLR_FLOAT),
            SQL_DOUBLE => out.push(BLR_DOUBLE),
            SQL_D_FLOAT => out.push(BLR_D_FLOAT),
            SQL_TYPE_DATE => out.push(BLR_SQL_DATE),
            SQL_TYPE_TIME => out.push(BLR_SQL_TIME),
            SQL_TIMESTAMP => out.push(BLR_TIMESTAMP),
            SQL_TIME_TZ => out.push(BLR_SQL_TIME_TZ),
            SQL_TIMESTAMP_TZ => out.push(BLR_TIMESTAMP_TZ),
            SQL_TIME_TZ_EX => out.push(BLR_EX_TIME_TZ),
            SQL_TIMESTAMP_TZ_EX => out.push(BLR_EX_TIMESTAMP_TZ),
            SQL_BOOLEAN => out.push(BLR_BOOL),
            SQL_DEC16 => out.push(BLR_DEC64),
            SQL_DEC34 => out.push(BLR_DEC128),
            // An untyped NULL travels as text that is always null.
            _ => {
                out.push(BLR_TEXT);
                out.extend_from_slice(&length);
            }
        }
        out.extend_from_slice(&[BLR_SHORT, 0]);
    }

    /// Roughly how many bytes a value takes on the wire, for sizing fetches.
    pub fn wire_size(&self) -> usize {
        match self.sql_type {
            SQL_TEXT | SQL_VARYING => self.length as usize + 8,
            SQL_INT128 | SQL_DEC34 | SQL_TIMESTAMP_TZ_EX => 16,
            _ => 12,
        }
    }

    /// Read one non-null value of this column.
    fn read(&self, src: &mut impl Source) -> Outcome<Cell> {
        let value = match self.sql_type {
            SQL_TEXT => {
                let bytes = src.opaque(self.length as usize)?;
                self.text(bytes, true)
            }
            SQL_VARYING => {
                let len = src.int()? as u32 as usize;
                if len > self.length as usize {
                    return Err(Failure::broken("Firebird sent a value longer than its column"));
                }
                let bytes = src.opaque(len)?;
                self.text(bytes, false)
            }
            SQL_SHORT | SQL_LONG => integer(i128::from(src.int()?), self.scale),
            SQL_INT64 => integer(i128::from(src.long()?), self.scale),
            SQL_INT128 => Value::Decimal(decimal(i128::from_be_bytes(src.array::<16>()?), self.scale)),
            SQL_FLOAT => {
                let f = f32::from_be_bytes(src.array::<4>()?);
                // The shortest text that reads back as this f32, so 1.1
                // stays 1.1 rather than 1.100000023841858.
                Value::Real(f.to_string().parse::<f64>().unwrap_or(f64::from(f)))
            }
            SQL_DOUBLE | SQL_D_FLOAT => Value::Real(f64::from_be_bytes(src.array::<8>()?)),
            SQL_TYPE_DATE => Value::Text(format_date(src.int()?)),
            SQL_TYPE_TIME => Value::Text(format_time(src.int()? as u32)),
            SQL_TIMESTAMP => {
                let date = src.int()?;
                let time = src.int()? as u32;
                Value::Text(format!("{} {}", format_date(date), format_time(time)))
            }
            SQL_TIME_TZ => {
                let time = src.int()? as u32;
                let zone = src.int()? as u16;
                Value::Text(format_zoned(None, time, zone, None))
            }
            SQL_TIME_TZ_EX => {
                let time = src.int()? as u32;
                let zone = src.int()? as u16;
                let offset = src.int()? as i16;
                Value::Text(format_zoned(None, time, zone, Some(offset)))
            }
            SQL_TIMESTAMP_TZ => {
                let date = src.int()?;
                let time = src.int()? as u32;
                let zone = src.int()? as u16;
                Value::Text(format_zoned(Some(date), time, zone, None))
            }
            SQL_TIMESTAMP_TZ_EX => {
                let date = src.int()?;
                let time = src.int()? as u32;
                let zone = src.int()? as u16;
                let offset = src.int()? as i16;
                Value::Text(format_zoned(Some(date), time, zone, Some(offset)))
            }
            SQL_BOOLEAN => {
                let b = src.opaque(1)?;
                Value::Text(
                    if b.first().copied().unwrap_or(0) != 0 {
                        "true"
                    } else {
                        "false"
                    }
                    .into(),
                )
            }
            SQL_BLOB => {
                return Ok(Cell::Blob {
                    id: src.array::<8>()?,
                    text: self.sub_type == BLOB_TEXT,
                });
            }
            SQL_ARRAY | SQL_QUAD => {
                src.array::<8>()?;
                Value::Text("<array>".into())
            }
            // Only reached if the server did not convert DECFLOAT to text.
            SQL_DEC16 => {
                src.array::<8>()?;
                Value::Text("<decfloat>".into())
            }
            SQL_DEC34 => {
                src.array::<16>()?;
                Value::Text("<decfloat>".into())
            }
            _ => {
                src.opaque(self.length as usize)?;
                Value::Null
            }
        };
        Ok(Cell::Value(value))
    }

    /// Text in the column's character set: binary as a hex literal, fixed
    /// width text without the padding beyond its declared length.
    fn text(&self, bytes: Vec<u8>, fixed: bool) -> Value {
        match self.charset() {
            CHARSET_OCTETS => Value::Text(hex_literal(&bytes)),
            charset => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                if !fixed {
                    return Value::Text(text);
                }
                // A CHAR(n) in UTF8 arrives as 4n bytes; keep n characters.
                let per_char = match charset {
                    CHARSET_UTF8 => 4,
                    CHARSET_UNICODE_FSS => 3,
                    // NONE and the single-byte sets.
                    _ => 1,
                };
                let declared = (self.length / per_char).max(1) as usize;
                Value::Text(text.chars().take(declared).collect())
            }
        }
    }
}

/// The message description for `columns`: each column as described, with
/// a null flag after it.
pub fn output_blr(columns: &[Column]) -> Vec<u8> {
    let count = (columns.len() * 2) as u16;
    let mut out = vec![BLR_VERSION5, BLR_BEGIN, BLR_MESSAGE, 0];
    out.extend_from_slice(&count.to_le_bytes());
    for column in columns {
        column.blr(&mut out);
    }
    out.extend_from_slice(&[BLR_END, BLR_EOC]);
    out
}

/// Read one row: the null bitmap, then each value that is not null.
pub fn read_row(src: &mut impl Source, columns: &[Column]) -> Outcome<Vec<Cell>> {
    let bitmap = src.opaque(columns.len().div_ceil(8))?;
    let mut row = Vec::with_capacity(columns.len());
    for (i, column) in columns.iter().enumerate() {
        let null = bitmap.get(i / 8).is_some_and(|byte| byte >> (i % 8) & 1 == 1);
        if null {
            row.push(Cell::Value(Value::Null));
        } else {
            row.push(column.read(src)?);
        }
    }
    Ok(row)
}

/// An integer with its scale: whole numbers stay integers, scaled ones are
/// exact decimals.
fn integer(value: i128, scale: i32) -> Value {
    if scale == 0 {
        match i64::try_from(value) {
            Ok(v) => Value::Integer(v),
            Err(_) => Value::Decimal(value.to_string()),
        }
    } else {
        Value::Decimal(decimal(value, scale))
    }
}

/// `value * 10^scale` as exact decimal text.
pub fn decimal(value: i128, scale: i32) -> String {
    let digits = value.unsigned_abs().to_string();
    let sign = if value < 0 { "-" } else { "" };
    if scale >= 0 {
        let zeros = if value == 0 { 0 } else { scale as usize };
        return format!("{sign}{digits}{}", "0".repeat(zeros));
    }
    let places = scale.unsigned_abs() as usize;
    let padded = format!("{digits:0>width$}", width = places + 1);
    let (whole, fraction) = padded.split_at(padded.len() - places);
    format!("{sign}{whole}.{fraction}")
}

/// `X'DEADBEEF'`, as binary values are shown everywhere in gridpnt. (D-023)
fn hex_literal(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2 + 3);
    out.push_str("X'");
    for b in bytes {
        out.push_str(&format!("{b:02X}"));
    }
    out.push('\'');
    out
}

/// A Firebird date (days since 1858-11-17) as `YYYY-MM-DD`.
pub fn format_date(day: i32) -> String {
    let (y, m, d) = civil_from_days(i64::from(day) - UNIX_EPOCH_DAY);
    format!("{y:04}-{m:02}-{d:02}")
}

/// A Firebird time of day (in 100-microsecond units) as `HH:MM:SS`, with
/// the fraction when there is one.
pub fn format_time(units: u32) -> String {
    let seconds = units / TIME_UNITS_PER_SECOND;
    let fraction = units % TIME_UNITS_PER_SECOND;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if fraction == 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        let digits = format!("{fraction:04}");
        format!("{h:02}:{m:02}:{s:02}.{}", digits.trim_end_matches('0'))
    }
}

/// A time or timestamp kept in UTC with its time zone, which only appears
/// when the server did not convert it to text: shown in UTC, or at its
/// offset when the zone is an offset or the offset came with it.
fn format_zoned(day: Option<i32>, utc_units: u32, zone: u16, offset: Option<i16>) -> String {
    // Firebird numbers offset zones 0..=2878 as minutes plus 1439.
    let minutes = offset
        .map(i32::from)
        .or_else(|| (zone <= 2878).then(|| i32::from(zone) - 1439));
    let Some(minutes) = minutes else {
        let at = format_time(utc_units);
        return match day {
            Some(day) => format!("{} {at} UTC (time zone {zone})", format_date(day)),
            None => format!("{at} UTC (time zone {zone})"),
        };
    };
    let day_units = i64::from(TIME_UNITS_PER_SECOND) * 86_400;
    let local = i64::from(utc_units) + i64::from(minutes) * 60 * i64::from(TIME_UNITS_PER_SECOND);
    let shift = local.div_euclid(day_units);
    let time = format_time(local.rem_euclid(day_units) as u32);
    let sign = if minutes < 0 { '-' } else { '+' };
    let zone = format!("{sign}{:02}:{:02}", minutes.abs() / 60, minutes.abs() % 60);
    match day {
        Some(day) => format!("{} {time} {zone}", format_date(day + shift as i32)),
        None => format!("{time} {zone}"),
    }
}

/// Year, month and day for days since 1970-01-01 in the proleptic
/// Gregorian calendar, counting in 400-year eras of 146,097 days (Howard
/// Hinnant's method).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Shift the epoch to 0000-03-01 so a leap day ends each year.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153; // 0 = March
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// What the server said about a prepared statement.
#[derive(Debug, Default)]
pub struct Description {
    /// `isc_info_sql_stmt_type`: 1 for a SELECT.
    pub statement_type: i32,
    /// How many `?` parameters the statement takes.
    pub inputs: usize,
    pub columns: Vec<Column>,
    /// How many columns the server says there are.
    pub expected: usize,
    /// Columns completely described so far.
    complete: usize,
}

// Information items in a statement description.
pub const INFO_END: u8 = 1;
pub const INFO_TRUNCATED: u8 = 2;
pub const INFO_SQL_SELECT: u8 = 4;
pub const INFO_SQL_BIND: u8 = 5;
pub const INFO_SQL_DESCRIBE_VARS: u8 = 7;
pub const INFO_SQL_DESCRIBE_END: u8 = 8;
pub const INFO_SQL_SQLDA_SEQ: u8 = 9;
pub const INFO_SQL_TYPE: u8 = 11;
pub const INFO_SQL_SUB_TYPE: u8 = 12;
pub const INFO_SQL_SCALE: u8 = 13;
pub const INFO_SQL_LENGTH: u8 = 14;
pub const INFO_SQL_FIELD: u8 = 16;
pub const INFO_SQL_ALIAS: u8 = 19;
pub const INFO_SQL_SQLDA_START: u8 = 20;
pub const INFO_SQL_STMT_TYPE: u8 = 21;

/// What to ask about each output column.
pub const COLUMN_ITEMS: &[u8] = &[
    INFO_SQL_DESCRIBE_VARS,
    INFO_SQL_SQLDA_SEQ,
    INFO_SQL_TYPE,
    INFO_SQL_SUB_TYPE,
    INFO_SQL_SCALE,
    INFO_SQL_LENGTH,
    INFO_SQL_FIELD,
    INFO_SQL_ALIAS,
    INFO_SQL_DESCRIBE_END,
];

/// The full request at prepare time: the statement type, the number of
/// parameters, and every output column.
pub fn describe_items() -> Vec<u8> {
    let mut items = vec![
        INFO_SQL_STMT_TYPE,
        INFO_SQL_BIND,
        INFO_SQL_DESCRIBE_VARS,
        INFO_SQL_DESCRIBE_END,
        INFO_SQL_SELECT,
    ];
    items.extend_from_slice(COLUMN_ITEMS);
    items
}

/// The request to continue describing output columns from `next` (counted
/// from 1), when the first reply did not fit.
pub fn continue_items(next: usize) -> Vec<u8> {
    let mut items = vec![INFO_SQL_SELECT, INFO_SQL_SQLDA_START, 2, 0];
    items.extend_from_slice(&(next as u16).to_le_bytes());
    items.extend_from_slice(COLUMN_ITEMS);
    items
}

impl Description {
    /// Read a reply to `describe_items` or `continue_items`. Returns the
    /// column to continue from when the reply was cut short.
    pub fn read(&mut self, info: &[u8]) -> Outcome<Option<usize>> {
        let bad = || Failure::broken("Firebird sent a malformed statement description");
        let mut in_select = false;
        let mut current: Option<(usize, Column)> = None;
        let mut i = 0;
        while i < info.len() {
            let tag = info[i];
            i += 1;
            match tag {
                INFO_END => return Ok(None),
                INFO_TRUNCATED => {
                    return Ok(Some(self.complete + 1));
                }
                INFO_SQL_SELECT => in_select = true,
                INFO_SQL_BIND => in_select = false,
                INFO_SQL_DESCRIBE_END => {
                    if let Some((index, column)) = current.take() {
                        let slot = self.columns.get_mut(index).ok_or_else(bad)?;
                        *slot = column;
                        self.complete = self.complete.max(index + 1);
                    }
                }
                _ => {
                    let len_bytes = info.get(i..i + 2).ok_or_else(bad)?;
                    let len = usize::from(u16::from_le_bytes([len_bytes[0], len_bytes[1]]));
                    let value = info.get(i + 2..i + 2 + len).ok_or_else(bad)?;
                    i += 2 + len;
                    let number = super::xdr::vax_integer(value);
                    match tag {
                        INFO_SQL_STMT_TYPE => self.statement_type = number as i32,
                        INFO_SQL_DESCRIBE_VARS if in_select => {
                            let count = usize::try_from(number).map_err(|_| bad())?;
                            if count > 32_768 {
                                return Err(bad());
                            }
                            self.expected = count;
                            if self.columns.len() < count {
                                self.columns.resize(count, Column::default());
                            }
                        }
                        INFO_SQL_DESCRIBE_VARS => {
                            self.inputs = usize::try_from(number).map_err(|_| bad())?;
                        }
                        INFO_SQL_SQLDA_SEQ if in_select => {
                            let seq = usize::try_from(number).map_err(|_| bad())?;
                            if seq == 0 || seq > self.expected {
                                return Err(bad());
                            }
                            current = Some((seq - 1, Column::default()));
                        }
                        _ if in_select => {
                            if let Some((_, column)) = current.as_mut() {
                                match tag {
                                    INFO_SQL_TYPE => column.sql_type = (number as u32) & !1,
                                    INFO_SQL_SUB_TYPE => column.sub_type = number as i32,
                                    INFO_SQL_SCALE => column.scale = number as i32,
                                    INFO_SQL_LENGTH => column.length = number as u32,
                                    INFO_SQL_FIELD if column.name.is_empty() => {
                                        column.name = String::from_utf8_lossy(value).into_owned();
                                    }
                                    INFO_SQL_ALIAS if !value.is_empty() => {
                                        column.name = String::from_utf8_lossy(value).into_owned();
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(None)
    }

    /// Whether every column the server announced has been described.
    pub fn is_complete(&self) -> bool {
        self.complete >= self.expected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::firebird::xdr::{Packet, Slice};

    fn column(sql_type: u32, sub_type: i32, scale: i32, length: u32) -> Column {
        Column {
            name: "c".into(),
            sql_type,
            sub_type,
            scale,
            length,
        }
    }

    fn one(column: &Column, wire: &[u8]) -> Value {
        let mut src = Slice::new(wire);
        match column.read(&mut src).unwrap() {
            Cell::Value(v) => {
                assert!(src.is_empty(), "unread bytes after {column:?}");
                v
            }
            other => panic!("expected a value, got {other:?}"),
        }
    }

    #[test]
    fn dates_and_times_count_from_firebirds_day_zero() {
        assert_eq!(format_date(0), "1858-11-17");
        assert_eq!(format_date(40_587), "1970-01-01");
        assert_eq!(format_date(60_436), "2024-05-06");
        assert_eq!(format_date(-678_575), "0001-01-01");
        assert_eq!(format_date(2_973_483), "9999-12-31");
        assert_eq!(format_time(0), "00:00:00");
        assert_eq!(format_time(((7 * 3600 + 8 * 60 + 9) * 10_000) + 1234), "07:08:09.1234");
        assert_eq!(format_time(((23 * 3600) * 10_000) + 5000), "23:00:00.5");
    }

    #[test]
    fn scaled_integers_are_exact() {
        assert_eq!(decimal(12345, -2), "123.45");
        assert_eq!(decimal(-5, -3), "-0.005");
        assert_eq!(decimal(0, -2), "0.00");
        assert_eq!(decimal(42, 0), "42");
        assert_eq!(decimal(7, 2), "700");
        assert_eq!(decimal(i128::MIN, -4), "-17014118346046923173168730371588410.5728");
        assert_eq!(integer(-12, 0), Value::Integer(-12));
        assert_eq!(integer(1 << 70, 0), Value::Decimal("1180591620717411303424".into()));
        assert_eq!(integer(1999, -2), Value::Decimal("19.99".into()));
    }

    #[test]
    fn values_decode_from_their_wire_form() {
        let mut int128 = Packet::new(0);
        int128.quad(&(-3i64).to_be_bytes()).quad(&0u64.to_be_bytes());
        let wire = int128.finish();
        assert_eq!(
            one(&column(SQL_INT128, 0, -2, 16), &wire[4..]),
            Value::Decimal(decimal(-3i128 << 64, -2))
        );
        assert_eq!(
            one(&column(SQL_SHORT, 0, 0, 2), &(-7i32).to_be_bytes()),
            Value::Integer(-7)
        );
        assert_eq!(
            one(&column(SQL_LONG, 0, -2, 4), &12_345i32.to_be_bytes()),
            Value::Decimal("123.45".into())
        );
        assert_eq!(
            one(&column(SQL_INT64, 0, 0, 8), &i64::MAX.to_be_bytes()),
            Value::Integer(i64::MAX)
        );
        assert_eq!(
            one(&column(SQL_FLOAT, 0, 0, 4), &1.1f32.to_be_bytes()),
            Value::Real(1.1)
        );
        assert_eq!(
            one(&column(SQL_DOUBLE, 0, 0, 8), &f64::INFINITY.to_be_bytes()),
            Value::Real(f64::INFINITY)
        );
        assert_eq!(
            one(&column(SQL_BOOLEAN, 0, 0, 1), &[1, 0, 0, 0]),
            Value::Text("true".into())
        );
        let mut ts = Vec::new();
        ts.extend_from_slice(&60_436i32.to_be_bytes());
        ts.extend_from_slice(&(((7 * 3600 + 8 * 60 + 9) * 10_000 + 1234) as u32).to_be_bytes());
        assert_eq!(
            one(&column(SQL_TIMESTAMP, 0, 0, 8), &ts),
            Value::Text("2024-05-06 07:08:09.1234".into())
        );
        // UTF8 CHAR(3) arrives as 12 bytes padded with spaces.
        let mut chars = b"ab".to_vec();
        chars.resize(12, b' ');
        assert_eq!(one(&column(SQL_TEXT, 4, 0, 12), &chars), Value::Text("ab ".into()));
        // VARCHAR: a length, the bytes, then padding to four.
        let mut varying = 6i32.to_be_bytes().to_vec();
        varying.extend_from_slice("héllo".as_bytes());
        varying.extend_from_slice(&[0, 0]);
        assert_eq!(
            one(&column(SQL_VARYING, 4, 0, 40), &varying),
            Value::Text("héllo".into())
        );
        // OCTETS are binary and show as a hex literal.
        assert_eq!(
            one(&column(SQL_TEXT, 1, 0, 2), &[0xDE, 0xAD, 0, 0]),
            Value::Text("X'DEAD'".into())
        );
        // A VARCHAR longer than its column is refused.
        let mut src = Slice::new(&[0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(column(SQL_VARYING, 4, 0, 4).read(&mut src).is_err());
    }

    #[test]
    fn time_zones_left_unconverted_still_read() {
        // 10:00 UTC at +02:00 (offset zone 1439 + 120).
        let units = 10 * 3600 * 10_000;
        assert_eq!(format_zoned(None, units, 1439 + 120, None), "12:00:00 +02:00");
        assert_eq!(
            format_zoned(Some(60_436), units, 1439 - 660, None),
            "2024-05-05 23:00:00 -11:00"
        );
        assert_eq!(format_zoned(None, units, 65_000, Some(60)), "11:00:00 +01:00");
        assert_eq!(
            format_zoned(None, units, 65_000, None),
            "10:00:00 UTC (time zone 65000)"
        );
    }

    #[test]
    fn rows_skip_nulls_by_bitmap() {
        let columns = [
            column(SQL_LONG, 0, 0, 4),
            column(SQL_VARYING, 4, 0, 16),
            column(SQL_BLOB, 1, 0, 8),
        ];
        // Bitmap: column 1 (the VARCHAR) is null; padded to four bytes.
        let mut wire = vec![0b0000_0010, 0, 0, 0];
        wire.extend_from_slice(&42i32.to_be_bytes());
        wire.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2]);
        let row = read_row(&mut Slice::new(&wire), &columns).unwrap();
        assert_eq!(
            row,
            [
                Cell::Value(Value::Integer(42)),
                Cell::Value(Value::Null),
                Cell::Blob {
                    id: [0, 0, 0, 1, 0, 0, 0, 2],
                    text: true
                },
            ]
        );
    }

    #[test]
    fn the_message_description_asks_for_each_column_as_described() {
        let blr = output_blr(&[column(SQL_VARYING, 4, 0, 40), column(SQL_LONG, 0, -2, 4)]);
        assert_eq!(blr, [5, 2, 4, 0, 4, 0, 38, 4, 0, 40, 0, 7, 0, 8, 0xFE, 7, 0, 255, 76]);
    }

    #[test]
    fn descriptions_read_columns_and_continue_when_cut_short() {
        let mut info = vec![INFO_SQL_STMT_TYPE, 4, 0, 1, 0, 0, 0];
        info.extend_from_slice(&[INFO_SQL_BIND, INFO_SQL_DESCRIBE_VARS, 4, 0, 0, 0, 0, 0]);
        info.extend_from_slice(&[INFO_SQL_SELECT, INFO_SQL_DESCRIBE_VARS, 4, 0, 2, 0, 0, 0]);
        // Type 497: INTEGER, nullable.
        info.extend_from_slice(&[INFO_SQL_SQLDA_SEQ, 1, 0, 1, INFO_SQL_TYPE, 4, 0, 0xF1, 1, 0, 0]);
        info.extend_from_slice(&[INFO_SQL_SCALE, 4, 0, 0xFE, 0xFF, 0xFF, 0xFF, INFO_SQL_LENGTH, 1, 0, 4]);
        info.extend_from_slice(&[INFO_SQL_FIELD, 2, 0, b'I', b'D', INFO_SQL_ALIAS, 0, 0]);
        info.extend_from_slice(&[INFO_SQL_DESCRIBE_END, INFO_TRUNCATED]);
        let mut description = Description::default();
        assert_eq!(description.read(&info).unwrap(), Some(2));
        assert_eq!(description.statement_type, 1);
        assert_eq!(description.inputs, 0);
        assert!(!description.is_complete());
        // The rest, as op_info_sql sends it.
        let mut rest = vec![INFO_SQL_SELECT, INFO_SQL_DESCRIBE_VARS, 4, 0, 2, 0, 0, 0];
        // Type 449: VARCHAR, nullable.
        rest.extend_from_slice(&[INFO_SQL_SQLDA_SEQ, 1, 0, 2, INFO_SQL_TYPE, 2, 0, 0xC1, 1]);
        rest.extend_from_slice(&[INFO_SQL_SUB_TYPE, 1, 0, 4, INFO_SQL_LENGTH, 1, 0, 40]);
        rest.extend_from_slice(&[INFO_SQL_FIELD, 1, 0, b'N', INFO_SQL_ALIAS, 4, 0, b'N', b'A', b'M', b'E']);
        rest.extend_from_slice(&[INFO_SQL_DESCRIBE_END, INFO_END]);
        assert_eq!(description.read(&rest).unwrap(), None);
        assert!(description.is_complete());
        assert_eq!(description.columns[0].name, "ID");
        assert_eq!(description.columns[0].sql_type, SQL_LONG);
        assert_eq!(description.columns[0].scale, -2);
        assert_eq!(description.columns[1].name, "NAME");
        assert_eq!(description.columns[1].type_name(), "VARCHAR");
        assert_eq!(
            continue_items(2)[..6],
            [INFO_SQL_SELECT, INFO_SQL_SQLDA_START, 2, 0, 2, 0]
        );
        // A sequence number past the announced count is refused.
        let bad = [
            INFO_SQL_SELECT,
            INFO_SQL_DESCRIBE_VARS,
            1,
            0,
            1,
            INFO_SQL_SQLDA_SEQ,
            1,
            0,
            5,
        ];
        assert!(Description::default().read(&bad).is_err());
    }

    #[test]
    fn type_names_follow_firebird() {
        assert_eq!(column(SQL_INT64, 0, -2, 8).type_name(), "NUMERIC(18,2)");
        assert_eq!(column(SQL_INT128, 0, 0, 16).type_name(), "INT128");
        assert_eq!(column(SQL_BLOB, 1, 0, 8).type_name(), "BLOB SUB_TYPE TEXT");
        assert_eq!(column(SQL_TEXT, 1, 0, 16).type_name(), "BINARY");
        assert_eq!(
            column(SQL_TIMESTAMP_TZ, 0, 0, 12).type_name(),
            "TIMESTAMP WITH TIME ZONE"
        );
    }
}
