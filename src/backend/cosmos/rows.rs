//! Cosmos DB results as rows and columns, read while each page arrives.
//!
//! A query returns JSON items: documents, projected objects, or the plain
//! values of `SELECT VALUE`. The top-level keys of the objects become the
//! columns, in the order first seen, with `id` first and Cosmos DB's system
//! properties (`_rid`, `_self`, `_etag`, `_attachments`, `_ts`) last; an item
//! that is not an object goes in one column named `value`. Whole numbers are
//! integers, other numbers reals, booleans `true`/`false`, and nested objects
//! and arrays compact JSON with their keys in the order sent. (D-032)
//!
//! Reading stops at the first item past the row cap, even inside one page
//! (a server may send more than it was asked for), or before the cells pass
//! 16 MiB, and the rest of the reply is dropped. (SAFE-005)

use std::collections::HashMap;
use std::fmt;
use std::io::Read;

use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::backend::{Result, ResultSet, Value};

/// Cell bytes kept for one result, counting 4 bytes for each absent value
/// so that a sparse result cannot build a huge grid of empty cells.
pub(super) const BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// Cosmos DB's system properties, shown after the documents' own fields.
const SYSTEM: [&str; 5] = ["_rid", "_self", "_etag", "_attachments", "_ts"];
/// Why reading stopped early; never shown, since `Grid::stopped` says so.
const STOP: &str = "gridpnt stopped reading at the cap";

/// The rows of one result, kept sparse while reading so that a field first
/// seen on the last page does not move every earlier cell.
pub(super) struct Grid {
    cap: usize,
    names: Vec<String>,
    /// The JSON types seen in each column, such as `string` and `null`.
    types: Vec<Vec<&'static str>>,
    index: HashMap<String, usize>,
    rows: Vec<Vec<(usize, Value)>>,
    bytes: usize,
    /// Set when reading ended before the results did.
    stopped: bool,
}

/// One cell while an item is read: its column, value and JSON type.
type Cell = (String, Value, &'static str);

impl Grid {
    pub fn new(cap: usize) -> Self {
        Grid {
            cap,
            names: Vec::new(),
            types: Vec::new(),
            index: HashMap::new(),
            rows: Vec::new(),
            bytes: 0,
            stopped: false,
        }
    }

    /// Items still wanted: up to the cap, plus the one that shows the
    /// result is cut off.
    pub fn missing(&self) -> usize {
        (self.cap + 1).saturating_sub(self.rows.len())
    }

    /// True once reading ended before the end of the results.
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// Mark the result as cut off, so the truncation is never silent.
    pub fn cut_off(&mut self) {
        self.stopped = true;
    }

    /// Keep one item, or stop when it is one past the row cap or would pass
    /// the byte cap. Returns false to stop reading.
    fn push(&mut self, cells: Vec<Cell>) -> bool {
        if self.rows.len() >= self.cap {
            self.stopped = true;
            return false;
        }
        // A key repeated in one object keeps its last value, as JSON parsers do.
        let mut row: Vec<Cell> = Vec::with_capacity(cells.len());
        for cell in cells {
            match row.iter().position(|(name, ..)| *name == cell.0) {
                Some(i) => row[i] = cell,
                None => row.push(cell),
            }
        }
        let new: Vec<&str> = row
            .iter()
            .map(|(name, ..)| name.as_str())
            .filter(|name| !self.index.contains_key(*name))
            .collect();
        let width = self.names.len() + new.len();
        let absent = new.len() * self.rows.len() + (width - row.len());
        let names: usize = new.iter().map(|name| name.len()).sum();
        let cells: usize = row.iter().map(|(_, value, _)| value_bytes(value)).sum();
        let used = self.bytes + names + 4 * absent + cells;
        if used > BYTE_LIMIT {
            self.stopped = true;
            return false;
        }
        self.bytes = used;
        let sparse = row
            .into_iter()
            .map(|(name, value, kind)| {
                let i = match self.index.get(&name) {
                    Some(&i) => i,
                    None => {
                        self.index.insert(name.clone(), self.names.len());
                        self.names.push(name);
                        self.types.push(Vec::new());
                        self.names.len() - 1
                    }
                };
                if !self.types[i].contains(&kind) {
                    self.types[i].push(kind);
                }
                (i, value)
            })
            .collect();
        self.rows.push(sparse);
        true
    }

    /// Column positions in display order: `id`, the other fields as first
    /// seen, then the system properties.
    fn order(&self) -> Vec<usize> {
        let id = self.names.iter().position(|name| name == "id");
        let system = |i: &usize| SYSTEM.contains(&self.names[*i].as_str());
        let others = (0..self.names.len()).filter(|i| Some(*i) != id);
        id.into_iter()
            .chain(others.clone().filter(|i| !system(i)))
            .chain(others.filter(system))
            .collect()
    }

    /// Column names and the JSON types seen, in display order, such as
    /// `("age", "number | null")`. For the catalog.
    pub fn fields(&self) -> Vec<(String, String)> {
        self.order()
            .into_iter()
            .map(|i| (self.names[i].clone(), self.types[i].join(" | ")))
            .collect()
    }

    pub fn finish(self) -> ResultSet {
        let order = self.order();
        let mut position = vec![0; order.len()];
        for (at, &i) in order.iter().enumerate() {
            position[i] = at;
        }
        let rows = self
            .rows
            .into_iter()
            .map(|sparse| {
                let mut row = vec![Value::Null; order.len()];
                for (i, value) in sparse {
                    row[position[i]] = value;
                }
                row
            })
            .collect();
        ResultSet {
            columns: order.iter().map(|&i| self.names[i].clone()).collect(),
            column_types: order.iter().map(|&i| self.types[i].join(" | ")).collect(),
            rows,
            truncated: self.stopped,
        }
    }
}

fn value_bytes(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Integer(_) | Value::Real(_) | Value::Blob(_) => 8,
        Value::Decimal(text) | Value::Text(text) => text.len().max(4),
    }
}

