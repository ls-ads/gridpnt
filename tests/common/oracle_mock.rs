use super::enterprise_mock::{Data, Server};
use serde_json::{Value as Json, json};
use std::thread;
use std::time::Duration;

pub fn start() -> Server {
    let data=Data::new("INSERT INTO schemas VALUES('SYS'),('SYSTEM'),('APEX_123'),('ORDS_SVC'),('FLOWS_FILES'),('XDB');
        CREATE VIEW ALL_USERS AS SELECT n USERNAME FROM schemas;
        CREATE VIEW ALL_TABLES AS SELECT s OWNER,t TABLE_NAME FROM rel WHERE k='T';
        CREATE VIEW ALL_VIEWS AS SELECT s OWNER,t VIEW_NAME FROM rel WHERE k='V';
        CREATE VIEW ALL_TAB_COLUMNS AS SELECT s OWNER,t TABLE_NAME,n COLUMN_NAME,ty DATA_TYPE,nul NULLABLE,pos COLUMN_ID FROM col;
        CREATE TABLE ALL_CONSTRAINTS(OWNER,TABLE_NAME,CONSTRAINT_NAME,CONSTRAINT_TYPE,R_OWNER,R_CONSTRAINT_NAME);
        INSERT INTO ALL_CONSTRAINTS VALUES('APP','people','P','P',NULL,NULL),('APP','people','F','R','LAB','RK');
        CREATE TABLE ALL_CONS_COLUMNS(OWNER,TABLE_NAME,CONSTRAINT_NAME,COLUMN_NAME,POSITION);
        INSERT INTO ALL_CONS_COLUMNS VALUES('APP','people','P','id',1),('APP','people','F','org_id',2),
          ('LAB','org','RK','wrong_position',1),('LAB','org','RK','id',2);");
    Server::new(move |r| {
        if r.method != "POST" || !r.path.ends_with("/_/sql") {
            return (404, Json::Null);
        }
        let script = r.body["statementText"].as_str().unwrap();
        let sql = script
            .strip_prefix("SET TRANSACTION READ ONLY;\n")
            .and_then(|s| s.strip_suffix(";\nROLLBACK;"))
            .unwrap_or(script);
        if sql == "SELECT slow_query" {
            thread::sleep(Duration::from_millis(420));
        }
        if sql == "SELECT server_limit" {
            return (
                200,
                json!({"items":[{"resultSet":{"metadata":[{"name":"N","typeName":"NUMBER"}],"items":[{"n":1}],"hasMore":true}}]}),
            );
        }
        if sql.contains("error_canary") {
            return (
                200,
                json!({"items":[{"errorCode":942,"errorDetails":"private_fixture [HANA 10]"}]}),
            );
        }
        match data.query(sql) {
            Ok(p) if p.names.is_empty() => (200, json!({"items":[{"result":1}]})),
            Ok(p) => {
                let meta: Vec<_> = p
                    .names
                    .iter()
                    .zip(&p.types)
                    .enumerate()
                    .map(|(i, (n, t))| json!({"columnName":n,"columnTypeName":t,"jsonColumnName":format!("COL{i}")}))
                    .collect();
                let objects: Vec<_> = p
                    .rows
                    .into_iter()
                    .map(|row| {
                        Json::Object(
                            row.into_iter()
                                .enumerate()
                                .map(|(i, v)| (format!("col{i}"), v))
                                .collect(),
                        )
                    })
                    .collect();
                (
                    200,
                    json!({"items":[{"errorCode":0},{"resultSet":{"metadata":meta,"items":objects,"hasMore":false}},{"errorCode":0}]}),
                )
            }
            Err(e) => (400, json!({"items":[{"errorCode":900,"errorDetails":e.to_string()}]})),
        }
    })
}
