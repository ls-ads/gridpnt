//! Snowflake backend over the SQL REST API v2 (`/api/v2/statements`).
//! (DB-005, D-031)
//!
//! Safety and cost notes specific to Snowflake:
//!
//! - Catalog browsing (`SHOW DATABASES`, `SHOW SCHEMAS`, `SHOW TABLES`,
//!   `SHOW VIEWS`, `DESCRIBE TABLE`, `SHOW PRIMARY KEYS`, `SHOW IMPORTED KEYS`)
//!   omits the `warehouse` field so Snowflake answers purely on its Cloud
//!   Services metadata layer without resuming a suspended warehouse. (SAFE-008)
//! - Before running a user query on a suspended warehouse, gridpnt warns
//!   and asks the user to run again, matching Databricks. It asks the
//!   warehouse's state before every statement, so one that suspended itself
//!   after a confirmation is warned about again. With no warehouse in the
//!   definition it asks for the session's default one; a state it cannot
//!   tell is warned about as a suspended one is. (SAFE-008)
//! - Every statement runs with `MULTI_STATEMENT_COUNT = 1` (engine-level
//!   single-statement enforcement, SAFE-003) and `async = true` so `Ctrl-c`
//!   and timeouts immediately cancel on the server via `/cancel`. (SAFE-005)
//! - Like Databricks, Snowflake's SQL REST API has no session-level read-only
//!   toggle, so the guard, `MULTI_STATEMENT_COUNT = 1`, and a least-privilege
//!   Snowflake role are the read-only barriers.

pub mod auth;
pub mod client;
pub mod values;

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Map, Value as Json, json};

use self::auth::Credentials;
use self::client::{Client, path_segment};
use self::values::ColumnKind;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value, Warning};

/// Upper bound on partitions fetched for a single query.
const MAX_PARTITIONS: usize = 500;
/// Cap in-memory cell bytes kept from Snowflake results (~16 MiB, matching Databricks).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// Timeout for lightweight metadata `SHOW` / `DESCRIBE` calls.
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum rows read for one catalog listing.
const METADATA_ROW_CAP: usize = 50_000;

pub struct Snowflake {
    client: Arc<Client>,
    label: String,
    warehouse: Option<String>,
    role: Option<String>,
    database: Option<String>,
    schema: Option<String>,
    pins: Vec<Pin>,
    running: Arc<Running>,
    /// Set while the user has been told a suspended warehouse will be
    /// started and the statement that starts it has not yet been sent.
    start_announced: bool,
    /// What the last refusal warned about, until it is taken.
    warning: Option<Warning>,
    write_enabled: bool,
}

struct Pin {
    database: String,
    schema: Option<String>,
}

#[derive(Default)]
struct Running {
    statement_handle: Mutex<Option<String>>,
    cancel_requested: AtomicBool,
}

