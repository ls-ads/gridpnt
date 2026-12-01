//! Convert the supported BSON constructors and their Extended JSON spellings.
use super::{Bson, Document, Result};
use crate::backend::mongodb::scalar;

const INVALID: &str = "invalid or unsupported BSON literal";

/// The constructors the shell form may call for a value. `new Date(...)`
/// is read as `ISODate(...)`.
pub(crate) const HELPERS: &[&str] = &[
    "ObjectId",
    "ISODate",
    "NumberLong",
    "NumberInt",
    "NumberDecimal",
    "UUID",
    "Timestamp",
];

/// The Extended JSON wrappers read as typed values: an object with one of
/// these as its only key.
pub(crate) const EXTENDED_JSON: &[&str] = &[
    "$oid",
    "$date",
    "$numberInt",
    "$numberLong",
    "$numberDouble",
    "$numberDecimal",
    "$timestamp",
    "$regularExpression",
    "$binary",
    "$minKey",
    "$maxKey",
    "$undefined",
    "$symbol",
    "$dbPointer",
    "$uuid",
];

fn int(v: &Bson) -> Option<i64> {
    v.integer().or_else(|| v.text()?.parse().ok())
}
fn uint(v: &Bson) -> Option<u32> {
    u32::try_from(v.integer()?).ok()
}

pub(super) fn regex(pattern: String, flags: &str) -> Result<Bson> {
    if pattern
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(INVALID);
    }
    let mut options = String::new();
    for c in "ilmsux".chars() {
        if flags.contains(c) {
            options.push(c);
        }
    }
    if flags.len() != options.len() {
        return Err("invalid regex flags");
    }
    Ok(Bson::Regex(pattern, options))
}

pub(super) fn helper(name: &str, args: &[Bson]) -> Result<Bson> {
    if !HELPERS.contains(&name) {
        return Err(INVALID);
    }
    let value = match (name, args) {
        ("ObjectId", [Bson::String(s)]) => scalar::hex(s).map(Bson::ObjectId),
        ("ISODate", [Bson::String(s)]) => scalar::date(s).map(Bson::Date),
        ("NumberLong", [v]) => int(v).map(Bson::Long),
        ("NumberInt", [v]) => int(v).and_then(|i| i32::try_from(i).ok()).map(Bson::Int),
        ("NumberDecimal", [Bson::String(s)]) => scalar::decimal(s).map(Bson::Decimal),
        ("UUID", [Bson::String(s)]) if s.len() == 36 && [8, 13, 18, 23].iter().all(|i| s.as_bytes()[*i] == b'-') => {
            scalar::hex::<16>(&s.replace('-', "")).map(|v| Bson::Binary(4, v.into()))
        }
        ("Timestamp", [time, inc]) => Some(Bson::Timestamp {
            time: uint(time).ok_or(INVALID)?,
            increment: uint(inc).ok_or(INVALID)?,
        }),
        _ => None,
    };
    value.ok_or(INVALID)
}

pub(super) fn extended(doc: Document) -> Result<Bson> {
    let [(key, v)] = doc.0.as_slice() else {
        return Ok(Bson::Doc(doc));
    };
    if !EXTENDED_JSON.contains(&key.as_str()) {
        return Ok(Bson::Doc(doc));
    }
    let result = match key.as_str() {
        "$oid" => Bson::ObjectId(scalar::hex(v.text().ok_or(INVALID)?).ok_or(INVALID)?),
        "$date" => Bson::Date(match v {
            Bson::Long(ms) => *ms,
            Bson::String(s) => scalar::date(s).ok_or(INVALID)?,
            _ => return Err(INVALID),
        }),
        "$numberInt" => Bson::Int(v.text().ok_or(INVALID)?.parse().map_err(|_| INVALID)?),
        "$numberLong" => Bson::Long(v.text().ok_or(INVALID)?.parse().map_err(|_| INVALID)?),
        "$numberDouble" => Bson::Double(v.text().ok_or(INVALID)?.parse().map_err(|_| INVALID)?),
        "$numberDecimal" => Bson::Decimal(scalar::decimal(v.text().ok_or(INVALID)?).ok_or(INVALID)?),
        "$timestamp" => {
            let d = v.document().filter(|d| d.0.len() == 2).ok_or(INVALID)?;
            Bson::Timestamp {
                time: d.get("t").and_then(uint).ok_or(INVALID)?,
                increment: d.get("i").and_then(uint).ok_or(INVALID)?,
            }
        }
        "$regularExpression" => {
            let d = v.document().filter(|d| d.0.len() == 2).ok_or(INVALID)?;
            regex(
                d.text("pattern").ok_or(INVALID)?.into(),
                d.text("options").ok_or(INVALID)?,
            )?
        }
        "$binary" => {
            let d = v.document().filter(|d| d.0.len() == 2).ok_or(INVALID)?;
            let [subtype] = scalar::hex(d.text("subType").ok_or(INVALID)?).ok_or(INVALID)?;
            let data = scalar::base64(d.text("base64").ok_or(INVALID)?).ok_or(INVALID)?;
            if subtype == 4 && data.len() != 16 {
                return Err(INVALID);
            }
            Bson::Binary(subtype, data)
        }
        "$minKey" if v.integer() == Some(1) => Bson::Min,
        "$maxKey" if v.integer() == Some(1) => Bson::Max,
        "$undefined" if *v == Bson::Bool(true) => Bson::Undefined,
        "$minKey" | "$maxKey" | "$undefined" => return Err(INVALID),
        "$symbol" => Bson::Symbol(v.text().ok_or(INVALID)?.to_owned()),
        "$dbPointer" => {
            let pointer = v.document().filter(|d| d.0.len() == 2).ok_or(INVALID)?;
            let Some(Bson::ObjectId(id)) = pointer.get("$id") else {
                return Err(INVALID);
            };
            Bson::DbPointer(pointer.text("$ref").ok_or(INVALID)?.to_owned(), *id)
        }
        "$uuid" => return helper("UUID", std::slice::from_ref(v)),
        _ => return Ok(Bson::Doc(doc)),
    };
    Ok(result)
}
