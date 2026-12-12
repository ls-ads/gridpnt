//! Db2 REST Service jobs and native CLP / CLPPlus sessions (DB-017).

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value as Json, json};

use super::enterprise::cli::{Cli, Client};
use super::enterprise::http::{self, Http, Job, Reply};
use super::enterprise::rows::{Rows, affected, number, text};
use super::enterprise::{Catalog, Credentials, EnterpriseBackend, Operation, Sql};
use super::{Result, ResultSet, RowLimit};
use crate::config::{Db2, Enterprise};

pub fn credentials() -> Credentials {
    Credentials::env(&["DB2_PASSWORD"], &["DB2_TOKEN"])
}

pub fn open(label: String, config: Enterprise<Db2>, creds: Credentials, write: bool) -> Result<EnterpriseBackend> {
    let sql: Box<dyn Sql> = match config.transport {
        Db2::Rest {
            url,
            db_host,
            port,
            database,
            ssl,
        } => {
            let login = config.user.zip(creds.password).map(|(user, pw)| {
                json!({"dbParms":{
                "dbHost":db_host,"dbName":database,"dbPort":port,"isSSLConnection":ssl,"username":user,"password":pw
            },"expiryTime":"2h"})
            });
            if creds.token.is_none() && login.is_none() {
                return Err("Db2 REST needs DB2_TOKEN or user and DB2_PASSWORD".into());
            }
            Box::new(Rest {
                http: Http::new(config.trust_server_certificate, &config.tls),
                url,
                login: Arc::new(login),
                token: Arc::new(Mutex::new(creds.token)),
            })
        }
        Db2::Clp { program, database } => Box::new(Cli {
            program,
            client: Client::Db2 { database },
            user: config.user,
            password: creds.password,
        }),
        Db2::ClpPlus { program, target } => Box::new(Cli {
            program,
            client: Client::ClpPlus { target },
            user: config.user,
            password: creds.password,
        }),
    };
    Ok(EnterpriseBackend::new(label, sql, &CATALOG, config.pins, write))
}

#[derive(Clone)]
struct Rest {
    http: Http,
    url: String,
    login: Arc<Option<Json>>,
    token: Arc<Mutex<Option<String>>>,
}

impl Rest {
    fn login(&self, op: &Operation) -> Result<String> {
        let body = self
            .login
            .as_ref()
            .as_ref()
            .ok_or("[Db2 SQL-30082] DB2_TOKEN has expired")?;
        let reply = self.http.request(
            "POST",
            &format!("{}/v1/auth", self.url),
            None,
            Some(body),
            op.remaining()?,
        )?;
        let token = text(&reply.json, &["token", "access_token", "accessToken"]).filter(|s| !s.is_empty());
        if !(200..300).contains(&reply.status) || token.is_none() {
            return Err("[Db2 SQL-30082] Db2 REST authentication failed".into());
        }
        let token = token.unwrap().to_owned();
        *self.token.lock().unwrap() = Some(token.clone());
        Ok(token)
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Json>,
        op: &Operation,
        refreshed: &mut bool,
    ) -> Result<Json> {
        let cached = self.token.lock().unwrap().clone();
        let token = match cached {
            Some(t) => t,
            None => self.login(op)?,
        };
        let url = format!("{}/v1/services/{path}", self.url);
        let send = |t: &str| {
            self.http.request(
                method,
                &url,
                Some(&format!("Bearer {t}")),
                body,
                if path == "execsql" {
                    op.submission_timeout()?
                } else {
                    op.remaining()?
                },
            )
        };
        let mut reply = send(&token)?;
        if reply.status == 401 && !*refreshed && self.login.is_some() {
            *refreshed = true;
            reply = send(&self.login(op)?)?;
        }
        check(reply)
    }