// --- Snowflake SQL API v2 JSON reply shapes --------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct StatementResponse {
    code: String,
    #[serde(rename = "statementHandle")]
    statement_handle: String,
    #[serde(rename = "resultSetMetaData")]
    metadata: Option<ResultSetMetaData>,
    data: Vec<Vec<Option<String>>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ResultSetMetaData {
    #[serde(rename = "rowType")]
    row_type: Vec<RowType>,
    #[serde(rename = "partitionInfo")]
    partition_info: Vec<PartitionInfo>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RowType {
    name: String,
    #[serde(rename = "type")]
    type_name: String,
    precision: Option<i64>,
    scale: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PartitionInfo {
    #[serde(rename = "rowCount")]
    row_count: usize,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CancelResponse {
    code: String,
}

/// Clears `running.statement_handle` whenever a statement execution returns.
struct ActiveHandle<'a>(&'a Running);

impl Drop for ActiveHandle<'_> {
    fn drop(&mut self) {
        *self.0.statement_handle.lock().unwrap() = None;
    }
}

// ---------------------------------------------------------------------------

impl Snowflake {
    pub fn new(label: String, credentials: Credentials, pins: &[String]) -> Self {
        let pins = pins
            .iter()
            .map(|pin| match pin.split_once('.') {
                Some((database, schema)) => Pin {
                    database: database.to_string(),
                    schema: Some(schema.to_string()),
                },
                None => Pin {
                    database: pin.clone(),
                    schema: None,
                },
            })
            .collect();
        Snowflake {
            client: Arc::new(Client::new(&credentials)),
            label,
            warehouse: credentials.warehouse,
            role: credentials.role,
            database: credentials.database,
            schema: credentials.schema,
            pins,
            running: Arc::new(Running::default()),
            start_announced: false,
            warning: None,
            write_enabled: false,
        }
    }

    pub fn with_write_enabled(mut self, enabled: bool) -> Self {
        self.write_enabled = enabled;
        self
    }

    /// Execute one SQL statement via `/api/v2/statements`.
    /// When `use_warehouse` is `false`, omits `warehouse` so Cloud Services
    /// runs `SHOW`/`DESCRIBE` without resuming a suspended warehouse.
    fn execute_statement(&self, sql: &str, limits: &Limits, use_warehouse: bool) -> Result<ResultSet> {
        self.running.cancel_requested.store(false, Ordering::SeqCst);
        *self.running.statement_handle.lock().unwrap() = None;
        let _active = ActiveHandle(&self.running);

        let started = Instant::now();
        let timeout_secs = limits.timeout.as_secs().max(1);
        let mut body = Map::new();
        body.insert("statement".into(), Json::String(sql.to_string()));
        body.insert("timeout".into(), json!(timeout_secs));
        body.insert("resultSetMetaData".into(), json!({ "format": "jsonv2" }));
        if use_warehouse && let Some(wh) = &self.warehouse {
            body.insert("warehouse".into(), Json::String(wh.clone()));
        }
        if let Some(role) = &self.role {
            body.insert("role".into(), Json::String(role.clone()));
        }
        if let Some(db) = &self.database {
            body.insert("database".into(), Json::String(db.clone()));
        }
        if let Some(schema) = &self.schema {
            body.insert("schema".into(), Json::String(schema.clone()));
        }
        body.insert(
            "parameters".into(),
            json!({
                "MULTI_STATEMENT_COUNT": "1",
                "QUERY_TAG": "gridpnt",
                "BINARY_OUTPUT_FORMAT": "HEX",
            }),
        );

        let mut reply = self
            .client
            .post::<StatementResponse>("/api/v2/statements", &[("async", "true")], &Json::Object(body))
            .map_err(|e| self.map_cancel_err(e))?;

        let handle = reply.body.statement_handle.clone();
        if !handle.is_empty() {
            *self.running.statement_handle.lock().unwrap() = Some(handle.clone());
        }

        if self.running.cancel_requested.load(Ordering::SeqCst) {
            if !handle.is_empty() {
                cancel_on_server(&self.client, &handle);
            }
            return Err("cancelled".into());
        }

        // Poll while Snowflake reports HTTP 202 (or async-in-progress code 333334).
        let mut poll_ms = 100u64;
        while reply.status == 202 || reply.body.code == "333334" {
            if handle.is_empty() {
                return Err("Snowflake returned an in-progress status without a statementHandle".into());
            }
            if self.running.cancel_requested.load(Ordering::SeqCst) {
                cancel_on_server(&self.client, &handle);
                return Err("cancelled".into());
            }
            let Some(remaining) = limits.timeout.checked_sub(started.elapsed()) else {
                cancel_on_server(&self.client, &handle);
                return Err(format!("timed out after {} s", limits.timeout.as_secs()));
            };
            if sleep_interruptible(
                Duration::from_millis(poll_ms).min(remaining),
                &self.running.cancel_requested,
            ) {
                cancel_on_server(&self.client, &handle);
                return Err("cancelled".into());
            }
            poll_ms = (poll_ms + 100).min(500);
            let poll_path = format!("/api/v2/statements/{}", path_segment(&handle));
            reply = self
                .client
                .get::<StatementResponse>(&poll_path, &[("partition", "0")])
                .map_err(|e| self.map_cancel_err(e))?;
        }

        self.collect_partitions(&handle, reply.body, limits, started)
    }

    fn collect_partitions(
        &self,
        handle: &str,
        first: StatementResponse,
        limits: &Limits,
        started: Instant,
    ) -> Result<ResultSet> {
        let meta = first.metadata.unwrap_or_default();
        let columns: Vec<String> = meta.row_type.iter().map(|c| c.name.clone()).collect();
        let column_types: Vec<String> = meta
            .row_type
            .iter()
            .map(|c| ColumnKind::type_label(&c.type_name, c.precision, c.scale))
            .collect();
        let kinds: Vec<ColumnKind> = meta
            .row_type
            .iter()
            .map(|c| ColumnKind::of(&c.type_name, c.scale))
            .collect();
        let partition_count = meta.partition_info.len().max(1);
        let has_more_partition_rows = |next_part: usize| {
            meta.partition_info
                .get(next_part..)
                .is_some_and(|rest| rest.iter().any(|p| p.row_count > 0))
        };

        let mut rows = Vec::new();
        let mut bytes_kept: usize = 0;
        let mut truncated = false;

        let kept_all = append_chunk(
            first.data,
            &kinds,
            limits.row_cap,
            &mut rows,
            &mut bytes_kept,
            &mut truncated,
        );

        if kept_all && partition_count > 1 {
            if handle.is_empty() {
                truncated = true;
            } else {
                let path = format!("/api/v2/statements/{}", path_segment(handle));
                for part in 1..partition_count.min(MAX_PARTITIONS) {
                    if self.running.cancel_requested.load(Ordering::SeqCst) {
                        cancel_on_server(&self.client, handle);
                        return Err("cancelled".into());
                    }
                    if started.elapsed() >= limits.timeout {
                        cancel_on_server(&self.client, handle);
                        return Err(format!("timed out after {} s", limits.timeout.as_secs()));
                    }
                    if rows.len() >= limits.row_cap {
                        if has_more_partition_rows(part) {
                            truncated = true;
                        }
                        break;
                    }
                    let part_str = part.to_string();
                    let next = self
                        .client
                        .get::<StatementResponse>(&path, &[("partition", &part_str)])
                        .map_err(|e| self.map_cancel_err(e))?;
                    if !append_chunk(
                        next.body.data,
                        &kinds,
                        limits.row_cap,
                        &mut rows,
                        &mut bytes_kept,
                        &mut truncated,
                    ) {
                        break;
                    }
                }
                if !truncated && partition_count > MAX_PARTITIONS {
                    truncated = true;
                }
            }
        } else if !truncated && partition_count > 1 && has_more_partition_rows(1) {
            truncated = true;
        }

        Ok(ResultSet {
            columns,
            column_types,
            rows,
            truncated,
        })
    }

    fn map_cancel_err(&self, err: String) -> String {
        if self.running.cancel_requested.load(Ordering::SeqCst) {
            "cancelled".into()
        } else {
            err
        }
    }

    fn run_metadata(&self, sql: &str) -> Result<ResultSet> {
        let limits = Limits {
            row_cap: METADATA_ROW_CAP,
            timeout: METADATA_TIMEOUT,
        };
        self.execute_statement(sql, &limits, false)
    }

    /// Warn before running a query on a `SUSPENDED` warehouse; the statement
    /// sent next goes ahead and resumes it. Asked before every statement,
    /// since a warehouse confirmed once may have suspended itself since.
    /// A warehouse whose state cannot be told (the check failed, or listed
    /// nothing this role may see) is warned about the same way: not knowing
    /// is not leave to start it. (SAFE-008)
    fn warn_if_warehouse_suspended(&mut self) -> Result<()> {
        if std::mem::take(&mut self.start_announced) {
            return Ok(());
        }
        let warehouse = match self.warehouse.clone() {
            Some(warehouse) => warehouse,
            // None named: the session runs on the user's default warehouse.
            None => match self.current_warehouse() {
                Ok(Some(warehouse)) => warehouse,
                // No warehouse at all: nothing can start, and the statement
                // fails without one if it needs one.
                Ok(None) => return Ok(()),
                Err(()) => return Err(self.announce_start("the session's warehouse", "may be suspended")),
            },
        };
        match self.warehouse_state(&warehouse) {
            Some(state)
                if ["STARTED", "RESUMING", "RESIZING"]
                    .iter()
                    .any(|s| state.eq_ignore_ascii_case(s)) =>
            {
                Ok(())
            }
            Some(state) if state.eq_ignore_ascii_case("SUSPENDED") || state.eq_ignore_ascii_case("STOPPED") => {
                Err(self.announce_start(&format!("warehouse {warehouse}"), "is suspended"))
            }
            _ => Err(self.announce_start(
                &format!("warehouse {warehouse}"),
                "may be suspended (gridpnt could not tell whether it is running)",
            )),
        }
    }

    /// The warning before a statement that may start `what`: it costs
    /// credits, and the statement sent next goes ahead.
    fn announce_start(&mut self, what: &str, state: &str) -> String {
        // A check cut short by cancel is a cancel, not an unknown state.
        if self.running.cancel_requested.load(Ordering::SeqCst) {
            return "cancelled".into();
        }
        self.start_announced = true;
        self.warning = Some(Warning::Money);
        format!("{what} {state}. Running a query will start it (costs credits). Run the query again to go ahead.")
    }

    /// The session's warehouse when the definition names none: the user's
    /// default. `SELECT CURRENT_WAREHOUSE()` reads only the session's
    /// context, which Snowflake answers without a warehouse running, and is
    /// sent without one, as the catalog reads are. `Err` when it cannot be
    /// told.
    fn current_warehouse(&self) -> std::result::Result<Option<String>, ()> {
        let rs = self.run_metadata("SELECT CURRENT_WAREHOUSE()").map_err(|_| ())?;
        match rs.rows.first().and_then(|row| row.first()) {
            Some(Value::Text(name)) if !name.trim().is_empty() => Ok(Some(name.clone())),
            Some(Value::Null) => Ok(None),
            _ => Err(()),
        }
    }

    /// The state `SHOW WAREHOUSES` gives `warehouse`; `None` when the call
    /// fails or does not list it.
    fn warehouse_state(&self, warehouse: &str) -> Option<String> {
        let pattern = escape_like_literal(warehouse);
        let rs = self.run_metadata(&format!("SHOW WAREHOUSES LIKE '{pattern}'")).ok()?;
        let name_idx = col_index(&rs, "name")?;
        let state_idx = col_index(&rs, "state")?;
        rs.rows
            .iter()
            .find(|row| cell_str(row, name_idx).is_some_and(|n| n.eq_ignore_ascii_case(warehouse)))
            .and_then(|row| cell_str(row, state_idx))
            .map(str::to_string)
    }

    fn databases(&self) -> Result<Vec<CatalogNode>> {
        if !self.pins.is_empty() {
            let mut names: Vec<&str> = self.pins.iter().map(|p| p.database.as_str()).collect();
            names.sort_unstable();
            names.dedup();
            return Ok(names
                .into_iter()
                .map(|name| CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Catalog,
                    detail: String::new(),
                    has_children: true,
                })
                .collect());
        }
        let rs = self.run_metadata("SHOW DATABASES")?;
        let name_idx = col_index(&rs, "name").ok_or("SHOW DATABASES reply missing `name` column")?;
        let comment_idx = col_index(&rs, "comment");
        let mut nodes: Vec<CatalogNode> = rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, name_idx)?.to_string();
                let detail = comment_idx.and_then(|i| cell_str(row, i)).unwrap_or("").to_string();
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Catalog,
                    detail,
                    has_children: true,
                })
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn schemas(&self, database: &str) -> Result<Vec<CatalogNode>> {
        if !self.pins.is_empty() {
            let pinned_all = self.pins.iter().any(|p| p.database == database && p.schema.is_none());
            if !pinned_all {
                let mut names: Vec<&str> = self
                    .pins
                    .iter()
                    .filter(|p| p.database == database)
                    .filter_map(|p| p.schema.as_deref())
                    .collect();
                names.sort_unstable();
                names.dedup();
                return Ok(names
                    .into_iter()
                    .map(|name| CatalogNode {
                        name: name.to_string(),
                        kind: NodeKind::Schema,
                        detail: String::new(),
                        has_children: true,
                    })
                    .collect());
            }
        }
        let rs = self.run_metadata(&format!("SHOW SCHEMAS IN DATABASE {}", quote(database)))?;
        let name_idx = col_index(&rs, "name").ok_or("SHOW SCHEMAS reply missing `name` column")?;
        let comment_idx = col_index(&rs, "comment");
        let mut nodes: Vec<CatalogNode> = rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, name_idx)?;
                if name.eq_ignore_ascii_case("INFORMATION_SCHEMA") {
                    return None;
                }
                let detail = comment_idx.and_then(|i| cell_str(row, i)).unwrap_or("").to_string();
                Some(CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Schema,
                    detail,
                    has_children: true,
                })
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn relations(&self, database: &str, schema: &str) -> Result<Vec<CatalogNode>> {
        let scope = format!("{}.{}", quote(database), quote(schema));
        let tables_res = self.run_metadata(&format!("SHOW TABLES IN SCHEMA {scope}"));
        let views_res = self.run_metadata(&format!("SHOW VIEWS IN SCHEMA {scope}"));

        let mut map: BTreeMap<String, CatalogNode> = BTreeMap::new();
        let mut any_ok = false;

        if let Ok(rs) = tables_res {
            any_ok = true;
            if let Some(name_idx) = col_index(&rs, "name") {
                let comment_idx = col_index(&rs, "comment");
                for row in &rs.rows {
                    if let Some(name) = cell_str(row, name_idx) {
                        let detail = comment_idx.and_then(|i| cell_str(row, i)).unwrap_or("").to_string();
                        map.insert(
                            name.to_string(),
                            CatalogNode {
                                name: name.to_string(),
                                kind: NodeKind::Table,
                                detail,
                                has_children: true,
                            },
                        );
                    }
                }
            }
        } else if views_res.is_err() {
            return Err(tables_res.unwrap_err());
        }

        if let Ok(rs) = views_res {
            if let Some(name_idx) = col_index(&rs, "name") {
                let comment_idx = col_index(&rs, "comment");
                for row in &rs.rows {
                    if let Some(name) = cell_str(row, name_idx) {
                        let detail = comment_idx.and_then(|i| cell_str(row, i)).unwrap_or("").to_string();
                        map.entry(name.to_string()).or_insert_with(|| CatalogNode {
                            name: name.to_string(),
                            kind: NodeKind::View,
                            detail,
                            has_children: true,
                        });
                    }
                }
            }
        } else if !any_ok {
            return Err(views_res.unwrap_err());
        }

        Ok(map.into_values().collect())
    }

    fn columns(&self, database: &str, schema: &str, relation: &str) -> Result<Vec<CatalogNode>> {
        let target = format!("{}.{}.{}", quote(database), quote(schema), quote(relation));
        let rs = self.run_metadata(&format!("DESCRIBE TABLE {target}"))?;
        let name_idx = col_index(&rs, "name").ok_or("DESCRIBE TABLE reply missing `name` column")?;
        let type_idx = col_index(&rs, "type").ok_or("DESCRIBE TABLE reply missing `type` column")?;
        let null_idx = col_index(&rs, "null?");
        let pk_idx = col_index(&rs, "primary key");
        let comment_idx = col_index(&rs, "comment");

        // Best-effort PK/FK metadata via Cloud Services SHOW commands (views or
        // shared datasets may return empty or insufficient privileges). (CAT-004)
        let mut pk_cols: HashSet<String> = HashSet::new();
        if let Ok(pks) = self.run_metadata(&format!("SHOW PRIMARY KEYS IN TABLE {target}"))
            && let Some(col_i) = col_index(&pks, "column_name")
        {
            for row in &pks.rows {
                if let Some(col) = cell_str(row, col_i) {
                    pk_cols.insert(col.to_string());
                }
            }
        }

        let mut fk_targets: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Ok(fks) = self.run_metadata(&format!("SHOW IMPORTED KEYS IN TABLE {target}"))
            && let (Some(fk_col_i), Some(pk_tbl_i), Some(pk_col_i)) = (
                col_index(&fks, "fk_column_name"),
                col_index(&fks, "pk_table_name"),
                col_index(&fks, "pk_column_name"),
            )
        {
            let pk_db_i = col_index(&fks, "pk_database_name");
            let pk_schema_i = col_index(&fks, "pk_schema_name");
            for row in &fks.rows {
                if let (Some(fk_col), Some(pk_tbl), Some(pk_col)) = (
                    cell_str(row, fk_col_i),
                    cell_str(row, pk_tbl_i),
                    cell_str(row, pk_col_i),
                ) {
                    let pk_db = pk_db_i.and_then(|i| cell_str(row, i));
                    let pk_schema = pk_schema_i.and_then(|i| cell_str(row, i));
                    let target_ref = match (pk_db, pk_schema) {
                        (Some(db), Some(sc)) if db != database => format!("{db}.{sc}.{pk_tbl}.{pk_col}"),
                        (_, Some(sc)) if sc != schema => format!("{sc}.{pk_tbl}.{pk_col}"),
                        _ => format!("{pk_tbl}.{pk_col}"),
                    };
                    let entry = fk_targets.entry(fk_col.to_string()).or_default();
                    if !entry.contains(&target_ref) {
                        entry.push(target_ref);
                    }
                }
            }
        }

        let mut cols = Vec::with_capacity(rs.rows.len());
        for row in &rs.rows {
            let Some(name) = cell_str(row, name_idx) else {
                continue;
            };
            let ty = cell_str(row, type_idx).unwrap_or("").to_ascii_lowercase();
            let is_pk = pk_cols.contains(name)
                || pk_idx
                    .and_then(|i| cell_str(row, i))
                    .is_some_and(|v| v.eq_ignore_ascii_case("Y"));
            let not_null = null_idx
                .and_then(|i| cell_str(row, i))
                .is_some_and(|v| v.eq_ignore_ascii_case("N"));
            let mut detail = ty;
            if is_pk {
                detail.push_str(" pk");
            }
            if not_null {
                detail.push_str(" not null");
            }
            if let Some(targets) = fk_targets.get(name) {
                detail.push_str(" fk -> ");
                detail.push_str(&targets.join(", "));
            }
            let comment = comment_idx.and_then(|i| cell_str(row, i));
            cols.push(CatalogNode {
                name: name.to_string(),
                kind: NodeKind::Column,
                detail: super::with_comment(detail, comment),
                has_children: false,
            });
        }
        Ok(cols)
    }
}

