//! MySQL / MariaDB backend over the in-house blocking MySQL wire protocol v10
//! client. (DB-006, D-028)
//!
//! - Pure-Rust blocking TCP / rustls (OS trust store, optional mTLS, opt-in
//!   `trust_server_certificate = on`) / Unix domain socket client.
//! - Supports `mysql_native_password`, `caching_sha2_password`,
//!   `sha256_password`, `mysql_clear_password` (TLS/Unix only), `unix_socket` /
//!   `auth_socket`, plus cloud token borrowing (`auth = azure` via `az` CLI,
//!   `auth = aws` via `aws` CLI, `auth = gcloud` via `gcloud`). A token login
//!   to a server that is neither on this machine nor a Unix socket needs
//!   `sslmode = require` (the default there), checked before a token is
//!   minted.
//! - Borrows credentials from `MYSQL_PWD` / `~/.my.cnf` (never stored in
//!   `connections.ini`, `SAFE-009`).
//! - Enforces read-only at both session (`SET SESSION transaction_read_only = 1`
//!   with fallback to `tx_read_only = 1`) and transaction
//!   (`START TRANSACTION READ ONLY` + `sql_select_limit = cap + 1` + `ROLLBACK`)
//!   levels, omits `CLIENT_MULTI_STATEMENTS` (`SAFE-003`), refuses non-resultset
//!   `OK_Packet` inside `query()` (`SAFE-004`), and cancels server-side via
//!   out-of-band `KILL QUERY <connection_id>` (`SAFE-005`).
//! - Lazy `schema -> table/view -> column` catalog browsing via
//!   `information_schema` with PK/FK metadata (`CAT-004`), pins (`CAT-002`),
//!   and disk caching (`CAT-003`).

pub mod auth;
pub mod types;
pub mod wire;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::backend::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value};
use crate::backend::{auth_ext, endpoint};
use crate::config::{self, MysqlAuth, SslMode};
use wire::{Client, ConnectConfig};

const METADATA_ROW_CAP: usize = 50_000;
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Mysql {
    name: String,
    client: Client,
    write_enabled: bool,
    /// Schema -> optional table allowlist (empty Vec means all tables in schema).
    pins: BTreeMap<String, Vec<String>>,
    cancel_requested: Arc<AtomicBool>,
    /// Why each statement may cost money: a host not plainly one's own may
    /// be a service that bills them (see `billing`).
    statement_cost: Option<crate::backend::billing::Cost>,
    /// How the connection made is protected: `sslmode = prefer` may have
    /// settled for plain text (DIST-003).
    tls: &'static str,
}

impl Mysql {
    pub fn connect(name: String, cfg: &config::Mysql) -> Result<Self> {
        Self::connect_with_write(name, cfg, false)
    }

    pub fn connect_writable(name: String, cfg: &config::Mysql) -> Result<Self> {
        Self::connect_with_write(name, cfg, true)
    }

    fn connect_with_write(name: String, cfg: &config::Mysql, write_enabled: bool) -> Result<Self> {
        // A token travels as the password, so it never crosses a network
        // without TLS; this is checked before one is minted, as PostgreSQL
        // does.
        let sslmode = cfg.sslmode.unwrap_or_else(|| default_sslmode(&cfg.host));
        let remote = !cfg.host.starts_with('/') && !endpoint::is_loopback(&cfg.host);
        if cfg.auth != MysqlAuth::Standard && remote && sslmode != SslMode::Require {
            return Err(
                "token logins (`auth = aws`, `azure` or `gcloud`) send the token as the password, so they need TLS: set `sslmode = require` (or leave it unset)".into(),
            );
        }
        let user = auth::resolve_user(cfg.user.as_deref());
        let password = match cfg.auth {
            MysqlAuth::Standard => auth::resolve_password(),
            MysqlAuth::Azure => match std::env::var("MYSQL_PWD").ok().filter(|v| !v.is_empty()) {
                Some(tok) => Some(tok),
                None => Some(auth_ext::az_access_token(&["--resource-type", "oss-rdbms"])?),
            },
            MysqlAuth::Aws => match std::env::var("MYSQL_PWD").ok().filter(|v| !v.is_empty()) {
                Some(tok) => Some(tok),
                None => Some(auth_ext::aws_rds_auth_token(&cfg.host, cfg.port, &user, "MYSQL_PWD")?),
            },
            MysqlAuth::Gcloud => match std::env::var("MYSQL_PWD").ok().filter(|v| !v.is_empty()) {
                Some(tok) => Some(tok),
                None => Some(auth_ext::gcloud_sql_login_token("MYSQL_PWD")?),
            },
        };
        Self::connect_with_options(name, cfg, user, password, write_enabled)
    }