    fn execute(&self, sql: String, cap: usize, read_only: bool, op: Operation, job: Job) -> Result<ResultSet> {
        let mut refreshed = false;
        let body = json!({"sqlStatement":sql,"isQuery":read_only,"sync":false});
        let mut response = self.request("POST", "execsql", Some(&body), &op, &mut refreshed)?;
        let id = ["id", "jobID", "jobId"].iter().find_map(|k| http::id(&response[k]));
        if let Some(id) = &id {
            let stop_url = format!("{}/v1/services/stop/{id}", self.url);
            let client = self.clone();
            job.track(move || {
                let token = client.token.lock().unwrap().clone();
                if let Some(t) = token {
                    let _ = client.http.request(
                        "POST",
                        &stop_url,
                        Some(&format!("Bearer {t}")),
                        None,
                        Duration::from_secs(2),
                    );
                }
            })?;
        }
        let mut rows = Rows::default();
        loop {
            let state = number(&response["jobStatus"]);
            let status = response["status"].as_str().unwrap_or("").to_ascii_uppercase();
            if state == Some(0) || matches!(status.as_str(), "FAILED" | "ERROR") {
                return Err(db_error(&response));
            }
            if state == Some(5) || matches!(status.as_str(), "CANCELLED" | "CANCELED") {
                return Err("cancelled".into());
            }
            let rs = &response["resultSet"];
            if !rs.is_null() {
                rows.page(&rs["columns"], &rs["columnTypes"], &rs["rows"], cap)?;
                if rows.result.truncated {
                    if id.is_some() {
                        job.stop();
                    }
                    return Ok(rows.result);
                }
                if state != Some(3) {
                    return Ok(rows.result);
                }
            }
            let done = state == Some(4) || matches!(status.as_str(), "COMPLETED" | "COMPLETE" | "SUCCEEDED" | "DONE");
            if done && read_only {
                return Err("Db2 job completed without a result set".into());
            }
            if !read_only && (done || response.get("rowsAffected").is_some() || response.get("rowCount").is_some()) {
                return Ok(affected(
                    number(&response["rowsAffected"]).or_else(|| number(&response["rowCount"])),
                ));
            }
            let id = id.as_ref().ok_or("Db2 response is missing the result set or job id")?;
            thread::sleep(http::POLL.min(op.remaining()?));
            response = self.request("GET", &format!("status/{id}"), None, &op, &mut refreshed)?;
        }
    }
}
impl Sql for Rest {
    fn run(&mut self, sql: &str, cap: usize, read_only: bool, op: &Operation) -> Result<ResultSet> {
        let client = self.clone();
        let sql = sql.to_owned();
        http::run(op, move |op, job| client.execute(sql, cap, read_only, op, job))
    }
}
fn sql_code(err: &Json) -> Option<i64> {
    ["sqlCode", "sqlcode", "SQLCODE", "errorCode", "code"]
        .iter()
        .find_map(|k| number(&err[k]).or_else(|| err[k].as_str()?.strip_prefix("SQL")?.parse().ok()))
}
fn db_error(root: &Json) -> String {
    let err = root.get("error").or_else(|| root["errors"].get(0)).unwrap_or(root);
    let code = sql_code(err);
    let msg = text(
        err,
        &["message", "errorMessage", "errorDetails", "jobStatusDescription"],
    )
    .unwrap_or("statement failed");
    match code {
        Some(n) => format!("[Db2 SQL{n}] {msg}"),
        None => format!("[Db2 unknown] {msg}"),
    }
}
fn check(reply: Reply) -> Result<Json> {
    if reply.status == 401 {
        return Err("[Db2 SQL-30082] authentication failed".into());
    }
    if !(200..300).contains(&reply.status)
        || reply.json.get("error").is_some_and(|v| !v.is_null())
        || reply.json["errors"].as_array().is_some_and(|e| !e.is_empty())
        || sql_code(&reply.json).is_some_and(|n| n < 0)
    {
        return Err(db_error(&reply.json));
    }
    Ok(reply.json)
}

static CATALOG: Catalog = Catalog {
    schemas: "SELECT SCHEMANAME FROM SYSCAT.SCHEMATA WHERE SCHEMANAME NOT LIKE 'SYS%' AND SCHEMANAME NOT IN ('SQLJ','NULLID')",
    relations: |s| format!("SELECT TABNAME, TYPE FROM SYSCAT.TABLES WHERE TABSCHEMA={s} AND TYPE IN ('T','V','S','N')"),
    columns: |s, t| {
        format!("SELECT c.COLNAME, c.TYPENAME, c.NULLS,
        CASE WHEN c.KEYSEQ IS NOT NULL THEN 'P' END AS PK, f.REFTABSCHEMA, f.REFTABNAME, f.TARGET_COLUMN
        FROM SYSCAT.COLUMNS c LEFT JOIN (
          SELECT r.TABSCHEMA, r.TABNAME, k.COLNAME, r.REFTABSCHEMA, r.REFTABNAME, p.COLNAME AS TARGET_COLUMN
          FROM SYSCAT.REFERENCES r JOIN SYSCAT.KEYCOLUSE k ON k.TABSCHEMA=r.TABSCHEMA AND k.TABNAME=r.TABNAME AND k.CONSTNAME=r.CONSTNAME
          JOIN SYSCAT.KEYCOLUSE p ON p.TABSCHEMA=r.REFTABSCHEMA AND p.TABNAME=r.REFTABNAME AND p.CONSTNAME=r.REFKEYNAME AND p.COLSEQ=k.COLSEQ
          WHERE r.TABSCHEMA={s} AND r.TABNAME={t}
        ) f ON f.TABSCHEMA=c.TABSCHEMA AND f.TABNAME=c.TABNAME AND f.COLNAME=c.COLNAME
        WHERE c.TABSCHEMA={s} AND c.TABNAME={t} ORDER BY c.COLNO, f.REFTABSCHEMA, f.REFTABNAME, f.TARGET_COLUMN")
    },
    non_comparable: &["CLOB", "DBCLOB", "BLOB", "XML", "LONG VARCHAR", "LONG VARGRAPHIC"],
    row_limit: RowLimit::FetchFirst,
};
