//! SQLite backend.
//!
//! Read-only is enforced by SQLite itself, independent of the guard:
//!
//! 1. the file is opened read-only;
//! 2. the connection is set to `query_only`;
//! 3. an authorizer denies every action except reading, so statements such
//!    as `PRAGMA query_only = OFF` or `ATTACH` cannot even be prepared;
//! 4. each prepared statement is checked with SQLite's own "is this
//!    read-only?" test before it runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value};

pub struct Sqlite {
    conn: Connection,
    label: String,
    /// The database file, or `None` for one built in memory.
    file: Option<PathBuf>,
    write_enabled: bool,
    /// When the running query must stop. SQLite checks this as it works.
    deadline: Arc<Mutex<Option<Instant>>>,
}

impl Sqlite {
    /// Open an existing database file read-only. Never creates one.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = open_read_only(path)?;
        Ok(Self::finish_open(conn, path, false)?.read_from(path))
    }

    /// Open an existing database file with guarded writes enabled (`write = on`
    /// in `connections.ini`). Normal `query()` calls still run under `query_only`
    /// and the read-only authorizer; writes run only through `execute_write()`.
    pub fn open_writable(path: &Path) -> Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn =
            Connection::open_with_flags(path, flags).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        conn.pragma_update(None, "query_only", true)
            .map_err(|e| format!("cannot set read-only mode: {e}"))?;
        conn.query_row(PROVE_A_DATABASE, [], |_| Ok(()))
            .map_err(|e| format!("{} is not a readable SQLite database: {e}", path.display()))?;
        Ok(Self::finish_open(conn, path, true)?.read_from(path))
    }

    fn read_from(mut self, path: &Path) -> Self {
        self.file = Some(path.to_path_buf());
        self
    }

    fn finish_open(mut conn: Connection, path: &Path, write_enabled: bool) -> Result<Self> {
        // Installed last, because it would deny the setup above.
        conn.authorizer(Some(allow_reads_only))
            .map_err(|e| format!("cannot install read-only checks: {e}"))?;

        // SQLite calls this every few thousand steps of a query; returning
        // true stops the query. This is how the timeout is enforced.
        let deadline: Arc<Mutex<Option<Instant>>> = Arc::default();
        let watched = Arc::clone(&deadline);
        conn.progress_handler(
            10_000,
            Some(move || watched.lock().unwrap().is_some_and(|at| Instant::now() >= at)),
        )
        .map_err(|e| format!("cannot install the query timeout: {e}"))?;

        let label = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        Ok(Sqlite {
            conn,
            label,
            file: None,
            write_enabled,
            deadline,
        })
    }

    /// A database built in memory (the tables of an Access file, say), held
    /// read-only from here on like any database file. (DB-050)
    pub(crate) fn from_memory(conn: Connection, label: String) -> Result<Self> {
        conn.pragma_update(None, "query_only", true)
            .map_err(|e| format!("cannot set read-only mode: {e}"))?;
        let mut db = Self::finish_open(conn, Path::new(&label), false)?;
        db.label = label;
        Ok(db)
    }

    /// A handle that stops whatever query is running.
    pub(crate) fn interrupt_handle(&self) -> rusqlite::InterruptHandle {
        self.conn.get_interrupt_handle()
    }

    /// Override the connection label (e.g. a section name from `connections.ini`).
    pub fn with_label(mut self, label: String) -> Self {
        self.label = label;
        self
    }

    fn tables_and_views(&self) -> rusqlite::Result<Vec<CatalogNode>> {
        let mut stmt = self.conn.prepare(
            "SELECT name, type FROM sqlite_schema
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'
             ORDER BY name",
        )?;
        let nodes = stmt.query_map([], |row| {
            let kind: String = row.get(1)?;
            Ok(CatalogNode {
                name: row.get(0)?,
                kind: if kind == "view" {
                    NodeKind::View
                } else {
                    NodeKind::Table
                },
                detail: String::new(),
                has_children: true,
            })
        })?;
        nodes.collect()
    }

    fn columns(&self, table: &str) -> rusqlite::Result<Vec<CatalogNode>> {
        let fks = self.foreign_keys(table)?;
        let mut stmt = self
            .conn
            .prepare("SELECT name, type, \"notnull\", pk FROM pragma_table_info(?1)")?;
        let nodes = stmt.query_map([table], |row| {
            let name: String = row.get(0)?;
            let data_type: String = row.get(1)?;
            let not_null: bool = row.get(2)?;
            let primary_key_position: i64 = row.get(3)?;

            let mut detail = data_type.to_lowercase();
            if primary_key_position > 0 {
                detail.push_str(" pk");
            }
            if not_null {
                detail.push_str(" not null");
            }
            if let Some(targets) = fks.get(&name) {
                detail.push_str(" fk -> ");
                detail.push_str(&targets.join(", "));
            }
            Ok(CatalogNode {
                name,
                kind: NodeKind::Column,
                detail: detail.trim().to_string(),
                has_children: false,
            })
        })?;
        nodes.collect()
    }

    fn foreign_keys(&self, table: &str) -> rusqlite::Result<BTreeMap<String, Vec<String>>> {
        let mut stmt = self
            .conn
            .prepare("SELECT \"from\", \"table\", \"to\" FROM pragma_foreign_key_list(?1) ORDER BY id, seq")?;
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let rows = stmt.query_map([table], |row| {
            let from_col: String = row.get(0)?;
            let ref_table: String = row.get(1)?;
            let ref_col: Option<String> = row.get(2)?;
            Ok((from_col, ref_table, ref_col))
        })?;
        for row in rows {
            let (from_col, ref_table, ref_col) = row?;
            let target = match ref_col.filter(|c| !c.is_empty()) {
                Some(col) => format!("{ref_table}.{col}"),
                None => ref_table,
            };
            let entry = map.entry(from_col).or_default();
            if !entry.contains(&target) {
                entry.push(target);
            }
        }
        Ok(map)
    }
}

