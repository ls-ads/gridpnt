//! Loopback Solr HTTP API for integration and conformance tests.
//!
//! Serves, under `/solr`: `admin/collections?action=LIST` (or, for a
//! standalone server, a 400 there and `admin/cores?action=STATUS`),
//! `<collection>/schema/fields`, `<collection>/select` with a JSON body
//! (documents in stored order, honouring `limit`; facets when asked; a
//! `SyntaxError` for a query containing `(` without `)`), and
//! `<collection>/sql` with a form body (a metadata tuple, rows keyed by label,
//! an EOF tuple; honouring a trailing `LIMIT n`; an EXCEPTION tuple for an
//! unknown collection, or on a standalone server). Anything else is 404.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in one document and in every error.
pub const SERVER_SECRET: &str = "CANARY_SOLR_SERVER_SIDE_42";
pub const TOKEN: &str = "Bearer solr-token";

pub struct FakeSolr {
    pub server: Server,
}

impl FakeSolr {
    /// A SolrCloud cluster.
    pub fn start() -> Self {
        FakeSolr {
            server: Server::start(|request| answer(request, true)),
        }
    }

    /// A standalone (user-managed) server.
    pub fn standalone() -> Self {
        FakeSolr {
            server: Server::start(|request| answer(request, false)),
        }
    }

    /// A SolrCloud cluster of Solr 9 or later without the `sql` module.
    pub fn without_sql_module() -> Self {
        FakeSolr {
            server: Server::start(|request| {
                let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
                if path.ends_with("/sql") {
                    return error(
                        500,
                        "java.lang.ClassNotFoundException",
                        "Error loading class 'solr.SQLHandler'",
                    );
                }
                answer(request, true)
            }),
        }
    }

