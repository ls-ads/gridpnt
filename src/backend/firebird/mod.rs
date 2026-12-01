//! Firebird 3, 4 and 5 over Firebird's own wire protocol. (DB-054, D-042)
//!
//! - Reads only, three times over: every statement is checked again here
//!   by the SQL guard; it runs in its own read-only, read-committed
//!   transaction that is rolled back; and it is refused unless the server
//!   describes it as a plain SELECT (not one that locks rows, not a
//!   procedure or block execution). (SAFE-002, SAFE-004)
//! - A read-only transaction does not stop everything. Advancing a
//!   sequence (`NEXT VALUE FOR`, `GEN_ID`) and setting context variables
//!   (`RDB$SET_CONTEXT`) work inside one, as does whatever external code
//!   (a UDR or UDF) does. The guard refuses those written in a statement,
//!   with `EXECUTE BLOCK`, `EXECUTE PROCEDURE`, `EXECUTE STATEMENT`,
//!   autonomous transactions, the profiler, `WITH LOCK` and `q'...'`
//!   strings.
//! - Selectable procedures and stored functions may be read from. Inside a
//!   read-only transaction their writes fail, including through autonomous
//!   transactions and `EXECUTE STATEMENT` to this or another database
//!   (checked live on Firebird 3.0, 4.0 and 5.0), so a SELECT cannot change
//!   table data. Refusing them would also be unreliable: a procedure without
//!   parameters reads like a table, and a function like a built-in. What a
//!   procedure can still do is advance a sequence or call external code,
//!   which no client sees. So connect as a user (or role) granted SELECT on
//!   what it reads and nothing more: with no EXECUTE on procedures and
//!   functions and no USAGE on sequences, the server refuses both (checked
//!   live). (SAFE-011)
//! - The login is SRP (`Srp256`, or `Srp`) with the password from
//!   `ISC_PASSWORD` or `FIREBIRD_PASSWORD`, never the config. (SAFE-009)
//! - Firebird has no TLS; its wire encryption (ChaCha64, ChaCha or Arc4,
//!   keyed by the login) is required. `wire_crypt = off` is allowed only for
//!   a server on this machine.
//! - Caps: rows are fetched in batches until one past the cap or 16 MiB of
//!   cell data; text blobs are read up to 32 KiB each, other blobs shown by
//!   size. (SAFE-005)
//! - Cancel shuts the socket down: the server stops the statement when the
//!   connection drops, and the next query connects again. On Firebird 4 and
//!   5 each statement also carries the server's own timeout, which ends it
//!   and keeps the connection.
//! - Errors read `[Firebird <code>] ...`; privacy mode reads only the code.

pub mod bigint;
pub mod crypt;
mod reserved;
pub mod srp;
mod status;
mod types;
mod wire;
pub mod xdr;

use std::collections::BTreeMap;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value};
use crate::config;
use crate::guard;
use reserved::RESERVED;
use wire::{Connection, Request, Target};
use xdr::Failure;

/// Cell bytes kept in memory for one result (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// Text read from one text blob before it is shown cut short.
const BLOB_TEXT_LIMIT: usize = 32 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long past its own statement timeout the server may take to say so
/// before the connection is given up.
const SERVER_TIMEOUT_GRACE: Duration = Duration::from_secs(3);
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);
const METADATA_ROW_CAP: usize = 50_000;

pub struct Firebird {
    label: String,
    target: Target,
    /// Tables and views to list instead of all of them.
    pins: Vec<String>,
    connection: Option<Connection>,
    /// The socket of the query in progress, so cancel can shut it down from
    /// another thread.
    socket: Arc<Mutex<Option<TcpStream>>>,
    cancelled: Arc<AtomicBool>,
}

impl Firebird {
    /// Read the settings, borrow the credentials from the environment and
    /// connect, so a wrong password or address shows at once.
    pub fn connect(label: String, cfg: &config::Firebird) -> Result<Self> {
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let user = cfg.user.clone().or_else(|| env("ISC_USER"));
        let password = env("ISC_PASSWORD").or_else(|| env("FIREBIRD_PASSWORD"));
        Self::connect_with_password(label, cfg, user.as_deref(), password.as_deref())
    }

