//! Teradata Vantage over Teradata's Query Service REST API. (DB-030, D-035)
//!
//! - Read-only: the SQL guard checks every statement, here (through the
//!   shared enterprise backend) as well as in `exec`. The Query Service has
//!   no read-only session, so a user granted only `SELECT` is the
//!   server-side layer. (SAFE-002, SAFE-004)
//! - Caps: `row_limit` makes the Query Service return at most one row past
//!   the cap and say whether there were more (`rowLimitExceeded`). (SAFE-005)
//! - Cancel and timeout: every query carries `query_timeout` and a
//!   `client_id`; cancel finds the query by that id and deletes it, which
//!   aborts it on the database.
//! - Credentials: `TERADATA_PASSWORD` for `user` (HTTP Basic), or a Query
//!   Service token in `TERADATA_TOKEN`. (SAFE-009)
//!
//! The catalog comes from the `DBC` dictionary views.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value as Json, json};
use ureq::Agent;

use super::enterprise::http::{self, Job};
use super::enterprise::rows::{Rows, affected};
use super::enterprise::{Catalog, Credentials, EnterpriseBackend, Operation, Sql};
use super::{Result, ResultSet, RowLimit, cloud_auth, endpoint};
use crate::config::{Enterprise, Teradata};

/// The Query Service answers only this media type.
const ACCEPT: &str = "application/vnd.com.teradata.rest-v1.0+json";
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);

pub fn credentials() -> Credentials {
    Credentials::env(&["TERADATA_PASSWORD", "TD_PASSWORD"], &["TERADATA_TOKEN", "TD_TOKEN"])
}

pub fn open(label: String, config: Enterprise<Teradata>, creds: Credentials, write: bool) -> Result<EnterpriseBackend> {
    let Teradata::QueryService { url, system, log_mech } = config.transport;
    let service = QueryService {
        system_url: format!("{url}/systems/{system}"),
        agent: endpoint::agent(config.trust_server_certificate, &config.tls),
        auth: Arc::new(creds.authorization(
            config.user.as_deref(),
            "Teradata needs TERADATA_TOKEN, or user and TERADATA_PASSWORD",
        )?),
        log_mech,
    };
    Ok(EnterpriseBackend::new(
        label,
        Box::new(service),
        &CATALOG,
        config.pins,
        write,
    ))
}

#[derive(Clone)]
pub struct QueryService {
    /// `<url>/systems/<system>`.
    system_url: String,
    agent: Agent,
    auth: Arc<String>,
    log_mech: Option<String>,
}

impl QueryService {
    /// A Query Service for tests and callers that build their own settings.
    pub fn new(url: &str, system: &str, authorization: &str) -> Self {
        QueryService {
            system_url: format!("{}/systems/{system}", url.trim_end_matches('/')),
            agent: endpoint::agent(false, &crate::config::TlsTrust::default()),
            auth: Arc::new(authorization.to_string()),
            log_mech: None,
        }
    }

    pub fn into_backend(self, label: String, pins: Vec<String>, write: bool) -> EnterpriseBackend {
        EnterpriseBackend::new(label, Box::new(self), &CATALOG, pins, write)
    }

    fn request(&self, method: &str, path: &str, body: Option<&Json>, timeout: Duration) -> Result<(u16, Vec<u8>)> {
        let url = format!("{}{path}", self.system_url);
        macro_rules! prepared {
            ($request:expr) => {
                $request
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", ACCEPT)
                    .header("Authorization", self.auth.as_str())
            };
        }
        let response = match (method, body) {
            ("POST", Some(body)) => prepared!(self.agent.post(&url))
                .header("Content-Type", "application/json")
                .send(body.to_string()),
            ("GET", _) => prepared!(self.agent.get(&url)).call(),
            ("DELETE", _) => prepared!(self.agent.delete(&url)).call(),
            _ => unreachable!("unused HTTP method"),
        };
        let mut response = response.map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach the Teradata Query Service: {other}"),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| format!("could not read the reply from the Teradata Query Service: {e}"))?;
        Ok((status, bytes))
    }

