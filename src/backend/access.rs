//! Microsoft Access files (`.mdb`, `.accdb`) through the mdbtools programs.
//! (DB-050)
//!
//! mdbtools reads Access files without Access: `mdb-tables` lists a file's
//! tables, `mdb-schema` describes one, and `mdb-export` writes one as CSV.
//! A query runs in an in-memory SQLite database holding only the tables the
//! query names, loaded from that CSV with every value bound as a parameter
//! (nothing from the file is ever run as SQL) and then held read-only like
//! any SQLite file. So Access data gets full SQL (joins, aggregates, window
//! functions), and the Access file itself is only ever read. (SAFE-002,
//! SAFE-004)
//!
//! mdb-export quotes text, dates and binary data and leaves numbers bare,
//! so the quoting gives a value's type: a bare number is an integer or a
//! real, a bare empty field is NULL, and anything quoted is text (dates in
//! ISO 8601, binary data as hex).

use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use rusqlite::types::Value as Sql;

use super::csv::{self, Output};
use super::duckdb::mentions;
use super::sqlite::Sqlite;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, process};
use crate::guard::{self, QueryLanguage};

/// CSV read from mdb-export for one query, across its tables.
const LOAD_LIMIT: usize = 256 * 1024 * 1024;
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
const NOT_INSTALLED: &str = "[Access no_mdbtools] reading Access files needs the mdbtools programs \
(apt install mdbtools, dnf install mdbtools, brew install mdbtools)";

pub struct Access {
    path: PathBuf,
    label: String,
    /// Where the mdbtools programs are, if not on `PATH`.
    tools: Option<PathBuf>,
    /// The file's tables, listed when opening.
    tables: Vec<String>,
    cancelled: Arc<AtomicBool>,
    /// The SQLite query running now, so a cancel can interrupt it.
    running: Arc<Mutex<Option<rusqlite::InterruptHandle>>>,
}

/// Whether `path` names an Access file, by its extension.
pub fn recognizes(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mdb") || e.eq_ignore_ascii_case("accdb"))
}

impl Access {
    /// Open `path` with the mdbtools programs in `tools` (or on `PATH`).
    pub fn open(path: &Path, tools: Option<&Path>) -> Result<Self> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        if !path.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        let mut access = Access {
            label: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path,
            tools: tools.map(Path::to_path_buf),
            tables: Vec::new(),
            cancelled: Arc::default(),
            running: Arc::default(),
        };
        // Listing the tables proves mdbtools can read the file.
        access.tables = access
            .text("mdb-tables", &["-1"], &[], CATALOG_TIMEOUT)?
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        Ok(access)
    }

    pub fn with_label(mut self, label: String) -> Self {
        self.label = label;
        self
    }

    fn command(&self, program: &str) -> Result<Command> {
        match &self.tools {
            Some(dir) => crate::host_program::command(dir.join(program)),
            None => crate::host_program::command(program),
        }
        .map_err(spawn_error)
    }

    /// Run an mdbtools program on the file and keep its output, bounded.
    fn text(&self, program: &str, options: &[&str], after: &[&str], timeout: Duration) -> Result<String> {
        let mut command = self.command(program)?;
        command.args(options).arg(&self.path).args(after);
        let started = Instant::now();
        self.cancelled.store(false, Ordering::SeqCst);
        let cancelled = Arc::clone(&self.cancelled);
        let mut text = String::new();
        process::run(
            command,
            None,
            || remaining(&cancelled, started, timeout),
            spawn_error,
            "mdbtools",
            |mut stdout: BufReader<&mut ChildStdout>| {
                (&mut stdout)
                    .take(16 * 1024 * 1024)
                    .read_to_string(&mut text)
                    .map_err(|e| format!("could not read mdbtools' output: {e}"))?;
                Ok(Output::default())
            },
        )
        .map_err(|e| mdb_error(&e))?;
        Ok(text)
    }

    /// Load `table` into `conn` from mdb-export's CSV.
    fn load(
        &self,
        conn: &Connection,
        table: &str,
        budget: &mut usize,
        started: Instant,
        timeout: Duration,
    ) -> Result<()> {
        let mut command = self.command("mdb-export")?;
        command
            .args(["-D", "%Y-%m-%d", "-T", "%Y-%m-%d %H:%M:%S", "-b", "hex"])
            .arg(&self.path)
            .arg(table);
        let cancelled = Arc::clone(&self.cancelled);
        process::run(
            command,
            None,
            || remaining(&cancelled, started, timeout),
            spawn_error,
            "mdbtools",
            |stdout: BufReader<&mut ChildStdout>| {
                let mut bytes = stdout.bytes();
                let header = csv::record(&mut bytes, budget)
                    .map_err(too_large)?
                    .ok_or_else(|| format!("[Access mdbtools] mdb-export printed nothing for `{table}`"))?;
                let columns: Vec<String> = header.into_iter().map(|field| quote(&field.text)).collect();
                conn.execute_batch(&format!("CREATE TABLE {} ({})", quote(table), columns.join(", ")))
                    .map_err(|e| format!("[Access load] {e}"))?;
                let marks = vec!["?"; columns.len()].join(", ");
                let mut insert = conn
                    .prepare(&format!("INSERT INTO {} VALUES ({marks})", quote(table)))
                    .map_err(|e| format!("[Access load] {e}"))?;
                while let Some(record) = csv::record(&mut bytes, budget).map_err(too_large)? {
                    let mut values: Vec<Sql> = record.into_iter().map(value).collect();
                    values.resize(columns.len(), Sql::Null);
                    insert
                        .execute(rusqlite::params_from_iter(values))
                        .map_err(|e| format!("[Access load] {e}"))?;
                }
                Ok(Output::default())
            },
        )
        .map_err(|e| mdb_error(&e))?;
        Ok(())
    }

    /// The columns of `table`, from mdb-schema's SQLite description.
    fn columns(&self, table: &str) -> Result<Vec<CatalogNode>> {
        let schema = self.text("mdb-schema", &["-T", table], &["sqlite"], CATALOG_TIMEOUT)?;
        Ok(schema_columns(&schema)
            .into_iter()
            .map(|(name, kind)| CatalogNode {
                name,
                kind: NodeKind::Column,
                detail: kind.to_ascii_lowercase(),
                has_children: false,
            })
            .collect())
    }
}