impl Backend for Snowflake {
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
            [] => self.databases(),
            [database] => self.schemas(database),
            [database, schema] => self.relations(database, schema),
            [database, schema, relation] => self.columns(database, schema, relation),
            _ => Ok(Vec::new()),
        }
    }

    fn is_comparable_type(&self, col_detail: &str) -> bool {
        if !crate::profile::is_comparable_type(col_detail) {
            return false;
        }
        let type_part = col_detail.split(" fk -> ").next().unwrap_or(col_detail);
        !type_part
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| {
                word.eq_ignore_ascii_case("object")
                    || word.eq_ignore_ascii_case("array")
                    || word.eq_ignore_ascii_case("vector")
            })
    }

    fn ident_needs_quoting(&self, name: &str) -> bool {
        // Snowflake folds unquoted identifiers to UPPERCASE, so any column
        // containing lowercase letters must be double-quoted in generated SQL.
        name.bytes().any(|b| b.is_ascii_lowercase())
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [database, schema, relation] => Some(format!("{}.{}.{}", quote(database), quote(schema), quote(relation))),
            _ => None,
        }
    }

    fn start_announced(&self) -> bool {
        self.start_announced
    }

    fn take_warning(&mut self) -> Option<Warning> {
        self.warning.take()
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        self.warn_if_warehouse_suspended()?;
        self.execute_statement(sql, limits, true)
    }

    fn execute_write(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        if !self.write_enabled {
            return Err("refused (read-only): writes are not enabled on this connection".into());
        }
        self.warn_if_warehouse_suspended()?;
        self.execute_statement(sql, limits, true)
    }

    /// A statement that would start a stopped warehouse is refused once
    /// with a warning first.
    fn warns_of_cost(&self) -> Option<crate::backend::billing::Warns> {
        Some(crate::backend::billing::Warns::WarehouseStart)
    }

    fn canceller(&self) -> Cancel {
        let client = Arc::clone(&self.client);
        let running = Arc::clone(&self.running);
        Box::new(move || {
            running.cancel_requested.store(true, Ordering::SeqCst);
            let handle = running.statement_handle.lock().unwrap().clone();
            if let Some(handle) = handle {
                cancel_on_server(&client, &handle);
            }
        })
    }
}

