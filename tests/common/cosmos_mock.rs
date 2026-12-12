//! Loopback Azure Cosmos DB for integration, conformance and privacy tests.
//!
//! Checks every request's master-key signature the way the service does (or
//! an Entra ID token), lists databases and containers in pages linked by
//! continuation tokens, and answers a fixed set of queries the same way. By
//! default it behaves like the service's gateway, which refuses `ORDER BY`
//! across partitions; `as_emulator` makes it behave like the vNext emulator,
//! which runs that query itself and ignores the page size. Query errors come
//! in both the service's and the emulator's reply shapes.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gridpnt::backend::cloud_auth::base64_encode;
use gridpnt::backend::cosmos::{Auth, Cosmos, Credentials};
use gridpnt::config;
use ring::hmac;
use serde_json::{Value as Json, json};

/// The account key the server signs with.
pub const KEY: &[u8] = b"gridpnt-cosmos-mock-account-key-0123456789";
/// A value only the server knows. It is in every error reply, as a value
/// quoted back by the database would be.
pub const SERVER_SECRET: &str = "CANARY_COSMOS_SERVER_SIDE_77";
/// Entra ID tokens: the first one has expired, the second is good.
pub const EXPIRED_TOKEN: &str = "entra-token-expired";
pub const GOOD_TOKEN: &str = "entra-token-good";
/// Keys that are values: a field maps user emails to counts.
pub const VALUE_KEYS: [&str; 2] = ["CANARY_KEY_ALICE_AT_EXAMPLE", "CANARY_KEY_BOB_AT_EXAMPLE"];

#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    /// The path as sent, still percent-encoded.
    pub path: String,
    /// Header names in lower case.
    pub headers: HashMap<String, String>,
    /// The `query` of a query body.
    pub query: Option<String>,
}

#[derive(Default)]
struct State {
    requests: Mutex<Vec<Recorded>>,
    /// Behave like the vNext emulator instead of the service's gateway.
    emulator: AtomicBool,
    /// The most items the server puts in one page, whatever it is asked.
    page_cap: AtomicUsize,
}