    /// As `connect`, with the user and password given (tests use this).
    pub fn connect_with_password(
        label: String,
        cfg: &config::Firebird,
        user: Option<&str>,
        password: Option<&str>,
    ) -> Result<Self> {
        let user = user
            .filter(|u| !u.is_empty())
            .ok_or("Firebird needs a user: set `user` in connections.ini, or ISC_USER")?;
        let password = password.ok_or("Firebird needs a password: set ISC_PASSWORD or FIREBIRD_PASSWORD")?;
        let mut firebird = Firebird {
            label,
            target: Target {
                host: cfg.host.trim().to_string(),
                port: cfg.port,
                database: cfg.database.clone(),
                user: user.to_string(),
                password: Some(password.to_string()),
                role: cfg.role.clone(),
                wire_crypt: cfg.wire_crypt,
            },
            pins: cfg.pins.clone(),
            connection: None,
            socket: Arc::default(),
            cancelled: Arc::default(),
        };
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        firebird.connection = Some(Connection::open(&firebird.target, deadline).map_err(|f| f.message())?);
        Ok(firebird)
    }

    /// The wire cipher of the open connection (`None` when unencrypted or
    /// not connected), and the protocol version.
    pub fn wire(&self) -> Option<(Option<&'static str>, u32)> {
        self.connection.as_ref().map(|c| (c.cipher, c.protocol()))
    }

    /// Run `sql` within the limits, connecting first when needed. A
    /// connection that broke while idle (a server restart) is replaced and
    /// the read tried once more.
    fn run(&mut self, sql: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        self.cancelled.store(false, Ordering::SeqCst);
        let started = Instant::now();
        let reused = self.connection.is_some();
        match self.attempt(sql, cap, timeout, started) {
            Err(Attempt::Retry(_)) if reused => match self.attempt(sql, cap, timeout, started) {
                Err(Attempt::Retry(message) | Attempt::Final(message)) => Err(message),
                Ok(result) => Ok(result),
            },
            Err(Attempt::Retry(message) | Attempt::Final(message)) => Err(message),
            Ok(result) => Ok(result),
        }
    }

    fn attempt(
        &mut self,
        sql: &str,
        cap: usize,
        timeout: Duration,
        started: Instant,
    ) -> std::result::Result<ResultSet, Attempt> {
        let timed_out = || Attempt::Final(format!("timed out after {} s", timeout.as_secs()));
        if self.connection.is_none() {
            let deadline = (started + timeout).min(Instant::now() + CONNECT_TIMEOUT);
            let opened = Connection::open(&self.target, deadline).map_err(|failure| {
                if self.cancelled.load(Ordering::SeqCst) {
                    Attempt::Final("cancelled".into())
                } else if Instant::now() >= started + timeout {
                    timed_out()
                } else {
                    Attempt::Final(failure.message())
                }
            })?;
            self.connection = Some(opened);
        }
        let connection = self
            .connection
            .as_mut()
            .ok_or_else(|| Attempt::Final("not connected".into()))?;
        *self.socket.lock().unwrap() = connection.socket().ok();
        if self.cancelled.load(Ordering::SeqCst) {
            *self.socket.lock().unwrap() = None;
            self.connection = None;
            return Err(Attempt::Final("cancelled".into()));
        }
        // With a server-side timeout, give the server the chance to report
        // it before giving up on the connection.
        let grace = if connection.has_statement_timeout() {
            SERVER_TIMEOUT_GRACE
        } else {
            Duration::ZERO
        };
        let deadline = started + timeout + grace;
        let request = Request {
            sql,
            row_cap: cap,
            byte_limit: RESULT_BYTE_LIMIT,
            blob_text_limit: BLOB_TEXT_LIMIT,
            timeout,
            deadline,
        };
        let outcome = connection.query(&request);
        *self.socket.lock().unwrap() = None;
        let cancelled = self.cancelled.load(Ordering::SeqCst);
        match outcome {
            Ok(result) => {
                // A cancel that came as the result arrived may have shut
                // the socket down; start afresh next time.
                if cancelled {
                    self.connection = None;
                }
                Ok(result)
            }
            Err(Failure::Broken(message)) => {
                self.connection = None;
                if cancelled {
                    Err(Attempt::Final("cancelled".into()))
                } else if Instant::now() >= deadline {
                    Err(timed_out())
                } else {
                    Err(Attempt::Retry(message))
                }
            }
            Err(Failure::Server(error)) if error.is_timeout() => Err(timed_out()),
            Err(Failure::Server(error)) if cancelled && error.has(status::CANCELLED) => {
                Err(Attempt::Final("cancelled".into()))
            }
            Err(failure) => Err(Attempt::Final(failure.message())),
        }
    }