    pub fn connect_with_password(name: String, cfg: &config::Mysql, password: Option<String>) -> Result<Self> {
        let user = auth::resolve_user(cfg.user.as_deref());
        Self::connect_with_options(name, cfg, user, password, false)
    }

    pub fn connect_with_options(
        name: String,
        cfg: &config::Mysql,
        user: String,
        password: Option<String>,
        write_enabled: bool,
    ) -> Result<Self> {
        let sslmode = cfg.sslmode.unwrap_or_else(|| default_sslmode(&cfg.host));
        let client = Client::connect(&ConnectConfig {
            host: cfg.host.clone(),
            port: cfg.port,
            database: cfg.database.clone(),
            user,
            password,
            sslmode,
            sslcert: cfg.sslcert.clone(),
            sslkey: cfg.sslkey.clone(),
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })?;
        Ok(Self::opened(name, client, cfg, write_enabled))
    }

    /// The backend over `client`, made as `cfg` says: the one place its
    /// settings become its state, its statement cost among them.
    fn opened(name: String, client: Client, cfg: &config::Mysql, write_enabled: bool) -> Self {
        let tls = crate::backend::tls_word(client.encrypted(), cfg.trust_server_certificate);
        Mysql {
            name,
            client,
            write_enabled,
            pins: parse_pins(&cfg.pins),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            statement_cost: crate::backend::billing::of_mysql(cfg),
            tls,
        }
    }

    /// The backend as `cfg` makes it, over a socket that reaches no
    /// server: for tests of what it decides before anything is sent.
    #[cfg(test)]
    pub(crate) fn unconnected(name: String, cfg: &config::Mysql) -> Self {
        Self::opened(name, Client::unconnected(), cfg, false)
    }

    pub fn with_write_enabled(mut self, enabled: bool) -> Self {
        self.write_enabled = enabled;
        self
    }

