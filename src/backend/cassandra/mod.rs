//! Cassandra and ScyllaDB over the CQL native protocol. (DB-020, D-032)
//!
//! - Reads only: every statement is checked again here by the CQL guard, and
//!   the connection opens with no write rights of its own to lean on, so a
//!   least-privilege role is the real guarantee. (SAFE-002, SAFE-011)
//! - Caps: results are read page by page and stop one row past the cap, and
//!   at 16 MiB of cell data. (SAFE-005)
//! - `ALLOW FILTERING` makes every node read every partition. The first run
//!   of such a query is refused with a warning; running it again goes ahead,
//!   as BigQuery's scan warning does. (SAFE-008)
//! - Cancel shuts the socket down; the next query reconnects.
//! - The password comes from `CASSANDRA_PASSWORD` or `SCYLLA_PASSWORD`,
//!   never the config. (SAFE-009)

mod frame;
mod sigv4;
mod types;
mod wire;

use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::refuse_once::RefuseOnce;
use super::{
    Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value, Warning, billing, endpoint,
};
use crate::config::{self, TlsTrust};
use crate::guard;
use wire::{AwsLogin, Connection, Failure, Target};

/// A Keyspaces SigV4 login: only to AWS's own hosts (or this machine, for
/// tests), only over TLS off this machine, with credentials from the AWS
/// environment. (DB-041, SAFE-009)
fn keyspaces_login(host: &str, tls: bool, aws: &config::CqlAws) -> Result<AwsLogin> {
    let loopback = endpoint::is_loopback(host);
    if !loopback && !super::cloud_auth::is_aws_host(host) {
        return Err(format!(
            "refusing to sign an AWS login for `{host}`: Amazon Keyspaces endpoints are under amazonaws.com"
        ));
    }
    if !loopback && !tls {
        return Err("a SigV4 login is sent only over TLS: remove `sslmode = disable`".into());
    }
    let (creds, region) = super::cloud_auth::resolve_aws_from_system(aws.profile.as_deref(), aws.region.as_deref())?;
    Ok(AwsLogin { creds, region })
}

/// Cell bytes kept in memory for one result (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// Rows asked for per page.
const PAGE_SIZE: usize = 5_000;
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);
const METADATA_ROW_CAP: usize = 50_000;

/// Words that must be quoted to be used as a name.
const RESERVED: &[&str] = &[
    "add",
    "allow",
    "alter",
    "and",
    "apply",
    "asc",
    "authorize",
    "batch",
    "begin",
    "by",
    "columnfamily",
    "create",
    "delete",
    "desc",
    "describe",
    "drop",
    "entries",
    "execute",
    "from",
    "full",
    "grant",
    "if",
    "in",
    "index",
    "infinity",
    "insert",
    "into",
    "is",
    "keyspace",
    "limit",
    "materialized",
    "modify",
    "nan",
    "norecursive",
    "not",
    "null",
    "of",
    "on",
    "or",
    "order",
    "primary",
    "rename",
    "replace",
    "revoke",
    "schema",
    "select",
    "set",
    "table",
    "to",
    "token",
    "truncate",
    "unlogged",
    "update",
    "use",
    "using",
    "view",
    "where",
    "with",
];

pub struct Cassandra {
    target: Target,
    label: String,
    pins: Vec<String>,
    connection: Option<Connection>,
    /// The socket in use, so cancel can shut it down from another thread.
    socket: Arc<Mutex<Option<TcpStream>>>,
    cancelled: Arc<AtomicBool>,
    /// The `ALLOW FILTERING` statement last warned about.
    warned: RefuseOnce,
}

