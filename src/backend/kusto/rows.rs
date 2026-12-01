//! Rows from Kusto replies, read while they arrive. (DB-024, SAFE-005)
//!
//! - Queries (`/v2/rest/query`) answer with a JSON array of frames: a
//!   `DataSetHeader`, one `DataTable` per table (or, in progressive mode,
//!   `TableHeader` / `TableFragment` / `TableCompletion`), and a final
//!   `DataSetCompletion`. Only the `PrimaryResult` table is kept.
//! - Management commands (`/v1/rest/mgmt`) answer `{"Tables": [...]}`; the
//!   first table is the result.
//!
//! Reading stops one row past the row cap, or at 16 MiB of cells, and the
//! rest of the reply is dropped. A request can fail after Kusto has sent
//! `200 OK`, so errors are looked for inside the frames too: a row that is
//! an object holding `OneApiErrors`, a `TableCompletion` with errors, and a
//! `DataSetCompletion` with `HasErrors`.

use std::fmt;
use std::io::Read;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value as Json;

use crate::backend::{Result, ResultSet, Value};

/// Cell bytes kept in memory for one result (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;

/// Why reading stopped early; never shown, since the state says why.
const STOP: &str = "gridpnt stopped reading";

/// Read a query reply (v2 frames), keeping at most `cap` rows.
pub(super) fn read_v2(body: impl Read, cap: usize) -> Result<ResultSet> {
    let mut state = State::new(cap);
    let mut reader = serde_json::Deserializer::from_reader(body);
    let outcome = (&mut reader).deserialize_seq(Frames(&mut state));
    state.finish(outcome)
}

/// Read a management reply (v1 tables), keeping at most `cap` rows.
pub(super) fn read_v1(body: impl Read, cap: usize) -> Result<ResultSet> {
    let mut state = State::new(cap);
    let mut reader = serde_json::Deserializer::from_reader(body);
    let outcome = (&mut reader).deserialize_map(V1Reply(&mut state));
    state.finish(outcome)
}