    fn list_schemas(&mut self) -> Result<Vec<CatalogNode>> {
        if !self.pins.is_empty() {
            return Ok(self
                .pins
                .keys()
                .map(|schema| CatalogNode {
                    name: schema.clone(),
                    kind: NodeKind::Schema,
                    detail: String::new(),
                    has_children: true,
                })
                .collect());
        }

        // Vitess (and PlanetScale's MySQL) passes `information_schema.SCHEMATA`
        // to one tablet, which names its own databases (`vt_<keyspace>_0`,
        // `_vt`); `SHOW DATABASES` lists the keyspaces queries use. (DB-040)
        let sql = if self.client.server_version.contains("Vitess") {
            "SHOW DATABASES"
        } else {
            "SELECT SCHEMA_NAME \
             FROM information_schema.SCHEMATA \
             WHERE SCHEMA_NAME NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys') \
             ORDER BY SCHEMA_NAME"
        };
        let rs = self
            .client
            .query(sql, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)?;
        Ok(rs
            .rows
            .into_iter()
            .filter_map(|row| {
                let name = as_text(row.first()?)?;
                if matches!(
                    name.to_ascii_lowercase().as_str(),
                    "information_schema" | "mysql" | "performance_schema" | "sys" | "metrics_schema" | "_statistics_"
                        // OceanBase's and Vitess's own system databases; OceanBase
                        // 4 also lists its label-security and audit schemas and
                        // its recycle bin in a MySQL tenant. (DB-040)
                        | "oceanbase"
                        | "lbacsys"
                        | "oraauditor"
                        | "__recyclebin"
                        | "_vt"
                ) {
                    return None;
                }
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Schema,
                    detail: String::new(),
                    has_children: true,
                })
            })
            .collect())
    }

    fn list_relations(&mut self, schema: &str) -> Result<Vec<CatalogNode>> {
        let schema_lit = quote_mysql_literal(schema)?;
        let sql = format!(
            "SELECT TABLE_NAME, TABLE_TYPE, COALESCE(TABLE_COMMENT, '') \
             FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = {schema_lit} \
               AND TABLE_TYPE IN ('BASE TABLE', 'VIEW', 'SYSTEM VERSIONED') \
             ORDER BY TABLE_NAME"
        );
        let rs = self
            .client
            .query(&sql, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)?;
        let allowed_tables = self.pins.get(schema).filter(|tables| !tables.is_empty());

        Ok(rs
            .rows
            .into_iter()
            .filter_map(|row| {
                let name = as_text(row.first()?)?;
                if let Some(allowed) = allowed_tables
                    && !allowed.iter().any(|t| t == &name)
                {
                    return None;
                }
                let table_type = row.get(1).and_then(as_text).unwrap_or_default();
                let kind = if table_type.eq_ignore_ascii_case("VIEW") {
                    NodeKind::View
                } else {
                    NodeKind::Table
                };
                let mut comment = row.get(2).and_then(as_text).unwrap_or_default();
                if kind == NodeKind::View && comment.eq_ignore_ascii_case("VIEW") {
                    comment.clear();
                }
                Some(CatalogNode {
                    name,
                    kind,
                    detail: comment,
                    has_children: true,
                })
            })
            .collect())
    }

    fn list_columns(&mut self, schema: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let fks = self.list_foreign_keys(schema, table).unwrap_or_default();
        let schema_lit = quote_mysql_literal(schema)?;
        let table_lit = quote_mysql_literal(table)?;
        // With each column's comment (CAT-001); a server speaking MySQL's
        // protocol without COLUMN_COMMENT gets the same list without it.
        let query = |comment: &str| {
            format!(
                "SELECT COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_KEY{comment} \
                 FROM information_schema.COLUMNS \
                 WHERE TABLE_SCHEMA = {schema_lit} \
                   AND TABLE_NAME = {table_lit} \
                 ORDER BY ORDINAL_POSITION"
            )
        };
        let rs = match self.client.query(
            &query(", COLUMN_COMMENT"),
            METADATA_ROW_CAP,
            METADATA_TIMEOUT,
            &self.cancel_requested,
        ) {
            Ok(rs) => rs,
            Err(_) => self
                .client
                .query(&query(""), METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)?,
        };

        Ok(rs
            .rows
            .into_iter()
            .filter_map(|row| {
                let name = as_text(row.first()?)?;
                let mut detail = row.get(1).and_then(as_text).unwrap_or_default();
                let is_nullable = row
                    .get(2)
                    .and_then(as_text)
                    .is_some_and(|v| v.eq_ignore_ascii_case("YES"));
                let is_pk = row
                    .get(3)
                    .and_then(as_text)
                    .is_some_and(|v| v.eq_ignore_ascii_case("PRI"));
                if is_pk {
                    detail.push_str(" pk");
                }
                if !is_nullable {
                    detail.push_str(" not null");
                }
                if let Some(targets) = fks.get(&name) {
                    detail.push_str(" fk -> ");
                    detail.push_str(&targets.join(", "));
                }
                let comment = row.get(4).and_then(as_text);
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail: super::with_comment(detail.trim().to_string(), comment.as_deref()),
                    has_children: false,
                })
            })
            .collect())
    }

    fn list_foreign_keys(&mut self, schema: &str, table: &str) -> Result<BTreeMap<String, Vec<String>>> {
        let schema_lit = quote_mysql_literal(schema)?;
        let table_lit = quote_mysql_literal(table)?;
        let sql = format!(
            "SELECT COLUMN_NAME, REFERENCED_TABLE_SCHEMA, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME \
             FROM information_schema.KEY_COLUMN_USAGE \
             WHERE TABLE_SCHEMA = {schema_lit} \
               AND TABLE_NAME = {table_lit} \
               AND REFERENCED_TABLE_NAME IS NOT NULL \
             ORDER BY CONSTRAINT_NAME, ORDINAL_POSITION"
        );
        let rs = self
            .client
            .query(&sql, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)?;

        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for row in rs.rows {
            let Some(src_col) = row.first().and_then(as_text) else {
                continue;
            };
            let Some(ref_schema) = row.get(1).and_then(as_text) else {
                continue;
            };
            let Some(ref_table) = row.get(2).and_then(as_text) else {
                continue;
            };
            let Some(ref_col) = row.get(3).and_then(as_text) else {
                continue;
            };
            let target = if ref_schema == schema {
                format!("{ref_table}.{ref_col}")
            } else {
                format!("{ref_schema}.{ref_table}.{ref_col}")
            };
            let entry = map.entry(src_col).or_default();
            if !entry.contains(&target) {
                entry.push(target);
            }
        }
        Ok(map)
    }
}