    /// The server's Solr root, as `Credentials::base_url` holds it.
    pub fn url(&self) -> String {
        format!("{}/solr", self.server.url)
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The last request whose path starts with `/solr<path>`.
    pub fn last(&self, path: &str) -> Request {
        self.requests()
            .into_iter()
            .rev()
            .find(|r| r.path.starts_with(&format!("/solr{path}")))
            .expect("no such request")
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

/// Query string or form pairs, decoded.
pub fn pairs(text: &str) -> Vec<(String, String)> {
    text.split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

pub fn params(path: &str) -> Vec<(String, String)> {
    pairs(path.split_once('?').map_or("", |(_, q)| q))
}

fn ok(body: Json) -> Response {
    Response::json(200, &body)
}

fn error(status: u16, class: &str, message: &str) -> Response {
    Response::json(
        status,
        &json!({"responseHeader": {"status": status, "QTime": 0}, "error": {
            "metadata": ["error-class", "org.apache.solr.common.SolrException", "root-error-class", class],
            "msg": format!("{message} {SERVER_SECRET}"), "code": status}}),
    )
}

type Document = Vec<(&'static str, Json)>;

/// The documents of a collection, fields in stored order (which a
/// `serde_json` object would sort, so they are written out by hand).
fn documents(collection: &str) -> Vec<Document> {
    match collection {
        "people" => vec![
            vec![
                ("id", json!("1")),
                ("name", json!("Ada")),
                ("score", json!(9.5)),
                ("tags", json!(["a", "b"])),
                ("_version_", json!(11)),
            ],
            vec![
                ("id", json!("2")),
                ("name", json!("Lin")),
                ("score", json!(7.25)),
                ("tags", json!(["b"])),
                ("_version_", json!(12)),
            ],
            vec![
                ("id", json!("3")),
                ("name", json!(SERVER_SECRET)),
                ("city_s", json!("Oslo")),
                ("_version_", json!(13)),
            ],
        ],
        "vault" => vec![vec![("id", json!("v1")), ("secret", json!(SERVER_SECRET))]],
        "numbers" => (0..12).map(|n| vec![("n", json!(n))]).collect(),
        "five" => (0..5).map(|n| vec![("n", json!(n))]).collect(),
        _ => Vec::new(),
    }
}

fn render(doc: &Document) -> String {
    let fields: Vec<String> = doc.iter().map(|(k, v)| format!("{}:{v}", json!(k))).collect();
    format!("{{{}}}", fields.join(","))
}

fn answer(request: &Request, cloud: bool) -> Response {
    if request.header("authorization") != Some(TOKEN) {
        return error(401, "org.apache.solr.common.SolrException", "require authentication");
    }
    let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
    let params = params(&request.path);
    let param = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    if param("wt").as_deref() != Some("json") {
        return error(
            400,
            "org.apache.solr.common.SolrException",
            "gridpnt always asks for wt=json",
        );
    }
    let Some(rest) = path.strip_prefix("/solr/") else {
        return Response::text(404, "text/html", "<html>Not Found</html>");
    };
    match (request.method.as_str(), rest) {
        ("GET", "admin/collections") if param("action").as_deref() == Some("LIST") => {
            if cloud {
                ok(
                    json!({"responseHeader": {"status": 0}, "collections": ["people", "numbers", "five", "slow", "we\"ird"]}),
                )
            } else {
                error(
                    400,
                    "org.apache.solr.common.SolrException",
                    "Solr instance is not running in SolrCloud mode.",
                )
            }
        }
        ("GET", "admin/cores") if param("action").as_deref() == Some("STATUS") && !cloud => ok(json!({
            "responseHeader": {"status": 0}, "initFailures": {},
            "status": {"people": {"name": "people"}, "numbers": {"name": "numbers"}}})),
        ("GET", "vault/schema/fields") => ok(json!({"responseHeader": {"status": 0}, "fields": [
            {"name": "id", "type": "string"}, {"name": "secret", "type": "string"}]})),
        ("GET", rest) if rest.ends_with("/schema/fields") => ok(json!({"responseHeader": {"status": 0}, "fields": [
            {"name": "_version_", "type": "plong", "indexed": false, "stored": false},
            {"name": "id", "type": "string", "required": true},
            {"name": "name", "type": "text_general"},
            {"name": "score", "type": "pdouble"},
            {"name": "tags", "type": "string", "multiValued": true},
        ]})),
        ("POST", rest) if rest.ends_with("/select") => {
            if param("expandMacros").as_deref() != Some("false") || param("timeAllowed").is_none() {
                return error(
                    400,
                    "org.apache.solr.common.SolrException",
                    "expected expandMacros and timeAllowed",
                );
            }
            select(rest.trim_end_matches("/select"), &request.json())
        }
        ("POST", rest) if rest.ends_with("/sql") => {
            if param("expandMacros").as_deref() != Some("false") {
                return error(
                    400,
                    "org.apache.solr.common.SolrException",
                    "expected expandMacros=false",
                );
            }
            let form = pairs(&String::from_utf8_lossy(&request.body));
            let field = |key: &str| form.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
            if field("includeMetadata").as_deref() != Some("true") {
                return error(
                    400,
                    "org.apache.solr.common.SolrException",
                    "expected includeMetadata=true",
                );
            }
            if !cloud {
                return result_set(vec![
                    json!({"EXCEPTION": "/sql handler only works in Solr Cloud mode", "EOF": true}),
                ]);
            }
            sql(&field("stmt").unwrap_or_default())
        }
        _ => Response::text(404, "text/html", "<html>Not Found</html>"),
    }
}

fn select(collection: &str, body: &Json) -> Response {
    if collection == "slow" {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    let query = body["query"].as_str().unwrap_or("");
    if query.contains('(') && !query.contains(')') {
        return error(400, "org.apache.solr.search.SyntaxError", "Cannot parse 'name:(':");
    }
    let header = json!({"status": 0, "QTime": 1, "params": {"json": body.to_string()}});
    if body.get("facet").is_some() {
        return ok(
            json!({"responseHeader": header, "response": {"numFound": 3, "start": 0, "docs": []},
            "facets": {"count": 3, "max_score": 9.5, "by_tag": {"buckets": [
                {"val": "b", "count": 2, "avg_score": 8.375}, {"val": "a", "count": 1, "avg_score": 9.5}]}}}),
        );
    }
    let docs = documents(collection);
    let limit = body["limit"].as_u64().unwrap_or(10) as usize;
    let rendered: Vec<String> = docs.iter().take(limit).map(render).collect();
    let text = format!(
        r#"{{"responseHeader":{header},"response":{{"numFound":{},"start":0,"numFoundExact":true,"docs":[{}]}}}}"#,
        docs.len(),
        rendered.join(",")
    );
    Response::text(200, "application/json", text)
}

fn result_set(docs: Vec<Json>) -> Response {
    ok(json!({"result-set": {"docs": docs}}))
}

/// A few statements, matched by their start; a trailing `LIMIT n` is honoured.
fn sql(statement: &str) -> Response {
    let limit = statement
        .rsplit_once("LIMIT")
        .and_then(|(_, n)| n.trim().parse::<usize>().ok())
        .unwrap_or(usize::MAX);
    let metadata = |fields: &[&str]| {
        let aliases: serde_json::Map<String, Json> = fields.iter().map(|f| (f.to_string(), json!(f))).collect();
        json!({"isMetadata": true, "fields": fields, "aliases": aliases})
    };
    let eof = json!({"EOF": true, "RESPONSE_TIME": 3});
    if statement.starts_with("SELECT id, name, score, photo, nothing FROM people") {
        return result_set(vec![
            metadata(&["id", "name", "score", "photo", "nothing"]),
            json!({"id": 1, "name": "Ada", "score": 9.5, "photo": null, "nothing": null}),
            eof,
        ]);
    }
    // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
    if statement.starts_with("SELECT w FROM wide") {
        let mut docs = vec![metadata(&["w"])];
        docs.extend((0..17.min(limit)).map(|_| json!({"w": "x".repeat(1 << 20)})));
        docs.push(eof);
        return result_set(docs);
    }
    if statement.starts_with("SELECT n FROM numbers") || statement.starts_with("SELECT n FROM five") {
        let total = if statement.contains("five") { 5 } else { 12 };
        let mut docs = vec![metadata(&["n"])];
        docs.extend((0..total.min(limit)).map(|n| json!({"n": n})));
        docs.push(eof);
        return result_set(docs);
    }
    if statement.starts_with("SELECT name AS who FROM people") {
        return result_set(vec![
            json!({"isMetadata": true, "fields": ["name"], "aliases": {"name": "who"}}),
            json!({"who": "Ada"}),
            json!({"who": SERVER_SECRET}),
            eof,
        ]);
    }
    if statement.starts_with("SELECT * FROM slow") {
        std::thread::sleep(std::time::Duration::from_secs(5));
        return result_set(vec![metadata(&["n"]), eof]);
    }
    result_set(vec![json!({
        "EXCEPTION": format!("Failed to execute sqlQuery '{statement}': From line 1, column 15 to line 1, column 18: Object 'nope' not found {SERVER_SECRET}"),
        "EOF": true, "RESPONSE_TIME": 1})])
}
