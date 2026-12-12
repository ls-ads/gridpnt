//! SQL Server backend over the in-house blocking TDS 7.4 wire client. (DB-003, D-026)
//!
//! - Uses OS trust-store TLS (`DIST-003`) via `PRELOGIN`-encapsulated rustls.
//! - Borrows credentials from `MSSQL_PASSWORD` / `SQLCMDPASSWORD` (never stored
//!   in `connections.ini`, `SAFE-009`).
//! - Sets `fReadOnlyIntent` (`ApplicationIntent=ReadOnly`) in `LOGIN7`, wraps
//!   every user query in a rolled-back transaction with `SET ROWCOUNT (cap + 1)`,
//!   rejects any non-SELECT `DONE.CurCmd` (`SAFE-004`, `PERF-003`), and cancels
//!   server-side via TDS `ATTENTION` packets (`SAFE-005`).
//! - Lazy `schema -> table/view -> column` browsing via `sys.*` with PK/FK
//!   constraints (`CAT-004`), pins (`CAT-002`), and disk caching (`CAT-003`).

pub mod types;
pub mod wire;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::backend::auth_ext;
use crate::backend::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, RowLimit, Value};
use crate::config::{self, MssqlAuth, SslMode};
use wire::{Client, ConnectConfig, MssqlWireAuth};

const METADATA_ROW_CAP: usize = 50_000;
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Mssql {
    name: String,
    client: Client,
    write_enabled: bool,
    /// Schema -> optional table allowlist (empty Vec means all tables in schema).
    pins: BTreeMap<String, Vec<String>>,
    cancel_requested: Arc<AtomicBool>,
    /// Why each statement costs money, on a service that bills them
    /// (Synapse's serverless SQL pool), or may (see `billing`).
    statement_cost: Option<crate::backend::billing::Cost>,
    /// How the session is protected: `sslmode = prefer` encrypts only the
    /// login unless the server asks for more (DIST-003).
    tls: &'static str,
}

impl Mssql {
    pub fn connect(name: String, cfg: &config::Mssql) -> Result<Self> {
        let password = if cfg.auth == MssqlAuth::Entra {
            String::new()
        } else {
            resolve_password()
        };
        Self::connect_with_options(name, cfg, password, false)
    }

    pub fn connect_writable(name: String, cfg: &config::Mssql) -> Result<Self> {
        let password = if cfg.auth == MssqlAuth::Entra {
            String::new()
        } else {
            resolve_password()
        };
        Self::connect_with_options(name, cfg, password, true)
    }

    pub fn connect_with_password(name: String, cfg: &config::Mssql, password: String) -> Result<Self> {
        Self::connect_with_options(name, cfg, password, false)
    }

    pub fn connect_with_options(
        name: String,
        cfg: &config::Mssql,
        password: String,
        write_enabled: bool,
    ) -> Result<Self> {
        let sslmode = cfg.sslmode.unwrap_or_else(|| default_sslmode(&cfg.host));
        let auth = match cfg.auth {
            MssqlAuth::Sql => MssqlWireAuth::Sql {
                user: resolve_user(cfg.user.as_deref()),
                password,
            },
            MssqlAuth::Integrated => MssqlWireAuth::Integrated {
                spn: cfg.spn.clone(),
                fallback_user: resolve_optional_user(cfg.user.as_deref()),
                fallback_password: password,
            },
            MssqlAuth::Ntlm => MssqlWireAuth::Ntlm {
                user: resolve_optional_user(cfg.user.as_deref()).unwrap_or_default(),
                password,
            },
            MssqlAuth::Entra => {
                let token = if !password.is_empty() {
                    password
                } else {
                    resolve_entra_token(cfg)?
                };
                MssqlWireAuth::Entra { token }
            }
        };
        let client = Client::connect(&ConnectConfig {
            host: cfg.host.clone(),
            port: cfg.port,
            database: cfg.database.clone(),
            auth,
            sslmode,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
            read_only_intent: !write_enabled,
        })?;
        Ok(Self::opened(name, client, cfg, write_enabled))
    }

