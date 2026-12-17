//! Google Cloud Spanner over its REST API, queried with SQL. (DB-025, D-035)
//!
//! - Read-only twice over: the SQL guard checks every statement (here as
//!   well as in `exec`), and every statement runs in a single-use read-only
//!   transaction, in which Spanner refuses DML. DDL cannot be sent through
//!   this API at all. (SAFE-002, SAFE-004)
//! - One session is created on first use and reused. Spanner deletes a
//!   session idle for an hour, so a "not found" reply gets a new session and
//!   one retry. The session is deleted when the connection closes.
//! - Results stream (`executeStreamingSql`), and reading stops one row past
//!   the cap or at 16 MiB of cells, which ends the query. (SAFE-005)
//! - Cancel and timeout delete the session, and Spanner cancels whatever runs
//!   in it; the next statement gets a new session.
//! - GoogleSQL and PostgreSQL-dialect databases both work. The dialect is
//!   found once, with the query Google's own Java client uses, and decides
//!   how names are quoted and which catalog queries run.
//! - Credentials are borrowed from Google's tools and files. (SAFE-009)

mod rows;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value as Json, json};

use super::enterprise::Operation;
use super::enterprise::http;
use super::gcp::{self, ADMIN_TIMEOUT, Client};
pub use super::gcp::{Access, Auth};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value};
use crate::config;
use crate::guard;

/// The most tables, views or columns listed.
const CATALOG_CAP: usize = 10_000;
/// How long closing a connection waits for its session to be deleted.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Tells a PostgreSQL-dialect database from a GoogleSQL one: exactly one
/// half matches, since the two spell the information schema differently.
/// The same query Google's Java client runs.
const DIALECT_SQL: &str = "SELECT 'POSTGRESQL' AS DIALECT FROM INFORMATION_SCHEMA.SCHEMATA \
     WHERE SCHEMA_NAME='information_schema' \
     UNION ALL SELECT 'GOOGLE_STANDARD_SQL' AS DIALECT FROM INFORMATION_SCHEMA.SCHEMATA \
     WHERE SCHEMA_NAME='INFORMATION_SCHEMA' AND CATALOG_NAME=''";

/// Which Spanner database to read.
#[derive(Debug, Clone)]
pub struct Database {
    pub project: String,
    pub instance: String,
    pub database: String,
}

/// The SQL a database speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    GoogleSql,
    Postgres,
}

