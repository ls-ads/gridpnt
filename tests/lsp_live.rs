//! Function lists read from real engines, through `exec` and the guard
//! like any other read, and served by the language server. (EDIT-008)
//!
//! DuckDB runs whenever the `duckdb` program is on PATH. The servers run
//! only when an environment variable names one, as the Iceberg test does;
//! each must hold a user-defined function `gridpnt_tax(amount)`:
//!
//! - `GRIDPNT_LSP_LIVE_POSTGRES=host:port:database:user` (password in `PGPASSWORD`)
//! - `GRIDPNT_LSP_LIVE_MSSQL=host:port:database:user` (password in `MSSQL_PASSWORD`)
//! - `GRIDPNT_LSP_LIVE_MYSQL=host:port:database:user` (password in `MYSQL_PWD`)
//! - `GRIDPNT_LSP_LIVE_CLICKHOUSE=http://host:port` (user `default`, password in `CLICKHOUSE_PASSWORD`)

#[path = "common/duckdb.rs"]
mod duckdb;
#[path = "common/lsp_session.rs"]
mod session;

use gridpnt::backend::Backend;
use gridpnt::backend::clickhouse::{ClickHouse, Credentials};
use gridpnt::backend::duckdb::DuckDb;
use gridpnt::backend::mssql::Mssql;
use gridpnt::backend::mysql::Mysql;
use gridpnt::backend::postgres::Postgres;
use gridpnt::cache::CatalogCache;
use gridpnt::config::{
    Mssql as MssqlConfig, MssqlAuth, Mysql as MysqlConfig, MysqlAuth, Postgres as PgConfig, PostgresAuth, SslMode,
};
use gridpnt::lsp::functions::{FunctionKind, FunctionList, Origin, read_live};
use gridpnt::lsp::{LspServer, dialect};
use serde_json::json;
use session::{Session, after};

/// `host:port:database:user` from `variable`, if it is set.
fn server(variable: &str) -> Option<(String, u16, String, String)> {
    let value = std::env::var(variable).ok()?;
    let parts: Vec<&str> = value.split(':').collect();
    let [host, port, database, user] = parts.as_slice() else {
        panic!("{variable} must be host:port:database:user");
    };
    Some((
        host.to_string(),
        port.parse().expect("a port"),
        database.to_string(),
        user.to_string(),
    ))
}

/// What every live list must have: the connection's own origin and
/// version, the test's user-defined function, and built-in ones.
fn check(engine: &str, list: &FunctionList, built_in: &str) {
    assert_eq!(list.origin, Origin::Connection, "{engine}");
    let version = list
        .server_version
        .as_deref()
        .unwrap_or_else(|| panic!("{engine} gave no version"));
    let tax = list.find("gridpnt_tax");
    assert_eq!(tax.len(), 1, "{engine}: gridpnt_tax");
    assert!(tax[0].user_defined, "{engine}");
    assert!(!list.find(built_in).is_empty(), "{engine}: {built_in}");
    eprintln!(
        "{engine} {version}: {} functions; gridpnt_tax{:?}",
        list.functions.len(),
        tax[0]
            .signatures
            .iter()
            .map(|s| (&s.parameters, &s.returns))
            .collect::<Vec<_>>()
    );
}

