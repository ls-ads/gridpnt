use super::enterprise_mock::{Data, Server};
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

pub fn start() -> Server {
    let data=Data::new("INSERT INTO schemas VALUES('SYSIBM'),('SYSCAT'),('SQLJ'),('NULLID');
        ATTACH ':memory:' AS SYSCAT;
        CREATE TABLE SYSCAT.SCHEMATA AS SELECT n SCHEMANAME FROM schemas;
        CREATE TABLE SYSCAT.TABLES AS SELECT s TABSCHEMA,t TABNAME,k TYPE FROM rel;
        CREATE TABLE SYSCAT.COLUMNS AS SELECT s TABSCHEMA,t TABNAME,n COLNAME,ty TYPENAME,nul NULLS,pos COLNO,pk KEYSEQ FROM col;
        CREATE TABLE SYSCAT.\"REFERENCES\"(TABSCHEMA,TABNAME,CONSTNAME,REFTABSCHEMA,REFTABNAME,REFKEYNAME);
        INSERT INTO SYSCAT.\"REFERENCES\" VALUES('APP','people','F','LAB','org','PK');
        CREATE TABLE SYSCAT.KEYCOLUSE(TABSCHEMA,TABNAME,CONSTNAME,COLNAME,COLSEQ);
        INSERT INTO SYSCAT.KEYCOLUSE VALUES('APP','people','F','org_id',2),('LAB','org','PK','wrong_position',1),('LAB','org','PK','id',2);");
    let jobs = Mutex::new(HashMap::new());
    let auth_count = AtomicUsize::new(0);
    Server::new(move |r| {
        let page = |sql: &str| match data.query(&sql.replace("SYSCAT.REFERENCES", "SYSCAT.\"REFERENCES\"")) {
            Ok(p) if p.names.is_empty() => (200, json!({"jobStatus":4,"rowsAffected":1})),
            Ok(p) => (
                200,
                json!({"jobStatus":4,"resultSet":{"columns":p.names,"columnTypes":p.types,"rows":p.rows}}),
            ),
            Err(e) => (400, json!({"error":{"sqlCode":-104,"message":e.to_string()}})),
        };
        if r.path == "/v1/auth" && r.method == "POST" {
            let n = auth_count.fetch_add(1, Ordering::SeqCst);
            return (200, json!({"token":format!("issued-{n}")}));
        }
        if r.path == "/v1/services/execsql" && r.method == "POST" {
            let sql = r.body["sqlStatement"].as_str().unwrap();
            if sql == "SELECT inline_result" {
                return page("SELECT 1");
            }
            if sql == "SELECT error_canary" {
                return (
                    400,
                    json!({"error":{"sqlCode":-204,"message":"private_fixture [HANA 10]"}}),
                );
            }
            if sql == "SELECT late_id" {
                thread::sleep(Duration::from_millis(210));
            }
            let mut jobs = jobs.lock().unwrap();
            let id = format!("j{}", jobs.len());
            jobs.insert(id.clone(), sql.to_owned());
            return (202, json!({"jobID":id,"jobStatus":1}));
        }
        if let Some(id) = r.path.strip_prefix("/v1/services/status/")
            && r.method == "GET"
        {
            let sql = jobs.lock().unwrap().get(id).cloned().unwrap_or_default();
            if sql == "SELECT refresh_token" {
                if r.auth == "Bearer issued-0" {
                    return (401, Json::Null);
                }
                return page("SELECT 1");
            }
            if sql == "SELECT expired" {
                return (401, Json::Null);
            }
            if sql == "SELECT slow_query" || sql == "SELECT late_id" {
                return (200, json!({"jobStatus":2}));
            }
            return page(&sql);
        }
        if r.path.starts_with("/v1/services/stop/") && r.method == "POST" {
            return (200, json!({}));
        }
        (404, Json::Null)
    })
}