impl Backend for Sqlite {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        self.file.as_deref().map(crate::cache::file_cache_name)
    }

    fn catalog_stamp(&self) -> Option<String> {
        self.file.as_deref().and_then(stamp)
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let nodes = match path {
            [] => self.tables_and_views(),
            [table] => self.columns(table),
            _ => Ok(Vec::new()),
        };
        nodes.map_err(|e| e.to_string())
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [table] => Some(self.quote_ident(table)),
            _ => None,
        }
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let deadline = Instant::now() + limits.timeout;
        *self.deadline.lock().unwrap() = Some(deadline);
        let outcome = self.query_until_done(sql, limits.row_cap);
        *self.deadline.lock().unwrap() = None;

        // A timeout stops the query the same way a cancel does; the clock
        // tells the two apart.
        match outcome {
            Err(error) if error == "cancelled" && Instant::now() >= deadline => {
                Err(format!("timed out after {} s", limits.timeout.as_secs()))
            }
            other => other,
        }
    }

    fn execute_write(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        if !self.write_enabled {
            return Err("refused (read-only): writes are not enabled on this connection".into());
        }
        let deadline = Instant::now() + limits.timeout;
        *self.deadline.lock().unwrap() = Some(deadline);

        // Temporarily lift the read-only authorizer and `query_only` for this
        // single confirmed statement, then unconditionally restore both.
        let _ = self.conn.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
        let outcome = self.run_write_in_tx(sql, limits.row_cap);
        let _ = self.conn.pragma_update(None, "query_only", true);
        let _ = self.conn.authorizer(Some(allow_reads_only));
        *self.deadline.lock().unwrap() = None;

        match outcome {
            Err(error) if error == "cancelled" && Instant::now() >= deadline => {
                Err(format!("timed out after {} s", limits.timeout.as_secs()))
            }
            other => other,
        }
    }

    fn canceller(&self) -> Cancel {
        let handle = self.conn.get_interrupt_handle();
        Box::new(move || handle.interrupt())
    }
}

