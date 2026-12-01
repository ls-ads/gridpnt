//! A page of SOQL results, read as it arrives, and records as rows.
//!
//! - A page is `{"totalSize", "done", "nextRecordsUrl", "records": [...]}`.
//!   Its records are read one at a time and reading stops once the page has
//!   given the rows still wanted, so a 2,000-record page costs no more than
//!   the rows shown. (SAFE-005)
//! - Keys keep the order Salesforce sent them, which is the order of the
//!   SELECT list (a parsed `serde_json` object would sort them).
//! - As rows: each record's `attributes` go; a parent relationship's fields
//!   become dotted columns (`Owner.Name`); a child relationship subquery's
//!   records, and compound fields such as an address, are one JSON cell.

use std::cell::Cell;
use std::fmt;
use std::io::{BufReader, Read};
use std::rc::Rc;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value as Json;

use crate::backend::enterprise::rows::BYTE_LIMIT;
use crate::backend::{Result, ResultSet, Value, documents};

/// Reply bytes read from one page before reading stops early.
const RAW_LIMIT: usize = 64 * 1024 * 1024;
const STOP: &str = "gridpnt stopped reading at the cap";

/// A JSON value whose objects keep their keys in the order sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    Value(Json),
    Object(Vec<(String, Field)>),
    List(Vec<Field>),
}