impl Cassandra {
    /// Read connection settings and borrow the password from the environment.
    pub fn from_config(label: String, cfg: &config::Cassandra) -> Result<Self> {
        let prefix = cfg.flavor.env_prefix();
        let env = |name: &str| std::env::var(format!("{prefix}_{name}")).ok().filter(|v| !v.is_empty());
        let host = cfg
            .host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        // Plain TCP only to this machine, unless the connection says otherwise.
        let tls = match cfg.sslmode {
            Some(config::SslMode::Disable) => false,
            Some(config::SslMode::Require) => true,
            Some(config::SslMode::Prefer) | None => !endpoint::is_loopback(&host),
        };
        let aws = match &cfg.aws {
            None => None,
            Some(aws) => Some(keyspaces_login(&host, tls, aws)?),
        };
        let target = Target {
            name: cfg.flavor.name(),
            host,
            port: cfg.port,
            tls,
            trust_server_certificate: cfg.trust_server_certificate,
            trust: cfg.tls.clone(),
            user: cfg
                .user
                .clone()
                .or_else(|| env("USER"))
                .or_else(|| env("USERNAME"))
                .unwrap_or_default(),
            password: env("PASSWORD"),
            password_var: format!("{prefix}_PASSWORD"),
            keyspace: cfg.keyspace.clone(),
            aws,
        };
        Ok(Self::new(label, target, &cfg.pins))
    }

    fn new(label: String, target: Target, pins: &[String]) -> Self {
        Cassandra {
            target,
            label,
            pins: pins.to_vec(),
            connection: None,
            socket: Arc::default(),
            cancelled: Arc::default(),
            warned: RefuseOnce::default(),
        }
    }

    /// For tests: a plain-TCP connection to `host:port`.
    pub fn plain(label: String, host: &str, port: u16, user: Option<&str>, password: Option<&str>) -> Self {
        let target = Target {
            name: "Cassandra",
            host: host.into(),
            port,
            tls: false,
            trust_server_certificate: false,
            trust: TlsTrust::default(),
            user: user.unwrap_or_default().into(),
            password: password.map(String::from),
            password_var: "CASSANDRA_PASSWORD".into(),
            keyspace: None,
            aws: None,
        };
        Self::new(label, target, &[])
    }

    /// Run `cql`, page by page, until it is done or one row past `cap`.
    fn run(&mut self, cql: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        self.cancelled.store(false, Ordering::SeqCst);
        let deadline = Instant::now() + timeout;
        let outcome = self.pages(cql, cap, deadline);
        *self.socket.lock().unwrap() = None;
        outcome.map_err(|failure| {
            let broken = matches!(failure, Failure::Broken(_));
            if broken {
                // The stream may be mid-message; start afresh next time.
                self.connection = None;
            }
            if self.cancelled.load(Ordering::SeqCst) {
                "cancelled".to_string()
            } else if broken && Instant::now() >= deadline {
                format!("timed out after {} s", timeout.as_secs())
            } else {
                failure.message()
            }
        })
    }

    fn pages(&mut self, cql: &str, cap: usize, deadline: Instant) -> std::result::Result<ResultSet, Failure> {
        let cancelled = || Failure::Broken("cancelled".into());
        if self.connection.is_none() {
            self.connection = Some(Connection::open(&self.target, deadline)?);
        }
        let connection = self.connection.as_mut().unwrap();
        *self.socket.lock().unwrap() = connection.socket().ok();
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(cancelled());
        }

