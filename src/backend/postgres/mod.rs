//! PostgreSQL backend. (DB-004, D-025)
//!
//! Read-only is enforced at both the session and transaction levels
//! (`default_transaction_read_only = on` + `BEGIN TRANSACTION READ ONLY`),
//! single-statement execution and row caps are enforced by PostgreSQL's
//! Extended Query protocol, and cancellation sends a real `CancelRequest`.

pub mod auth;
pub mod types;
pub mod wire;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::backend::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value};
use crate::backend::{auth_ext, billing, endpoint};
use crate::config::{Postgres as PostgresConfig, PostgresAuth, SslMode};
use wire::{CancelAddr, Client, ConnectConfig};

const METADATA_TIMEOUT: Duration = Duration::from_secs(30);
const METADATA_ROW_CAP: usize = 50_000;

pub struct Postgres {
    name: String,
    client: Client,
    write_enabled: bool,
    /// Pinned schemas (`schema`) or specific relations (`schema.table`).
    /// Empty means list all user schemas.
    pins: BTreeMap<String, Vec<String>>,
    cancel_target: Arc<Mutex<Option<(CancelAddr, i32, i32)>>>,
    cancel_requested: Arc<AtomicBool>,
    /// Why each statement costs money, on a service that bills them.
    statement_cost: Option<crate::backend::billing::Cost>,
    /// How the connection made is protected: `sslmode = prefer` may have
    /// settled for plain text (DIST-003).
    tls: &'static str,
}

impl Postgres {
    pub fn connect(name: String, settings: &PostgresConfig) -> Result<Self> {
        let sslmode = settings.sslmode.unwrap_or_else(|| default_sslmode(&settings.host));
        // A token travels as the password, so it never crosses a network
        // without TLS; this is checked before one is minted. (DB-039)
        let remote = !settings.host.starts_with('/') && !endpoint::is_loopback(&settings.host);
        if settings.auth != PostgresAuth::Standard && remote && sslmode != SslMode::Require {
            return Err(
                "token logins (`auth = aws`, `azure`, `dsql` or `gcloud`) send the token as the password, so they need TLS: set `sslmode = require` (or leave it unset)".into(),
            );
        }
        let user = auth::resolve_user(settings.user.as_deref())?;
        let password = match settings.auth {
            PostgresAuth::Standard => auth::resolve_password(&settings.host, settings.port, &settings.database, &user),
            PostgresAuth::Azure => match std::env::var("PGPASSWORD").ok().filter(|v| !v.is_empty()) {
                Some(tok) => Some(tok),
                None => Some(auth_ext::az_access_token(&["--resource-type", "oss-rdbms"])?),
            },
            PostgresAuth::Aws => match std::env::var("PGPASSWORD").ok().filter(|v| !v.is_empty()) {
                Some(tok) => Some(tok),
                None => Some(auth_ext::aws_rds_auth_token(
                    &settings.host,
                    settings.port,
                    &user,
                    "PGPASSWORD",
                )?),
            },
            PostgresAuth::Dsql => match std::env::var("PGPASSWORD").ok().filter(|v| !v.is_empty()) {
                Some(tok) => Some(tok),
                None => Some(auth_ext::aws_dsql_auth_token(&settings.host, &user)?),
            },
            PostgresAuth::Gcloud => match std::env::var("PGPASSWORD").ok().filter(|v| !v.is_empty()) {
                Some(tok) => Some(tok),
                None => Some(auth_ext::gcloud_sql_login_token("PGPASSWORD")?),
            },
        };

        let client = Client::connect(&ConnectConfig {
            host: settings.host.clone(),
            port: settings.port,
            database: settings.database.clone(),
            user,
            password,
            sslmode,
            sslcert: settings.sslcert.clone(),
            sslkey: settings.sslkey.clone(),
            trust_server_certificate: settings.trust_server_certificate,
            tls: settings.tls.clone(),
            spn: settings.spn.clone(),
        })?;
        Ok(Self::opened(name, client, settings))
    }

    /// The backend over `client`, made as `settings` say: the one place
    /// its settings become its state, its statement cost among them.
    fn opened(name: String, client: Client, settings: &PostgresConfig) -> Self {
        let tls = crate::backend::tls_word(client.encrypted(), settings.trust_server_certificate);
        let cancel_target = Arc::new(Mutex::new(Some((
            client.cancel_addr.clone(),
            client.backend_pid,
            client.backend_secret,
        ))));
        Postgres {
            name,
            client,
            write_enabled: false,
            pins: parse_pins(&settings.pins),
            cancel_target,
            cancel_requested: Arc::new(AtomicBool::new(false)),
            // Aurora DSQL bills each statement; it is known by its host, or
            // by its own login. Any other host not one's own may be a
            // service that bills too (see `billing`).
            tls,
            statement_cost: billing::of_postgres(settings),
        }
    }