fn append_chunk(
    raw_rows: Vec<Vec<Option<String>>>,
    kinds: &[ColumnKind],
    row_cap: usize,
    rows: &mut Vec<Vec<Value>>,
    bytes_kept: &mut usize,
    truncated: &mut bool,
) -> bool {
    for raw_row in raw_rows {
        let row_bytes: usize = raw_row.iter().flatten().map(String::len).sum();
        if rows.len() >= row_cap || (*bytes_kept + row_bytes > RESULT_BYTE_LIMIT && !rows.is_empty()) {
            *truncated = true;
            return false;
        }
        *bytes_kept += row_bytes;
        let mut decoded: Vec<Value> = raw_row
            .into_iter()
            .enumerate()
            .map(|(i, cell)| match kinds.get(i) {
                Some(kind) => kind.value(cell),
                None => cell.map_or(Value::Null, Value::Text),
            })
            .collect();
        if decoded.len() < kinds.len() {
            decoded.resize(kinds.len(), Value::Null);
        }
        rows.push(decoded);
    }
    true
}

fn cancel_on_server(client: &Client, handle: &str) {
    let path = format!("/api/v2/statements/{}/cancel", path_segment(handle));
    let _ = client.post::<CancelResponse>(&path, &[], &json!({}));
}

fn sleep_interruptible(duration: Duration, cancel: &AtomicBool) -> bool {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        if cancel.load(Ordering::SeqCst) {
            return true;
        }
        let step = end
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        thread::sleep(step);
    }
    cancel.load(Ordering::SeqCst)
}

fn quote(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn escape_like_literal(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\'', "''")
}

fn col_index(rs: &ResultSet, name: &str) -> Option<usize> {
    rs.columns.iter().position(|c| c.eq_ignore_ascii_case(name))
}

fn cell_str(row: &[Value], index: usize) -> Option<&str> {
    match row.get(index)? {
        Value::Text(s) => Some(s.as_str()),
        _ => None,
    }
}