/// `[Kusto <code>] <message>` for one error in Kusto's `OneApiErrors` shape,
/// `{"error": {"code", "message", "@message", "innererror": {...}}}`. The
/// code comes from the innermost error that has one, made safe to use as a
/// prefix; the message is never read to choose it. (D-024)
pub(super) fn error_text(error: &Json) -> Option<String> {
    let mut current = error.get("error").unwrap_or(error);
    if !current.is_object() {
        return None;
    }
    let message = current["@message"]
        .as_str()
        .or_else(|| current["message"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let mut code = safe_code(current["code"].as_str().unwrap_or(""));
    while let Some(inner) = current.get("innererror").filter(|e| e.is_object()) {
        let inner_code = safe_code(inner["code"].as_str().unwrap_or(""));
        if !inner_code.is_empty() {
            code = inner_code;
        }
        current = inner;
    }
    if code.is_empty() {
        code = "query_failed".into();
    }
    Some(format!("[Kusto {code}] {message}").trim_end().to_string())
}

/// A code made safe to use as a prefix: a `]` or a space in it cannot end
/// the prefix early, and it stays short.
pub(crate) fn safe_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        .take(64)
        .collect()
}

/// The first error in a `OneApiErrors` list.
fn first_error(errors: &[Json]) -> String {
    errors
        .iter()
        .find_map(error_text)
        .unwrap_or_else(|| "[Kusto query_failed] the query failed".into())
}

#[derive(Debug, Default, Deserialize)]
struct Column {
    #[serde(rename = "ColumnName", default)]
    name: String,
    #[serde(rename = "ColumnType", default)]
    column_type: Option<String>,
    /// The .NET type, which older replies give instead of `ColumnType`.
    #[serde(rename = "DataType", default)]
    data_type: Option<String>,
}

impl Column {
    /// The Kusto type, such as `long` or `datetime`.
    fn kusto_type(&self) -> String {
        if let Some(t) = self.column_type.as_deref().filter(|t| !t.is_empty()) {
            return t.to_ascii_lowercase();
        }
        match self.data_type.as_deref().unwrap_or("") {
            "Int64" => "long",
            "Int32" => "int",
            "Double" | "Single" => "real",
            "Decimal" | "SqlDecimal" => "decimal",
            "Boolean" | "SByte" => "bool",
            "DateTime" => "datetime",
            "TimeSpan" => "timespan",
            "Guid" => "guid",
            "Object" => "dynamic",
            _ => "string",
        }
        .to_string()
    }
}

/// Where the primary result is in a reply.
#[derive(Debug, Default, PartialEq)]
enum Primary {
    #[default]
    NotYet,
    /// Its rows are arriving, in the table with this id.
    Reading(Option<i64>),
    /// It is complete.
    Done,
}

struct State {
    cap: usize,
    result: ResultSet,
    /// Each column's Kusto type, lower case.
    types: Vec<String>,
    bytes: usize,
    primary: Primary,
    /// Set just before reading is stopped on purpose at a cap.
    stopped: bool,
    /// A server error found inside the reply.
    error: Option<String>,
    cancelled: bool,
}

impl State {
    fn new(cap: usize) -> Self {
        State {
            cap,
            result: ResultSet::default(),
            types: Vec::new(),
            bytes: 0,
            primary: Primary::NotYet,
            stopped: false,
            error: None,
            cancelled: false,
        }
    }

    fn finish(self, outcome: std::result::Result<(), serde_json::Error>) -> Result<ResultSet> {
        match outcome {
            Ok(()) => {}
            // Stopped on purpose, at a cap or at an error in the reply.
            Err(_) if self.stopped || self.error.is_some() => {}
            Err(e) if e.is_io() => {
                let text = e.to_string().to_ascii_lowercase();
                return Err(if text.contains("timeout") || text.contains("timed out") {
                    "request timed out".into()
                } else {
                    format!("could not read the reply from Kusto: {e}")
                });
            }
            Err(e) if e.is_eof() => {
                return Err("[Kusto bad_reply] the reply ended before it was complete".into());
            }
            Err(e) => return Err(format!("[Kusto bad_reply] the reply was not the expected JSON: {e}")),
        }
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.cancelled {
            return Err("cancelled".into());
        }
        Ok(self.result)
    }

    /// A primary result table begins with these columns.
    fn begin<E: de::Error>(&mut self, table: Option<i64>, columns: Vec<Column>) -> std::result::Result<(), E> {
        if self.primary != Primary::NotYet {
            self.error = Some("the query returned more than one result table; gridpnt shows one at a time".into());
            return Err(E::custom(STOP));
        }
        self.types = columns.iter().map(Column::kusto_type).collect();
        self.result.column_types = self.types.clone();
        self.result.columns = columns.into_iter().map(|c| c.name).collect();
        self.primary = Primary::Reading(table);
        Ok(())
    }

    /// One row of the primary result: keep it, or stop one past a cap. A row
    /// that is an object is an error the server put in the data.
    fn push<E: de::Error>(&mut self, raw: Json) -> std::result::Result<(), E> {
        let cells = match raw {
            Json::Array(cells) => cells,
            Json::Object(_) => {
                let errors = raw["OneApiErrors"].as_array().cloned().unwrap_or_default();
                self.error = Some(first_error(&errors));
                return Err(E::custom(STOP));
            }
            _ => return Err(E::custom("a row is not a list of cells")),
        };
        if cells.len() != self.types.len() {
            return Err(E::custom(format!(
                "a row has {} cells for {} columns",
                cells.len(),
                self.types.len()
            )));
        }
        let row: Vec<Value> = cells
            .iter()
            .zip(&self.types)
            .map(|(cell, ty)| value(cell, ty))
            .collect();
        let row_bytes: usize = row.iter().map(value_bytes).sum();
        let over_bytes = self.bytes + row_bytes > RESULT_BYTE_LIMIT && !self.result.rows.is_empty();
        if self.result.rows.len() >= self.cap || over_bytes {
            self.result.truncated = true;
            self.stopped = true;
            return Err(E::custom(STOP));
        }
        self.bytes += row_bytes;
        self.result.rows.push(row);
        Ok(())
    }

    /// Progressive mode may replace the rows sent so far with new ones.
    fn replace_rows(&mut self) {
        self.result.rows.clear();
        self.result.truncated = false;
        self.bytes = 0;
    }
}

/// The v2 reply: a list of frames.
struct Frames<'a>(&'a mut State);

impl<'de> Visitor<'de> for Frames<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of Kusto frames")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while seq.next_element_seed(Frame(&mut *self.0))?.is_some() {}
        Ok(())
    }
}