/// Read one page, `{"_rid": ..., "Documents": [items], "_count": n}`, into
/// `grid`, stopping as soon as `grid` stops.
pub(super) fn read_page(body: impl Read, grid: &mut Grid) -> Result<()> {
    if grid.stopped {
        return Ok(());
    }
    let mut reader = serde_json::Deserializer::from_reader(body);
    match (&mut reader).deserialize_map(PageVisitor(&mut *grid)) {
        Ok(()) => Ok(()),
        // Stopped on purpose at a cap: the rest of the page is not needed.
        Err(_) if grid.stopped => Ok(()),
        Err(e) if e.is_io() => {
            let text = e.to_string().to_ascii_lowercase();
            Err(if text.contains("timeout") || text.contains("timed out") {
                "request timed out".into()
            } else {
                format!("could not read the reply from Cosmos DB: {e}")
            })
        }
        Err(e) => Err(format!("[Cosmos bad_reply] the reply was not the expected JSON: {e}")),
    }
}

struct PageVisitor<'a>(&'a mut Grid);

impl<'de> Visitor<'de> for PageVisitor<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a page of Cosmos DB results")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if key == "Documents" {
                map.next_value_seed(Items(&mut *self.0))?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

/// The list of result items.
struct Items<'a>(&'a mut Grid);

impl<'de> DeserializeSeed<'de> for Items<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Items<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of results")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while seq.next_element_seed(Item(&mut *self.0))?.is_some() {}
        Ok(())
    }
}

/// One result item, kept in the grid as soon as it is read.
struct Item<'a>(&'a mut Grid);

impl<'de> DeserializeSeed<'de> for Item<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        let grid = self.0;
        // One past the cap: stop before reading the item at all.
        if grid.rows.len() >= grid.cap {
            grid.stopped = true;
            return Err(de::Error::custom(STOP));
        }
        let mut budget = Budget {
            left: BYTE_LIMIT.saturating_sub(grid.bytes),
            exceeded: false,
        };
        let cells = match d.deserialize_any(ItemVisitor(&mut budget)) {
            Ok(cells) => cells,
            Err(e) => {
                if budget.exceeded {
                    grid.stopped = true;
                }
                return Err(e);
            }
        };
        if grid.push(cells) {
            Ok(())
        } else {
            Err(de::Error::custom(STOP))
        }
    }
}