    /// The backend over `client`, made as `cfg` says: the one place its
    /// settings become its state, its statement cost among them.
    fn opened(name: String, client: Client, cfg: &config::Mssql, write_enabled: bool) -> Self {
        let tls = crate::backend::tls_word(client.encrypted(), cfg.trust_server_certificate);
        Mssql {
            name,
            client,
            write_enabled,
            pins: parse_pins(&cfg.pins),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            statement_cost: crate::backend::billing::of_mssql(cfg),
            tls,
        }
    }

    /// The backend as `cfg` makes it, over a socket that reaches no
    /// server: for tests of what it decides before anything is sent.
    #[cfg(test)]
    pub(crate) fn unconnected(name: String, cfg: &config::Mssql) -> Self {
        Self::opened(name, Client::unconnected(), cfg, false)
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

        let sql = "SELECT s.name, COALESCE(CAST(ep.value AS NVARCHAR(4000)), N'') \
                   FROM sys.schemas s \
                   LEFT JOIN sys.extended_properties ep \
                     ON ep.major_id = s.schema_id AND ep.minor_id = 0 AND ep.class = 3 AND ep.name = N'MS_Description' \
                   WHERE s.name NOT IN (\
                     N'sys', N'INFORMATION_SCHEMA', N'guest', \
                     N'db_owner', N'db_accessadmin', N'db_securityadmin', N'db_ddladmin', \
                     N'db_backupoperator', N'db_datareader', N'db_datawriter', \
                     N'db_denydatareader', N'db_denydatawriter'\
                   ) \
                   ORDER BY s.name";
        let rs = match self
            .client
            .query_metadata(sql, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)
        {
            Ok(rs) => rs,
            Err(_) => {
                // Fallback for Azure Synapse Serverless / Microsoft Fabric SQL
                // Analytics Endpoint where `sys.extended_properties` may be unavailable.
                let fallback = "SELECT s.name, N'' \
                                FROM sys.schemas s \
                                WHERE s.name NOT IN (\
                                  N'sys', N'INFORMATION_SCHEMA', N'guest', \
                                  N'db_owner', N'db_accessadmin', N'db_securityadmin', N'db_ddladmin', \
                                  N'db_backupoperator', N'db_datareader', N'db_datawriter', \
                                  N'db_denydatareader', N'db_denydatawriter'\
                                ) \
                                ORDER BY s.name";
                self.client
                    .query_metadata(fallback, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)?
            }
        };
        Ok(rs
            .rows
            .into_iter()
            .filter_map(|row| {
                let name = as_text(row.first()?)?;
                let comment = row.get(1).and_then(as_text).unwrap_or_default();
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Schema,
                    detail: comment,
                    has_children: true,
                })
            })
            .collect())
    }

    fn list_relations(&mut self, schema: &str) -> Result<Vec<CatalogNode>> {
        let schema_lit = quote_tsql_literal(schema)?;
        let sql = format!(
            "SELECT o.name, o.type, COALESCE(CAST(ep.value AS NVARCHAR(4000)), N'') \
             FROM sys.objects o \
             JOIN sys.schemas s ON s.schema_id = o.schema_id \
             LEFT JOIN sys.extended_properties ep \
               ON ep.major_id = o.object_id AND ep.minor_id = 0 AND ep.class = 1 AND ep.name = N'MS_Description' \
             WHERE s.name = {schema_lit} AND o.type IN ('U', 'V') AND o.is_ms_shipped = 0 \
             ORDER BY o.name"
        );
        let rs = match self
            .client
            .query_metadata(&sql, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)
        {
            Ok(rs) => rs,
            Err(_) => {
                // Fallback for Azure Synapse / Fabric SQL Analytics Endpoints
                // without `sys.extended_properties`.
                let fallback = format!(
                    "SELECT o.name, o.type, N'' \
                     FROM sys.objects o \
                     JOIN sys.schemas s ON s.schema_id = o.schema_id \
                     WHERE s.name = {schema_lit} AND o.type IN ('U', 'V') \
                     ORDER BY o.name"
                );
                self.client
                    .query_metadata(&fallback, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)?
            }
        };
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
                let kind_code = row.get(1).and_then(as_text).unwrap_or_default();
                let kind = if kind_code.trim() == "V" {
                    NodeKind::View
                } else {
                    NodeKind::Table
                };
                let comment = row.get(2).and_then(as_text).unwrap_or_default();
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
        let comments = self.list_column_comments(schema, table).unwrap_or_default();
        let schema_lit = quote_tsql_literal(schema)?;
        let table_lit = quote_tsql_literal(table)?;
        let sql = format!(
            "SELECT c.name, t.name, c.max_length, c.precision, c.scale, c.is_nullable, \
                    CASE WHEN EXISTS (\
                      SELECT 1 FROM sys.indexes i \
                      JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
                      WHERE i.object_id = c.object_id AND i.is_primary_key = 1 AND ic.column_id = c.column_id\
                    ) THEN 1 ELSE 0 END AS is_pk \
             FROM sys.columns c \
             JOIN sys.objects o ON o.object_id = c.object_id \
             JOIN sys.schemas s ON s.schema_id = o.schema_id \
             JOIN sys.types t ON t.user_type_id = c.user_type_id \
             WHERE s.name = {schema_lit} AND o.name = {table_lit} \
             ORDER BY c.column_id"
        );
        let rs = match self
            .client
            .query_metadata(&sql, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)
        {
            Ok(rs) => rs,
            Err(_) => {
                // Fallback for Fabric / Synapse external tables where `sys.indexes`
                // queries can be restricted.
                let fallback = format!(
                    "SELECT c.name, t.name, c.max_length, c.precision, c.scale, c.is_nullable, 0 AS is_pk \
                     FROM sys.columns c \
                     JOIN sys.objects o ON o.object_id = c.object_id \
                     JOIN sys.schemas s ON s.schema_id = o.schema_id \
                     JOIN sys.types t ON t.user_type_id = c.user_type_id \
                     WHERE s.name = {schema_lit} AND o.name = {table_lit} \
                     ORDER BY c.column_id"
                );
                self.client
                    .query_metadata(&fallback, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)?
            }
        };

        Ok(rs
            .rows
            .into_iter()
            .filter_map(|row| {
                let name = as_text(row.first()?)?;
                let base_type = row.get(1).and_then(as_text).unwrap_or_default();
                let max_len = row.get(2).and_then(as_i64).unwrap_or(0);
                let precision = row.get(3).and_then(as_i64).unwrap_or(0);
                let scale = row.get(4).and_then(as_i64).unwrap_or(0);
                let is_nullable = row.get(5).is_some_and(as_bool);
                let is_pk = row.get(6).is_some_and(as_bool);

                let mut detail = format_mssql_type(&base_type, max_len, precision, scale);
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
                let detail = super::with_comment(detail.trim().to_string(), comments.get(&name).map(String::as_str));
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail,
                    has_children: false,
                })
            })
            .collect())
    }

    /// Each column's comment, kept as the MS_Description extended property.
    /// Asked separately, so a server that restricts extended properties
    /// still lists its columns. (CAT-001)
    fn list_column_comments(&mut self, schema: &str, table: &str) -> Result<BTreeMap<String, String>> {
        let schema_lit = quote_tsql_literal(schema)?;
        let table_lit = quote_tsql_literal(table)?;
        let sql = format!(
            "SELECT c.name, CAST(ep.value AS nvarchar(4000)) \
             FROM sys.extended_properties ep \
             JOIN sys.columns c ON c.object_id = ep.major_id AND c.column_id = ep.minor_id \
             JOIN sys.objects o ON o.object_id = c.object_id \
             JOIN sys.schemas s ON s.schema_id = o.schema_id \
             WHERE ep.class = 1 AND ep.name = N'MS_Description' \
               AND s.name = {schema_lit} AND o.name = {table_lit}"
        );
        let rs = self
            .client
            .query_metadata(&sql, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)?;
        Ok(rs
            .rows
            .into_iter()
            .filter_map(|row| Some((as_text(row.first()?)?, as_text(row.get(1)?)?)))
            .collect())
    }

    fn list_foreign_keys(&mut self, schema: &str, table: &str) -> Result<BTreeMap<String, Vec<String>>> {
        let schema_lit = quote_tsql_literal(schema)?;
        let table_lit = quote_tsql_literal(table)?;
        let sql = format!(
            "SELECT c_src.name, s_ref.name, o_ref.name, c_ref.name \
             FROM sys.foreign_key_columns fkc \
             JOIN sys.objects o_src ON o_src.object_id = fkc.parent_object_id \
             JOIN sys.schemas s_src ON s_src.schema_id = o_src.schema_id \
             JOIN sys.columns c_src ON c_src.object_id = fkc.parent_object_id AND c_src.column_id = fkc.parent_column_id \
             JOIN sys.objects o_ref ON o_ref.object_id = fkc.referenced_object_id \
             JOIN sys.schemas s_ref ON s_ref.schema_id = o_ref.schema_id \
             JOIN sys.columns c_ref ON c_ref.object_id = fkc.referenced_object_id AND c_ref.column_id = fkc.referenced_column_id \
             WHERE s_src.name = {schema_lit} AND o_src.name = {table_lit} \
             ORDER BY fkc.constraint_object_id, fkc.constraint_column_id"
        );
        let rs = self
            .client
            .query_metadata(&sql, METADATA_ROW_CAP, METADATA_TIMEOUT, &self.cancel_requested)?;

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

impl Backend for Mssql {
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

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [schema, table] => Some(format!("{}.{}", self.quote_ident(schema), self.quote_ident(table))),
            _ => None,
        }
    }

    /// T-SQL has `TOP`, not `LIMIT`: SQL Server, Azure SQL, Synapse, Fabric
    /// and Dataverse alike.
    fn row_limit(&self) -> RowLimit {
        RowLimit::Top
    }

    fn is_comparable_type(&self, col_detail: &str) -> bool {
        if !crate::profile::is_comparable_type(col_detail) {
            return false;
        }
        // SQL Server's legacy `text` LOB type and SQL Server 2025 `vector` type
        // fail on COUNT(), COUNT(DISTINCT), and GROUP BY (Errors 8117 / 306).
        let type_part = col_detail.split(" fk -> ").next().unwrap_or(col_detail);
        !type_part
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| word.eq_ignore_ascii_case("text") || word.eq_ignore_ascii_case("vector"))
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