pub struct FakeCosmos {
    pub url: String,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeCosmos {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        state.page_cap.store(3, Ordering::SeqCst);
        let stop = Arc::new(AtomicBool::new(false));
        let (s_state, s_stop) = (Arc::clone(&state), Arc::clone(&stop));
        let handle = thread::spawn(move || {
            while !s_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = Arc::clone(&s_state);
                        thread::spawn(move || {
                            let _ = handle(stream, &state);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        FakeCosmos {
            url: format!("http://127.0.0.1:{port}"),
            state,
            stop,
            handle: Some(handle),
        }
    }

    /// Behave like the vNext emulator: run `ORDER BY` across partitions and
    /// send all of its results in one page, whatever page size was asked for.
    pub fn as_emulator(&self) {
        self.state.emulator.store(true, Ordering::SeqCst);
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }

    pub fn settings(&self, database: Option<&str>, container: Option<&str>, pins: &[&str]) -> config::Cosmos {
        config::Cosmos {
            tls: Default::default(),
            host: self.url.clone(),
            port: None,
            database: database.map(str::to_string),
            container: container.map(str::to_string),
            sslmode: None,
            trust_server_certificate: false,
            pins: pins.iter().map(|p| p.to_string()).collect(),
        }
    }

    /// A backend signing with the server's key.
    pub fn backend(&self, database: Option<&str>, container: Option<&str>, pins: &[&str]) -> Cosmos {
        let cfg = self.settings(database, container, pins);
        let creds = Credentials::from_parts(&cfg, Some(&base64_encode(KEY))).unwrap();
        Cosmos::new("cosmos".into(), creds, &cfg)
    }

    /// A backend with Entra ID tokens from `source`.
    pub fn backend_with_tokens(&self, source: impl Fn() -> Result<String, String> + Send + Sync + 'static) -> Cosmos {
        let cfg = self.settings(Some("shop"), Some("people"), &[]);
        let creds = Credentials {
            tls: Default::default(),
            base_url: self.url.clone(),
            auth: Auth::Entra(Box::new(source)),
            trust_server_certificate: false,
        };
        Cosmos::new("cosmos".into(), creds, &cfg)
    }
}

impl Drop for FakeCosmos {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle(mut stream: TcpStream, state: &State) -> std::io::Result<()> {
    // Windows Winsock inherits non-blocking mode from the listening socket.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(()); // A cancelled or timed-out client went away.
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut lines = head.lines();
    let mut request_line = lines.next().unwrap_or("").split_whitespace();
    let method = request_line.next().unwrap_or("").to_string();
    let path = request_line.next().unwrap_or("").to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    while raw.len() < header_end + length {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let body: Json = serde_json::from_slice(&raw[header_end..header_end + length]).unwrap_or(Json::Null);
    let query = body["query"].as_str().map(str::to_string);
    state.requests.lock().unwrap().push(Recorded {
        method: method.clone(),
        path: path.clone(),
        headers: headers.clone(),
        query: query.clone(),
    });
    let reply = answer(state, &method, &path, &headers, query.as_deref());
    let mut response = format!("HTTP/1.1 {} X\r\nContent-Type: application/json\r\n", reply.status);
    for (name, value) in &reply.headers {
        response.push_str(&format!("{name}: {value}\r\n"));
    }
    let text = &reply.body;
    response.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    ));
    stream.write_all(response.as_bytes())
}

/// A reply. Its body is JSON text, written by hand where key order matters:
/// `serde_json` here sorts object keys, and a real server does not.
struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: String,
}

fn reply(status: u16, body: Json) -> Reply {
    Reply {
        status,
        headers: Vec::new(),
        body: body.to_string(),
    }
}

/// An error as the service shapes it: a code and a message with the
/// details, an activity id and a value quoted back.
fn service_error(status: u16, code: &str, details: &str) -> Reply {
    let message =
        format!("{details} ({SERVER_SECRET})\r\nActivityId: 5c1e-mock, Microsoft.Azure.Documents.Common/2.14.0");
    reply(status, json!({ "code": code, "message": message }))
}

fn not_found() -> Reply {
    service_error(
        404,
        "NotFound",
        "Message: {\"Errors\":[\"Resource Not Found. Learn more: https://aka.ms/cosmosdb-tsg-not-found\"]}",
    )
}

fn answer(state: &State, method: &str, path: &str, headers: &HashMap<String, String>, query: Option<&str>) -> Reply {
    let segments: Vec<String> = path.trim_start_matches('/').split('/').map(decode).collect();
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    let (kind, link) = match segments.as_slice() {
        ["dbs"] => ("dbs", String::new()),
        ["dbs", db, "colls"] => ("colls", format!("dbs/{db}")),
        ["dbs", db, "colls", coll] => ("colls", format!("dbs/{db}/colls/{coll}")),
        ["dbs", db, "colls", coll, "docs"] => ("docs", format!("dbs/{db}/colls/{coll}")),
        _ => return not_found(),
    };
    if let Some(refused) = check_auth(method, kind, &link, headers) {
        return refused;
    }
    if headers.get("x-ms-version").map(String::as_str) != Some("2018-12-31") {
        return service_error(400, "BadRequest", "unsupported x-ms-version");
    }
    let continuation = headers.get("x-ms-continuation").map(String::as_str);
    match (method, segments.as_slice()) {
        ("GET", ["dbs"]) => {
            let databases: Vec<Json> = DATABASES
                .iter()
                .map(|db| json!({ "id": db, "_rid": "rid", "_colls": "colls/" }))
                .collect();
            feed("Databases", databases, continuation, 2)
        }
        ("GET", ["dbs", db, "colls"]) => match containers(db) {
            Some(list) => feed("DocumentCollections", list, continuation, 2),
            None => not_found(),
        },
        ("GET", ["dbs", db, "colls", coll]) => match containers(db)
            .unwrap_or_default()
            .into_iter()
            .find(|c| c["id"] == *coll)
        {
            Some(container) => reply(200, container),
            None => not_found(),
        },
        ("POST", ["dbs", db, "colls", coll, "docs"]) => {
            let bad_header = |name: &str, want: &str| headers.get(name).map(String::as_str) != Some(want);
            if bad_header("content-type", "application/query+json")
                || bad_header("x-ms-documentdb-isquery", "True")
                || bad_header("x-ms-documentdb-query-enablecrosspartition", "True")
            {
                return service_error(400, "BadRequest", "a query needs the query headers");
            }
            if !containers(db).unwrap_or_default().iter().any(|c| c["id"] == *coll) {
                return not_found();
            }
            let asked = headers
                .get("x-ms-max-item-count")
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(100);
            run_query(state, coll, query.unwrap_or(""), continuation, asked)
        }
        _ => not_found(),
    }
}

/// Check the signature (or token) the way the service does.
fn check_auth(method: &str, kind: &str, link: &str, headers: &HashMap<String, String>) -> Option<Reply> {
    let given = decode(headers.get("authorization").map(String::as_str).unwrap_or(""));
    let date = headers.get("x-ms-date").map(String::as_str).unwrap_or("");
    if let Some(token) = given.strip_prefix("type=aad&ver=1.0&sig=") {
        return (token != GOOD_TOKEN).then(|| {
            service_error(
                401,
                "Unauthorized",
                "The token has expired or is not valid for this resource",
            )
        });
    }
    let text = format!("{}\n{kind}\n{link}\n{}\n\n", method.to_lowercase(), date.to_lowercase());
    let signature = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, KEY), text.as_bytes());
    let expected = format!("type=master&ver=1.0&sig={}", base64_encode(signature.as_ref()));
    (date.is_empty() || !date.ends_with(" GMT") || given != expected).then(|| {
        service_error(
            401,
            "Unauthorized",
            &format!(
                "The input authorization token can't serve the request. Server used the following payload to sign: '{}'",
                text.escape_debug()
            ),
        )
    })
}

const DATABASES: [&str; 3] = ["archive", "sales.eu", "shop"];

fn containers(db: &str) -> Option<Vec<Json>> {
    let container =
        |id: &str, key: &str| json!({ "id": id, "partitionKey": { "paths": [key], "kind": "Hash", "version": 2 } });
    Some(match db {
        "shop" => vec![
            container("people", "/id"),
            container("many", "/k"),
            container("exact", "/k"),
            container("slow", "/k"),
            container("sparse", "/k"),
            container("we\"ird", "/x"),
        ],
        "archive" => vec![container("old", "/year")],
        "sales.eu" => vec![
            container("orders", "/region"),
            json!({ "id": "returns", "partitionKey": { "paths": ["/tenantId", "/userId"], "kind": "MultiHash", "version": 2 } }),
        ],
        _ => return None,
    })
}

/// One page of a feed, `per_page` items at a time.
fn feed(field: &str, items: Vec<Json>, continuation: Option<&str>, per_page: usize) -> Reply {
    let start = offset_of(continuation);
    let page: Vec<Json> = items.iter().skip(start).take(per_page).cloned().collect();
    let mut out = reply(200, json!({ "_rid": "", field: page, "_count": page.len() }));
    if start + per_page < items.len() {
        out.headers.push(("x-ms-continuation", token(start + per_page)));
    }
    out
}

/// A continuation token shaped like the service's, with the offset inside.
fn token(offset: usize) -> String {
    format!(r#"{{"token":"+RID:~bW9jaw==#RT:1#TRC:{offset}","range":{{"min":"","max":"FF"}}}}"#)
}

fn offset_of(continuation: Option<&str>) -> usize {
    continuation
        .and_then(|t| t.split("#TRC:").nth(1))
        .and_then(|rest| rest.split('"').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// A stored document: its own `fields` (JSON object members, in order),
/// then the system properties the server adds.
fn doc(fields: &str, n: usize) -> String {
    format!(
        r#"{{{fields},"_rid":"rid{n}","_self":"dbs/x/colls/y/docs/rid{n}/","_etag":"\"etag{n}\"","_attachments":"attachments/","_ts":{}}}"#,
        1_700_000_000 + n
    )
}

fn by_user() -> String {
    format!(r#"{{"{}":3,"{}":1}}"#, VALUE_KEYS[0], VALUE_KEYS[1])
}

fn people() -> Vec<String> {
    vec![
        doc(
            &format!(
                r#""id":"1","name":"Ada","age":36,"score":9.5,"tags":["math","engines"],"address":{{"zip":"02139","city":"Cambridge"}},"byUser":{}"#,
                by_user()
            ),
            1,
        ),
        doc(r#""id":"2","name":"Grace","age":85,"active":true"#, 2),
    ]
}

fn run_query(state: &State, coll: &str, query: &str, continuation: Option<&str>, asked: usize) -> Reply {
    let emulator = state.emulator.load(Ordering::SeqCst);
    let numbers = |n: usize| {
        (1..=n)
            .map(|i| doc(&format!(r#""id":"{i}","i":{i}"#), i))
            .collect::<Vec<_>>()
    };
    let items: Vec<String> = match (coll, query) {
        (_, "SELECT VALUE 1") => vec!["1".into()],
        ("people", "SELECT * FROM c") => people(),
        // A select skeleton, which lists the sampled fields.
        ("people", q) if q.starts_with("SELECT\n    c.id,\n    c.name,") => people(),
        ("people", "SELECT c.n, c.name, c.score, c.photo, c.nothing FROM c") => {
            vec![r#"{"n":1,"name":"Ada","score":9.5,"photo":null,"nothing":null}"#.into()]
        }
        ("people", "SELECT VALUE c.byUser FROM c") => vec![by_user()],
        ("people", "SELECT VALUE COUNT(1) FROM c") => vec!["2".into()],
        ("people", "SELECT c.name FROM c WHERE c.age > 50") => vec![r#"{"name":"Grace"}"#.into()],
        ("many", "SELECT * FROM c") => numbers(20),
        ("exact", "SELECT * FROM c") => numbers(5),
        ("old" | "orders" | "we\"ird", "SELECT * FROM c") => numbers(1),
        ("sparse", "SELECT * FROM c") => {
            // Partitions with no match send empty pages before the rows.
            return match offset_of(continuation) {
                0 => page_reply(Vec::new(), Some(token(1))),
                1 => page_reply(Vec::new(), Some(token(2))),
                _ => page_reply(numbers(2), None),
            };
        }
        ("slow", _) => {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(3) {
                thread::sleep(Duration::from_millis(10));
            }
            vec![r#"{"done":1}"#.into()]
        }
        (_, q) if q.contains("ORDER BY") && !emulator => {
            let message = format!(
                "The provided cross partition query can not be directly served by the gateway. This is a first chance (internal) exception that all newer clients will know how to handle gracefully. ({SERVER_SECRET})\r\nActivityId: 7d2f-mock"
            );
            let mut refused = reply(
                400,
                json!({"code": "BadRequest", "message": message,
                       "additionalErrorInfo": "{\"partitionedQueryExecutionInfoVersion\":2}"}),
            );
            refused.headers.push(("x-ms-substatus", "1004".into()));
            return refused;
        }
        (_, q) if q.contains("ORDER BY") => {
            // The emulator runs it itself and sends every result at once.
            return page_reply(numbers(153), None);
        }
        (_, q) if q.contains("c.missing.field") => {
            return service_error(
                400,
                "BadRequest",
                &format!(
                    "Message: {{\"errors\":[{{\"severity\":\"Error\",\"location\":{{\"start\":7,\"end\":8}},\"code\":\"SC2001\",\"message\":\"Identifier '{SERVER_SECRET}' could not be resolved.\"}}]}}"
                ),
            );
        }
        _ => {
            // The emulator's shape for a query it cannot parse.
            return reply(
                400,
                json!({"errors": [{"severity": "Error", "location": {"start": 0, "end": 5}, "code": "SC1001",
                    "message": format!("Syntax error, incorrect syntax near '{SERVER_SECRET}'.")}]}),
            );
        }
    };
    let per_page = asked.min(state.page_cap.load(Ordering::SeqCst)).max(1);
    let start = offset_of(continuation);
    let page: Vec<String> = items.iter().skip(start).take(per_page).cloned().collect();
    let next = (start + per_page < items.len()).then(|| token(start + per_page));
    page_reply(page, next)
}

fn page_reply(page: Vec<String>, next: Option<String>) -> Reply {
    let mut out = Reply {
        status: 200,
        headers: Vec::new(),
        body: format!(
            r#"{{"_rid":"mockrid","Documents":[{}],"_count":{}}}"#,
            page.join(","),
            page.len()
        ),
    };
    if let Some(next) = next {
        out.headers.push(("x-ms-continuation", next));
    }
    out
}

/// Undo percent-encoding; anything malformed is kept as it is.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (
            bytes[i],
            bytes.get(i + 1).copied().and_then(hex),
            bytes.get(i + 2).copied().and_then(hex),
        ) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (b, ..) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}
