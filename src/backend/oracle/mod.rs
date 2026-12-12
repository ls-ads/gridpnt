//! Oracle Database over ORDS REST-Enabled SQL or an installed SQLcl (DB-016).

use serde_json::{Value as Json, json};

use super::enterprise::cli::{self, Cli, Client};
use super::enterprise::http::{self, Http};
use super::enterprise::rows::{Rows, affected, number};
use super::enterprise::{Catalog, Credentials, EnterpriseBackend, Operation, Sql};
use super::{Result, ResultSet, RowLimit};
use crate::config::{Enterprise, Oracle};

pub fn credentials() -> Credentials {
    Credentials::env(&["ORACLE_PASSWORD", "ORA_PASSWORD"], &["ORACLE_TOKEN", "ORDS_TOKEN"])
}

pub fn open(label: String, config: Enterprise<Oracle>, creds: Credentials, write: bool) -> Result<EnterpriseBackend> {
    let sql: Box<dyn Sql> = match config.transport {
        Oracle::Ords { url } => Box::new(Ords {
            url,
            http: Http::new(config.trust_server_certificate, &config.tls),
            auth: creds.authorization(
                config.user.as_deref(),
                "ORDS needs ORACLE_TOKEN or user and ORACLE_PASSWORD",
            )?,
        }),
        Oracle::Sqlcl { program, connect } => Box::new(Cli {
            program,
            client: Client::Sqlcl { connect },
            user: config.user,
            password: creds.password,
        }),
    };
    Ok(EnterpriseBackend::new(label, sql, &CATALOG, config.pins, write))
}

#[derive(Clone)]
struct Ords {
    url: String,
    http: Http,
    auth: String,
}

impl Sql for Ords {
    fn run(&mut self, sql: &str, cap: usize, read_only: bool, op: &Operation) -> Result<ResultSet> {
        let sql = cli::statement(sql)?;
        // ORDS gives each HTTP request a fresh transaction. All three statements
        // must travel in the same request to keep the read on that transaction.
        let script = if read_only {
            format!("SET TRANSACTION READ ONLY;\n{sql};\nROLLBACK;")
        } else {
            sql
        };
        let body = json!({"statementText":script, "limit":cap.saturating_add(1)});
        let client = self.clone();
        http::run(op, move |op, _| {
            let reply = client
                .http
                .request("POST", &client.url, Some(&client.auth), Some(&body), op.remaining()?)?;
            let root = &reply.json;
            check_error(root)?;
            let mut result = None;
            for item in root["items"].as_array().into_iter().flatten() {
                check_error(item)?;
                if let Some(rs) = item.get("resultSet").filter(|v| !v.is_null()) {
                    let mut rows = Rows::default();
                    rows.page(&rs["metadata"], &Json::Null, &rs["items"], cap)?;
                    rows.result.truncated |= rs["hasMore"] == true || item["hasMore"] == true;
                    result = Some(rows.result);
                } else if !read_only {
                    result = Some(affected(
                        number(&item["result"])
                            .or_else(|| number(&item["result"][0]))
                            .or_else(|| number(&item["rowsAffected"]))
                            .or_else(|| number(&item["updateCount"][0])),
                    ));
                }
            }
            if !(200..300).contains(&reply.status) {
                return Err(if reply.status == 401 {
                    "[Oracle ORA-01017] authentication failed".into()
                } else {
                    format!("[Oracle HTTP {}] ORDS request failed", reply.status)
                });
            }
            result.ok_or_else(|| "ORDS response is missing the statement result".into())
        })
    }
}

fn check_error(item: &Json) -> Result<()> {
    let raw = &item["errorCode"];
    let code = number(raw).or_else(|| raw.as_str()?.strip_prefix("ORA-")?.parse().ok());
    if code.is_some_and(|n| n != 0) || !item["errorDetails"].is_null() && code != Some(0) {
        let msg = item["errorDetails"]
            .as_str()
            .or_else(|| item["message"].as_str())
            .unwrap_or("statement failed");
        return Err(match code {
            Some(n) => format!("[Oracle ORA-{:05}] {msg}", n.unsigned_abs()),
            None => format!("[Oracle unknown] {msg}"),
        });
    }
    Ok(())
}

static CATALOG: Catalog = Catalog {
    schemas: "SELECT USERNAME FROM ALL_USERS WHERE USERNAME NOT IN
        ('SYS','SYSTEM','OUTLN','DBSNMP','XDB','MDSYS','CTXSYS','ORDSYS','ORDDATA','WMSYS',
         'OLAPSYS','EXFSYS','AUDSYS','GSMADMIN_INTERNAL','LBACSYS','DVSYS','OJVMSYS')
        AND SUBSTR(USERNAME,1,5) NOT IN ('APEX_','ORDS_') AND SUBSTR(USERNAME,1,6) <> 'FLOWS_'",
    relations: |s| {
        format!(
            "SELECT TABLE_NAME, 'T' FROM ALL_TABLES WHERE OWNER={s}
        UNION ALL SELECT VIEW_NAME, 'V' FROM ALL_VIEWS WHERE OWNER={s}"
        )
    },
    columns: |s, t| {
        format!("SELECT c.COLUMN_NAME, c.DATA_TYPE, c.NULLABLE,
        CASE WHEN EXISTS (SELECT 1 FROM ALL_CONSTRAINTS p JOIN ALL_CONS_COLUMNS k
            ON k.OWNER=p.OWNER AND k.CONSTRAINT_NAME=p.CONSTRAINT_NAME
            WHERE p.CONSTRAINT_TYPE='P' AND p.OWNER=c.OWNER AND p.TABLE_NAME=c.TABLE_NAME AND k.COLUMN_NAME=c.COLUMN_NAME) THEN 'P' END AS PK,
        f.TARGET_SCHEMA, f.TARGET_TABLE, f.TARGET_COLUMN
        FROM ALL_TAB_COLUMNS c LEFT JOIN (
            SELECT k.OWNER, k.TABLE_NAME, k.COLUMN_NAME, r.OWNER AS TARGET_SCHEMA, r.TABLE_NAME AS TARGET_TABLE, r.COLUMN_NAME AS TARGET_COLUMN
            FROM ALL_CONSTRAINTS a JOIN ALL_CONS_COLUMNS k ON k.OWNER=a.OWNER AND k.CONSTRAINT_NAME=a.CONSTRAINT_NAME
            JOIN ALL_CONS_COLUMNS r ON r.OWNER=a.R_OWNER AND r.CONSTRAINT_NAME=a.R_CONSTRAINT_NAME AND r.POSITION=k.POSITION
            WHERE a.CONSTRAINT_TYPE='R' AND a.OWNER={s} AND a.TABLE_NAME={t}
        ) f ON f.OWNER=c.OWNER AND f.TABLE_NAME=c.TABLE_NAME AND f.COLUMN_NAME=c.COLUMN_NAME
        WHERE c.OWNER={s} AND c.TABLE_NAME={t} ORDER BY c.COLUMN_ID, f.TARGET_SCHEMA, f.TARGET_TABLE, f.TARGET_COLUMN")
    },
    non_comparable: &[
        "CLOB",
        "NCLOB",
        "BLOB",
        "BFILE",
        "LONG",
        "LONG RAW",
        "XMLTYPE",
        "SDO_GEOMETRY",
        "JSON",
    ],
    row_limit: RowLimit::FetchFirst,
};