        let mut result = ResultSet::default();
        let mut bytes = 0usize;
        let mut paging_state: Option<Vec<u8>> = None;
        loop {
            let page_size = PAGE_SIZE.min(cap + 1 - result.rows.len()).max(1) as i32;
            let page = connection.query(cql, page_size, paging_state.as_deref(), deadline)?;
            if result.columns.is_empty() {
                result.columns = page.columns.iter().map(|(name, _)| name.clone()).collect();
                result.column_types = page.columns.iter().map(|(_, ty)| ty.name()).collect();
            }
            for raw in page.rows {
                if result.rows.len() == cap {
                    result.truncated = true;
                    break;
                }
                let row: Vec<Value> = raw
                    .iter()
                    .zip(&page.columns)
                    .map(|(cell, (_, ty))| types::value(cell.as_deref(), ty))
                    .collect();
                let row_bytes: usize = raw.iter().map(|c| c.as_ref().map_or(4, Vec::len)).sum();
                if bytes + row_bytes > RESULT_BYTE_LIMIT && !result.rows.is_empty() {
                    result.truncated = true;
                    break;
                }
                bytes += row_bytes;
                result.rows.push(row);
            }
            if result.truncated {
                break;
            }
            match page.paging_state {
                // The server says more rows follow, but none may be kept.
                Some(_) if result.rows.len() == cap => {
                    result.truncated = true;
                    break;
                }
                Some(state) => paging_state = Some(state),
                None => break,
            }
            if self.cancelled.load(Ordering::SeqCst) {
                return Err(cancelled());
            }
        }
        Ok(result)
    }

    fn metadata(&mut self, cql: &str) -> Result<ResultSet> {
        let result = self.run(cql, METADATA_ROW_CAP, METADATA_TIMEOUT)?;
        if result.truncated {
            return Err(format!(
                "{} catalog listing exceeds {METADATA_ROW_CAP} entries",
                self.target.name
            ));
        }
        Ok(result)
    }

    fn keyspaces(&mut self) -> Result<Vec<CatalogNode>> {
        let result = self.metadata("SELECT keyspace_name FROM system_schema.keyspaces")?;
        let pinned: Vec<&str> = self.pins.iter().map(|p| p.split('.').next().unwrap_or(p)).collect();
        let mut names: Vec<String> = result
            .rows
            .iter()
            .filter_map(|row| text(row, 0))
            .filter(|name| {
                if self.pins.is_empty() {
                    !name.starts_with("system")
                } else {
                    pinned.contains(&name.as_str())
                }
            })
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

    fn tables(&mut self, keyspace: &str) -> Result<Vec<CatalogNode>> {
        let ks = literal(keyspace);
        let tables = self.metadata(&format!(
            "SELECT table_name, comment FROM system_schema.tables WHERE keyspace_name = {ks}"
        ))?;
        let views = self.metadata(&format!(
            "SELECT view_name FROM system_schema.views WHERE keyspace_name = {ks}"
        ))?;
        let pinned: Vec<&str> = self
            .pins
            .iter()
            .filter_map(|p| p.split_once('.').filter(|(k, _)| *k == keyspace).map(|(_, t)| t))
            .collect();
        let whole_keyspace = self.pins.is_empty() || self.pins.iter().any(|p| p == keyspace);
        let mut nodes: Vec<CatalogNode> = tables
            .rows
            .iter()
            .filter_map(|row| Some((text(row, 0)?, text(row, 1).unwrap_or_default(), NodeKind::Table)))
            .chain(
                views
                    .rows
                    .iter()
                    .filter_map(|row| Some((text(row, 0)?, String::new(), NodeKind::View))),
            )
            .filter(|(name, _, _)| whole_keyspace || pinned.contains(&name.as_str()))
            .map(|(name, detail, kind)| CatalogNode {
                name,
                kind,
                detail,
                has_children: true,
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    /// Columns in the order CQL shows them: partition key, clustering
    /// columns, then the rest by name.
    fn columns(&mut self, keyspace: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let result = self.metadata(&format!(
            "SELECT column_name, type, kind, position, clustering_order FROM system_schema.columns \
             WHERE keyspace_name = {} AND table_name = {}",
            literal(keyspace),
            literal(table)
        ))?;
        let mut columns: Vec<(u8, i64, String, String)> = result
            .rows
            .iter()
            .filter_map(|row| {
                let name = text(row, 0)?;
                let ty = text(row, 1).unwrap_or_default();
                let kind = text(row, 2).unwrap_or_default();
                let position = match row.get(3) {
                    Some(Value::Integer(n)) => *n,
                    _ => 0,
                };
                let (rank, detail) = match kind.as_str() {
                    "partition_key" => (0, format!("{ty} partition key")),
                    "clustering" => {
                        let order = text(row, 4).unwrap_or_default().to_lowercase();
                        (1, format!("{ty} clustering {order}").trim_end().to_string())
                    }
                    "static" => (2, format!("{ty} static")),
                    _ => (2, ty),
                };
                Some((rank, position, name, detail))
            })
            .collect();
        columns.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
        Ok(columns
            .into_iter()
            .map(|(_, _, name, detail)| CatalogNode {
                name,
                kind: NodeKind::Column,
                detail,
                has_children: false,
            })
            .collect())
    }
}

/// A CQL string literal; `''` is the only escape.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn text(row: &[Value], index: usize) -> Option<String> {
    match row.get(index)? {
        Value::Text(s) => Some(s.clone()),
        _ => None,
    }
}

/// Whether a name reads as itself unquoted: lowercase and not a keyword.
fn plain(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !RESERVED.contains(&name)
}

/// Whether `ALLOW FILTERING` appears as two words, wherever they are.
fn allows_filtering(cql: &str) -> bool {
    let words: Vec<String> = cql
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_uppercase)
        .collect();
    words
        .windows(2)
        .any(|pair| pair[0] == "ALLOW" && pair[1] == "FILTERING")
}

impl Backend for Cassandra {
    fn label(&self) -> String {
        self.label.clone()
    }

    /// Amazon Keyspaces, Astra DB and Cosmos DB bill each read; a cluster
    /// of one's own does not, but only a host plainly one's own says so.
    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        billing::may_bill(&self.target.host, billing::MAY_BE_CQL)
    }

    fn take_warning(&mut self) -> Option<Warning> {
        self.warned.take_warning()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.keyspaces(),
            [keyspace] => self.tables(keyspace),
            [keyspace, table] => self.columns(keyspace, table),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        if plain(name) {
            name.to_string()
        } else {
            wire::quote(name)
        }
    }

    fn ident_needs_quoting(&self, name: &str) -> bool {
        !plain(name)
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [keyspace, table] = path else { return None };
        Some(format!("{}.{}", self.quote_ident(keyspace), self.quote_ident(table)))
    }

    fn query(&mut self, cql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Cql, cql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        if allows_filtering(cql) {
            let warning = format!(
                "ALLOW FILTERING makes every {} node read every partition, which can be slow and load the cluster. Run the query again to go ahead.",
                self.target.name
            );
            // Slow and heavy, but not billed by the read.
            self.warned.check(cql, &warning, Warning::Load)?;
        } else {
            self.warned.forget();
        }
        self.run(cql, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Cql
    }

    /// CQL reads like SQL closely enough for table and column completion.
    fn supports_sql_lsp(&self) -> bool {
        true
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
    fn names_are_quoted_when_cql_would_read_them_differently() {
        assert!(plain("orders_2024"));
        for name in ["Orders", "first name", "select", "token", "1st", "we\"ird", ""] {
            assert!(!plain(name), "{name}");
        }
        assert_eq!(literal("it's"), "'it''s'");
    }

    #[test]
    fn allow_filtering_is_found_across_lines_and_case() {
        assert!(allows_filtering("SELECT * FROM t WHERE v = 1 allow\n  Filtering"));
        assert!(!allows_filtering("SELECT * FROM t WHERE allow_filtering = 1"));
    }
}

#[cfg(test)]
mod tls_policy {
    use super::*;

    fn tls(host: &str, sslmode: Option<config::SslMode>) -> bool {
        let cfg = config::Cassandra {
            flavor: config::CqlFlavor::Cassandra,
            host: host.into(),
            port: 9042,
            user: None,
            keyspace: None,
            sslmode,
            trust_server_certificate: false,
            tls: Default::default(),
            pins: Vec::new(),
            aws: None,
        };
        Cassandra::from_config("t".into(), &cfg).unwrap().target.tls
    }

    /// A Keyspaces SigV4 login is signed only for AWS hosts, over TLS.
    #[test]
    fn sigv4_goes_only_to_aws_over_tls() {
        let aws = config::CqlAws::default();
        let error = keyspaces_login("cassandra.example.com", true, &aws).err().unwrap();
        assert!(error.contains("amazonaws.com"), "{error}");
        let error = keyspaces_login("cassandra.us-east-1.amazonaws.com", false, &aws)
            .err()
            .unwrap();
        assert!(error.contains("only over TLS"), "{error}");
    }

    #[test]
    fn plain_tcp_goes_only_to_this_machine_unless_asked() {
        assert!(tls("10.0.0.5", None));
        assert!(tls("cassandra.example.com", Some(config::SslMode::Prefer)));
        assert!(!tls("10.0.0.5", Some(config::SslMode::Disable)));
        assert!(!tls("127.0.0.1", None));
        assert!(!tls("[::1]", None));
        assert!(tls("localhost", Some(config::SslMode::Require)));
    }
}
