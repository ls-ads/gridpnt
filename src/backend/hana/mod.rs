//! SAP HANA statement endpoints and hdbsql (DB-018).

use std::thread;
use std::time::Duration;

use serde_json::{Value as Json, json};

use super::enterprise::cli::{Cli, Client};
use super::enterprise::http::{self, Http, Job};
use super::enterprise::rows::{Rows, affected, number, text};
use super::enterprise::{Catalog, Credentials, EnterpriseBackend, Operation, Sql};
use super::{Result, ResultSet, RowLimit};
use crate::config::{Enterprise, Hana};

pub fn credentials() -> Credentials {
    Credentials::env(&["HANA_PASSWORD", "HDB_PASSWORD"], &["HANA_TOKEN", "HDB_TOKEN"])
}

pub fn open(label: String, config: Enterprise<Hana>, creds: Credentials, write: bool) -> Result<EnterpriseBackend> {
    let sql: Box<dyn Sql> = match config.transport {
        Hana::Rest { url } => Box::new(Rest {
            url,
            http: Http::new(config.trust_server_certificate, &config.tls),
            auth: creds.authorization(
                config.user.as_deref(),
                "HANA REST needs HANA_TOKEN or user and HANA_PASSWORD",
            )?,
        }),
        Hana::Hdbsql {
            program,
            key,
            node,
            database,
        } => Box::new(Cli {
            program,
            client: Client::Hdbsql { key, node, database },
            user: config.user,
            password: creds.password,
        }),
    };
    Ok(EnterpriseBackend::new(label, sql, &CATALOG, config.pins, write))
}

#[derive(Clone)]
struct Rest {
    url: String,
    http: Http,
    auth: String,
}

impl Rest {
    fn execute(&self, body: Json, cap: usize, read_only: bool, op: Operation, job: Job) -> Result<ResultSet> {
        let mut url = self.url.clone();
        let mut reply = self
            .http
            .request("POST", &url, Some(&self.auth), Some(&body), op.submission_timeout()?)?;
        let mut rows = Rows::default();
        loop {
            let root = &reply.json;
            let error = root.get("error").filter(|v| !v.is_null());
            if !(200..300).contains(&reply.status)
                || error.is_some()
                || root.get("errorCode").is_some_and(|c| number(c) != Some(0))
            {
                let err = error.unwrap_or(root);
                let code = number(&err["code"])
                    .or_else(|| number(&err["errorCode"]))
                    .or((reply.status == 401).then_some(10));
                let msg = text(err, &["message", "errorDetails"]).unwrap_or("statement failed");
                return Err(match code {
                    Some(n) => format!("[HANA {n}] {msg}"),
                    None => format!("[HANA unknown] {msg}"),
                });
            }
            let state = text(root, &["status", "state"]).unwrap_or("").to_ascii_uppercase();
            if matches!(state.as_str(), "FAILED" | "ERROR") {
                return Err("[HANA unknown] statement failed".into());
            }
            if matches!(state.as_str(), "CANCELLED" | "CANCELED") {
                return Err("cancelled".into());
            }
            let pending = reply.status == 202
                || matches!(state.as_str(), "RUNNING" | "PENDING" | "QUEUED")
                || (state.is_empty()
                    && root.get("statementUri").is_some()
                    && root.get("rows").is_none()
                    && root.get("values").is_none()
                    && root.get("resultSet").is_none()
                    && root.get("rowsAffected").is_none());
            let next = if let Some(link) = text(root, &["nextUri"]) {
                Some(http::same_origin(&url, link)?)
            } else if pending {
                if let Some(link) = text(root, &["statementUri"]).or(reply.location.as_deref()) {
                    Some(http::same_origin(&url, link)?)
                } else if let Some(id) = http::id(&root["statementId"]) {
                    Some(format!("{}/{id}", self.url.trim_end_matches('/')))
                } else if url != self.url {
                    Some(url.clone())
                } else {
                    return Err("HANA accepted the statement without a polling URL or id".into());
                }
            } else {
                None
            };
            if let Some(next) = &next {
                let client = self.clone();
                let stop_url = next.clone();
                job.track(move || {
                    let _ = client
                        .http
                        .request("DELETE", &stop_url, Some(&client.auth), None, Duration::from_secs(2));
                })?;
            }
            let result = root.get("resultSet").unwrap_or(root);
            let values = result.get("rows").or_else(|| result.get("values"));
            if let Some(values) = values {
                rows.page(&result["metadata"]["columns"], &Json::Null, values, cap)?;
            } else if !result["metadata"]["columns"].is_null() {
                rows.page(&result["metadata"]["columns"], &Json::Null, &json!([]), cap)?;
            }
            if rows.result.truncated {
                if next.is_some() {
                    job.stop();
                }
                return Ok(rows.result);
            }
            let Some(next) = next else {
                if !rows.result.columns.is_empty() {
                    rows.result.truncated |= result["hasMore"] == true;
                    return Ok(rows.result);
                }
                if !read_only {
                    return Ok(affected(
                        number(&root["rowsAffected"]).or_else(|| number(&root["updateCount"])),
                    ));
                }
                return Err("HANA response is missing result metadata or a statement URL".into());
            };
            thread::sleep(http::POLL.min(op.remaining()?));
            url = next;
            reply = self
                .http
                .request("GET", &url, Some(&self.auth), None, op.remaining()?)?;
        }
    }
}