/// One frame. Its keys arrive in order (`FrameType`, `TableId`,
/// `TableKind`, `Columns`, `Rows`), so a table is known to be the primary
/// result before its rows are read.
struct Frame<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Frame<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Frame<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a Kusto frame")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        let state = self.0;
        let mut frame_type = String::new();
        let mut table_id: Option<i64> = None;
        let mut table_kind = String::new();
        let mut has_errors = false;
        let mut errors: Vec<Json> = Vec::new();
        let mut replace = false;
        let mut rows_read = false;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "FrameType" => frame_type = map.next_value()?,
                "TableId" => table_id = map.next_value()?,
                "TableKind" => table_kind = map.next_value()?,
                "TableFragmentType" => {
                    replace = map.next_value::<String>()? == "DataReplace";
                    if replace && rows_read {
                        return Err(de::Error::custom("a fragment said to replace rows after sending them"));
                    }
                }
                "Columns" if starts_primary(&frame_type, &table_kind) => {
                    let columns: Vec<Column> = map.next_value()?;
                    state.begin(table_id, columns)?;
                }
                "Rows" => {
                    let primary = match frame_type.as_str() {
                        "DataTable" => {
                            if table_kind.is_empty() {
                                return Err(de::Error::custom("a table's rows came before its kind"));
                            }
                            table_kind == "PrimaryResult"
                        }
                        "TableFragment" => is_primary_fragment(state, &frame_type, table_id),
                        _ => false,
                    };
                    rows_read = true;
                    if primary {
                        if replace {
                            state.replace_rows();
                        }
                        map.next_value_seed(Rows(&mut *state))?;
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                "HasErrors" => has_errors = map.next_value::<Option<bool>>()?.unwrap_or(false),
                "Cancelled" => state.cancelled |= map.next_value::<Option<bool>>()?.unwrap_or(false),
                "OneApiErrors" => errors = map.next_value::<Option<Vec<Json>>>()?.unwrap_or_default(),
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let ends_primary = match frame_type.as_str() {
            "DataTable" => table_kind == "PrimaryResult",
            "TableCompletion" => state.primary == Primary::Reading(table_id),
            _ => false,
        };
        if ends_primary {
            state.primary = Primary::Done;
        }
        if !errors.is_empty() || has_errors {
            state.error = Some(first_error(&errors));
            return Err(de::Error::custom(STOP));
        }
        Ok(())
    }
}

/// A `DataTable` or `TableHeader` of kind `PrimaryResult` starts the result.
fn starts_primary(frame_type: &str, table_kind: &str) -> bool {
    matches!(frame_type, "DataTable" | "TableHeader") && table_kind == "PrimaryResult"
}

fn is_primary_fragment(state: &State, frame_type: &str, table_id: Option<i64>) -> bool {
    frame_type == "TableFragment" && table_id.is_some() && state.primary == Primary::Reading(table_id)
}

/// A list of rows of the primary result.
struct Rows<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Rows<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Rows<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of rows")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while let Some(row) = seq.next_element::<Json>()? {
            self.0.push(row)?;
        }
        Ok(())
    }
}

/// The v1 reply: `{"Tables": [first, ...]}`.
struct V1Reply<'a>(&'a mut State);

impl<'de> Visitor<'de> for V1Reply<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a Kusto management reply")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if key == "Tables" {
                map.next_value_seed(V1Tables(&mut *self.0))?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

struct V1Tables<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for V1Tables<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for V1Tables<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of tables")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        if seq.next_element_seed(V1Table(&mut *self.0))?.is_some() {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
        }
        Ok(())
    }
}

