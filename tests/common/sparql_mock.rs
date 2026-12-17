//! A loopback SPARQL 1.1 endpoint for integration and conformance tests.
//!
//! Answers `POST /ds/sparql` with a URL-encoded `query=`: class and
//! predicate listings, a typed row, numbered rows honouring a trailing
//! `LIMIT n`, ASK, CONSTRUCT (as N-Triples), a slow query, a parse error and
//! a `vault` holding a value only the server knows. Records every request.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

pub const SERVER_SECRET: &str = "CANARY_SPARQL_SERVER_SIDE_42";
pub const TOKEN: &str = "sparql-token";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

pub struct FakeSparql {
    pub server: Server,
}

impl FakeSparql {
    pub fn start() -> Self {
        FakeSparql {
            server: Server::start(|request| answer(request, true)),
        }
    }

    /// A public endpoint that asks for no credentials, as Virtuoso's often is.
    pub fn public() -> Self {
        FakeSparql {
            server: Server::start(|request| answer(request, false)),
        }
    }

    /// The query endpoint's URL.
    pub fn endpoint(&self) -> String {
        format!("{}/ds/sparql", self.server.url)
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The query of the last request.
    pub fn last_query(&self) -> String {
        query(self.requests().last().expect("no request"))
    }
}

fn decode(text: &str) -> String {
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

/// The `query=` field of a request's form body.
pub fn query(request: &Request) -> String {
    String::from_utf8_lossy(&request.body)
        .split('&')
        .find_map(|pair| pair.strip_prefix("query="))
        .map(decode)
        .unwrap_or_default()
}

fn uri(value: &str) -> Json {
    json!({"type": "uri", "value": value})
}

fn literal(value: &str, datatype: Option<&str>) -> Json {
    match datatype {
        Some(kind) => json!({"type": "literal", "value": value, "datatype": format!("{XSD}{kind}")}),
        None => json!({"type": "literal", "value": value}),
    }
}

fn select(vars: &[&str], rows: Vec<Json>) -> Response {
    Response::json(200, &json!({"head": {"vars": vars}, "results": {"bindings": rows}}))
}

fn answer(request: &Request, private: bool) -> Response {
    let authorized = request.header("authorization") == Some(&format!("Bearer {TOKEN}"));
    if private && !authorized {
        return Response::text(401, "text/plain", "Unauthorized");
    }
    if request.method != "POST" || !request.path.starts_with("/ds/sparql") {
        return Response::text(404, "text/plain", "Not found");
    }
    if request.header("content-type") != Some("application/x-www-form-urlencoded") {
        return Response::text(415, "text/plain", "expected a form");
    }
    let text = query(request);
    let limit = text
        .rsplit_once("LIMIT")
        .and_then(|(_, n)| n.trim().parse::<usize>().ok())
        .unwrap_or(usize::MAX);
    if text.contains("bad") {
        return Response::text(
            400,
            "text/plain",
            format!("Parse error: unexpected token {SERVER_SECRET}"),
        );
    }
    if text.contains("slow") {
        std::thread::sleep(std::time::Duration::from_secs(5));
        return select(&["n"], Vec::new());
    }
    if text.trim_start().starts_with("ASK") {
        return Response::json(200, &json!({"head": {}, "boolean": true}));
    }
    if text.trim_start().starts_with("CONSTRUCT") {
        assert!(request.header("accept").unwrap_or("").contains("application/n-triples"));
        let lines = [
            "<http://ex.org/ada> <http://ex.org/name> \"Ada\" .",
            "<http://ex.org/ada> <http://ex.org/age> \"36\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
            "_:b0 <http://ex.org/knows> <http://ex.org/ada> .",
        ];
        let rows: Vec<&str> = lines.iter().take(limit).copied().collect();
        return Response::text(200, "application/n-triples", rows.join("\n") + "\n");
    }
    if text.contains("?class") {
        return select(
            &["class"],
            ["people", "numbers", "vault", "we\"ird"]
                .iter()
                .map(|c| json!({"class": uri(c)}))
                .collect(),
        );
    }
    if text.contains("?p WHERE { ?s a <vault>") {
        return select(&["p"], vec![json!({"p": uri("secret")})]);
    }
    if text.contains("?p WHERE") {
        return select(
            &["p"],
            ["id", "name", "score"].iter().map(|p| json!({"p": uri(p)})).collect(),
        );
    }
    if text.contains("?nothing") {
        return select(
            &["id", "name", "score", "photo", "nothing"],
            vec![
                json!({"id": literal("1", Some("integer")), "name": literal("Ada", None),
                "score": literal("9.5", Some("double"))}),
            ],
        );
    }
    // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
    if text.contains("?wide") {
        let wide = "x".repeat(1 << 20);
        return select(&["wide"], vec![json!({"wide": literal(&wide, None)}); 17]);
    }
    if text.contains("?many") {
        let rows = (0..20_000)
            .take(limit)
            .map(|n| json!({"many": literal(&n.to_string(), Some("integer"))}))
            .collect();
        return select(&["many"], rows);
    }
    if text.contains("?secret") {
        return select(&["secret"], vec![json!({"secret": literal(SERVER_SECRET, None)})]);
    }
    if text.contains("?n ") || text.contains("?n}") {
        let rows = (0..12)
            .take(limit)
            .map(|n| json!({"n": literal(&n.to_string(), Some("integer"))}))
            .collect();
        return select(&["n"], rows);
    }
    select(&["s"], vec![json!({"s": uri("http://ex.org/ada")})])
}