    fn metadata(&mut self, sql: &str) -> Result<ResultSet> {
        let result = self.run(sql, METADATA_ROW_CAP, METADATA_TIMEOUT)?;
        if result.truncated {
            return Err(format!("Firebird catalog listing exceeds {METADATA_ROW_CAP} entries"));
        }
        Ok(result)
    }

    /// Tables and views, without the system ones.
    fn relations(&mut self) -> Result<Vec<CatalogNode>> {
        let result = self.metadata(
            "SELECT TRIM(r.RDB$RELATION_NAME), r.RDB$RELATION_TYPE, \
             CAST(SUBSTRING(r.RDB$DESCRIPTION FROM 1 FOR 2000) AS VARCHAR(2000) CHARACTER SET UTF8) \
             FROM RDB$RELATIONS r \
             WHERE COALESCE(r.RDB$SYSTEM_FLAG, 0) = 0 \
             ORDER BY 1",
        )?;
        Ok(result
            .rows
            .iter()
            .filter_map(|row| {
                let name = text(row, 0)?;
                if !self.pins.is_empty() && !self.pins.contains(&name) {
                    return None;
                }
                // Relation type 1 is a view.
                let kind = if number(row, 1) == Some(1) {
                    NodeKind::View
                } else {
                    NodeKind::Table
                };
                Some(CatalogNode {
                    name,
                    kind,
                    detail: text(row, 2).unwrap_or_default(),
                    has_children: true,
                })
            })
            .collect())
    }

    /// A relation's columns with their declared types and keys.
    fn columns(&mut self, relation: &str) -> Result<Vec<CatalogNode>> {
        let name = literal(relation);
        let keys = self.keys(&name).unwrap_or_default();
        let result = self.metadata(&format!(
            "SELECT TRIM(rf.RDB$FIELD_NAME), f.RDB$FIELD_TYPE, f.RDB$FIELD_SUB_TYPE, f.RDB$FIELD_LENGTH, \
             f.RDB$FIELD_PRECISION, f.RDB$FIELD_SCALE, f.RDB$CHARACTER_LENGTH, f.RDB$CHARACTER_SET_ID, \
             COALESCE(rf.RDB$NULL_FLAG, f.RDB$NULL_FLAG, 0), f.RDB$DIMENSIONS \
             FROM RDB$RELATION_FIELDS rf \
             JOIN RDB$FIELDS f ON f.RDB$FIELD_NAME = rf.RDB$FIELD_SOURCE \
             WHERE rf.RDB$RELATION_NAME = {name} \
             ORDER BY rf.RDB$FIELD_POSITION"
        ))?;
        Ok(result
            .rows
            .iter()
            .filter_map(|row| {
                let column = text(row, 0)?;
                let field = Field {
                    kind: number(row, 1).unwrap_or(0),
                    sub_type: number(row, 2).unwrap_or(0),
                    length: number(row, 3).unwrap_or(0),
                    precision: number(row, 4).unwrap_or(0),
                    scale: number(row, 5).unwrap_or(0),
                    char_length: number(row, 6),
                    charset: number(row, 7).unwrap_or(0),
                    array: number(row, 9).unwrap_or(0) > 0,
                };
                let key = keys.get(&column);
                let mut detail = field.type_name();
                if key.is_some_and(|k| k.primary) {
                    detail.push_str(" pk");
                }
                if number(row, 8).unwrap_or(0) != 0 {
                    detail.push_str(" not null");
                }
                if let Some(key) = key.filter(|k| !k.references.is_empty()) {
                    detail.push_str(" fk -> ");
                    detail.push_str(&key.references.join(", "));
                }
                Some(CatalogNode {
                    name: column,
                    kind: NodeKind::Column,
                    detail,
                    has_children: false,
                })
            })
            .collect())
    }