impl Dialect {
    /// The schema whose tables are listed by their plain names.
    fn default_schema(self) -> &'static str {
        match self {
            Dialect::GoogleSql => "",
            Dialect::Postgres => "public",
        }
    }

    fn quote(self, name: &str) -> String {
        match self {
            // GoogleSQL quotes with backticks, and a backslash escapes a
            // backtick or backslash inside (doubling one is a syntax error).
            // Spanner names hold only letters, digits and `_`, so escapes do
            // not occur in practice, and the SQL guard refuses them anyway.
            Dialect::GoogleSql => format!("`{}`", name.replace('\\', "\\\\").replace('`', "\\`")),
            Dialect::Postgres => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    }

    fn tables_sql(self) -> &'static str {
        match self {
            Dialect::GoogleSql => {
                "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE FROM INFORMATION_SCHEMA.TABLES \
                 WHERE TABLE_SCHEMA NOT IN ('INFORMATION_SCHEMA', 'SPANNER_SYS') \
                 ORDER BY TABLE_SCHEMA, TABLE_NAME"
            }
            Dialect::Postgres => {
                "SELECT table_schema, table_name, table_type FROM information_schema.tables \
                 WHERE table_schema NOT IN ('information_schema', 'spanner_sys', 'pg_catalog') \
                 ORDER BY table_schema, table_name"
            }
        }
    }

    fn columns_sql(self) -> &'static str {
        match self {
            Dialect::GoogleSql => {
                "SELECT COLUMN_NAME, SPANNER_TYPE, IS_NULLABLE FROM INFORMATION_SCHEMA.COLUMNS \
                 WHERE TABLE_SCHEMA = @schema AND TABLE_NAME = @table ORDER BY ORDINAL_POSITION"
            }
            Dialect::Postgres => {
                "SELECT column_name, spanner_type, is_nullable FROM information_schema.columns \
                 WHERE table_schema = $1 AND table_name = $2 ORDER BY ordinal_position"
            }
        }
    }

    /// Spanner lists a table's primary key as a pseudo-index named PRIMARY_KEY.
    fn key_sql(self) -> &'static str {
        match self {
            Dialect::GoogleSql => {
                "SELECT COLUMN_NAME FROM INFORMATION_SCHEMA.INDEX_COLUMNS \
                 WHERE TABLE_SCHEMA = @schema AND TABLE_NAME = @table AND INDEX_NAME = 'PRIMARY_KEY'"
            }
            Dialect::Postgres => {
                "SELECT column_name FROM information_schema.index_columns \
                 WHERE table_schema = $1 AND table_name = $2 AND index_name = 'PRIMARY_KEY'"
            }
        }
    }

    /// Each foreign key column of a table with the schema, table and column
    /// it references, matched column for column through the referenced
    /// key's own columns. (CAT-004)
    fn foreign_key_sql(self) -> &'static str {
        match self {
            Dialect::GoogleSql => {
                "SELECT k.COLUMN_NAME, u.TABLE_SCHEMA, u.TABLE_NAME, u.COLUMN_NAME \
                 FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS t \
                 JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE k \
                 ON k.CONSTRAINT_SCHEMA = t.CONSTRAINT_SCHEMA AND k.CONSTRAINT_NAME = t.CONSTRAINT_NAME \
                 JOIN INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS r \
                 ON r.CONSTRAINT_SCHEMA = t.CONSTRAINT_SCHEMA AND r.CONSTRAINT_NAME = t.CONSTRAINT_NAME \
                 JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE u \
                 ON u.CONSTRAINT_SCHEMA = r.UNIQUE_CONSTRAINT_SCHEMA AND u.CONSTRAINT_NAME = r.UNIQUE_CONSTRAINT_NAME \
                 AND u.ORDINAL_POSITION = k.POSITION_IN_UNIQUE_CONSTRAINT \
                 WHERE t.CONSTRAINT_TYPE = 'FOREIGN KEY' AND t.TABLE_SCHEMA = @schema AND t.TABLE_NAME = @table \
                 ORDER BY t.CONSTRAINT_NAME, k.ORDINAL_POSITION"
            }
            Dialect::Postgres => {
                "SELECT k.column_name, u.table_schema, u.table_name, u.column_name \
                 FROM information_schema.table_constraints t \
                 JOIN information_schema.key_column_usage k \
                 ON k.constraint_schema = t.constraint_schema AND k.constraint_name = t.constraint_name \
                 JOIN information_schema.referential_constraints r \
                 ON r.constraint_schema = t.constraint_schema AND r.constraint_name = t.constraint_name \
                 JOIN information_schema.key_column_usage u \
                 ON u.constraint_schema = r.unique_constraint_schema AND u.constraint_name = r.unique_constraint_name \
                 AND u.ordinal_position = k.position_in_unique_constraint \
                 WHERE t.constraint_type = 'FOREIGN KEY' AND t.table_schema = $1 AND t.table_name = $2 \
                 ORDER BY t.constraint_name, k.ordinal_position"
            }
        }
    }

    /// A relation's name as the catalog lists it: plain in the default
    /// schema, `schema.table` in any other.
    fn listed_name(self, schema: &str, table: &str) -> String {
        if schema == self.default_schema() {
            table.to_string()
        } else {
            format!("{schema}.{table}")
        }
    }

    /// Query parameters for a schema and table name: named in GoogleSQL
    /// (`@schema`), numbered in PostgreSQL (`$1` is `p1`).
    fn table_params(self, schema: &str, table: &str) -> Params {
        let (schema_key, table_key) = match self {
            Dialect::GoogleSql => ("schema", "table"),
            Dialect::Postgres => ("p1", "p2"),
        };
        let string = json!({"code": "STRING"});
        Params {
            values: json!({ schema_key: schema, table_key: table }),
            types: json!({ schema_key: string, table_key: string }),
        }
    }
}