impl Sql for Rest {
    fn run(&mut self, sql: &str, cap: usize, read_only: bool, op: &Operation) -> Result<ResultSet> {
        let body = json!({"statement":sql,"readOnly":read_only,"limit":cap.saturating_add(1)});
        let client = self.clone();
        http::run(op, move |op, job| client.execute(body, cap, read_only, op, job))
    }
}

static CATALOG: Catalog = Catalog {
    schemas: "SELECT SCHEMA_NAME FROM SYS.SCHEMAS WHERE SCHEMA_NAME NOT IN ('SYS','SYSTEM','UIS','XSSQLCC_AUTO_USER')
        AND SUBSTRING(SCHEMA_NAME,1,5) <> '_SYS_' AND SUBSTRING(SCHEMA_NAME,1,4) <> 'SAP_'",
    relations: |s| {
        format!(
            "SELECT TABLE_NAME, 'T' FROM SYS.TABLES WHERE SCHEMA_NAME={s}
        UNION ALL SELECT VIEW_NAME, 'V' FROM SYS.VIEWS WHERE SCHEMA_NAME={s}"
        )
    },
    columns: |s, t| {
        format!("SELECT c.COLUMN_NAME, c.DATA_TYPE_NAME, CASE WHEN c.IS_NULLABLE='FALSE' THEN 'N' ELSE 'Y' END AS NULLS_FLAG,
        CASE WHEN EXISTS (SELECT 1 FROM SYS.CONSTRAINTS p WHERE p.SCHEMA_NAME={s} AND p.TABLE_NAME={t}
          AND p.COLUMN_NAME=c.COLUMN_NAME AND p.IS_PRIMARY_KEY='TRUE') THEN 'P' END AS PK,
        r.REFERENCED_SCHEMA_NAME, r.REFERENCED_TABLE_NAME, r.REFERENCED_COLUMN_NAME
        FROM (SELECT COLUMN_NAME, DATA_TYPE_NAME, IS_NULLABLE, POSITION FROM SYS.TABLE_COLUMNS WHERE SCHEMA_NAME={s} AND TABLE_NAME={t}
          UNION ALL SELECT COLUMN_NAME, DATA_TYPE_NAME, IS_NULLABLE, POSITION FROM SYS.VIEW_COLUMNS WHERE SCHEMA_NAME={s} AND VIEW_NAME={t}) c
        LEFT JOIN SYS.REFERENTIAL_CONSTRAINTS r ON r.SCHEMA_NAME={s} AND r.TABLE_NAME={t} AND r.COLUMN_NAME=c.COLUMN_NAME
        ORDER BY c.POSITION, r.REFERENCED_SCHEMA_NAME, r.REFERENCED_TABLE_NAME, r.REFERENCED_COLUMN_NAME")
    },
    non_comparable: &[
        "CLOB",
        "NCLOB",
        "BLOB",
        "TEXT",
        "BINTEXT",
        "ST_GEOMETRY",
        "ST_POINT",
        "REAL_VECTOR",
        "HALF_VECTOR",
    ],
    row_limit: RowLimit::Limit,
};