fn resolve_user(configured: Option<&str>) -> String {
    resolve_optional_user(configured).unwrap_or_else(|| "sa".into())
}

fn resolve_optional_user(configured: Option<&str>) -> Option<String> {
    if let Some(u) = configured.filter(|s| !s.is_empty()) {
        return Some(u.to_string());
    }
    for var in ["MSSQL_USER", "SQLCMDUSER", "USER", "USERNAME"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            return Some(v);
        }
    }
    None
}

fn resolve_password() -> String {
    for var in ["MSSQL_PASSWORD", "SQLCMDPASSWORD"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            return v;
        }
    }
    String::new()
}

/// Where an Entra token comes from: an environment variable, else `az`, for
/// Azure SQL's resource or a Dataverse environment's own URL. A Dataverse
/// token is asked for only when the host is a Dataverse host. (DB-049)
fn entra_source(cfg: &config::Mssql) -> Result<(&'static str, String)> {
    match &cfg.entra_resource {
        Some(resource) => {
            if !config::is_dataverse_host(&cfg.host) {
                return Err(format!("refusing to send a Dataverse token to `{}`", cfg.host));
            }
            Ok(("DATAVERSE_TOKEN", resource.clone()))
        }
        None => Ok(("AZURE_SQL_TOKEN", "https://database.windows.net/".into())),
    }
}