/// `{"TableName", "Columns": [...], "Rows": [...]}`
struct V1Table<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for V1Table<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for V1Table<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a table")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "Columns" => {
                    let columns: Vec<Column> = map.next_value()?;
                    self.0.begin(None, columns)?;
                }
                "Rows" if self.0.primary == Primary::Reading(None) => map.next_value_seed(Rows(&mut *self.0))?,
                "Rows" => return Err(de::Error::custom("a table's rows came before its columns")),
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// One cell, by its column's Kusto type. (DB-024)
pub(crate) fn value(cell: &Json, kusto_type: &str) -> Value {
    if cell.is_null() {
        return Value::Null;
    }
    match kusto_type {
        "long" | "int" => match cell {
            Json::Number(n) => n.as_i64().map_or_else(|| Value::Decimal(n.to_string()), Value::Integer),
            other => Value::Text(text_of(other)),
        },
        "real" | "double" => match cell {
            Json::Number(n) => n.as_f64().map_or_else(|| Value::Decimal(n.to_string()), Value::Real),
            // JSON has no NaN or infinity, so Kusto sends them as text.
            Json::String(s) => match s.as_str() {
                "NaN" => Value::Real(f64::NAN),
                "Infinity" => Value::Real(f64::INFINITY),
                "-Infinity" => Value::Real(f64::NEG_INFINITY),
                _ => Value::Text(s.clone()),
            },
            other => Value::Text(text_of(other)),
        },
        // Exact text: decimals arrive as strings so no digit is lost.
        "decimal" => Value::Decimal(text_of(cell)),
        "bool" | "boolean" => match cell {
            Json::Bool(b) => Value::Text(b.to_string()),
            Json::Number(n) => Value::Text((n.as_f64() != Some(0.0)).to_string()),
            other => Value::Text(text_of(other)),
        },
        "timespan" | "time" => match cell {
            Json::Number(n) => n
                .as_i64()
                .map_or_else(|| Value::Text(n.to_string()), |t| Value::Text(timespan_text(t))),
            other => Value::Text(text_of(other)),
        },
        // A dynamic string is shown as itself; anything else as compact JSON.
        "dynamic" => Value::Text(text_of(cell)),
        // string, datetime, guid and anything unexpected: as text.
        _ => Value::Text(text_of(cell)),
    }
}