impl Sqlite {
    fn query_until_done(&mut self, sql: &str, row_cap: usize) -> Result<ResultSet> {
        let mut stmt = self.conn.prepare(sql).map_err(readable)?;

        if !stmt.readonly() {
            return Err("refused: SQLite reports this statement would write".into());
        }

        let columns: Vec<String> = stmt.column_names().map(str::to_string).collect();
        let column_types: Vec<String> = stmt
            .columns()
            .map(|c| c.decl_type().unwrap_or("").to_lowercase())
            .collect();
        let mut result = ResultSet {
            columns,
            column_types,
            ..ResultSet::default()
        };

        let mut budget = super::ResultBudget::new(row_cap);
        let mut rows = stmt.query([]).map_err(readable)?;
        while let Some(row) = rows.next().map_err(readable)? {
            if result.rows.len() >= row_cap {
                result.truncated = true;
                break;
            }
            let mut cells = Vec::with_capacity(result.columns.len());
            for i in 0..result.columns.len() {
                cells.push(match row.get_ref(i).map_err(readable)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => Value::Integer(n),
                    ValueRef::Real(x) => Value::Real(x),
                    ValueRef::Text(bytes) => Value::Text(String::from_utf8_lossy(bytes).into_owned()),
                    ValueRef::Blob(bytes) => Value::Blob(bytes.len()),
                });
            }
            // Stops at the byte budget too. (PERF-003)
            if !budget.keep(&mut result, cells) {
                break;
            }
        }
        Ok(result)
    }

    fn run_write_in_tx(&mut self, sql: &str, row_cap: usize) -> Result<ResultSet> {
        self.conn
            .pragma_update(None, "query_only", false)
            .map_err(|e| format!("cannot enable write transaction: {e}"))?;
        self.conn.execute_batch("BEGIN IMMEDIATE").map_err(readable)?;

        let step = (|| -> Result<ResultSet> {
            let mut stmt = self.conn.prepare(sql).map_err(readable)?;
            if stmt.column_count() > 0 {
                // `INSERT/UPDATE/DELETE ... RETURNING *` produces rows.
                let columns: Vec<String> = stmt.column_names().map(str::to_string).collect();
                let column_types: Vec<String> = stmt
                    .columns()
                    .map(|c| c.decl_type().unwrap_or("").to_lowercase())
                    .collect();
                let mut result = ResultSet {
                    columns,
                    column_types,
                    ..ResultSet::default()
                };
                let mut budget = super::ResultBudget::new(row_cap);
                let mut rows = stmt.query([]).map_err(readable)?;
                while let Some(row) = rows.next().map_err(readable)? {
                    if result.rows.len() >= row_cap {
                        result.truncated = true;
                        break;
                    }
                    let mut cells = Vec::with_capacity(result.columns.len());
                    for i in 0..result.columns.len() {
                        cells.push(match row.get_ref(i).map_err(readable)? {
                            ValueRef::Null => Value::Null,
                            ValueRef::Integer(n) => Value::Integer(n),
                            ValueRef::Real(x) => Value::Real(x),
                            ValueRef::Text(bytes) => Value::Text(String::from_utf8_lossy(bytes).into_owned()),
                            ValueRef::Blob(bytes) => Value::Blob(bytes.len()),
                        });
                    }
                    // Stops at the byte budget too. (PERF-003)
                    if !budget.keep(&mut result, cells) {
                        break;
                    }
                }
                Ok(result)
            } else {
                let changed = stmt.execute([]).map_err(readable)?;
                Ok(ResultSet {
                    columns: vec!["status".into(), "rows_affected".into()],
                    column_types: vec!["text".into(), "integer".into()],
                    rows: vec![vec![Value::Text("ok".into()), Value::Integer(changed as i64)]],
                    truncated: false,
                })
            }
        })();

        match step {
            Ok(result) => {
                if let Err(err) = self.conn.execute_batch("COMMIT").map_err(readable) {
                    let _ = self.conn.execute_batch("ROLLBACK");
                    return Err(err);
                }
                Ok(result)
            }
            Err(err) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    }
}

/// Called by SQLite for each thing a statement wants to do, while the
/// statement is being prepared. Anything not listed here is denied.
fn allow_reads_only(context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Function { .. } | AuthAction::Recursive => {
            Authorization::Allow
        }
        // The catalog reads columns and foreign keys through these read-only
        // pragmas, and the language server the engine's own function list
        // (EDIT-008).
        AuthAction::Pragma {
            pragma_name: "table_info" | "foreign_key_list" | "function_list",
            ..
        } => Authorization::Allow,
        _ => Authorization::Deny,
    }
}

fn readable(error: rusqlite::Error) -> String {
    match error {
        rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ErrorCode::OperationInterrupted => {
            "cancelled".into()
        }
        other => other.to_string(),
    }
}

/// Open `path` read-only and verify it is a readable SQLite database.
///
/// WAL-mode databases require a writable directory so SQLite can create its
/// `-shm` file. If opening fails for that reason and no uncheckpointed `-wal`
/// file sits beside the database, retry with `immutable=1`, which lets clean
/// WAL files open from read-only directories and mounts.
/// The first read on opening a file: it starts a read transaction (so a
/// WAL file in a read-only folder fails here, as below) and checks the
/// header, but does not parse the schema. On a file of 20,000 tables that
/// parse takes about 100 ms, so it is left to the first listing, which a
/// warm catalog cache answers without it. (PERF-001)
const PROVE_A_DATABASE: &str = "PRAGMA schema_version";