fn resolve_entra_token(cfg: &config::Mssql) -> Result<String> {
    let (var, resource) = entra_source(cfg)?;
    if let Ok(tok) = std::env::var(var)
        && !tok.trim().is_empty()
    {
        return Ok(tok.trim().to_string());
    }
    auth_ext::az_access_token(&["--resource", &resource])
}

fn default_sslmode(host: &str) -> SslMode {
    let base = wire::normalize_local_host(host.split('\\').next().unwrap_or(host));
    if matches!(base.as_str(), "localhost" | "127.0.0.1" | "::1") {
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
                map.insert(schema.to_string(), Vec::new());
            }
        }
    }
    map
}

/// Safe T-SQL Unicode string literal (`N'...'`). In T-SQL `'` is the only
/// character with special meaning inside a string literal (`\` is literal).
fn quote_tsql_literal(value: &str) -> Result<String> {
    if value.contains('\0') {
        return Err("identifier contains a NUL byte".into());
    }
    Ok(format!("N'{}'", value.replace('\'', "''")))
}

fn format_mssql_type(base: &str, max_length: i64, precision: i64, scale: i64) -> String {
    let lower = base.to_ascii_lowercase();
    match lower.as_str() {
        "nvarchar" | "nchar" => {
            if max_length < 0 {
                format!("{lower}(max)")
            } else {
                format!("{lower}({})", max_length / 2)
            }
        }
        "varchar" | "char" | "varbinary" | "binary" => {
            if max_length < 0 {
                format!("{lower}(max)")
            } else {
                format!("{lower}({max_length})")
            }
        }
        "decimal" | "numeric" => format!("{lower}({precision},{scale})"),
        "datetime2" | "datetimeoffset" | "time" if scale != 7 => format!("{lower}({scale})"),
        _ => lower,
    }
}