impl Backend for Mysql {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.name.clone()
    }

    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        self.statement_cost
    }

    fn negotiated_tls(&self) -> Option<&'static str> {
        Some(self.tls)
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.name.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.list_schemas(),
            [schema] => self.list_relations(schema),
            [schema, table] => self.list_columns(schema, table),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        format!("`{}`", name.replace('`', "``"))
    }

    fn is_comparable_type(&self, col_detail: &str) -> bool {
        if !crate::profile::is_comparable_type(col_detail) {
            return false;
        }
        let type_part = col_detail.split(" fk -> ").next().unwrap_or(col_detail);
        !type_part
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| {
                matches!(
                    word.to_ascii_lowercase().as_str(),
                    "point"
                        | "linestring"
                        | "polygon"
                        | "multipoint"
                        | "multilinestring"
                        | "multipolygon"
                        | "geometrycollection"
                        | "geomcollection"
                        | "vector"
                )
            })
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [schema, table] => Some(format!("{}.{}", self.quote_ident(schema), self.quote_ident(table))),
            _ => None,
        }
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        self.cancel_requested.store(false, Ordering::SeqCst);
        self.client
            .query(sql, limits.row_cap, limits.timeout, &self.cancel_requested)
    }

    fn execute_write(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        if !self.write_enabled {
            return Err("refused (read-only): writes are not enabled on this connection".into());
        }
        self.cancel_requested.store(false, Ordering::SeqCst);
        self.client
            .execute_write(sql, limits.row_cap, limits.timeout, &self.cancel_requested)
    }

    fn canceller(&self) -> Cancel {
        let flag = Arc::clone(&self.cancel_requested);
        Box::new(move || {
            flag.store(true, Ordering::SeqCst);
        })
    }
}

fn default_sslmode(host: &str) -> SslMode {
    if host.starts_with('/') {
        SslMode::Disable
    } else if matches!(host, "localhost" | "127.0.0.1" | "::1") {
        SslMode::Prefer
    } else {
        SslMode::Require
    }
}

/// Safely format a string literal for MySQL/MariaDB `information_schema`
/// filters, immune to `NO_BACKSLASH_ESCAPES` SQL mode differences.
fn quote_mysql_literal(value: &str) -> Result<String> {
    if value.contains('\0') {
        return Err("identifier contains a NUL byte".into());
    }
    if value.contains('\\') {
        let hex: String = value.as_bytes().iter().map(|b| format!("{b:02X}")).collect();
        Ok(format!("CONVERT(X'{hex}' USING utf8mb4)"))
    } else {
        Ok(format!("'{}'", value.replace('\'', "''")))
    }
}

fn parse_pins(raw: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in raw {
        if let Some((schema, table)) = entry.split_once('.') {
            let schema = schema.trim();
            let table = table.trim();
            if !schema.is_empty() && !table.is_empty() {
                map.entry(schema.to_string()).or_default().push(table.to_string());
            }
        } else {
            let schema = entry.trim();
            if !schema.is_empty() {
                map.insert(schema.to_string(), Vec::new());
            }
        }
    }
    map
}

fn as_text(val: &Value) -> Option<String> {
    match val {
        Value::Text(s) | Value::Decimal(s) => Some(s.clone()),
        Value::Integer(n) => Some(n.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_literals_safely_with_or_without_backslashes() {
        assert_eq!(quote_mysql_literal("app").unwrap(), "'app'");
        assert_eq!(quote_mysql_literal("o'reilly").unwrap(), "'o''reilly'");
        assert_eq!(quote_mysql_literal(r"a\b").unwrap(), "CONVERT(X'615C62' USING utf8mb4)");
        assert!(quote_mysql_literal("bad\0name").is_err());
    }

    #[test]
    fn defaults_sslmode_by_transport() {
        assert_eq!(default_sslmode("/var/run/mysqld/mysqld.sock"), SslMode::Disable);
        assert_eq!(default_sslmode("127.0.0.1"), SslMode::Prefer);
        assert_eq!(default_sslmode("localhost"), SslMode::Prefer);
        assert_eq!(default_sslmode("::1"), SslMode::Prefer);
        assert_eq!(default_sslmode("db.example.com"), SslMode::Require);
    }
}