    /// The backend as `settings` make it, over a socket that reaches no
    /// server: for tests of what it decides before anything is sent.
    #[cfg(test)]
    pub(crate) fn unconnected(name: String, settings: &PostgresConfig) -> Self {
        Self::opened(name, Client::unconnected(), settings)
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

        let sql = "SELECT n.nspname, COALESCE(obj_description(n.oid, 'pg_namespace'), '') \
                   FROM pg_catalog.pg_namespace n \
                   WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') \
                     AND n.nspname NOT LIKE 'pg_toast%' \
                     AND n.nspname NOT LIKE 'pg_temp_%' \
                   ORDER BY n.nspname";
        let rs = match self
            .client
            .query(sql, &[], METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)
        {
            Ok(rs) => rs,
            Err(_) => {
                // Fallback for PG-wire dialects/proxies without `obj_description`.
                let fallback = "SELECT n.nspname, '' \
                                FROM pg_catalog.pg_namespace n \
                                WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') \
                                  AND n.nspname NOT LIKE 'pg_toast%' \
                                  AND n.nspname NOT LIKE 'pg_temp_%' \
                                ORDER BY n.nspname";
                self.client.query(
                    fallback,
                    &[],
                    METADATA_ROW_CAP,
                    METADATA_TIMEOUT,
                    &self.cancel_requested,
                )?
            }
        };
        Ok(rs
            .rows
            .into_iter()
            .filter_map(|row| {
                let name = as_text(row.first()?)?;
                if is_dialect_system_schema(&name) {
                    return None;
                }
                let detail = row.get(1).and_then(as_text).unwrap_or_default();
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Schema,
                    detail,
                    has_children: true,
                })
            })
            .collect())
    }

    fn list_relations(&mut self, schema: &str) -> Result<Vec<CatalogNode>> {
        let pinned_tables = self.pins.get(schema).cloned().unwrap_or_default();
        let sql = "SELECT c.relname, c.relkind::text, COALESCE(obj_description(c.oid, 'pg_class'), '') \
                   FROM pg_catalog.pg_class c \
                   JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                   WHERE n.nspname = $1 \
                     AND c.relkind IN ('r', 'p', 'v', 'm', 'f') \
                   ORDER BY c.relname";
        let rs = match self.client.query(
            sql,
            &[schema],
            METADATA_ROW_CAP,
            METADATA_TIMEOUT,
            &self.cancel_requested,
        ) {
            Ok(rs) => rs,
            Err(_) => {
                let fallback = "SELECT c.relname, c.relkind::text, '' \
                                FROM pg_catalog.pg_class c \
                                JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                                WHERE n.nspname = $1 \
                                  AND c.relkind IN ('r', 'p', 'v', 'm', 'f') \
                                ORDER BY c.relname";
                self.client.query(
                    fallback,
                    &[schema],
                    METADATA_ROW_CAP,
                    METADATA_TIMEOUT,
                    &self.cancel_requested,
                )?
            }
        };

        let mut nodes: Vec<CatalogNode> = rs
            .rows
            .into_iter()
            .filter_map(|row| {
                let name = as_text(row.first()?)?;
                if !pinned_tables.is_empty() && !pinned_tables.iter().any(|p| p == &name) {
                    return None;
                }
                let relkind = row.get(1).and_then(as_text).unwrap_or_default();
                let kind = match relkind.as_str() {
                    "v" | "m" => NodeKind::View,
                    _ => NodeKind::Table,
                };
                let detail = row.get(2).and_then(as_text).unwrap_or_default();
                Some(CatalogNode {
                    name,
                    kind,
                    detail,
                    has_children: true,
                })
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn list_columns(&mut self, schema: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let fks = self.list_foreign_keys(schema, table).unwrap_or_default();
        // With each column's comment; servers that emulate the catalog
        // without `col_description` fall back to the query below. (CAT-001)
        let with_comments = "SELECT a.attname, \
                                    pg_catalog.format_type(a.atttypid, a.atttypmod), \
                                    a.attnotnull, \
                                    EXISTS ( \
                                        SELECT 1 FROM pg_catalog.pg_index i \
                                        WHERE i.indrelid = c.oid \
                                          AND i.indisprimary \
                                          AND a.attnum = ANY(i.indkey) \
                                    ) AS is_pk, \
                                    pg_catalog.col_description(a.attrelid, a.attnum) \
                             FROM pg_catalog.pg_attribute a \
                             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                             WHERE n.nspname = $1 \
                               AND c.relname = $2 \
                               AND a.attnum > 0 \
                               AND NOT a.attisdropped \
                             ORDER BY a.attnum";
        let sql = "SELECT a.attname, \
                          pg_catalog.format_type(a.atttypid, a.atttypmod), \
                          a.attnotnull, \
                          EXISTS ( \
                              SELECT 1 FROM pg_catalog.pg_index i \
                              WHERE i.indrelid = c.oid \
                                AND i.indisprimary \
                                AND a.attnum = ANY(i.indkey) \
                          ) AS is_pk \
                   FROM pg_catalog.pg_attribute a \
                   JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                   JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                   WHERE n.nspname = $1 \
                     AND c.relname = $2 \
                     AND a.attnum > 0 \
                     AND NOT a.attisdropped \
                   ORDER BY a.attnum";
        // Fallback for Amazon Redshift PG 8.0 wire / legacy Postgres
        // where `a.attnum = ANY(i.indkey)` fails on `int2vector`.
        let without_keys = "SELECT a.attname, \
                                   pg_catalog.format_type(a.atttypid, a.atttypmod), \
                                   a.attnotnull, \
                                   false AS is_pk \
                            FROM pg_catalog.pg_attribute a \
                            JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                            WHERE n.nspname = $1 \
                              AND c.relname = $2 \
                              AND a.attnum > 0 \
                              AND NOT a.attisdropped \
                            ORDER BY a.attnum";
        // Fallback for servers that emulate the catalog tables without
        // `format_type`, such as QuestDB's PostgreSQL wire. (DB-032)
        let type_names = "SELECT a.attname, \
                                 t.typname, \
                                 a.attnotnull, \
                                 false AS is_pk \
                          FROM pg_catalog.pg_attribute a \
                          JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                          JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                          JOIN pg_catalog.pg_type t ON t.oid = a.atttypid \
                          WHERE n.nspname = $1 \
                            AND c.relname = $2 \
                            AND a.attnum > 0 \
                            AND NOT a.attisdropped \
                          ORDER BY a.attnum";
        let mut outcome = Err(String::new());
        for attempt in [with_comments, sql, without_keys, type_names] {
            outcome = self.client.query(
                attempt,
                &[schema, table],
                METADATA_ROW_CAP,
                METADATA_TIMEOUT,
                &self.cancel_requested,
            );
            if outcome.is_ok() {
                break;
            }
        }
        let rs = outcome?;

        Ok(rs
            .rows
            .into_iter()
            .filter_map(|row| {
                let name = as_text(row.first()?)?;
                let mut detail = row.get(1).and_then(as_text).unwrap_or_default();
                let not_null = row.get(2).and_then(as_text).is_some_and(|v| v == "t");
                let is_pk = row.get(3).and_then(as_text).is_some_and(|v| v == "t");
                if is_pk {
                    detail.push_str(" pk");
                }
                if not_null {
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
        let sql = "SELECT a_src.attname, n_ref.nspname, c_ref.relname, a_ref.attname \
                   FROM pg_catalog.pg_constraint con \
                   JOIN pg_catalog.pg_class c_src ON c_src.oid = con.conrelid \
                   JOIN pg_catalog.pg_namespace n_src ON n_src.oid = c_src.relnamespace \
                   JOIN pg_catalog.pg_class c_ref ON c_ref.oid = con.confrelid \
                   JOIN pg_catalog.pg_namespace n_ref ON n_ref.oid = c_ref.relnamespace \
                   JOIN LATERAL unnest(con.conkey, con.confkey) AS cols(src_attnum, ref_attnum) ON true \
                   JOIN pg_catalog.pg_attribute a_src ON a_src.attrelid = con.conrelid AND a_src.attnum = cols.src_attnum \
                   JOIN pg_catalog.pg_attribute a_ref ON a_ref.attrelid = con.confrelid AND a_ref.attnum = cols.ref_attnum \
                   WHERE n_src.nspname = $1 AND c_src.relname = $2 AND con.contype = 'f' \
                   ORDER BY con.conname, cols.src_attnum";
        let rs = self.client.query(
            sql,
            &[schema, table],
            METADATA_ROW_CAP,
            METADATA_TIMEOUT,
            &self.cancel_requested,
        )?;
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

impl Backend for Postgres {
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

    fn ident_needs_quoting(&self, name: &str) -> bool {
        // PostgreSQL folds unquoted identifiers to lowercase, so any column
        // containing uppercase letters must be double-quoted in generated SQL.
        name.bytes().any(|b| b.is_ascii_uppercase())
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
            .query(sql, &[], limits.row_cap, limits.timeout, &self.cancel_requested)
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
        let target = Arc::clone(&self.cancel_target);
        let flag = Arc::clone(&self.cancel_requested);
        Box::new(move || {
            flag.store(true, Ordering::SeqCst);
            if let Some((addr, pid, secret)) = target.lock().unwrap().as_ref() {
                wire::send_cancel(addr, *pid, *secret);
            }
        })
    }
}

fn is_dialect_system_schema(name: &str) -> bool {
    // Materialize's catalogs are `mz_catalog`, `mz_internal`, `mz_introspection`
    // and the like; RisingWave's is `rw_catalog`; Apache AGE keeps its graphs'
    // bookkeeping in `ag_catalog`. (DB-040)
    name.starts_with("mz_")
        || matches!(
            name,
            "crdb_internal"
                | "ag_catalog"
                | "rw_catalog"
                | "pg_extension"
                | "pg_internal"
                | "catalog_history"
                | "pg_automv"
                | "_timescaledb_internal"
                | "_timescaledb_catalog"
                | "_timescaledb_config"
                | "_timescaledb_cache"
        )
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
                // Pinning the whole schema clears any narrower table filter.
                map.insert(schema.to_string(), Vec::new());
            }
        }
    }
    map
}

fn as_text(val: &Value) -> Option<String> {
    match val {
        Value::Text(s) => Some(s.clone()),
        Value::Integer(n) => Some(n.to_string()),
        Value::Decimal(s) => Some(s.clone()),
        _ => None,
    }
}