/// The language server completes and explains the user-defined function
/// from the connection's own list, and keeps the list beside the catalog.
fn served(name: &str, dialect_id: &str, backend: Box<dyn Backend>) {
    let dir = duckdb::Dir::new(&format!("lsp-live-{name}"));
    std::fs::create_dir_all(&dir.0).unwrap();
    let cache = CatalogCache::at(dir.0.join(format!("catalog-{name}.json")));
    let dialect = dialect::by_name(dialect_id).unwrap();
    let mut s = Session::start(LspServer::launched(name, dialect, false, Some(backend), cache, false));
    s.initialize(json!({}));
    let uri = "file:///live.sql";
    let text = "SELECT gridpnt_t";
    s.open(uri, "sql", text);
    // A network connection is not waited for: ask until the list is in.
    let mut labels = Vec::new();
    for _ in 0..300 {
        let completed = s.result(
            "textDocument/completion",
            json!({ "textDocument": { "uri": uri }, "position": after(text, "gridpnt_t", false) }),
        );
        labels = completed["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["label"].as_str().unwrap().to_string())
            .collect();
        if labels.iter().any(|l| l == "gridpnt_tax") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(labels.iter().any(|l| l == "gridpnt_tax"), "{name}: {labels:?}");
    s.finish();
    assert!(
        dir.0.join(format!("functions-{name}.json")).exists(),
        "{name}: list stored"
    );
}

#[test]
fn duckdb_lists_its_functions_and_macros() {
    let Some(dir) = duckdb::workspace("lsp-live-duckdb") else {
        return;
    };
    let path = dir.0.join("functions.duckdb");
    duckdb::setup(
        &path,
        "CREATE TABLE t (a INTEGER); CREATE MACRO gridpnt_tax(amount) AS amount * 0.2;",
    );
    let mut backend = DuckDb::open(&path).unwrap();
    let list = read_live(&mut backend, dialect::by_name("duckdb").unwrap(), None).unwrap();
    check("duckdb", &list, "list_value");
    let tax = list.find("gridpnt_tax")[0];
    assert_eq!(tax.kind, FunctionKind::Macro);
    assert_eq!(tax.signatures[0].parameters, ["amount"]);
    assert!(list.find("round").iter().any(|f| f.signatures.len() >= 2));
    let backend = DuckDb::open(&path).unwrap();
    served("duckdb-live", "duckdb", Box::new(backend));
}

#[test]
fn postgres_lists_pg_proc_with_overloads_and_comments() {
    let Some((host, port, database, user)) = server("GRIDPNT_LSP_LIVE_POSTGRES") else {
        return;
    };
    let connect = || {
        let cfg = PgConfig {
            host: host.clone(),
            port,
            database: database.clone(),
            user: Some(user.clone()),
            sslmode: Some(SslMode::Disable),
            sslcert: None,
            sslkey: None,
            trust_server_certificate: false,
            tls: Default::default(),
            auth: PostgresAuth::Standard,
            spn: None,
            pins: Vec::new(),
        };
        Postgres::connect("pg-live".into(), &cfg).unwrap()
    };
    let mut backend = connect();
    let list = read_live(&mut backend, dialect::by_name("postgres").unwrap(), None).unwrap();
    check("postgres", &list, "date_trunc");
    let tax = list.find("gridpnt_tax")[0];
    assert_eq!(tax.schema.as_deref(), Some("public"));
    assert_eq!(tax.description, "VAT at 20%");
    assert!(list.find("round").iter().any(|f| f.signatures.len() >= 2));
    assert_eq!(list.find("count")[0].kind, FunctionKind::Aggregate);
    // Functions only the server's internals can call are left out.
    assert!(list.find("int4in").is_empty());
    served("pg-live", "postgres", Box::new(connect()));
}

#[test]
fn sql_server_lists_user_defined_functions_beside_the_built_in_ones() {
    let Some((host, port, database, user)) = server("GRIDPNT_LSP_LIVE_MSSQL") else {
        return;
    };
    let password = std::env::var("MSSQL_PASSWORD").expect("MSSQL_PASSWORD");
    let connect = || {
        let cfg = MssqlConfig {
            host: host.clone(),
            port,
            database: database.clone(),
            user: Some(user.clone()),
            auth: MssqlAuth::Sql,
            spn: None,
            sslmode: Some(SslMode::Disable),
            trust_server_certificate: true,
            tls: Default::default(),
            pins: Vec::new(),
            entra_resource: None,
        };
        Mssql::connect_with_password("ms-live".into(), &cfg, password.clone()).unwrap()
    };
    let mut backend = connect();
    let list = read_live(&mut backend, dialect::by_name("tsql").unwrap(), None).unwrap();
    check("sql server", &list, "getdate");
    let tax = list.find("gridpnt_tax")[0];
    assert_eq!(tax.schema.as_deref(), Some("dbo"));
    assert_eq!(tax.signatures[0].parameters, ["@amount decimal"]);
    assert_eq!(tax.signatures[0].returns, "decimal");
    assert_eq!(tax.description, "VAT at 20%");
    served("ms-live", "tsql", Box::new(connect()));
}

#[test]
fn mysql_lists_user_defined_functions_beside_the_built_in_ones() {
    let Some((host, port, database, user)) = server("GRIDPNT_LSP_LIVE_MYSQL") else {
        return;
    };
    let password = std::env::var("MYSQL_PWD").ok();
    let connect = || {
        let cfg = MysqlConfig {
            host: host.clone(),
            port,
            database: Some(database.clone()),
            user: Some(user.clone()),
            auth: MysqlAuth::Standard,
            sslmode: Some(SslMode::Disable),
            sslcert: None,
            sslkey: None,
            trust_server_certificate: false,
            tls: Default::default(),
            pins: Vec::new(),
        };
        Mysql::connect_with_options("my-live".into(), &cfg, user.clone(), password.clone(), false).unwrap()
    };
    let mut backend = connect();
    let list = read_live(&mut backend, dialect::by_name("mysql").unwrap(), None).unwrap();
    check("mysql", &list, "date_format");
    let tax = list.find("gridpnt_tax")[0];
    assert_eq!(tax.schema.as_deref(), Some(database.as_str()));
    assert_eq!(tax.signatures[0].parameters, ["amount decimal(10,2)"]);
    assert_eq!(tax.description, "VAT at 20%");
    served("my-live", "mysql", Box::new(connect()));
}

#[test]
fn clickhouse_lists_system_functions_and_sql_user_defined_ones() {
    let Ok(url) = std::env::var("GRIDPNT_LSP_LIVE_CLICKHOUSE") else {
        return;
    };
    let connect = || {
        let credentials = Credentials {
            tls: Default::default(),
            base_url: url.clone(),
            user: "default".into(),
            password: std::env::var("CLICKHOUSE_PASSWORD").ok(),
            database: None,
            trust_server_certificate: false,
        };
        ClickHouse::new("ch-live".into(), credentials, &[])
    };
    let mut backend = connect();
    let list = read_live(&mut backend, dialect::by_name("clickhouse").unwrap(), None).unwrap();
    check("clickhouse", &list, "toStartOfDay");
    assert_eq!(list.find("gridpnt_tax")[0].signatures[0].parameters, ["amount"]);
    assert_eq!(list.find("uniq")[0].kind, FunctionKind::Aggregate);
    served("ch-live", "clickhouse", Box::new(connect()));
}