fn remaining(cancelled: &AtomicBool, started: Instant, timeout: Duration) -> Result<Duration> {
    if cancelled.load(Ordering::SeqCst) {
        return Err("cancelled".into());
    }
    timeout
        .checked_sub(started.elapsed())
        .ok_or_else(|| format!("timed out after {} s", timeout.as_secs()))
}

fn spawn_error(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::NotFound {
        NOT_INSTALLED.into()
    } else {
        format!("[Access mdbtools] cannot start mdbtools: {error}")
    }
}

/// mdbtools' own complaints get a fixed prefix; gridpnt's messages
/// (cancelled, timed out, not installed) pass as they are.
fn mdb_error(error: &str) -> String {
    if error.starts_with('[') || error == "cancelled" || error.starts_with("timed out") {
        error.to_string()
    } else {
        format!("[Access mdbtools] {}", error.lines().next().unwrap_or("").trim())
    }
}

fn too_large(error: String) -> String {
    if error.contains("byte limit") {
        "[Access too_large] the tables this query names are too large to load (256 MiB)".into()
    } else {
        format!("[Access bad_export] {error}")
    }
}

/// A value by its quoting: bare numbers are numbers, a bare empty field is
/// NULL, quoted text stays text.
fn value(field: csv::Field) -> Sql {
    if field.quoted {
        return Sql::Text(field.text);
    }
    if field.text.is_empty() {
        return Sql::Null;
    }
    if let Ok(n) = field.text.parse::<i64>() {
        return Sql::Integer(n);
    }
    match field.text.parse::<f64>() {
        Ok(x) if x.is_finite() => Sql::Real(x),
        _ => Sql::Text(field.text),
    }
}

/// A double-quoted SQLite identifier.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Column names and types from mdb-schema's `CREATE TABLE` for SQLite: each
/// column on a line of its own, its name in backticks.
fn schema_columns(schema: &str) -> Vec<(String, String)> {
    schema
        .lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix('`')?;
            let (name, after) = rest.split_once('`')?;
            let kind = after
                .trim()
                .trim_end_matches(',')
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(',');
            Some((name.to_string(), kind.to_string()))
        })
        .collect()
}

impl Backend for Access {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => Ok(self
                .tables
                .iter()
                .map(|name| CatalogNode {
                    name: name.clone(),
                    kind: NodeKind::Table,
                    detail: String::new(),
                    has_children: true,
                })
                .collect()),
            [table] if self.tables.contains(table) => self.columns(table),
            _ => Ok(Vec::new()),
        }
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [table] = path else { return None };
        Some(quote(table))
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Sql, sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let started = Instant::now();
        self.cancelled.store(false, Ordering::SeqCst);
        // Loading binds every value and quotes every name, so nothing from
        // the file runs as SQL; the query itself then meets SQLite's
        // read-only checks (no ATTACH, no writes).
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        let mut budget = LOAD_LIMIT;
        for table in self.tables.iter().filter(|t| mentions(sql, t)) {
            self.load(&conn, table, &mut budget, started, limits.timeout)?;
        }
        let mut db = Sqlite::from_memory(conn, self.label.clone())?;
        *self.running.lock().unwrap() = Some(db.interrupt_handle());
        let within = Limits {
            row_cap: limits.row_cap,
            timeout: remaining(&self.cancelled, started, limits.timeout)?,
        };
        let outcome = db.query(sql, &within);
        *self.running.lock().unwrap() = None;
        if self.cancelled.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        outcome
    }

    fn canceller(&self) -> Cancel {
        let cancelled = Arc::clone(&self.cancelled);
        let running = Arc::clone(&self.running);
        Box::new(move || {
            cancelled.store(true, Ordering::SeqCst);
            if let Some(handle) = running.lock().unwrap().as_ref() {
                handle.interrupt();
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_lines_give_column_names_and_types() {
        let schema = "CREATE TABLE `Orders`\n (\n\t`OrderID`\t\t\tINTEGER, \n\t`Ship Name`\t\t\tvarchar, \n\t`Freight`\t\t\tREAL\n\t, PRIMARY KEY (`OrderID`)\n);\n";
        assert_eq!(
            schema_columns(schema),
            [
                ("OrderID".to_string(), "INTEGER".to_string()),
                ("Ship Name".to_string(), "varchar".to_string()),
                ("Freight".to_string(), "REAL".to_string())
            ]
        );
    }

    #[test]
    fn quoting_gives_each_value_its_type() {
        let field = |text: &str, quoted| csv::Field {
            text: text.into(),
            quoted,
        };
        assert_eq!(value(field("42", false)), Sql::Integer(42));
        assert_eq!(value(field("32.38", false)), Sql::Real(32.38));
        assert_eq!(value(field("", false)), Sql::Null);
        assert_eq!(value(field("", true)), Sql::Text(String::new()));
        assert_eq!(value(field("00123", true)), Sql::Text("00123".into()));
        assert_eq!(value(field("NaN", false)), Sql::Text("NaN".into()));
    }
}