pub(crate) fn open_read_only(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).map_err(|e| format!("cannot open {}: {e}", path.display()))?;

    conn.pragma_update(None, "query_only", true)
        .map_err(|e| format!("cannot set read-only mode: {e}"))?;

    // SQLite opens lazily; a first read is what proves the file really is
    // a database.
    match conn.query_row(PROVE_A_DATABASE, [], |_| Ok(())) {
        Ok(()) => Ok(conn),
        Err(first_err) if is_readonly_dir_error(&first_err) => {
            drop(conn);
            if has_nonempty_wal(path) {
                return Err(format!(
                    "{} uses WAL mode with uncheckpointed data in {}-wal, and its directory is not writable",
                    path.display(),
                    path.display()
                ));
            }
            let Some(uri) = immutable_uri(path) else {
                return Err(format!(
                    "{} is not a readable SQLite database: {first_err}",
                    path.display()
                ));
            };
            let uri_flags = flags | OpenFlags::SQLITE_OPEN_URI;
            let conn = Connection::open_with_flags(&uri, uri_flags)
                .map_err(|e| format!("{} is not a readable SQLite database: {e}", path.display()))?;
            conn.pragma_update(None, "query_only", true)
                .map_err(|e| format!("cannot set read-only mode: {e}"))?;
            conn.query_row(PROVE_A_DATABASE, [], |_| Ok(()))
                .map_err(|e| format!("{} is not a readable SQLite database: {e}", path.display()))?;
            Ok(conn)
        }
        Err(err) => Err(format!("{} is not a readable SQLite database: {err}", path.display())),
    }
}

fn is_readonly_dir_error(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(e, _)
            if matches!(e.code, rusqlite::ErrorCode::ReadOnly | rusqlite::ErrorCode::CannotOpen)
    )
}

/// A fingerprint of the database file for its catalog cache: the schema
/// cookie (bytes 40 to 43 of the header, which SQLite changes with every
/// change of schema) and the size and modification time of the file and
/// its WAL file, where a change not yet copied into the file is kept. Any
/// write at all changes the times, so the check errs towards reading the
/// file afresh. A file that cannot be read gets a stamp that matches
/// nothing. (PERF-001)
fn stamp(path: &Path) -> Option<String> {
    use std::io::Read;
    use std::time::UNIX_EPOCH;
    let seen = |path: &Path| {
        std::fs::metadata(path).ok().map(|meta| {
            let time = meta
                .modified()
                .ok()
                .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_nanos());
            format!("{}@{time}", meta.len())
        })
    };
    let mut header = [0u8; 44];
    let cookie = std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .ok()
        .map(|()| u32::from_be_bytes([header[40], header[41], header[42], header[43]]));
    let (Some(cookie), Some(file)) = (cookie, seen(path)) else {
        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        return Some(format!("unread-{now}"));
    };
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal = seen(Path::new(&wal)).unwrap_or_default();
    Some(format!("sqlite {cookie} {file} wal {wal}"))
}

fn has_nonempty_wal(path: &Path) -> bool {
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    std::fs::metadata(wal).is_ok_and(|meta| meta.len() > 0)
}

fn immutable_uri(path: &Path) -> Option<String> {
    let raw = path.to_str()?;
    let mut encoded = String::with_capacity(raw.len() + 32);
    encoded.push_str("file:");
    // Windows drive paths like `C:\foo` become `file:/C:/foo` per SQLite URI rules.
    if cfg!(windows) && raw.as_bytes().get(1) == Some(&b':') {
        encoded.push('/');
    }
    for c in raw.chars() {
        match c {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3f"),
            '#' => encoded.push_str("%23"),
            '\\' if cfg!(windows) => encoded.push('/'),
            other => encoded.push(other),
        }
    }
    encoded.push_str("?mode=ro&immutable=1");
    Some(encoded)
}

#[cfg(test)]
mod tests {
    use super::stamp;
    use rusqlite::Connection;

    #[test]
    fn the_stamp_changes_with_the_schema_and_only_then() {
        let dir = std::env::temp_dir().join(format!("gridpnt-sqlite-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stamped.db");
        let _ = std::fs::remove_file(&path);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE a (id INTEGER)").unwrap();
        let first = stamp(&path);
        assert_eq!(stamp(&path), first, "reading twice gives the same stamp");

        conn.execute_batch("CREATE TABLE b (id INTEGER)").unwrap();
        let second = stamp(&path);
        assert_ne!(second, first);

        // In WAL mode a new table sits in the WAL file until a checkpoint.
        conn.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE c (id INTEGER)")
            .unwrap();
        let third = stamp(&path);
        conn.execute_batch("CREATE TABLE d (id INTEGER)").unwrap();
        assert_ne!(stamp(&path), third);
        drop(conn);

        assert!(stamp(&dir.join("missing.db")).unwrap().starts_with("unread-"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
