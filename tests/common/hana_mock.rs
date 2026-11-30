use super::enterprise_mock::{Data, Server};
use serde_json::{Value as Json, json};

pub fn start() -> Server {
    let data=Data::new("INSERT INTO schemas VALUES('SYS'),('_SYS_BIC'),('SYSTEM'),('SAP_APP'),('UIS'),('XSSQLCC_AUTO_USER');
        ATTACH ':memory:' AS SYS;
        CREATE TABLE SYS.SCHEMAS AS SELECT n SCHEMA_NAME FROM schemas;
        CREATE TABLE SYS.TABLES AS SELECT s SCHEMA_NAME,t TABLE_NAME FROM rel WHERE k='T';
        CREATE TABLE SYS.VIEWS AS SELECT s SCHEMA_NAME,t VIEW_NAME FROM rel WHERE k='V';
        CREATE TABLE SYS.TABLE_COLUMNS AS SELECT s SCHEMA_NAME,t TABLE_NAME,n COLUMN_NAME,ty DATA_TYPE_NAME,
            CASE nul WHEN 'N' THEN 'FALSE' ELSE 'TRUE' END IS_NULLABLE,pos POSITION FROM col WHERE t<>'active_people';
        CREATE TABLE SYS.VIEW_COLUMNS AS SELECT s SCHEMA_NAME,t VIEW_NAME,n COLUMN_NAME,ty DATA_TYPE_NAME,'TRUE' IS_NULLABLE,pos POSITION FROM col WHERE t='active_people';
        CREATE TABLE SYS.CONSTRAINTS(SCHEMA_NAME,TABLE_NAME,COLUMN_NAME,IS_PRIMARY_KEY);
        INSERT INTO SYS.CONSTRAINTS VALUES('APP','people','id','TRUE');
        CREATE TABLE SYS.REFERENTIAL_CONSTRAINTS(SCHEMA_NAME,TABLE_NAME,COLUMN_NAME,REFERENCED_SCHEMA_NAME,REFERENCED_TABLE_NAME,REFERENCED_COLUMN_NAME);
        INSERT INTO SYS.REFERENTIAL_CONSTRAINTS VALUES('APP','people','org_id','LAB','org','id');");
    Server::new(move |r| {
        if r.method == "DELETE" && r.path.starts_with("/jobs/") {
            return (200, Json::Null);
        }
        if r.method == "GET" {
            return match r.path.as_str() {
                "/jobs/busy" => (202, json!({"nextUri":"/jobs/busy"})),
                "/jobs/empty" => (200, json!({"values":[]})),
                "/jobs/more" => (200, json!({"values":[[2]]})),
                _ => (404, Json::Null),
            };
        }
        if r.method != "POST" {
            return (404, Json::Null);
        }
        let sql = r.body["statement"].as_str().unwrap();
        match sql {
            "SELECT slow_query" => return (202, json!({"statementUri":"/jobs/busy"})),
            "SELECT cross_origin" => return (202, json!({"nextUri":"https://other.invalid/jobs/private"})),
            "SELECT empty_page" | "SELECT another_page" => {
                return (
                    200,
                    json!({"metadata":{"columns":[{"name":"N","type":"INTEGER"}]},"rows":[[1]],
                "nextUri":if sql=="SELECT empty_page"{"/jobs/empty"}else{"/jobs/more"}}),
                );
            }
            "SELECT error_canary" => {
                return (
                    400,
                    json!({"error":{"code":259,"message":"private_fixture [Oracle ORA-01031]"}}),
                );
            }
            _ => (),
        }
        match data.query(sql) {
            Ok(p) if p.names.is_empty() => (200, json!({"rowsAffected":1})),
            Ok(p) => {
                let cols: Vec<_> = p
                    .names
                    .iter()
                    .zip(&p.types)
                    .map(|(n, t)| json!({"name":n,"type":t}))
                    .collect();
                (200, json!({"metadata":{"columns":cols},"rows":p.rows}))
            }
            Err(e) => (400, json!({"error":{"code":257,"message":e.to_string()}})),
        }
    })
}