    fn submit(&self, sql: &str, cap: usize, read_only: bool, id: &str, timeout: Duration) -> Result<ResultSet> {
        let mut body = json!({
            "query": sql,
            "format": "array",
            "include_columns": true,
            // One row past the cap shows the result was cut off. (SAFE-005)
            "row_limit": cap.saturating_add(1).min(i32::MAX as usize),
            // The database gives up when gridpnt does.
            "query_timeout": timeout.as_secs() + u64::from(timeout.subsec_nanos() > 0),
            "client_id": id,
            "query_bands": { "ApplicationName": "gridpnt" },
        });
        if let Some(mech) = &self.log_mech {
            body["log_mech"] = json!(mech);
        }
        let (status, bytes) = self.request("POST", "/queries", Some(&body), timeout)?;
        if !(200..300).contains(&status) {
            return Err(error_message(status, &bytes));
        }
        let reply: Json = serde_json::from_slice(&bytes)
            .map_err(|_| "[Teradata bad_reply] the Query Service's reply was not JSON".to_string())?;
        read(&reply, cap, read_only)
    }

    /// Find the query tagged `id` and delete it, which aborts it on the
    /// database. Best effort.
    fn cancel(&self, id: &str) {
        let Ok((200, bytes)) = self.request("GET", &format!("/queries?clientId={id}"), None, CANCEL_TIMEOUT) else {
            return;
        };
        let listed: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        for query in listed.as_array().into_iter().flatten() {
            if let Some(query_id) = http::id(&query["query_id"]).or_else(|| http::id(&query["id"])) {
                let _ = self.request("DELETE", &format!("/queries/{query_id}"), None, CANCEL_TIMEOUT);
            }
        }
    }
}

impl Sql for QueryService {
    fn run(&mut self, sql: &str, cap: usize, read_only: bool, op: &Operation) -> Result<ResultSet> {
        let service = self.clone();
        let sql = sql.to_string();
        http::run(op, move |op, job: Job| {
            let id = client_id();
            let (stopper, stop_id) = (service.clone(), id.clone());
            // Cancel and timeout abort the query on the database as well.
            job.track(move || stopper.cancel(&stop_id))?;
            let reply = service.submit(&sql, cap, read_only, &id, op.remaining()?);
            job.finished(&op, &reply);
            reply
        })
    }
}

/// The first result set of a reply, or the update count of a write.
fn read(reply: &Json, cap: usize, read_only: bool) -> Result<ResultSet> {
    let results = reply["results"].as_array().map(Vec::as_slice).unwrap_or_default();
    for result in results {
        if let Some(error) = result.get("responseError").filter(|e| !e.is_null()) {
            return Err(error_message(0, error.to_string().as_bytes()));
        }
    }
    let Some(set) = results.iter().find(|r| r["resultSet"] == true) else {
        let count = results.iter().find_map(|r| r["rowCount"].as_i64());
        return Ok(if read_only {
            ResultSet::default()
        } else {
            affected(count)
        });
    };
    let columns = set["columns"].as_array().map(Vec::as_slice).unwrap_or_default();
    let names: Vec<Json> = columns.iter().map(|c| c["name"].clone()).collect();
    let teradata_types: Vec<String> = columns
        .iter()
        .map(|c| c["type"].as_str().unwrap_or("").to_string())
        .collect();
    // Teradata's own names for binary columns, as the names the row reader knows.
    let read_as: Vec<Json> = teradata_types
        .iter()
        .map(|t| {
            Json::from(match t.as_str() {
                "BYTE" | "VARBYTE" => "VARBINARY",
                "BYTEINT" => "TINYINT",
                other => other,
            })
        })
        .collect();
    let mut rows = Rows::default();
    rows.page(&Json::Array(names), &Json::Array(read_as), &set["data"], cap)?;
    let mut result = rows.result;
    result.column_types = teradata_types;
    result.truncated |= set["rowLimitExceeded"] == true;
    Ok(result)
}