/// Values and types for a statement's parameters.
#[derive(Clone)]
struct Params {
    values: Json,
    types: Json,
}

/// The session statements run in, shared with cancel.
struct Sessions {
    /// `/v1/projects/<p>/instances/<i>/databases/<d>`, encoded for a URL.
    path: String,
    /// The id of the session in use, if there is one.
    current: Mutex<Option<String>>,
}

impl Sessions {
    /// The session in use, creating one when there is none.
    fn current(&self, client: &Client, timeout: Duration) -> Result<String> {
        let mut current = self.current.lock().unwrap();
        if let Some(id) = &*current {
            return Ok(id.clone());
        }
        let reply = client.post_json(&format!("{}/sessions", self.path), &json!({"session": {}}), timeout)?;
        // `projects/<p>/instances/<i>/databases/<d>/sessions/<id>`. Only the id
        // is kept, and it may only be letters, digits, `-` and `_`, so the
        // server cannot steer later requests anywhere else.
        let id = reply["name"]
            .as_str()
            .and_then(|name| name.rsplit_once("/sessions/"))
            .map(|(_, id)| id)
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 512
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
            .ok_or("[Spanner bad_reply] the new session's name was not understood")?
            .to_string();
        *current = Some(id.clone());
        Ok(id)
    }

    fn url(&self, id: &str) -> String {
        format!("{}/sessions/{id}", self.path)
    }

    /// Stop using session `id`, if it is still the one in use.
    fn forget(&self, id: &str) {
        let mut current = self.current.lock().unwrap();
        if current.as_deref() == Some(id) {
            *current = None;
        }
    }

    /// Delete session `id` on the server, which also cancels any statement
    /// running in it.
    fn end(&self, client: &Client, id: &str) {
        self.forget(id);
        let _ = client.delete(&self.url(id), ADMIN_TIMEOUT);
    }
}

pub struct Spanner {
    label: String,
    client: Client,
    sessions: Arc<Sessions>,
    /// Table names (`schema.table` outside the default schema) to list
    /// instead of all of them.
    pins: Vec<String>,
    /// Found on first need, then kept.
    dialect: Option<Dialect>,
    /// Raised by cancel; a running statement notices within one poll.
    epoch: Arc<AtomicU64>,
}

impl Spanner {
    pub fn new(label: String, access: Access, database: Database, pins: &[String]) -> Result<Self> {
        gcp::resource_id(&database.project, "project")?;
        gcp::resource_id(&database.instance, "instance")?;
        gcp::resource_id(&database.database, "database")?;
        let path = format!(
            "/v1/projects/{}/instances/{}/databases/{}",
            gcp::encode(&database.project),
            gcp::encode(&database.instance),
            gcp::encode(&database.database)
        );
        Ok(Spanner {
            label,
            client: Client::new(&gcp::SPANNER, access),
            sessions: Arc::new(Sessions {
                path,
                current: Mutex::new(None),
            }),
            pins: pins.to_vec(),
            dialect: None,
            epoch: Arc::default(),
        })
    }

    pub fn from_config(label: String, cfg: &config::Spanner) -> Result<Self> {
        let (mut access, file_project) = Access::resolve(
            &gcp::SPANNER,
            cfg.host.as_deref(),
            cfg.sslmode,
            cfg.trust_server_certificate,
            cfg.credentials_file.as_deref(),
        )?;
        access.tls = cfg.tls.clone();
        let database = Database {
            project: gcp::project(&gcp::SPANNER, cfg.project.as_deref(), file_project)?,
            instance: cfg.instance.clone(),
            database: cfg.database.clone(),
        };
        Spanner::new(label, access, database, &cfg.pins)
    }

    /// The database's dialect, found once.
    pub fn dialect(&mut self) -> Result<Dialect> {
        if let Some(dialect) = self.dialect {
            return Ok(dialect);
        }
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let result = self.run(DIALECT_SQL.into(), None, 10, &op)?;
        let dialect = match result.rows.first().and_then(|row| row.first()) {
            Some(Value::Text(name)) if name == "POSTGRESQL" => Dialect::Postgres,
            _ => Dialect::GoogleSql,
        };
        self.dialect = Some(dialect);
        Ok(dialect)
    }