fn as_text(val: &Value) -> Option<String> {
    match val {
        Value::Text(s) => Some(s.clone()),
        Value::Integer(n) => Some(n.to_string()),
        _ => None,
    }
}

fn as_i64(val: &Value) -> Option<i64> {
    match val {
        Value::Integer(n) => Some(*n),
        Value::Text(s) => s.parse().ok(),
        _ => None,
    }
}

fn as_bool(val: &Value) -> bool {
    match val {
        Value::Integer(n) => *n != 0,
        Value::Text(s) => matches!(s.to_ascii_lowercase().as_str(), "true" | "1" | "t"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataverse_tokens_are_asked_for_its_own_url_and_only_for_its_hosts() {
        let mut cfg = config::Mssql {
            host: "contoso.crm.dynamics.com".into(),
            port: 5558,
            database: "contoso".into(),
            user: None,
            auth: config::MssqlAuth::Entra,
            spn: None,
            sslmode: None,
            trust_server_certificate: false,
            tls: Default::default(),
            pins: Vec::new(),
            entra_resource: Some("https://contoso.crm.dynamics.com/".into()),
        };
        assert_eq!(
            entra_source(&cfg).unwrap(),
            ("DATAVERSE_TOKEN", "https://contoso.crm.dynamics.com/".to_string())
        );
        cfg.host = "evil.example.com".into();
        assert!(entra_source(&cfg).is_err());
        cfg.entra_resource = None;
        assert_eq!(entra_source(&cfg).unwrap().0, "AZURE_SQL_TOKEN");
    }

    #[test]
    fn formats_mssql_catalog_column_types() {
        assert_eq!(format_mssql_type("nvarchar", 100, 0, 0), "nvarchar(50)");
        assert_eq!(format_mssql_type("nvarchar", -1, 0, 0), "nvarchar(max)");
        assert_eq!(format_mssql_type("varchar", 255, 0, 0), "varchar(255)");
        assert_eq!(format_mssql_type("varbinary", -1, 0, 0), "varbinary(max)");
        assert_eq!(format_mssql_type("decimal", 9, 10, 2), "decimal(10,2)");
        assert_eq!(format_mssql_type("datetime2", 8, 27, 7), "datetime2");
        assert_eq!(format_mssql_type("datetime2", 7, 23, 3), "datetime2(3)");
        assert_eq!(format_mssql_type("bigint", 8, 19, 0), "bigint");
    }
}