/// The bytes one item may still take, so that a huge value stops reading
/// while it is read instead of after it is held in memory.
struct Budget {
    left: usize,
    exceeded: bool,
}

impl Budget {
    fn spend<E: de::Error>(&mut self, bytes: usize) -> std::result::Result<(), E> {
        match self.left.checked_sub(bytes) {
            Some(left) => {
                self.left = left;
                Ok(())
            }
            None => {
                self.exceeded = true;
                Err(E::custom(STOP))
            }
        }
    }
}

/// An item: an object's fields, or one value for the `value` column.
struct ItemVisitor<'a>(&'a mut Budget);

impl ItemVisitor<'_> {
    fn single<E>(cell: std::result::Result<(Value, &'static str), E>) -> std::result::Result<Vec<Cell>, E> {
        cell.map(|(value, kind)| vec![("value".to_string(), value, kind)])
    }
}

impl<'de> Visitor<'de> for ItemVisitor<'_> {
    type Value = Vec<Cell>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Vec<Cell>, A::Error> {
        let mut cells = Vec::new();
        while let Some(name) = map.next_key::<String>()? {
            self.0.spend::<A::Error>(name.len())?;
            let (value, kind) = map.next_value_seed(CellSeed(&mut *self.0))?;
            cells.push((name, value, kind));
        }
        Ok(cells)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> std::result::Result<Vec<Cell>, A::Error> {
        Self::single(CellSeed(self.0).visit_seq(seq))
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> std::result::Result<Vec<Cell>, E> {
        Self::single(CellSeed(self.0).visit_bool(v))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> std::result::Result<Vec<Cell>, E> {
        Self::single(CellSeed(self.0).visit_i64(v))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> std::result::Result<Vec<Cell>, E> {
        Self::single(CellSeed(self.0).visit_u64(v))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Vec<Cell>, E> {
        Self::single(CellSeed(self.0).visit_f64(v))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Vec<Cell>, E> {
        Self::single(CellSeed(self.0).visit_str(v))
    }
    fn visit_unit<E: de::Error>(self) -> std::result::Result<Vec<Cell>, E> {
        Self::single(CellSeed(self.0).visit_unit())
    }
}

/// One value as a cell and its JSON type.
struct CellSeed<'a>(&'a mut Budget);

impl<'de> DeserializeSeed<'de> for CellSeed<'_> {
    type Value = (Value, &'static str);
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for CellSeed<'_> {
    type Value = (Value, &'static str);
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> std::result::Result<Self::Value, E> {
        self.0.spend::<E>(5)?;
        Ok((Value::Text(v.to_string()), "boolean"))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> std::result::Result<Self::Value, E> {
        self.0.spend::<E>(8)?;
        Ok((Value::Integer(v), "number"))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> std::result::Result<Self::Value, E> {
        self.0.spend::<E>(20)?;
        // Past i64, keep the exact digits rather than round them.
        Ok((
            i64::try_from(v).map_or_else(|_| Value::Decimal(v.to_string()), Value::Integer),
            "number",
        ))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Self::Value, E> {
        self.0.spend::<E>(8)?;
        Ok((Value::Real(v), "number"))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Self::Value, E> {
        self.0.spend::<E>(v.len())?;
        Ok((Value::Text(v.to_string()), "string"))
    }
    fn visit_unit<E: de::Error>(self) -> std::result::Result<Self::Value, E> {
        self.0.spend::<E>(4)?;
        Ok((Value::Null, "null"))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> std::result::Result<Self::Value, A::Error> {
        let mut out = String::new();
        JsonText {
            out: &mut out,
            budget: self.0,
        }
        .visit_seq(seq)?;
        Ok((Value::Text(out), "array"))
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<Self::Value, A::Error> {
        let mut out = String::new();
        JsonText {
            out: &mut out,
            budget: self.0,
        }
        .visit_map(map)?;
        Ok((Value::Text(out), "object"))
    }
}

/// Writes a nested value as compact JSON, keeping object keys in the order
/// sent, and stops once it passes the budget.
struct JsonText<'a> {
    out: &'a mut String,
    budget: &'a mut Budget,
}

impl JsonText<'_> {
    fn push<E: de::Error>(&mut self, text: &str) -> std::result::Result<(), E> {
        self.budget.spend::<E>(text.len())?;
        self.out.push_str(text);
        Ok(())
    }

    fn nested(&mut self) -> JsonText<'_> {
        JsonText {
            out: &mut *self.out,
            budget: &mut *self.budget,
        }
    }
}

impl<'de> DeserializeSeed<'de> for JsonText<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for JsonText<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E: de::Error>(mut self, v: bool) -> std::result::Result<(), E> {
        self.push(if v { "true" } else { "false" })
    }
    fn visit_i64<E: de::Error>(mut self, v: i64) -> std::result::Result<(), E> {
        self.push(&v.to_string())
    }
    fn visit_u64<E: de::Error>(mut self, v: u64) -> std::result::Result<(), E> {
        self.push(&v.to_string())
    }
    fn visit_f64<E: de::Error>(mut self, v: f64) -> std::result::Result<(), E> {
        // JSON input has no NaN or infinity, so every number has a JSON form.
        let text = serde_json::Number::from_f64(v).map_or_else(|| "null".to_string(), |n| n.to_string());
        self.push(&text)
    }
    fn visit_str<E: de::Error>(mut self, v: &str) -> std::result::Result<(), E> {
        let quoted = serde_json::to_string(v).map_err(E::custom)?;
        self.push(&quoted)
    }
    fn visit_unit<E: de::Error>(mut self) -> std::result::Result<(), E> {
        self.push("null")
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> std::result::Result<(), A::Error> {
        self.push::<A::Error>("[")?;
        let mut first = true;
        loop {
            // The comma goes in before the next element is read, and comes
            // out again if there was none.
            let mark = self.out.len();
            if !first {
                self.push::<A::Error>(",")?;
            }
            if seq.next_element_seed(self.nested())?.is_none() {
                self.out.truncate(mark);
                break;
            }
            first = false;
        }
        self.push("]")
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> std::result::Result<(), A::Error> {
        self.push::<A::Error>("{")?;
        let mut first = true;
        while let Some(key) = map.next_key::<String>()? {
            if !first {
                self.push::<A::Error>(",")?;
            }
            let quoted = serde_json::to_string(&key).map_err(<A::Error as de::Error>::custom)?;
            self.push::<A::Error>(&quoted)?;
            self.push::<A::Error>(":")?;
            map.next_value_seed(self.nested())?;
            first = false;
        }
        self.push("}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(pages: &[&str], cap: usize) -> ResultSet {
        let mut grid = Grid::new(cap);
        for page in pages {
            read_page(page.as_bytes(), &mut grid).unwrap();
        }
        grid.finish()
    }

    #[test]
    fn documents_become_typed_columns_with_id_first_and_system_fields_last() {
        let page = r#"{"_rid":"x","Documents":[
            {"name":"Ada","_rid":"r1","id":"1","age":36,"score":9.5,"ok":true,"tags":["a",{"z":1,"a":[]}],"_ts":1700000000},
            {"id":"2","nick":null,"big":18446744073709551615,"address":{"zip":"02139","city":"Cambridge"}}
        ],"_count":2}"#;
        let result = read(&[page], 10);
        assert_eq!(
            result.columns,
            [
                "id", "name", "age", "score", "ok", "tags", "nick", "big", "address", "_rid", "_ts"
            ]
        );
        assert_eq!(result.column_types[0], "string");
        assert_eq!(result.column_types[6], "null");
        assert_eq!(
            result.rows[0],
            [
                Value::Text("1".into()),
                Value::Text("Ada".into()),
                Value::Integer(36),
                Value::Real(9.5),
                Value::Text("true".into()),
                Value::Text(r#"["a",{"z":1,"a":[]}]"#.into()),
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Text("r1".into()),
                Value::Integer(1_700_000_000),
            ]
        );
        // Nested keys stay in the order sent, not sorted.
        assert_eq!(
            result.rows[1][8],
            Value::Text(r#"{"zip":"02139","city":"Cambridge"}"#.into())
        );
        assert_eq!(result.rows[1][7], Value::Decimal("18446744073709551615".into()));
        assert!(!result.truncated);
    }

    #[test]
    fn plain_values_go_in_one_value_column() {
        let result = read(&[r#"{"Documents":[42,"x",null,[1,2.5],{"value":1,"k":2}]}"#], 10);
        assert_eq!(result.columns, ["value", "k"]);
        assert_eq!(result.column_types[0], "number | string | null | array");
        assert_eq!(result.rows[0], [Value::Integer(42), Value::Null]);
        assert_eq!(result.rows[3][0], Value::Text("[1,2.5]".into()));
        assert_eq!(result.rows[4], [Value::Integer(1), Value::Integer(2)]);
    }

    #[test]
    fn reading_stops_one_item_past_the_cap_inside_a_page() {
        let items: Vec<String> = (0..50).map(|i| format!(r#"{{"i":{i}}}"#)).collect();
        // The page is cut off after the items: reading must not need the rest.
        let page = format!(r#"{{"Documents":[{}"#, items.join(","));
        let result = read(&[&page], 3);
        assert_eq!(result.rows.len(), 3);
        assert!(result.truncated);
        let exact = read(&[r#"{"Documents":[{"i":1},{"i":2}]}"#], 2);
        assert_eq!(exact.rows.len(), 2);
        assert!(!exact.truncated);
        // Two pages fill the same grid.
        let paged = read(&[r#"{"Documents":[{"i":1}]}"#, r#"{"Documents":[{"j":2}]}"#], 5);
        assert_eq!(paged.columns, ["i", "j"]);
        assert_eq!(paged.rows[1], [Value::Null, Value::Integer(2)]);
    }

    #[test]
    fn the_byte_cap_holds_for_huge_and_sparse_results() {
        let huge = format!(r#"{{"Documents":[{{"a":"{}"}}]}}"#, "x".repeat(BYTE_LIMIT + 1));
        let result = read(&[&huge], 10);
        assert!(result.rows.is_empty() && result.truncated);
        let nested = format!(r#"{{"Documents":[{{"a":["{}"]}}]}}"#, "x".repeat(BYTE_LIMIT));
        assert!(read(&[&nested], 10).truncated);
        // Every item with keys of its own: absent cells count too.
        let sparse: Vec<String> = (0..3000).map(|i| format!(r#"{{"k{i}":1}}"#)).collect();
        let result = read(&[&format!(r#"{{"Documents":[{}]}}"#, sparse.join(","))], 10_000);
        assert!(result.truncated && result.rows.len() < 3000);
        let cells: usize = result.rows.len() * result.columns.len();
        assert!(cells * 4 <= BYTE_LIMIT, "{cells}");
    }

    #[test]
    fn hostile_replies_are_errors_not_panics() {
        for body in [
            "",
            "[]",
            "{",
            r#"{"Documents":{}}"#,
            r#"{"Documents":[1,}"#,
            r#"{"Documents":null}"#,
        ] {
            let mut grid = Grid::new(10);
            assert!(read_page(body.as_bytes(), &mut grid).is_err(), "{body}");
        }
        let deep = format!(r#"{{"Documents":[{}{}]}}"#, "[".repeat(100_000), "]".repeat(100_000));
        assert!(read_page(deep.as_bytes(), &mut Grid::new(10)).is_err());
        // A repeated key keeps its last value.
        let result = read(&[r#"{"Documents":[{"a":1,"a":2}]}"#], 10);
        assert_eq!(result.rows, [vec![Value::Integer(2)]]);
        // A reply with no documents is an empty result.
        assert!(read(&[r#"{"_rid":"x","_count":0}"#], 10).rows.is_empty());
    }

    #[test]
    fn fields_list_names_and_types_in_display_order() {
        let mut grid = Grid::new(10);
        read_page(
            r#"{"Documents":[{"_etag":"e","b":1,"id":"x"},{"b":null}]}"#.as_bytes(),
            &mut grid,
        )
        .unwrap();
        assert_eq!(
            grid.fields(),
            [
                ("id".to_string(), "string".to_string()),
                ("b".to_string(), "number | null".to_string()),
                ("_etag".to_string(), "string".to_string())
            ]
        );
    }
}