impl Field {
    fn get(&self, key: &str) -> Option<&Field> {
        match self {
            Field::Object(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Compact JSON in the order sent, without Salesforce's `attributes`.
    fn json_text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            Field::Value(value) => out.push_str(&value.to_string()),
            Field::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Field::Object(pairs) => {
                out.push('{');
                let mut first = true;
                for (key, value) in pairs.iter().filter(|(k, _)| k != "attributes") {
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    out.push_str(&Json::from(key.as_str()).to_string());
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }
}

impl<'de> Deserialize<'de> for Field {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_any(FieldVisitor)
    }
}

struct FieldVisitor;

impl<'de> Visitor<'de> for FieldVisitor {
    type Value = Field;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Field, A::Error> {
        let mut pairs = Vec::new();
        while let Some(pair) = map.next_entry::<String, Field>()? {
            pairs.push(pair);
        }
        Ok(Field::Object(pairs))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Field, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<Field>()? {
            items.push(item);
        }
        Ok(Field::List(items))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Field, E> {
        Ok(Field::Value(Json::from(v)))
    }
    fn visit_string<E: de::Error>(self, v: String) -> std::result::Result<Field, E> {
        Ok(Field::Value(Json::from(v)))
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> std::result::Result<Field, E> {
        Ok(Field::Value(Json::from(v)))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> std::result::Result<Field, E> {
        Ok(Field::Value(Json::from(v)))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> std::result::Result<Field, E> {
        Ok(Field::Value(Json::from(v)))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Field, E> {
        Ok(Field::Value(Json::from(v)))
    }
    fn visit_unit<E: de::Error>(self) -> std::result::Result<Field, E> {
        Ok(Field::Value(Json::Null))
    }
    fn visit_none<E: de::Error>(self) -> std::result::Result<Field, E> {
        Ok(Field::Value(Json::Null))
    }
}

/// One page of a query's results.
#[derive(Debug, Default)]
pub struct Page {
    pub total_size: u64,
    pub done: bool,
    /// Where the next page is, as Salesforce wrote it.
    pub next: Option<String>,
    pub records: Vec<Field>,
    /// Reading stopped before the page's last record.
    pub stopped: bool,
}

/// Read a page from `body`, keeping at most `room` records. A timeout while
/// reading is the "request timed out" `enterprise::http::run` reports as
/// the caller's own.
pub fn read(body: impl Read, room: usize) -> Result<Page> {
    let bytes = Rc::new(Cell::new(0));
    let counted = Counted {
        inner: body,
        bytes: Rc::clone(&bytes),
    };
    let mut page = Page::default();
    let mut reader = serde_json::Deserializer::from_reader(BufReader::new(counted));
    let outcome = (&mut reader).deserialize_map(PageVisitor {
        page: &mut page,
        room,
        bytes,
    });
    match outcome {
        Ok(()) => Ok(page),
        Err(_) if page.stopped => Ok(page),
        Err(e) if e.is_io() => {
            let text = e.to_string().to_ascii_lowercase();
            Err(if text.contains("timeout") || text.contains("timed out") {
                "request timed out".into()
            } else {
                format!("could not read the reply from Salesforce: {e}")
            })
        }
        Err(e) => Err(format!(
            "[Salesforce bad_reply] the reply was not a page of records: {e}"
        )),
    }
}

struct Counted<R> {
    inner: R,
    bytes: Rc<Cell<usize>>,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes.set(self.bytes.get() + n);
        Ok(n)
    }
}

struct PageVisitor<'a> {
    page: &'a mut Page,
    room: usize,
    bytes: Rc<Cell<usize>>,
}

impl<'de> Visitor<'de> for PageVisitor<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a page of query results")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "totalSize" => self.page.total_size = map.next_value::<Json>()?.as_u64().unwrap_or(0),
                "done" => self.page.done = map.next_value::<Json>()?.as_bool().unwrap_or(true),
                "nextRecordsUrl" => self.page.next = map.next_value::<Json>()?.as_str().map(str::to_string),
                "records" => map.next_value_seed(Records {
                    page: &mut *self.page,
                    room: self.room,
                    bytes: Rc::clone(&self.bytes),
                })?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

struct Records<'a> {
    page: &'a mut Page,
    room: usize,
    bytes: Rc<Cell<usize>>,
}

impl<'de> DeserializeSeed<'de> for Records<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Records<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of records")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        loop {
            // Enough rows (the caller asks for one past the cap), or a
            // reply so large that the rest is left unread.
            let full =
                self.page.records.len() >= self.room || (self.bytes.get() > RAW_LIMIT && !self.page.records.is_empty());
            if full {
                self.page.stopped = true;
                return Err(de::Error::custom(STOP));
            }
            match seq.next_element::<Field>()? {
                Some(record) => self.page.records.push(record),
                None => return Ok(()),
            }
        }
    }
}

/// At most `cap` records as rows; `truncated` when there were more.
pub fn table(records: &[Field], cap: usize) -> ResultSet {
    let flat: Vec<Vec<(String, Json)>> = records.iter().take(cap).map(flatten_record).collect();
    let mut columns: Vec<String> = Vec::new();
    for (name, _) in flat.iter().flatten() {
        if !columns.contains(name) {
            columns.push(name.clone());
        }
    }
    // A parent that is null in one record and not in another: its dotted
    // fields say it all.
    let dotted: Vec<String> = columns.iter().filter(|c| c.contains('.')).cloned().collect();
    columns.retain(|c| !dotted.iter().any(|d| d.starts_with(&format!("{c}."))));
    let mut result = ResultSet {
        column_types: vec![String::new(); columns.len()],
        truncated: records.len() > cap,
        ..ResultSet::default()
    };
    let mut bytes = 0;
    for record in &flat {
        if bytes > BYTE_LIMIT {
            result.truncated = true;
            break;
        }
        let row: Vec<Value> = columns
            .iter()
            .map(|c| {
                record
                    .iter()
                    .find(|(k, _)| k == c)
                    .map_or(Value::Null, |(_, v)| documents::cell(v))
            })
            .collect();
        bytes += row
            .iter()
            .map(|v| match v {
                Value::Text(s) | Value::Decimal(s) => s.len(),
                _ => 8,
            })
            .sum::<usize>();
        result.rows.push(row);
    }
    result.columns = columns;
    result
}

fn flatten_record(record: &Field) -> Vec<(String, Json)> {
    let mut out = Vec::new();
    if let Field::Object(pairs) = record {
        flatten("", pairs, &mut out);
    }
    out
}

fn flatten(prefix: &str, pairs: &[(String, Field)], out: &mut Vec<(String, Json)>) {
    for (key, value) in pairs {
        if key == "attributes" {
            continue;
        }
        let name = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            // A parent relationship: a record of its own.
            Field::Object(inner) if value.get("attributes").is_some() => flatten(&name, inner, out),
            // A child relationship subquery: its records, as JSON.
            Field::Object(_) if value.get("records").is_some() && value.get("totalSize").is_some() => {
                let records = value.get("records").map_or_else(|| "[]".into(), Field::json_text);
                out.push((name, Json::String(records)));
            }
            Field::Value(scalar) => out.push((name, scalar.clone())),
            // A compound field (an address, a location) or a list.
            other => out.push((name, Json::String(other.json_text()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"{"totalSize": 3, "done": false, "nextRecordsUrl": "/services/data/v62.0/query/01gX-2",
        "records": [
          {"attributes": {"type": "Contact", "url": "/x"}, "Name": "Ada", "Owner": {"attributes": {"type": "User"}, "Name": "Lin", "Email": "l@x"},
           "Cases": {"totalSize": 1, "done": true, "records": [{"attributes": {"type": "Case"}, "Subject": "Help", "Id": "500"}]},
           "MailingAddress": {"street": "1 Main", "city": "Oslo"}, "Score__c": 9.5},
          {"attributes": {"type": "Contact"}, "Name": "Bo", "Owner": null, "Cases": null, "MailingAddress": null, "Score__c": 2},
          {"attributes": {"type": "Contact"}, "Name": "Cy", "Owner": null, "Cases": null, "MailingAddress": null, "Score__c": null}
        ]}"#;

    #[test]
    fn records_keep_the_select_order_and_flatten_parents() {
        let page = read(PAGE.as_bytes(), 10).unwrap();
        assert_eq!((page.total_size, page.done, page.stopped), (3, false, false));
        assert_eq!(page.next.as_deref(), Some("/services/data/v62.0/query/01gX-2"));
        let rs = table(&page.records, 10);
        assert_eq!(
            rs.columns,
            [
                "Name",
                "Owner.Name",
                "Owner.Email",
                "Cases",
                "MailingAddress",
                "Score__c"
            ]
        );
        assert_eq!(
            rs.rows[0],
            [
                Value::Text("Ada".into()),
                Value::Text("Lin".into()),
                Value::Text("l@x".into()),
                Value::Text(r#"[{"Subject":"Help","Id":"500"}]"#.into()),
                Value::Text(r#"{"street":"1 Main","city":"Oslo"}"#.into()),
                Value::Real(9.5),
            ]
        );
        assert_eq!(rs.rows[1][1], Value::Null);
        assert_eq!(rs.rows[1][5], Value::Integer(2));
        assert!(!rs.truncated);
        let capped = table(&page.records, 2);
        assert_eq!((capped.rows.len(), capped.truncated), (2, true));
    }

    #[test]
    fn reading_stops_once_the_rows_wanted_have_come() {
        let page = read(PAGE.as_bytes(), 1).unwrap();
        assert_eq!((page.records.len(), page.stopped), (1, true));
        let page = read(PAGE.as_bytes(), 3).unwrap();
        assert_eq!(page.records.len(), 3);
        let error = read(&b"{\"records\": [1, 2"[..], 10).unwrap_err();
        assert!(error.starts_with("[Salesforce bad_reply]"), "{error}");
    }
}