    /// Primary key columns and foreign key targets of the relation named by
    /// the string literal `name`.
    fn keys(&mut self, name: &str) -> Result<BTreeMap<String, Key>> {
        let result = self.metadata(&format!(
            "SELECT TRIM(s.RDB$FIELD_NAME), TRIM(c.RDB$CONSTRAINT_TYPE), TRIM(pc.RDB$RELATION_NAME), \
             TRIM(ps.RDB$FIELD_NAME) \
             FROM RDB$RELATION_CONSTRAINTS c \
             JOIN RDB$INDEX_SEGMENTS s ON s.RDB$INDEX_NAME = c.RDB$INDEX_NAME \
             LEFT JOIN RDB$REF_CONSTRAINTS rc ON rc.RDB$CONSTRAINT_NAME = c.RDB$CONSTRAINT_NAME \
             LEFT JOIN RDB$RELATION_CONSTRAINTS pc ON pc.RDB$CONSTRAINT_NAME = rc.RDB$CONST_NAME_UQ \
             LEFT JOIN RDB$INDEX_SEGMENTS ps ON ps.RDB$INDEX_NAME = pc.RDB$INDEX_NAME \
             AND ps.RDB$FIELD_POSITION = s.RDB$FIELD_POSITION \
             WHERE c.RDB$RELATION_NAME = {name} \
             AND c.RDB$CONSTRAINT_TYPE IN ('PRIMARY KEY', 'FOREIGN KEY') \
             ORDER BY c.RDB$CONSTRAINT_NAME, s.RDB$FIELD_POSITION"
        ))?;
        let mut keys: BTreeMap<String, Key> = BTreeMap::new();
        for row in &result.rows {
            let (Some(column), Some(kind)) = (text(row, 0), text(row, 1)) else {
                continue;
            };
            let key = keys.entry(column).or_default();
            if kind == "PRIMARY KEY" {
                key.primary = true;
            } else if let (Some(table), Some(target)) = (text(row, 2), text(row, 3)) {
                let reference = format!("{table}.{target}");
                if !key.references.contains(&reference) {
                    key.references.push(reference);
                }
            }
        }
        Ok(keys)
    }
}

/// How one try at a query ended, when it did not succeed.
enum Attempt {
    /// The connection broke for a reason worth one fresh try.
    Retry(String),
    Final(String),
}

#[derive(Default)]
struct Key {
    primary: bool,
    references: Vec<String>,
}

/// A column's declared type from `RDB$FIELDS`.
struct Field {
    kind: i64,
    sub_type: i64,
    length: i64,
    precision: i64,
    scale: i64,
    char_length: Option<i64>,
    charset: i64,
    array: bool,
}

impl Field {
    fn type_name(&self) -> String {
        let base = self.base_name();
        if self.array { format!("{base} ARRAY") } else { base }
    }

    fn base_name(&self) -> String {
        // NUMERIC and DECIMAL are scaled integers, marked by their subtype.
        let exact = |default_precision: i64| {
            let word = if self.sub_type == 2 { "DECIMAL" } else { "NUMERIC" };
            let precision = if self.precision > 0 {
                self.precision
            } else {
                default_precision
            };
            format!("{word}({precision},{})", -self.scale)
        };
        let chars = self.char_length.unwrap_or(self.length);
        match self.kind {
            7 if self.scale < 0 || self.sub_type > 0 => exact(4),
            8 if self.scale < 0 || self.sub_type > 0 => exact(9),
            16 if self.scale < 0 || self.sub_type > 0 => exact(18),
            26 if self.scale < 0 || self.sub_type > 0 => exact(38),
            7 => "SMALLINT".into(),
            8 => "INTEGER".into(),
            16 => "BIGINT".into(),
            26 => "INT128".into(),
            10 => "FLOAT".into(),
            11 | 27 => "DOUBLE PRECISION".into(),
            12 => "DATE".into(),
            13 => "TIME".into(),
            35 => "TIMESTAMP".into(),
            28 => "TIME WITH TIME ZONE".into(),
            29 => "TIMESTAMP WITH TIME ZONE".into(),
            23 => "BOOLEAN".into(),
            24 => "DECFLOAT(16)".into(),
            25 => "DECFLOAT(34)".into(),
            14 if self.charset == 1 => format!("BINARY({chars})"),
            14 => format!("CHAR({chars})"),
            37 if self.charset == 1 => format!("VARBINARY({chars})"),
            37 => format!("VARCHAR({chars})"),
            40 => format!("CSTRING({chars})"),
            261 if self.sub_type == 1 => "BLOB SUB_TYPE TEXT".into(),
            261 if self.sub_type == 0 => "BLOB SUB_TYPE BINARY".into(),
            261 => format!("BLOB SUB_TYPE {}", self.sub_type),
            other => format!("TYPE {other}"),
        }
    }
}

