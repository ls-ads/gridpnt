//! Loopback rqlite HTTP API for integration and conformance tests. (DB-052)
//!
//! Serves `GET /db/query?q=...&level=...` with HTTP Basic for `reader` and
//! `PASSWORD` (a 401 with no body otherwise, as rqlite answers), answering
//! a fixed set of statements matched by their start and honouring a
//! trailing `LIMIT n`, in rqlite's `{"results": [{"columns", "types",
//! "values"}]}` shape (BLOBs as base64). A failed statement is HTTP 200
//! with `{"error": ...}` in its result, holding a value only the server
//! knows; a write is refused as rqlite's query endpoint refuses one.
//! `SELECT * FROM slow` takes five seconds. Anything else, `/db/execute`
//! and `/db/request` included, is 404.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server};
use gridpnt::backend::cloud_auth::base64_encode;
use gridpnt::backend::rqlite::{Credentials, Rqlite};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error message.
pub const SERVER_SECRET: &str = "CANARY_RQLITE_SERVER_SIDE_42";
/// A value stored in `vault`.
pub const CELL_SECRET: &str = "CANARY_RQLITE_CELL_77";
pub const USER: &str = "reader";
pub const PASSWORD: &str = "rqlite-test-password";

pub struct FakeRqlite {
    pub server: Server,
}

impl FakeRqlite {
    pub fn start() -> Self {
        FakeRqlite {
            server: Server::start(answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    pub fn credentials(&self, level: &str) -> Credentials {
        Credentials {
            tls: Default::default(),
            base_url: self.url(),
            authorization: Some(format!(
                "Basic {}",
                base64_encode(format!("{USER}:{PASSWORD}").as_bytes())
            )),
            level: level.into(),
            trust_server_certificate: false,
        }
    }

    pub fn backend(&self) -> Rqlite {
        Rqlite::new("cluster".into(), self.credentials("none"), &[])
    }

    /// The query string of the last request, decoded.
    pub fn last_params(&self) -> Vec<(String, String)> {
        self.requests().last().map(|r| params(&r.path)).unwrap_or_default()
    }
}

pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap_or(b'?'));
            i += 3;
        } else {
            out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn params(path: &str) -> Vec<(String, String)> {
    path.split_once('?')
        .map_or("", |(_, q)| q)
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

fn result(columns: &[&str], types: &[&str], rows: Vec<Json>, limit: usize) -> Response {
    let rows: Vec<Json> = rows.into_iter().take(limit).collect();
    // Written by hand: rqlite sends `columns` and `types` before `values`,
    // and leaves `values` out when there are none.
    let values = if rows.is_empty() {
        String::new()
    } else {
        format!(",\"values\":{}", Json::Array(rows))
    };
    Response::text(
        200,
        "application/json",
        format!(
            "{{\"results\":[{{\"columns\":{},\"types\":{}{values}}}]}}",
            json!(columns),
            json!(types)
        ),
    )
}

fn failed(message: &str) -> Response {
    Response::json(200, &json!({"results": [{"error": message}]}))
}

fn answer(request: &Request) -> Response {
    let expected = format!("Basic {}", base64_encode(format!("{USER}:{PASSWORD}").as_bytes()));
    if request.header("authorization") != Some(expected.as_str()) {
        return Response::text(401, "text/plain", "");
    }
    let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
    if request.method != "GET" || path != "/db/query" {
        return Response::text(404, "text/plain", "404 page not found");
    }
    let params = params(&request.path);
    let param = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    if param("associative").is_some() || param("timings").is_some() || param("level").is_none() {
        return failed("expected a level and neither associative nor timings");
    }
    let sql = param("q").unwrap_or_default();
    let limit = sql
        .rsplit_once("LIMIT")
        .and_then(|(_, n)| n.trim().parse::<usize>().ok())
        .unwrap_or(usize::MAX);
    if sql.starts_with("SELECT name, type FROM sqlite_schema") {
        let tables = ["five", "numbers", "people", "slow", "teams", "vault", "we\"ird"];
        let mut rows: Vec<Json> = tables.iter().map(|t| json!([t, "table"])).collect();
        rows.insert(0, json!(["adults", "view"]));
        return result(&["name", "type"], &["text", "text"], rows, limit);
    }
    if sql.starts_with("SELECT name, type, \"notnull\", pk FROM pragma_table_info('people')") {
        return result(
            &["name", "type", "notnull", "pk"],
            &["", "", "", ""],
            vec![
                json!(["id", "INTEGER", 0, 1]),
                json!(["name", "TEXT", 1, 0]),
                json!(["score", "REAL", 0, 0]),
                json!(["photo", "BLOB", 0, 0]),
                json!(["team_id", "INTEGER", 0, 0]),
            ],
            limit,
        );
    }
    if sql.starts_with("SELECT name, type, \"notnull\", pk FROM pragma_table_info('vault')") {
        return result(
            &["name", "type", "notnull", "pk"],
            &["", "", "", ""],
            vec![json!(["id", "INTEGER", 0, 1]), json!(["secret", "TEXT", 0, 0])],
            limit,
        );
    }
    if sql.starts_with("SELECT \"from\", \"table\", \"to\" FROM pragma_foreign_key_list('people')") {
        return result(
            &["from", "table", "to"],
            &["", "", ""],
            vec![json!(["team_id", "teams", "id"])],
            limit,
        );
    }
    if sql.starts_with("SELECT name, type, \"notnull\", pk FROM pragma_table_info(")
        || sql.starts_with("SELECT \"from\", \"table\", \"to\" FROM pragma_foreign_key_list(")
    {
        return result(&["name"], &[""], Vec::new(), limit);
    }
    if sql.starts_with("SELECT id, name, score, photo, NULL FROM people") {
        return result(
            &["id", "name", "score", "photo", "NULL"],
            &["integer", "text", "real", "blob", ""],
            vec![json!([1, "Ada", 9.5, "3q0=", null])],
            limit,
        );
    }
    // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
    if sql.starts_with("SELECT w FROM wide") {
        return result(&["w"], &["text"], vec![json!(["x".repeat(1 << 20)]); 17], limit);
    }
    if sql.starts_with("SELECT n FROM numbers") || sql.starts_with("SELECT n FROM five") {
        let total = if sql.contains("five") { 5 } else { 12 };
        return result(&["n"], &["integer"], (0..total).map(|n| json!([n])).collect(), limit);
    }
    if sql.starts_with("SELECT * FROM vault") {
        return result(
            &["id", "secret"],
            &["integer", "text"],
            vec![json!([1, CELL_SECRET])],
            limit,
        );
    }
    if sql.starts_with("SELECT * FROM slow") {
        std::thread::sleep(std::time::Duration::from_secs(5));
        return result(&["n"], &["integer"], Vec::new(), limit);
    }
    if sql.starts_with("SELECT 1") {
        return result(&["1"], &[""], vec![json!([1])], limit);
    }
    if sql.starts_with("SELECT * FROM nosuch") {
        return failed(&format!("no such table: nosuch {SERVER_SECRET}"));
    }
    let upper = sql.to_ascii_uppercase();
    if ["INSERT", "UPDATE", "DELETE", "CREATE", "DROP"]
        .iter()
        .any(|w| upper.starts_with(w))
    {
        return failed(&format!(
            "attempt to change database via query operation {SERVER_SECRET}"
        ));
    }
    failed(&format!("near \"{sql}\": syntax error {SERVER_SECRET}"))
}
