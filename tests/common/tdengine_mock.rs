//! Loopback TDengine REST interface (taosAdapter) for integration and
//! conformance tests. (DB-052)
//!
//! Serves `POST /rest/sql` and `POST /rest/sql/<database>` with HTTP Basic
//! for `reader` and `PASSWORD`, answering a fixed set of statements matched
//! by their start and honouring a trailing `LIMIT n`, in taosAdapter's
//! `{"code": 0, "column_meta": [[name, type, length]], "data", "rows"}`
//! shape. The database's own errors come with HTTP 200 and a code (9728 for
//! a syntax error, 9731 for a missing table), with a value only the server
//! knows; a wrong login is a 401. `SELECT * FROM slow` takes five seconds.
//! Anything else is 404.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server};
use gridpnt::backend::cloud_auth::base64_encode;
use gridpnt::backend::tdengine::{Credentials, Tdengine};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error message.
pub const SERVER_SECRET: &str = "CANARY_TDENGINE_SERVER_SIDE_42";
/// A value stored in `vault`.
pub const CELL_SECRET: &str = "CANARY_TDENGINE_CELL_77";
pub const USER: &str = "reader";
pub const PASSWORD: &str = "tdengine-test-password";

pub struct FakeTdengine {
    pub server: Server,
}

impl FakeTdengine {
    pub fn start() -> Self {
        FakeTdengine {
            server: Server::start(answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    pub fn credentials(&self) -> Credentials {
        Credentials {
            tls: Default::default(),
            base_url: self.url(),
            authorization: Some(format!(
                "Basic {}",
                base64_encode(format!("{USER}:{PASSWORD}").as_bytes())
            )),
            trust_server_certificate: false,
        }
    }

    pub fn backend(&self, database: Option<&str>) -> Tdengine {
        Tdengine::new("iot".into(), self.credentials(), database.map(str::to_string), &[])
    }

    /// The last statement sent, as text.
    pub fn last_statement(&self) -> String {
        self.requests()
            .last()
            .map(|r| String::from_utf8_lossy(&r.body).into_owned())
            .unwrap_or_default()
    }
}

fn table(columns: &[(&str, &str, i64)], rows: Vec<Json>, limit: usize) -> Response {
    let meta: Vec<Json> = columns.iter().map(|(n, t, l)| json!([n, t, l])).collect();
    let rows: Vec<Json> = rows.into_iter().take(limit).collect();
    let count = rows.len();
    // Written by hand: taosAdapter sends `code` and `column_meta` before `data`.
    let body = format!(
        "{{\"code\":0,\"column_meta\":{},\"data\":{},\"rows\":{count}}}",
        Json::Array(meta),
        Json::Array(rows)
    );
    Response::text(200, "application/json", body)
}

fn failed(code: i64, message: &str) -> Response {
    Response::json(
        200,
        &json!({"code": code, "desc": format!("{message} {SERVER_SECRET}")}),
    )
}

fn answer(request: &Request) -> Response {
    let expected = format!("Basic {}", base64_encode(format!("{USER}:{PASSWORD}").as_bytes()));
    if request.header("authorization") != Some(expected.as_str()) {
        return Response::json(
            401,
            &json!({"code": 65535, "desc": format!("Authentication failure {SERVER_SECRET}")}),
        );
    }
    let database = match request.path.as_str() {
        "/rest/sql" => None,
        path => match path.strip_prefix("/rest/sql/") {
            Some(name) if !name.is_empty() && !name.contains(['/', '?']) => Some(name.to_string()),
            _ => return Response::text(404, "text/plain", "404 page not found"),
        },
    };
    if request.method != "POST" {
        return Response::text(405, "text/plain", "405 method not allowed");
    }
    let statement = String::from_utf8_lossy(&request.body).into_owned();
    let limit = statement
        .rsplit_once("LIMIT")
        .and_then(|(_, n)| n.trim().parse::<usize>().ok())
        .unwrap_or(usize::MAX);
    let names = |list: &[&str]| list.iter().map(|n| json!([n])).collect::<Vec<Json>>();
    if statement.starts_with("SELECT name FROM information_schema.ins_databases") {
        return table(
            &[("name", "VARCHAR", 64)],
            names(&["information_schema", "performance_schema", "power", "vaultdb"]),
            limit,
        );
    }
    if statement.starts_with("SELECT stable_name FROM information_schema.ins_stables WHERE db_name = 'power'") {
        return table(&[("stable_name", "VARCHAR", 192)], names(&["meters"]), limit);
    }
    if statement.starts_with(
        "SELECT table_name FROM information_schema.ins_tables WHERE db_name = 'power' AND type = 'NORMAL_TABLE'",
    ) {
        return table(
            &[("table_name", "VARCHAR", 192)],
            names(&["people", "numbers", "five", "slow", "we\"ird"]),
            limit,
        );
    }
    if statement.starts_with("SELECT stable_name") || statement.starts_with("SELECT table_name") {
        return table(&[("name", "VARCHAR", 192)], Vec::new(), limit);
    }
    let describe = [
        ("field", "VARCHAR", 64),
        ("type", "VARCHAR", 32),
        ("length", "INT", 4),
        ("note", "VARCHAR", 8),
    ];
    if statement == "DESCRIBE `power`.`meters`" {
        return table(
            &describe,
            vec![
                json!(["ts", "TIMESTAMP", 8, ""]),
                json!(["current", "FLOAT", 4, ""]),
                json!(["location", "VARCHAR", 24, "TAG"]),
                json!(["groupid", "INT", 4, "TAG"]),
            ],
            limit,
        );
    }
    if statement == "DESCRIBE `vaultdb`.`vault`" {
        return table(
            &describe,
            vec![json!(["ts", "TIMESTAMP", 8, ""]), json!(["secret", "VARCHAR", 64, ""])],
            limit,
        );
    }
    if statement == "DESCRIBE `power`.`people`" {
        return table(
            &describe,
            vec![
                json!(["id", "INT", 4, ""]),
                json!(["name", "VARCHAR", 20, ""]),
                json!(["score", "DOUBLE", 8, ""]),
                json!(["photo", "VARBINARY", 16, ""]),
            ],
            limit,
        );
    }
    if statement.starts_with("SELECT id, name, score, photo, nothing FROM people") {
        return table(
            &[
                ("id", "INT", 4),
                ("name", "VARCHAR", 20),
                ("score", "DOUBLE", 8),
                ("photo", "VARBINARY", 16),
                ("nothing", "VARCHAR", 10),
            ],
            vec![json!([1, "Ada", 9.5, "dead", null])],
            limit,
        );
    }
    // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
    if statement.starts_with("SELECT w FROM wide") {
        return table(
            &[("w", "VARCHAR", 1 << 20)],
            vec![json!(["x".repeat(1 << 20)]); 17],
            limit,
        );
    }
    if statement.starts_with("SELECT n FROM numbers") || statement.starts_with("SELECT n FROM five") {
        let total = if statement.contains("five") { 5 } else { 12 };
        return table(&[("n", "BIGINT", 8)], (0..total).map(|n| json!([n])).collect(), limit);
    }
    if statement.starts_with("SELECT ts, current FROM meters") {
        // Names without a database resolve in the one the path names.
        if database.as_deref() != Some("power") {
            return failed(9750, "Database not specified");
        }
        return table(
            &[("ts", "TIMESTAMP", 8), ("current", "FLOAT", 4)],
            vec![json!(["2026-12-01T00:00:00.000Z", 10.5])],
            limit,
        );
    }
    if statement.starts_with("SELECT * FROM vault") {
        return table(
            &[("ts", "TIMESTAMP", 8), ("secret", "VARCHAR", 64)],
            vec![json!(["2026-12-01T00:00:00.000Z", CELL_SECRET])],
            limit,
        );
    }
    if statement.starts_with("SHOW DATABASES") {
        return table(&[("name", "VARCHAR", 64)], names(&["power", "vaultdb"]), limit);
    }
    if statement.starts_with("SELECT * FROM slow") {
        std::thread::sleep(std::time::Duration::from_secs(5));
        return table(&[("n", "INT", 4)], Vec::new(), limit);
    }
    if statement.starts_with("SELECT 1") {
        return table(&[("1", "BIGINT", 8)], vec![json!([1])], limit);
    }
    if statement.starts_with("SELECT * FROM nosuch") {
        return failed(9731, "Table does not exist: nosuch");
    }
    failed(9728, &format!("syntax error near \"{statement}\""))
}