/// A SQL string literal; `''` is Firebird's only escape.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn text(row: &[Value], index: usize) -> Option<String> {
    match row.get(index)? {
        Value::Text(s) | Value::Decimal(s) => Some(s.clone()),
        Value::Integer(n) => Some(n.to_string()),
        _ => None,
    }
}

fn number(row: &[Value], index: usize) -> Option<i64> {
    match row.get(index)? {
        Value::Integer(n) => Some(*n),
        Value::Decimal(s) | Value::Text(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The statement without the semicolons (and spaces) a user may end it
/// with, which Firebird's prepare does not accept. The guard has already
/// checked that nothing but blanks and comments can follow them.
fn without_trailing_semicolons(sql: &str) -> &str {
    let mut trimmed = sql.trim_end();
    while let Some(rest) = trimmed.strip_suffix(';') {
        trimmed = rest.trim_end();
    }
    trimmed
}

impl Backend for Firebird {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.relations(),
            [relation] => self.columns(relation),
            _ => Ok(Vec::new()),
        }
    }

    /// Unquoted names are folded to upper case, so anything else needs
    /// quotes, as do reserved words.
    fn ident_needs_quoting(&self, name: &str) -> bool {
        let mut chars = name.chars();
        let plain = chars.next().is_some_and(|c| c.is_ascii_uppercase())
            && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == '$');
        !plain || RESERVED.contains(&name)
    }

    /// Blobs and arrays cannot be compared, so they are never counted
    /// distinct or grouped.
    fn is_comparable_type(&self, col_detail: &str) -> bool {
        crate::profile::is_comparable_type(col_detail)
            && !col_detail.starts_with("BLOB")
            && !col_detail
                .split(" fk -> ")
                .next()
                .unwrap_or(col_detail)
                .contains("ARRAY")
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [relation] = path else { return None };
        Some(self.quote_ident(relation))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("SELECT *\nFROM {relation}\nFETCH FIRST 100 ROWS ONLY")
        } else {
            format!(
                "SELECT\n    {}\nFROM {relation}\nFETCH FIRST 100 ROWS ONLY",
                columns.join(",\n    ")
            )
        }
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        // The guard ran before this; it runs again so the backend never
        // depends on its caller for that. (SAFE-002)
        let verdict = guard::classify(sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(without_trailing_semicolons(sql), limits.row_cap, limits.timeout)
    }

    fn canceller(&self) -> Cancel {
        let socket = Arc::clone(&self.socket);
        let cancelled = Arc::clone(&self.cancelled);
        Box::new(move || {
            cancelled.store(true, Ordering::SeqCst);
            if let Some(socket) = socket.lock().unwrap().as_ref() {
                let _ = socket.shutdown(Shutdown::Both);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_semicolons_go_and_nothing_else_does() {
        assert_eq!(
            without_trailing_semicolons("SELECT 1 FROM RDB$DATABASE;"),
            "SELECT 1 FROM RDB$DATABASE"
        );
        assert_eq!(without_trailing_semicolons("SELECT 1 ; ;\n"), "SELECT 1");
        assert_eq!(without_trailing_semicolons("SELECT ';'"), "SELECT ';'");
    }

    #[test]
    fn declared_types_read_as_firebird_writes_them() {
        let field = |kind, sub_type, precision, scale, charset| Field {
            kind,
            sub_type,
            length: 8,
            precision,
            scale,
            char_length: Some(20),
            charset,
            array: false,
        };
        assert_eq!(field(16, 1, 18, -2, 0).type_name(), "NUMERIC(18,2)");
        assert_eq!(field(8, 2, 9, -3, 0).type_name(), "DECIMAL(9,3)");
        assert_eq!(field(16, 0, 0, 0, 0).type_name(), "BIGINT");
        assert_eq!(field(37, 0, 0, 0, 4).type_name(), "VARCHAR(20)");
        assert_eq!(field(14, 0, 0, 0, 1).type_name(), "BINARY(20)");
        assert_eq!(field(261, 1, 0, 0, 4).type_name(), "BLOB SUB_TYPE TEXT");
        assert_eq!(field(29, 0, 0, 0, 0).type_name(), "TIMESTAMP WITH TIME ZONE");
        let mut array = field(8, 0, 0, 0, 0);
        array.array = true;
        assert_eq!(array.type_name(), "INTEGER ARRAY");
        assert_eq!(literal("it's"), "'it''s'");
    }
}
