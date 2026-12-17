//! Apache Hive, Spark's Thrift server and Apache Impala, which all speak
//! HiveServer2's TCLIService over Thrift. (DB-029, D-035)
//!
//! - Read-only: the SQL guard checks every statement, here as well as in
//!   `exec`. HiveServer2 has no read-only session, so Ranger (or Hive's SQL
//!   standard authorization) granting only SELECT is the server-side
//!   layer. (SAFE-002, SAFE-004)
//! - Caps: results are fetched 1000 rows at a time and only to one row past
//!   the cap, or the cell budget. (SAFE-005)
//! - Cancel and timeout: statements run asynchronously with a server-side
//!   `queryTimeout`; cancel and timeout send CancelOperation, from a fresh
//!   session if the connection broke.
//! - Credentials: the password comes from the environment and goes only into
//!   the SASL PLAIN login or HTTP Basic header. (SAFE-009)
//!
//! Transports, protocol and rows live in `transport`, `thrift`, `service`
//! and `rows`.

mod rows;
mod service;
pub mod thrift;
mod transport;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use service::Client;
use thrift::Struct;
pub use transport::{Endpoint, Kind as TransportKind};

use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value, endpoint};
use crate::config::{self, HiveTransport};
use crate::guard;

const CATALOG_TIMEOUT: Duration = Duration::from_secs(60);
const CATALOG_ROWS: usize = 50_000;
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
const FETCH_ROWS: usize = 1000;

struct Settings {
    endpoint: Endpoint,
    database: Option<String>,
}

pub struct Hive {
    label: String,
    settings: Arc<Settings>,
    pins: Vec<String>,
    /// The session, opened on first use and shared with cancel.
    client: Arc<Mutex<Option<Client>>>,
    epoch: Arc<AtomicU64>,
}