    /// Run one statement in a single-use read-only transaction and keep at
    /// most `cap` rows: a guarded query, or one of gridpnt's catalog reads.
    fn run(&self, sql: String, params: Option<Params>, cap: usize, op: &Operation) -> Result<ResultSet> {
        let client = self.client.clone();
        let sessions = Arc::clone(&self.sessions);
        let mut body = json!({
            "sql": sql,
            // Spanner refuses DML in a single-use read-only transaction. (SAFE-004)
            "transaction": {"singleUse": {"readOnly": {"strong": true}}},
        });
        if let Some(params) = params {
            body["params"] = params.values;
            body["paramTypes"] = params.types;
        }
        http::run(op, move |op, job| {
            let mut retried = false;
            loop {
                let session = sessions.current(&client, op.remaining()?)?;
                // Cancel and timeout delete the session, which cancels the
                // statement on the server.
                let (stopper, stop_sessions, stop_session) = (client.clone(), Arc::clone(&sessions), session.clone());
                job.track(move || stop_sessions.end(&stopper, &stop_session))?;
                let url = format!("{}:executeStreamingSql", sessions.url(&session));
                let reading = op.clone();
                let reply = client.post_stream(&url, &body, op.remaining()?, |reader| {
                    rows::read(reader, cap, move || reading.remaining().is_err())
                });
                // A statement gridpnt gave up on is cancelled on the server too.
                job.finished(&op, &reply);
                op.remaining()?;
                match reply {
                    // Spanner deleted the session (idle for an hour): start a
                    // new one, once. Running a read again is always safe.
                    Err(e) if !retried && e.starts_with("[Spanner NOT_FOUND]") => {
                        sessions.forget(&session);
                        retried = true;
                    }
                    other => return other,
                }
            }
        })
    }

    /// The default schema's tables and views by name, others as `schema.table`.
    fn relations(&mut self) -> Result<Vec<CatalogNode>> {
        let dialect = self.dialect()?;
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let result = self.run(dialect.tables_sql().into(), None, CATALOG_CAP, &op)?;
        Ok(result
            .rows
            .into_iter()
            .filter_map(|row| {
                let mut cells = row.into_iter().map(|cell| match cell {
                    Value::Text(text) => text,
                    _ => String::new(),
                });
                let (schema, name, kind) = (cells.next()?, cells.next()?, cells.next()?);
                if name.is_empty() {
                    return None;
                }
                let name = dialect.listed_name(&schema, &name);
                Some(CatalogNode {
                    name,
                    kind: if kind == "BASE TABLE" {
                        NodeKind::Table
                    } else {
                        NodeKind::View
                    },
                    detail: String::new(),
                    has_children: true,
                })
            })
            .filter(|node| self.pins.is_empty() || self.pins.contains(&node.name))
            .collect())
    }

    /// A relation's columns with their types, `pk` and `not null`.
    fn columns(&mut self, relation: &str) -> Result<Vec<CatalogNode>> {
        let dialect = self.dialect()?;
        let (schema, table) = split_relation(relation, dialect);
        let params = dialect.table_params(schema, table);
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let columns = self.run(dialect.columns_sql().into(), Some(params.clone()), CATALOG_CAP, &op)?;
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let keys = self.run(dialect.key_sql().into(), Some(params.clone()), CATALOG_CAP, &op)?;
        let key_names: Vec<String> = keys.rows.into_iter().filter_map(first_text).collect();
        // Foreign keys are best effort, so a database that cannot say still
        // lists its columns.
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let references = self
            .run(dialect.foreign_key_sql().into(), Some(params), CATALOG_CAP, &op)
            .map(|result| foreign_keys(result.rows, dialect))
            .unwrap_or_default();
        Ok(columns
            .rows
            .into_iter()
            .filter_map(|row| {
                let mut cells = row.into_iter().map(|cell| match cell {
                    Value::Text(text) => text,
                    _ => String::new(),
                });
                let (name, spanner_type, nullable) = (cells.next()?, cells.next()?, cells.next()?);
                let mut detail = spanner_type.to_ascii_lowercase();
                if key_names.contains(&name) {
                    detail.push_str(" pk");
                }
                if nullable == "NO" {
                    detail.push_str(" not null");
                }
                if let Some(targets) = references.get(&name) {
                    detail.push_str(" fk -> ");
                    detail.push_str(&targets.join(", "));
                }
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail: detail.trim().to_string(),
                    has_children: false,
                })
            })
            .collect())
    }
}

