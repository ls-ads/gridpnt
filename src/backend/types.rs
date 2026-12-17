use serde::{Deserialize, Serialize};

/// One cell of a result.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Real(f64),
    /// An exact decimal number, kept as the text the database sent.
    Decimal(String),
    Text(String),
    /// Binary data is not loaded; only its size in bytes is kept.
    Blob(usize),
}

/// Most bytes of cell values one result keeps in memory, whatever its row
/// cap. A result of very wide rows stops here and is marked truncated.
/// (PERF-003)
pub const RESULT_BYTE_BUDGET: usize = 16 * 1024 * 1024;

/// Roughly how much memory a cell holds. Binary data is never loaded.
pub fn value_bytes(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Integer(_) | Value::Real(_) | Value::Blob(_) => 16,
        Value::Decimal(s) | Value::Text(s) => s.len(),
    }
}

/// Keeps a result within its row cap and [`RESULT_BYTE_BUDGET`] as rows
/// arrive, so memory depends on the budget, not on how big the result
/// is. (PERF-003)
pub struct ResultBudget {
    row_cap: usize,
    bytes: usize,
}

impl ResultBudget {
    pub fn new(row_cap: usize) -> Self {
        ResultBudget { row_cap, bytes: 0 }
    }

    /// Adds `row` to `result` if it fits; otherwise marks the result
    /// truncated. The first row is always kept, however wide, so a single
    /// large value still shows. Returns whether the row was kept.
    pub fn keep(&mut self, result: &mut ResultSet, row: Vec<Value>) -> bool {
        let size: usize = row.iter().map(value_bytes).sum();
        let kept = result.rows.len();
        if kept >= self.row_cap || (kept > 0 && self.bytes + size > RESULT_BYTE_BUDGET) {
            result.truncated = true;
            return false;
        }
        self.bytes += size;
        result.rows.push(row);
        true
    }
}

/// Keeps `rows` in `result`, in order, within `row_cap` and
/// [`RESULT_BYTE_BUDGET`], marking the result truncated past either. Rows
/// past the budget are never built, since `rows` is read lazily. (PERF-003)
pub fn keep_within_budget(result: &mut ResultSet, rows: impl IntoIterator<Item = Vec<Value>>, row_cap: usize) {
    let mut budget = ResultBudget::new(row_cap);
    for row in rows {
        if !budget.keep(result, row) {
            break;
        }
    }
}

/// The rows a query produced, held in memory up to a row cap.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResultSet {
    pub columns: Vec<String>,
    /// Declared database type for each column, in the same order as `columns`.
    /// Empty string when the database does not report a type (e.g. a SQLite expression).
    pub column_types: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// True when the query had more rows than the cap allowed.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    Catalog,
    Schema,
    Table,
    View,
    Column,
}

/// One entry in the catalog tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogNode {
    pub name: String,
    pub kind: NodeKind,
    /// Extra text about the entry: a column's type, shown beside its
    /// name, or the comment on anything else, shown when it is selected.
    pub detail: String,
    pub has_children: bool,
}