impl Hive {
    pub fn new(label: String, endpoint: Endpoint, database: Option<String>, pins: &[String]) -> Self {
        Hive {
            label,
            settings: Arc::new(Settings { endpoint, database }),
            pins: pins.to_vec(),
            client: Arc::default(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Hive) -> Result<Self> {
        let engine = cfg.flavor.name();
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let password = env(cfg.flavor.password_var()).or_else(|| env("HIVE_PASSWORD"));
        // HiveServer2 refuses an empty password even with authentication off,
        // so without one gridpnt sends `anonymous`, as Hive's JDBC driver does.
        let (user, password) = match &cfg.user {
            Some(user) => (user.clone(), password.unwrap_or_else(|| "anonymous".into())),
            None => ("anonymous".to_string(), "anonymous".to_string()),
        };
        let (host, port, tls, kind) = match &cfg.transport {
            HiveTransport::Http { path } => {
                let base = endpoint::base_url(engine, &cfg.host, cfg.port, cfg.sslmode, cfg.flavor.default_port(true))?;
                let has_path = base.splitn(4, '/').nth(3).is_some_and(|p| !p.is_empty());
                let url = if has_path {
                    base.clone()
                } else {
                    format!("{base}/{}", path.trim_start_matches('/'))
                };
                (
                    String::new(),
                    0,
                    base.starts_with("https://"),
                    TransportKind::Http { url },
                )
            }
            HiveTransport::Binary { sasl } => {
                if cfg.host.contains("://") {
                    return Err(format!("{engine} host must be a name for the binary transport"));
                }
                let tls = match cfg.sslmode {
                    Some(config::SslMode::Disable) => false,
                    Some(config::SslMode::Require) => true,
                    Some(config::SslMode::Prefer) | None => !endpoint::is_loopback(&cfg.host),
                };
                let port = cfg.port.unwrap_or(cfg.flavor.default_port(false));
                (cfg.host.clone(), port, tls, TransportKind::Binary { sasl: *sasl })
            }
        };
        let endpoint = Endpoint {
            engine,
            host,
            port,
            tls,
            trust_server_certificate: cfg.trust_server_certificate,
            trust: cfg.tls.clone(),
            kind,
            user,
            password,
        };
        Ok(Hive::new(label, endpoint, cfg.database.clone(), &cfg.pins))
    }

    /// Run `sql` (or a metadata request) and read at most `cap` rows.
    fn run(&self, request: Request, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, timeout);
        let (client, settings) = (Arc::clone(&self.client), Arc::clone(&self.settings));
        http::run(&op, move |op, job| {
            let seconds = op.remaining()?.as_secs().max(1);
            let handle = with_session(&client, &settings, op.remaining()?, |c| match &request {
                Request::Statement(sql) => c.execute(sql, seconds, op.remaining()?),
                Request::Metadata(method, fields) => {
                    let fields: Vec<(i16, &str)> = fields.iter().map(|(id, v)| (*id, v.as_str())).collect();
                    c.metadata(method, &fields, op.remaining()?)
                }
            })?;
            let (stop_client, stop_settings, stop_handle) =
                (Arc::clone(&client), Arc::clone(&settings), handle.clone());
            // Cancel and timeout stop the statement on the server as well.
            job.track(move || stop(&stop_client, &stop_settings, &stop_handle))?;
            let result = read(&client, &settings, &handle, cap, &op);
            job.finished(&op, &result);
            if result.is_ok() {
                let _ = with_open(&client, |c| c.close_operation(&handle, STOP_TIMEOUT));
            }
            result
        })
    }

    fn catalog(&self, method: &'static str, fields: Vec<(i16, String)>) -> Result<ResultSet> {
        self.run(Request::Metadata(method, fields), CATALOG_ROWS, CATALOG_TIMEOUT)
    }

    fn schemas(&self) -> Result<Vec<CatalogNode>> {
        let rs = self.catalog("GetSchemas", Vec::new())?;
        let mut names: Vec<String> = rs
            .rows
            .iter()
            .filter_map(|row| text(row, 0))
            .filter(|schema| self.schema_pinned(schema))
            .map(str::to_string)
            .collect();
        names.sort();
        names.dedup();
        Ok(names
            .into_iter()
            .map(|name| CatalogNode {
                name,
                kind: NodeKind::Schema,
                detail: String::new(),
                has_children: true,
            })
            .collect())
    }

    fn tables(&self, schema: &str) -> Result<Vec<CatalogNode>> {
        // The schema name is a pattern to the server, so keep exact matches.
        let rs = self.catalog("GetTables", vec![(3, schema.to_string()), (4, "%".into())])?;
        let mut nodes: Vec<CatalogNode> = rs
            .rows
            .iter()
            .filter(|row| text(row, 1) == Some(schema))
            .filter_map(|row| {
                let name = text(row, 2)?;
                if !self.table_pinned(schema, name) {
                    return None;
                }
                let kind = if text(row, 3).is_some_and(|t| t.to_ascii_uppercase().contains("VIEW")) {
                    NodeKind::View
                } else {
                    NodeKind::Table
                };
                Some(CatalogNode {
                    name: name.to_string(),
                    kind,
                    detail: String::new(),
                    has_children: true,
                })
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn columns(&self, schema: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let fields = vec![(3, schema.to_string()), (4, table.to_string()), (5, "%".into())];
        let rs = self.catalog("GetColumns", fields)?;
        // Primary keys are informational in Hive and missing elsewhere: best effort.
        let keys: Vec<String> = self
            .catalog("GetPrimaryKeys", vec![(3, schema.to_string()), (4, table.to_string())])
            .map(|pk| pk.rows.iter().filter_map(|r| text(r, 3)).map(str::to_string).collect())
            .unwrap_or_default();
        let references = self.foreign_keys(schema, table);
        Ok(rs
            .rows
            .iter()
            .filter(|row| text(row, 1) == Some(schema) && text(row, 2) == Some(table))
            .filter_map(|row| {
                let name = text(row, 3)?.to_string();
                let mut detail = text(row, 5).unwrap_or("").to_ascii_lowercase();
                if keys.contains(&name) {
                    detail.push_str(" pk");
                }
                // NULLABLE 0 is columnNoNulls.
                if matches!(row.get(10), Some(Value::Integer(0))) {
                    detail.push_str(" not null");
                }
                if let Some(targets) = references.get(&name) {
                    detail.push_str(" fk -> ");
                    detail.push_str(&targets.join(", "));
                }
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail,
                    has_children: false,
                })
            })
            .collect())
    }

    /// Each foreign key column of `schema.table` and the columns it
    /// references: `table.column` in the same schema, `schema.table.column`
    /// in another. Like primary keys they are informational in Hive and
    /// missing elsewhere, so this is best effort. (CAT-004)
    fn foreign_keys(&self, schema: &str, table: &str) -> BTreeMap<String, Vec<String>> {
        // With no parent named, the server gives every key the foreign
        // table (fields 6 and 7) declares.
        let fields = vec![(6, schema.to_string()), (7, table.to_string())];
        let mut references: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let Ok(rs) = self.catalog("GetCrossReference", fields) else {
            return references;
        };
        for row in &rs.rows {
            // PKTABLE_SCHEM, PKTABLE_NAME, PKCOLUMN_NAME, then FKTABLE_SCHEM,
            // FKTABLE_NAME, FKCOLUMN_NAME.
            let (Some(target_table), Some(target_column), Some(column)) = (text(row, 2), text(row, 3), text(row, 7))
            else {
                continue;
            };
            if text(row, 5).is_some_and(|s| s != schema) || text(row, 6).is_some_and(|t| t != table) {
                continue;
            }
            let target = match text(row, 1) {
                Some(target_schema) if target_schema != schema => {
                    format!("{target_schema}.{target_table}.{target_column}")
                }
                _ => format!("{target_table}.{target_column}"),
            };
            let targets = references.entry(column.to_string()).or_default();
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
        references
    }

    fn schema_pinned(&self, schema: &str) -> bool {
        self.pins.is_empty()
            || self
                .pins
                .iter()
                .any(|pin| pin == schema || pin.split_once('.').is_some_and(|(s, _)| s == schema))
    }

    fn table_pinned(&self, schema: &str, table: &str) -> bool {
        self.pins.is_empty()
            || self
                .pins
                .iter()
                .any(|pin| pin == schema || pin.split_once('.').is_some_and(|(s, t)| s == schema && t == table))
    }
}

impl Drop for Hive {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.client.try_lock()
            && let Some(client) = guard.as_mut()
        {
            client.close(Duration::from_secs(2));
        }
    }
}

enum Request {
    Statement(String),
    /// A metadata method and its string fields by id.
    Metadata(&'static str, Vec<(i16, String)>),
}

/// Whether the session or connection is gone, so a new one is needed.
fn lost(error: &str) -> bool {
    error.contains("connection to ")
        || error.contains("connection closed")
        || error == "request timed out"
        || error.contains("Invalid SessionHandle")
        || error.contains("Invalid session")
}

/// Run `f` on the session, opening one first if needed. A session the server
/// forgot, or a connection that broke, is replaced and `f` tried once more.
fn with_session<T>(
    client: &Mutex<Option<Client>>,
    settings: &Settings,
    timeout: Duration,
    mut f: impl FnMut(&mut Client) -> Result<T>,
) -> Result<T> {
    let mut guard = client.lock().unwrap();
    for attempt in 0..2 {
        if guard.is_none() {
            *guard = Some(Client::open(&settings.endpoint, settings.database.as_deref(), timeout)?);
        }
        let result = f(guard.as_mut().expect("opened above"));
        match result {
            Err(e) if lost(&e) => {
                *guard = None;
                if attempt == 0 && e != "request timed out" {
                    continue;
                }
                return Err(e);
            }
            other => return other,
        }
    }
    unreachable!("the loop returns on its second pass")
}

/// Run `f` on the open session; a broken connection is dropped.
fn with_open<T>(client: &Mutex<Option<Client>>, f: impl FnOnce(&mut Client) -> Result<T>) -> Result<T> {
    let mut guard = client.lock().unwrap();
    let session = guard.as_mut().ok_or("the session was closed")?;
    let result = f(session);
    if matches!(&result, Err(e) if lost(e)) {
        *guard = None;
    }
    result
}

/// Cancel and close the operation, on a fresh session if the old one broke.
fn stop(client: &Mutex<Option<Client>>, settings: &Settings, handle: &Struct) {
    let mut guard = client.lock().unwrap();
    if let Some(session) = guard.as_mut()
        && session.cancel(handle, STOP_TIMEOUT).is_ok()
    {
        let _ = session.close_operation(handle, STOP_TIMEOUT);
        return;
    }
    if let Some(old) = guard.take() {
        old.shutdown();
    }
    if let Ok(mut fresh) = Client::open(&settings.endpoint, settings.database.as_deref(), STOP_TIMEOUT) {
        let _ = fresh.cancel(handle, STOP_TIMEOUT);
        let _ = fresh.close_operation(handle, STOP_TIMEOUT);
        *guard = Some(fresh);
    }
}

/// Wait for the operation to finish, then fetch its rows.
fn read(
    client: &Mutex<Option<Client>>,
    settings: &Settings,
    handle: &Struct,
    cap: usize,
    op: &Operation,
) -> Result<ResultSet> {
    let engine = settings.endpoint.engine;
    let mut pause = Duration::from_millis(50);
    loop {
        let state = with_open(client, |c| c.state(handle, op.remaining()?))?;
        match state {
            service::FINISHED => break,
            service::CANCELED | service::CLOSED => {
                return Err(format!("[{engine} CANCELED] the statement was cancelled on the server"));
            }
            service::TIMEDOUT => return Err(op.timed_out()),
            _ => {}
        }
        thread::sleep(pause.min(op.remaining()?));
        pause = (pause * 3 / 2).min(Duration::from_millis(500));
    }
    // TOperationHandle.hasResultSet
    if handle.bool(3) == Some(false) {
        return Ok(ResultSet::default());
    }
    let descs = with_open(client, |c| c.columns(handle, op.remaining()?))?;
    let columns: Vec<rows::Column> = descs.iter().map(rows::column).collect();
    let mut result = ResultSet {
        columns: columns.iter().map(|c| c.name.clone()).collect(),
        column_types: columns.iter().map(|c| c.type_name.clone()).collect(),
        ..ResultSet::default()
    };
    let mut bytes = 0;
    loop {
        let want = (cap.saturating_add(1) - result.rows.len()).clamp(1, FETCH_ROWS);
        let rowset = with_open(client, |c| c.fetch(handle, want, op.remaining()?))?;
        let (count, left_over) = rows::append(&rowset, &columns, &mut result.rows, &mut bytes, cap)?;
        if left_over {
            result.truncated = true;
            break;
        }
        if count == 0 {
            break;
        }
    }
    Ok(result)
}

fn text(row: &[Value], index: usize) -> Option<&str> {
    match row.get(index) {
        Some(Value::Text(s)) => Some(s),
        _ => None,
    }
}

impl Backend for Hive {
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
            [] => self.schemas(),
            [schema] => self.tables(schema),
            [schema, table] => self.columns(schema, table),
            _ => Ok(Vec::new()),
        }
    }

    /// HiveQL, Spark SQL and Impala quote names with backticks.
    fn quote_ident(&self, name: &str) -> String {
        format!("`{}`", name.replace('`', "``"))
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [schema, table] = path else { return None };
        Some(format!("{}.{}", self.quote_ident(schema), self.quote_ident(table)))
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify(sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(Request::Statement(sql.to_string()), limits.row_cap, limits.timeout)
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

    #[test]
    fn names_are_quoted_with_backticks_and_lost_sessions_are_recognised() {
        let endpoint = Endpoint {
            trust: Default::default(),
            engine: "Hive",
            host: "localhost".into(),
            port: 1,
            tls: false,
            trust_server_certificate: false,
            kind: TransportKind::Binary { sasl: true },
            user: "a".into(),
            password: "b".into(),
        };
        let hive = Hive::new("h".into(), endpoint, None, &[]);
        let path = ["sales".to_string(), "or`ders".to_string()];
        assert_eq!(hive.relation_sql(&path).unwrap(), "`sales`.`or``ders`");
        assert!(lost("connection to Hive lost: broken pipe"));
        assert!(lost("[Hive HY000] Invalid SessionHandle: SessionHandle [x]"));
        assert!(!lost("[Hive 42S02] Table not found"));
    }
}