/// Each foreign key column and the `table.column`s it references, from the
/// rows of `foreign_key_sql`.
fn foreign_keys(rows: Vec<Vec<Value>>, dialect: Dialect) -> BTreeMap<String, Vec<String>> {
    let mut references: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in rows {
        let cells: Vec<String> = row
            .into_iter()
            .map(|cell| match cell {
                Value::Text(text) => text,
                _ => String::new(),
            })
            .collect();
        let [column, schema, table, target] = cells.as_slice() else {
            continue;
        };
        let target = format!("{}.{target}", dialect.listed_name(schema, table));
        let targets = references.entry(column.clone()).or_default();
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    references
}

fn first_text(row: Vec<Value>) -> Option<String> {
    match row.into_iter().next() {
        Some(Value::Text(text)) => Some(text),
        _ => None,
    }
}

/// `schema.table` as its two parts; a plain name is in the default schema.
/// Spanner names cannot contain a dot, so the split is never ambiguous.
fn split_relation(relation: &str, dialect: Dialect) -> (&str, &str) {
    relation.split_once('.').unwrap_or((dialect.default_schema(), relation))
}

impl Drop for Spanner {
    /// Best effort: Spanner deletes an idle session after an hour anyway.
    fn drop(&mut self) {
        let current = self.sessions.current.lock().ok().and_then(|mut current| current.take());
        if let Some(id) = current {
            let _ = self.client.delete(&self.sessions.url(&id), CLOSE_TIMEOUT);
        }
    }
}

impl Backend for Spanner {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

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

    /// Before quoting a cached name, learn how this database quotes.
    fn prepare_relation(&mut self, _path: &[String]) -> Result<()> {
        self.dialect().map(|_| ())
    }

    fn quote_ident(&self, name: &str) -> String {
        self.dialect.unwrap_or(Dialect::GoogleSql).quote(name)
    }

    /// PostgreSQL folds unquoted names to lower case; GoogleSQL ignores case.
    fn ident_needs_quoting(&self, name: &str) -> bool {
        self.dialect == Some(Dialect::Postgres) && name.chars().any(|c| c.is_ascii_uppercase())
    }

    /// Arrays, structs, JSON, protos and token lists cannot be grouped or
    /// counted distinct in Spanner.
    fn is_comparable_type(&self, col_detail: &str) -> bool {
        crate::profile::is_comparable_type(col_detail)
            && !col_detail.contains("[]")
            && !col_detail
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|word| {
                    ["array", "struct", "json", "jsonb", "proto", "tokenlist"]
                        .iter()
                        .any(|kind| word.eq_ignore_ascii_case(kind))
                })
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [relation] = path else {
            return None;
        };
        let dialect = self.dialect.unwrap_or(Dialect::GoogleSql);
        let (schema, table) = split_relation(relation, dialect);
        Some(if schema == dialect.default_schema() {
            dialect.quote(table)
        } else {
            format!("{}.{}", dialect.quote(schema), dialect.quote(table))
        })
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Sql, sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let op = Operation::new(&self.epoch, limits.timeout);
        self.run(sql.to_string(), None, limits.row_cap, &op)
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend(dialect: Option<Dialect>) -> Spanner {
        let access = Access {
            tls: Default::default(),
            base_url: "http://127.0.0.1:1".into(),
            auth: gcp::Auth::Emulator(None),
            trust_server_certificate: false,
        };
        let database = Database {
            project: "p".into(),
            instance: "i".into(),
            database: "d".into(),
        };
        let mut spanner = Spanner::new("s".into(), access, database, &[]).unwrap();
        spanner.dialect = dialect;
        spanner
    }

    #[test]
    fn names_are_quoted_the_way_each_dialect_reads_them() {
        let path = |name: &str| vec![name.to_string()];
        let google = backend(Some(Dialect::GoogleSql));
        assert_eq!(google.relation_sql(&path("Singers")).unwrap(), "`Singers`");
        assert_eq!(google.relation_sql(&path("sales.Orders")).unwrap(), "`sales`.`Orders`");
        assert_eq!(google.quote_ident("Select"), "`Select`");
        assert_eq!(google.quote_ident("we`ird\\"), r"`we\`ird\\`");
        assert!(!google.ident_needs_quoting("Singers"));
        let pg = backend(Some(Dialect::Postgres));
        assert_eq!(pg.relation_sql(&path("singers")).unwrap(), "\"singers\"");
        assert_eq!(pg.relation_sql(&path("sales.orders")).unwrap(), "\"sales\".\"orders\"");
        assert_eq!(pg.quote_ident("we\"ird"), "\"we\"\"ird\"");
        assert!(pg.ident_needs_quoting("FirstName") && !pg.ident_needs_quoting("first_name"));
        assert!(pg.relation_sql(&[]).is_none());
        // Previews, skeletons and gridpnt's own catalog reads pass the SQL guard.
        for sql in [
            google.preview_sql(&path("Select")).unwrap(),
            pg.preview_sql(&path("sales.orders")).unwrap(),
            google.select_skeleton("`Singers`", &["SingerId".into(), "`Select`".into()]),
            DIALECT_SQL.to_string(),
        ]
        .into_iter()
        .chain(
            [Dialect::GoogleSql, Dialect::Postgres]
                .into_iter()
                .flat_map(|d| [d.tables_sql(), d.columns_sql(), d.key_sql()].map(str::to_string)),
        ) {
            assert!(guard::classify(&sql).allowed_read_only(), "{sql}");
        }
        // A name with a backtick is escaped, which the guard then refuses.
        let escaped = google.preview_sql(&path("we`ird")).unwrap();
        assert!(!guard::classify(&escaped).allowed_read_only(), "{escaped}");
    }

    /// A foreign key names its target as the catalog lists that table, in
    /// either dialect, and a key of two columns points at both (CAT-004).
    #[test]
    fn foreign_keys_name_their_targets_as_listed() {
        let row = |cells: [&str; 4]| cells.iter().map(|c| Value::Text(c.to_string())).collect();
        let pg = foreign_keys(
            vec![
                row(["team_id", "public", "teams", "id"]),
                row(["region", "geo", "regions", "code"]),
                row(["region", "geo", "regions", "code"]),
            ],
            Dialect::Postgres,
        );
        assert_eq!(pg["team_id"], ["teams.id"]);
        assert_eq!(pg["region"], ["geo.regions.code"]);
        let google = foreign_keys(
            vec![row(["a", "", "pairs", "x"]), row(["b", "", "pairs", "y"])],
            Dialect::GoogleSql,
        );
        assert_eq!(google["a"], ["pairs.x"]);
        assert_eq!(google["b"], ["pairs.y"]);
        for dialect in [Dialect::GoogleSql, Dialect::Postgres] {
            assert!(
                dialect
                    .foreign_key_sql()
                    .contains(if dialect == Dialect::Postgres { "$1" } else { "@schema" })
            );
        }
    }

    #[test]
    fn grouping_is_refused_for_types_spanner_cannot_compare() {
        let spanner = backend(None);
        for detail in [
            "int64 pk not null",
            "string(max)",
            "bytes(1024)",
            "timestamp",
            "numeric",
            "bigint",
        ] {
            assert!(spanner.is_comparable_type(detail), "{detail}");
        }
        for detail in [
            "array<string(max)>",
            "json",
            "jsonb",
            "bigint[]",
            "tokenlist",
            "proto<a.B>",
        ] {
            assert!(!spanner.is_comparable_type(detail), "{detail}");
        }
    }

    #[test]
    fn a_direct_query_is_guarded_too() {
        let mut spanner = backend(None);
        let limits = Limits {
            row_cap: 10,
            timeout: Duration::from_secs(1),
        };
        let error = spanner.query("DELETE FROM Singers WHERE true", &limits).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{error}");
    }
}