/// `[Teradata <code>] message`, with Teradata's database error code (such as
/// 3807) or `http_<status>`. The Query Service answers
/// `{"error": "3807", "message": "..."}`, at times with a trailing comma.
fn error_message(status: u16, bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let json: Json = serde_json::from_str(&text)
        .or_else(|_| serde_json::from_str(&without_trailing_commas(&text)))
        .unwrap_or(Json::Null);
    let code = json["error"]
        .as_str()
        .map(str::to_string)
        .or_else(|| json["error"].as_i64().map(|n| n.to_string()))
        .or_else(|| json["code"].as_i64().map(|n| n.to_string()))
        .filter(|c| !c.is_empty() && c.len() <= 8 && c.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_else(|| format!("http_{status}"));
    let message = json["message"].as_str().map(str::to_string).unwrap_or_else(|| {
        let text = text.trim();
        if text.is_empty() {
            format!("HTTP {status}")
        } else {
            text.chars().take(300).collect()
        }
    });
    format!("[Teradata {code}] {message}")
}

/// Drop a comma that only precedes a closing brace or bracket.
fn without_trailing_commas(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        if c == '"' {
            in_string = true;
        } else if c == ',' {
            let rest: String = chars.clone().skip_while(|n| n.is_whitespace()).take(1).collect();
            if rest == "}" || rest == "]" {
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// A new `client_id`, unique enough that cancel finds only this query.
fn client_id() -> String {
    let mut bytes = [0u8; 12];
    if getrandom::getrandom(&mut bytes).is_err() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        bytes[..8].copy_from_slice(&now.to_le_bytes()[..8]);
        bytes[8..].copy_from_slice(&std::process::id().to_le_bytes());
    }
    format!("gridpnt-{}", cloud_auth::hex_lower(&bytes))
}

static CATALOG: Catalog = Catalog {
    schemas: "SELECT TRIM(DatabaseName) FROM DBC.DatabasesV WHERE DBKind IN ('D', 'U')
        AND DatabaseName NOT IN ('DBC', 'SYSLIB', 'SYSUDTLIB', 'SYSBAR', 'SYSSPATIAL', 'SYSUIF', 'SYSJDBC',
            'SystemFe', 'SysAdmin', 'SYSDBA', 'Sys_Calendar', 'SQLJ', 'TD_SYSFNLIB', 'TD_SYSXML', 'TD_SYSGPL',
            'TDStats', 'TDQCD', 'TDMaps', 'TD_SERVER_DB', 'TDPUSER', 'tdwm', 'External_AP', 'Crashdumps',
            'LockLogShredder', 'dbcmngr', 'PUBLIC', 'All', 'Default', 'EXTUSER', 'console')",
    relations: |s| {
        format!(
            "SELECT TRIM(TableName), CASE WHEN TableKind = 'V' THEN 'V' ELSE 'T' END
        FROM DBC.TablesV WHERE DatabaseName = {s} AND TableKind IN ('T', 'O', 'V', 'Q')"
        )
    },
    columns: |s, t| {
        format!(
            "SELECT TRIM(c.ColumnName),
        CASE TRIM(c.ColumnType)
            WHEN 'I' THEN 'INTEGER' WHEN 'I1' THEN 'BYTEINT' WHEN 'I2' THEN 'SMALLINT' WHEN 'I8' THEN 'BIGINT'
            WHEN 'F' THEN 'FLOAT'
            WHEN 'D' THEN 'DECIMAL(' || TRIM(c.DecimalTotalDigits) || ',' || TRIM(c.DecimalFractionalDigits) || ')'
            WHEN 'N' THEN 'NUMBER'
            WHEN 'CV' THEN 'VARCHAR(' || TRIM(c.ColumnLength) || ')' WHEN 'CF' THEN 'CHAR(' || TRIM(c.ColumnLength) || ')'
            WHEN 'CO' THEN 'CLOB' WHEN 'BV' THEN 'VARBYTE' WHEN 'BF' THEN 'BYTE' WHEN 'BO' THEN 'BLOB'
            WHEN 'DA' THEN 'DATE' WHEN 'AT' THEN 'TIME' WHEN 'TS' THEN 'TIMESTAMP'
            WHEN 'TZ' THEN 'TIME WITH TIME ZONE' WHEN 'SZ' THEN 'TIMESTAMP WITH TIME ZONE'
            WHEN 'JN' THEN 'JSON' WHEN 'XM' THEN 'XML' WHEN 'PD' THEN 'PERIOD(DATE)' WHEN 'PS' THEN 'PERIOD(TIMESTAMP)'
            WHEN 'UT' THEN 'UDT' WHEN 'A1' THEN 'ARRAY' WHEN 'AN' THEN 'ARRAY'
            ELSE COALESCE(TRIM(c.ColumnType), '') END,
        c.Nullable,
        CASE WHEN k.ColumnName IS NOT NULL THEN 'P' END,
        TRIM(f.ParentDB), TRIM(f.ParentTable), TRIM(f.ParentKeyColumn)
        FROM DBC.ColumnsV c
        LEFT JOIN DBC.IndicesV k ON k.DatabaseName = c.DatabaseName AND k.TableName = c.TableName
            AND k.ColumnName = c.ColumnName AND k.IndexType = 'K'
        LEFT JOIN DBC.All_RI_ChildrenV f ON f.ChildDB = c.DatabaseName AND f.ChildTable = c.TableName
            AND f.ChildKeyColumn = c.ColumnName
        WHERE c.DatabaseName = {s} AND c.TableName = {t}
        ORDER BY c.ColumnId, 5, 6, 7"
        )
    },
    non_comparable: &["CLOB", "BLOB", "JSON", "XML", "UDT", "ARRAY", "PERIOD", "ST_GEOMETRY"],
    row_limit: RowLimit::Top,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Value;

    #[test]
    fn a_result_set_is_typed_capped_and_marked_cut_off() {
        let reply = json!({"queryDuration": 4, "queueDuration": 1, "results": [{
            "resultSet": true,
            "columns": [{"name": "id", "type": "INTEGER"}, {"name": "photo", "type": "VARBYTE"},
                        {"name": "amount", "type": "DECIMAL"}],
            "data": [[1, "dead", 12.5], [2, null, 1]],
            "rowCount": 2, "rowLimitExceeded": true}]});
        let rs = read(&reply, 5, true).unwrap();
        assert_eq!(rs.column_types, ["INTEGER", "VARBYTE", "DECIMAL"]);
        assert_eq!(rs.rows[0][1], Value::Blob(2));
        assert_eq!(rs.rows[0][2], Value::Decimal("12.5".into()));
        assert!(rs.truncated);
        let write = json!({"results": [{"resultSet": false, "rowCount": 3}]});
        assert_eq!(read(&write, 5, false).unwrap().rows[0][0], Value::Integer(3));
    }

    #[test]
    fn errors_keep_only_teradatas_code_in_the_prefix() {
        let body = br#"{"error":"3807","message":"Object 'nosuch' does not exist.",}"#;
        assert_eq!(
            error_message(420, body),
            "[Teradata 3807] Object 'nosuch' does not exist."
        );
        assert_eq!(error_message(401, b""), "[Teradata http_401] HTTP 401");
        let odd = br#"{"error":"3807] x","message":"m"}"#;
        assert!(error_message(420, odd).starts_with("[Teradata http_420] "));
        assert_eq!(without_trailing_commas(r#"{"a":"x,}",}"#), r#"{"a":"x,}"}"#);
    }
}