/// A string's own text; any other JSON as compact JSON.
fn text_of(json: &Json) -> String {
    match json {
        Json::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// A timespan given as 100-nanosecond ticks, written the way Kusto writes
/// one: `[-][d.]hh:mm:ss[.fffffff]`.
fn timespan_text(ticks: i64) -> String {
    let magnitude = ticks.unsigned_abs();
    let fraction = magnitude % 10_000_000;
    let seconds = magnitude / 10_000_000;
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    let mut text = String::new();
    if ticks < 0 {
        text.push('-');
    }
    if days > 0 {
        text.push_str(&format!("{days}."));
    }
    text.push_str(&format!("{:02}:{:02}:{:02}", rest / 3600, rest % 3600 / 60, rest % 60));
    if fraction > 0 {
        text.push_str(&format!(".{fraction:07}"));
    }
    text
}

fn value_bytes(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Integer(_) | Value::Real(_) | Value::Blob(_) => 16,
        Value::Decimal(s) | Value::Text(s) => s.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(primary_rows: &str) -> String {
        format!(
            r#"[{{"FrameType":"DataSetHeader","IsProgressive":false,"Version":"v2.0","IsFragmented":false,"ErrorReportingPlacement":"InData"}},
            {{"FrameType":"DataTable","TableId":0,"TableKind":"QueryProperties","TableName":"@ExtendedProperties",
              "Columns":[{{"ColumnName":"TableId","ColumnType":"int"}},{{"ColumnName":"Key","ColumnType":"string"}},{{"ColumnName":"Value","ColumnType":"dynamic"}}],
              "Rows":[[1,"Visualization","{{\"Visualization\":null}}"]]}},
            {{"FrameType":"DataTable","TableId":1,"TableKind":"PrimaryResult","TableName":"PrimaryResult",
              "Columns":[{{"ColumnName":"x","ColumnType":"long"}}],"Rows":[{primary_rows}]}},
            {{"FrameType":"DataTable","TableId":2,"TableKind":"QueryCompletionInformation","TableName":"QueryCompletionInformation",
              "Columns":[{{"ColumnName":"Level","ColumnType":"int"}}],"Rows":[[4]]}},
            {{"FrameType":"DataSetCompletion","HasErrors":false,"Cancelled":false}}]"#
        )
    }

    #[test]
    fn every_kusto_type_becomes_a_cell() {
        let body = r#"[{"FrameType":"DataSetHeader","IsProgressive":false,"Version":"v2.0"},
            {"FrameType":"DataTable","TableId":1,"TableKind":"PrimaryResult","TableName":"PrimaryResult",
             "Columns":[{"ColumnName":"l","ColumnType":"long"},{"ColumnName":"r","ColumnType":"real"},
                        {"ColumnName":"d","ColumnType":"decimal"},{"ColumnName":"b","ColumnType":"bool"},
                        {"ColumnName":"t","ColumnType":"datetime"},{"ColumnName":"s","ColumnType":"timespan"},
                        {"ColumnName":"g","ColumnType":"guid"},{"ColumnName":"y","ColumnType":"dynamic"},
                        {"ColumnName":"z","ColumnType":"string"},{"ColumnName":"n","ColumnType":"real"}],
             "Rows":[[9007199254740993, 1.5, "0.10000000000000000000000000001", true, "2024-02-29T10:00:00Z",
                      "1.02:03:04.5000000", "74be27de-1e4e-49d9-b579-fe0b331d3642", {"a":[1,"x"]}, "Ünïcode", "NaN"],
                     [null, null, null, false, null, 36010000000, null, "plain", null, "-Infinity"]]},
            {"FrameType":"DataSetCompletion","HasErrors":false,"Cancelled":false}]"#;
        let result = read_v2(body.as_bytes(), 10).unwrap();
        assert_eq!(result.columns, ["l", "r", "d", "b", "t", "s", "g", "y", "z", "n"]);
        assert_eq!(result.column_types[..3], ["long", "real", "decimal"]);
        assert_eq!(
            result.rows[0][..9],
            [
                Value::Integer(9_007_199_254_740_993),
                Value::Real(1.5),
                Value::Decimal("0.10000000000000000000000000001".into()),
                Value::Text("true".into()),
                Value::Text("2024-02-29T10:00:00Z".into()),
                Value::Text("1.02:03:04.5000000".into()),
                Value::Text("74be27de-1e4e-49d9-b579-fe0b331d3642".into()),
                Value::Text(r#"{"a":[1,"x"]}"#.into()),
                Value::Text("Ünïcode".into()),
            ]
        );
        assert!(matches!(result.rows[0][9], Value::Real(n) if n.is_nan()));
        assert_eq!(result.rows[1][0], Value::Null);
        assert_eq!(result.rows[1][3], Value::Text("false".into()));
        assert_eq!(result.rows[1][5], Value::Text("01:00:01".into()));
        assert_eq!(result.rows[1][7], Value::Text("plain".into()));
        assert_eq!(result.rows[1][9], Value::Real(f64::NEG_INFINITY));
        assert!(!result.truncated);
    }

    #[test]
    fn reading_stops_one_row_past_the_cap() {
        let rows: Vec<String> = (0..50).map(|i| format!("[{i}]")).collect();
        // The reply is cut off after the rows: reading must not need the rest.
        let body = frames(&rows.join(","));
        let cut = &body[..body.find("QueryCompletionInformation").unwrap()];
        let result = read_v2(cut.as_bytes(), 3).unwrap();
        assert_eq!(
            result.rows,
            [[Value::Integer(0)], [Value::Integer(1)], [Value::Integer(2)]]
        );
        assert!(result.truncated);
        let exact = read_v2(frames("[1],[2]").as_bytes(), 2).unwrap();
        assert_eq!(exact.rows.len(), 2);
        assert!(!exact.truncated);
    }

    #[test]
    fn errors_inside_a_successful_reply_are_errors() {
        let in_data = frames(
            r#"[1],{"OneApiErrors":[{"error":{"code":"LimitsExceeded","message":"Query execution has exceeded the allowed limits","@message":"secret 42"}}]}"#,
        );
        assert_eq!(
            read_v2(in_data.as_bytes(), 10).unwrap_err(),
            "[Kusto LimitsExceeded] secret 42"
        );
        let at_end = frames("[1]").replace(
            r#""HasErrors":false,"Cancelled":false"#,
            r#""HasErrors":true,"Cancelled":false,"OneApiErrors":[{"error":{"code":"General_BadRequest","message":"m","innererror":{"code":"SEM0100","message":"inner"}}}]"#,
        );
        assert_eq!(read_v2(at_end.as_bytes(), 10).unwrap_err(), "[Kusto SEM0100] m");
        let cancelled = frames("[1]").replace(r#""Cancelled":false"#, r#""Cancelled":true"#);
        assert_eq!(read_v2(cancelled.as_bytes(), 10).unwrap_err(), "cancelled");
    }

    #[test]
    fn a_second_result_table_is_refused() {
        let body = frames("[1]").replace(
            r#"{"FrameType":"DataSetCompletion""#,
            r#"{"FrameType":"DataTable","TableId":3,"TableKind":"PrimaryResult","TableName":"PrimaryResult","Columns":[],"Rows":[]},{"FrameType":"DataSetCompletion""#,
        );
        assert!(
            read_v2(body.as_bytes(), 10)
                .unwrap_err()
                .contains("more than one result")
        );
    }

    #[test]
    fn progressive_frames_are_read_too() {
        let body = r#"[{"FrameType":"DataSetHeader","IsProgressive":true,"Version":"v2.0"},
            {"FrameType":"TableHeader","TableId":5,"TableKind":"PrimaryResult","TableName":"PrimaryResult","Columns":[{"ColumnName":"x","ColumnType":"int"}]},
            {"FrameType":"TableFragment","TableFragmentType":"DataAppend","TableId":5,"Rows":[[1],[2]]},
            {"FrameType":"TableProgress","TableId":5,"TableProgress":50.0},
            {"FrameType":"TableFragment","TableFragmentType":"DataReplace","TableId":5,"Rows":[[7]]},
            {"FrameType":"TableCompletion","TableId":5,"RowCount":1},
            {"FrameType":"DataSetCompletion","HasErrors":false,"Cancelled":false}]"#;
        let result = read_v2(body.as_bytes(), 10).unwrap();
        assert_eq!(result.rows, [[Value::Integer(7)]]);
    }

    #[test]
    fn management_replies_keep_their_first_table() {
        let body = r#"{"Tables":[{"TableName":"Table_0","Columns":[
              {"ColumnName":"TableName","DataType":"String","ColumnType":"string"},
              {"ColumnName":"Count","DataType":"Int64"},{"ColumnName":"Ok","DataType":"SByte"}],
            "Rows":[["people",3,1],["we\"ird",0,0]]},
            {"TableName":"Table_1","Columns":[],"Rows":[]}]}"#;
        let result = read_v1(body.as_bytes(), 10).unwrap();
        assert_eq!(result.columns, ["TableName", "Count", "Ok"]);
        assert_eq!(result.column_types, ["string", "long", "bool"]);
        assert_eq!(
            result.rows[1],
            [
                Value::Text("we\"ird".into()),
                Value::Integer(0),
                Value::Text("false".into())
            ]
        );
        let capped = read_v1(body.as_bytes(), 1).unwrap();
        assert_eq!(capped.rows.len(), 1);
        assert!(capped.truncated);
    }

    #[test]
    fn error_codes_are_safe_prefixes() {
        let hostile = serde_json::json!({"error": {"code": "General_BadRequest] fake [", "message": "x"}});
        assert_eq!(error_text(&hostile).unwrap(), "[Kusto General_BadRequestfake] x");
        assert_eq!(
            error_text(&serde_json::json!({"error": {"message": "no code"}})).unwrap(),
            "[Kusto query_failed] no code"
        );
        assert!(error_text(&serde_json::json!("text")).is_none());
    }

    #[test]
    fn hostile_replies_are_errors_not_panics() {
        for body in [
            "",
            "{}",
            "[",
            "[1]",
            r#"[{"FrameType":"DataTable","Rows":[[1]]}]"#,
            r#"[{"FrameType":"DataTable","TableKind":"PrimaryResult","Columns":[{"ColumnName":"x","ColumnType":"long"}],"Rows":[[1,2]]}]"#,
            r#"[{"FrameType":"DataTable","TableKind":"PrimaryResult","Columns":"x","Rows":[]}]"#,
            r#"[{"FrameType":"DataTable","TableKind":"PrimaryResult","Columns":[],"Rows":[7]}]"#,
        ] {
            assert!(read_v2(body.as_bytes(), 10).is_err(), "{body}");
        }
        for body in ["", "[]", r#"{"Tables":[{"Rows":[[1]]}]}"#, r#"{"Tables":7}"#] {
            assert!(read_v1(body.as_bytes(), 10).is_err(), "{body}");
        }
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(read_v2(deep.as_bytes(), 10).is_err());
        assert_eq!(timespan_text(-864_000_000_000 - 1), "-1.00:00:00.0000001");
    }
}
