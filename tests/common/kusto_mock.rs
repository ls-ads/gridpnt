//! Loopback Kusto for integration and conformance tests. (DB-024)
//!
//! Serves `POST /v2/rest/query` (v2 frames, written with their keys in
//! Kusto's order) and `POST /v1/rest/mgmt` (v1 tables), answering a fixed
//! set of queries and commands in the databases `NetDefaultDB` (the
//! emulator's default) and `Other`. A slow query runs until
//! `.cancel query "<its request id>"` arrives or ten seconds pass, so tests
//! can check that cancel stops the server's work. Like the real service, it
//! returns at most `query_take_max_records` rows.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gridpnt::backend::kusto::{Auth, Credentials, Kusto};
use serde_json::{Value as Json, json};

/// The emulator's default database.
pub const DATABASE: &str = "NetDefaultDB";

/// A value only the server knows. It is in every error reply, as a value
/// quoted back by the database would be.
pub const SERVER_SECRET: &str = "CANARY_KUSTO_SERVER_SIDE_42";

/// A cell value that must never reach an agent in privacy mode.
pub const CELL_SECRET: &str = "CANARY_KUSTO_CELL_77";

/// The bearer token the server accepts when tokens are required.
pub const GOOD_TOKEN: &str = "good-token";

#[derive(Debug, Clone)]
pub struct Recorded {
    pub path: String,
    pub database: String,
    pub csl: String,
    pub request_id: Option<String>,
    pub authorization: Option<String>,
    /// The `x-ms-readonly` header.
    pub readonly_header: Option<String>,
    /// `properties.Options` from the body.
    pub options: Json,
}

#[derive(Default)]
struct State {
    requests: Mutex<Vec<Recorded>>,
    /// Request ids of the slow queries still running.
    running: Mutex<Vec<String>>,
    /// Request ids named by `.cancel query`.
    cancelled: Mutex<Vec<String>>,
    require_token: AtomicBool,
}

pub struct FakeKusto {
    pub url: String,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeKusto {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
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
        FakeKusto {
            url: format!("http://127.0.0.1:{port}"),
            state,
            stop,
            handle: Some(handle),
        }
    }

    /// Answer 401 unless `Authorization: Bearer good-token` is sent.
    pub fn require_token(&self) {
        self.state.require_token.store(true, Ordering::SeqCst);
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }

    pub fn cancelled(&self) -> Vec<String> {
        self.state.cancelled.lock().unwrap().clone()
    }

    pub fn credentials(&self, auth: Auth) -> Credentials {
        Credentials {
            tls: Default::default(),
            base_url: self.url.clone(),
            database: DATABASE.into(),
            auth,
            trust_server_certificate: false,
        }
    }

    /// A backend for this server, with no token and no pins.
    pub fn backend(&self) -> Kusto {
        Kusto::new("kusto".into(), self.credentials(Auth::None), &[])
    }
}

impl Drop for FakeKusto {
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
        let n = match stream.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        };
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
    let path = lines
        .next()
        .unwrap_or("")
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .to_string();
    let (mut length, mut authorization, mut request_id, mut readonly) = (0usize, None, None, None);
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            let value = value.trim().to_string();
            match key.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.parse().unwrap_or(0),
                "authorization" => authorization = Some(value),
                "x-ms-client-request-id" => request_id = Some(value),
                "x-ms-readonly" => readonly = Some(value),
                _ => {}
            }
        }
    }
    while raw.len() < header_end + length {
        let n = match stream.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        };
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let body: Json = serde_json::from_slice(&raw[header_end..header_end + length]).unwrap_or(Json::Null);
    let database = body["db"].as_str().unwrap_or("").to_string();
    let csl = body["csl"].as_str().unwrap_or("").to_string();
    let options = body["properties"]["Options"].clone();
    state.requests.lock().unwrap().push(Recorded {
        path: path.clone(),
        database: database.clone(),
        csl: csl.clone(),
        request_id: request_id.clone(),
        authorization: authorization.clone(),
        readonly_header: readonly,
        options: options.clone(),
    });

    let good = authorization.as_deref() == Some(&format!("Bearer {GOOD_TOKEN}"));
    let (status, text) = if state.require_token.load(Ordering::SeqCst) && !good {
        (401, "Unauthorized".to_string())
    } else if database != DATABASE && database != "Other" {
        error(
            400,
            "BadRequest_DatabaseNotExist",
            None,
            &format!("Database '{database}' was not found ({SERVER_SECRET})"),
        )
    } else if path == "/v2/rest/query" {
        let take = options["query_take_max_records"].as_u64().map(|n| n as usize);
        query(state, &database, &csl, request_id.as_deref().unwrap_or(""), take)
    } else if path == "/v1/rest/mgmt" {
        command(state, &database, &csl)
    } else {
        (404, String::new())
    };
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    stream.write_all(response.as_bytes())
}

/// An HTTP error in Kusto's `OneApiErrors` shape.
fn error(status: u16, code: &str, inner: Option<&str>, message: &str) -> (u16, String) {
    let mut error = json!({
        "code": code,
        "message": "Request is invalid and cannot be executed.",
        "@type": "Kusto.Data.Exceptions.KustoBadRequestException",
        "@message": message,
        "@permanent": true,
    });
    if let Some(inner) = inner {
        error["innererror"] = json!({"code": inner, "message": message, "@message": message});
    }
    (status, json!({ "error": error }).to_string())
}

/// One `DataTable` frame, its keys in the order Kusto sends them.
fn data_table(id: u32, kind: &str, columns: &[(&str, &str)], rows: &[Json]) -> String {
    let columns: Vec<Json> = columns
        .iter()
        .map(|(name, ty)| json!({"ColumnName": name, "ColumnType": ty}))
        .collect();
    format!(
        r#"{{"FrameType":"DataTable","TableId":{id},"TableKind":"{kind}","TableName":"{kind}","Columns":{},"Rows":{}}}"#,
        Json::Array(columns),
        Json::Array(rows.to_vec())
    )
}

/// A whole v2 reply around one primary table.
fn v2(primary: String, completion: &str) -> String {
    let header = r#"{"FrameType":"DataSetHeader","IsProgressive":false,"Version":"v2.0","IsFragmented":false,"ErrorReportingPlacement":"InData"}"#;
    let properties = data_table(
        0,
        "QueryProperties",
        &[("TableId", "int"), ("Key", "string"), ("Value", "dynamic")],
        &[json!([1, "Visualization", "{\"Visualization\":null}"])],
    );
    let info = data_table(
        2,
        "QueryCompletionInformation",
        &[("Level", "int"), ("LevelName", "string")],
        &[json!([4, "Info"])],
    );
    format!("[{header},{properties},{primary},{info},{completion}]")
}

const DONE: &str = r#"{"FrameType":"DataSetCompletion","HasErrors":false,"Cancelled":false}"#;

fn table(columns: &[(&str, &str)], rows: Vec<Json>, take: Option<usize>) -> (u16, String) {
    let rows: Vec<Json> = rows.into_iter().take(take.unwrap_or(usize::MAX)).collect();
    (200, v2(data_table(1, "PrimaryResult", columns, &rows), DONE))
}

fn numbers(n: i64) -> Vec<Json> {
    (1..=n).map(|i| json!([i])).collect()
}

fn people() -> Vec<Json> {
    vec![
        json!([1, "Ada", 9.5, null, null]),
        json!([2, "Grace", null, null, null]),
    ]
}

const PEOPLE: &[(&str, &str)] = &[
    ("id", "long"),
    ("name", "string"),
    ("score", "real"),
    ("photo", "string"),
    ("nothing", "string"),
];

fn query(state: &State, database: &str, csl: &str, request_id: &str, take: Option<usize>) -> (u16, String) {
    match (database, csl) {
        (_, "print ok = 1") => table(&[("ok", "int")], vec![json!([1])], take),
        (DATABASE, "people | project id, name, score, photo, nothing | where id == 1") => {
            table(PEOPLE, people().into_iter().take(1).collect(), take)
        }
        (DATABASE, "['people'] | take 1001") => table(PEOPLE, people(), take),
        ("Other", "['events'] | take 1001") => {
            table(&[("at", "datetime")], vec![json!(["2024-02-29T10:00:00Z"])], take)
        }
        (_, "range x from 1 to 20 step 1") => table(&[("x", "long")], numbers(20), take),
        (_, "range x from 1 to 5 step 1") => table(&[("x", "long")], numbers(5), take),
        (DATABASE, "typed_sample") => table(
            &[
                ("l", "long"),
                ("r", "real"),
                ("d", "decimal"),
                ("b", "bool"),
                ("t", "datetime"),
                ("s", "timespan"),
                ("g", "guid"),
                ("y", "dynamic"),
            ],
            vec![json!([
                9_007_199_254_740_993_i64,
                "Infinity",
                "1.10",
                true,
                "2024-02-29T10:00:00Z",
                "01:02:03",
                "74be27de-1e4e-49d9-b579-fe0b331d3642",
                {"k": [1, "v"]}
            ])],
            take,
        ),
        (DATABASE, "secret_cells") => table(
            &[("name", "string"), ("payload", "dynamic")],
            vec![json!([CELL_SECRET, {"nested": CELL_SECRET}])],
            take,
        ),
        // A column named after a value, as pivot would name it.
        (DATABASE, "T | evaluate pivot(name)") => table(&[(CELL_SECRET, "long")], vec![json!([1])], take),
        (DATABASE, "server_error") => error(
            400,
            "General_BadRequest",
            Some("SEM0100"),
            &format!("Semantic error: SEM0100: 'server_error' failed to resolve ({SERVER_SECRET})"),
        ),
        (DATABASE, "in_data_error") => {
            let failing = json!({"OneApiErrors": [{"error": {
                "code": "LimitsExceeded",
                "message": "Query execution has exceeded the allowed limits",
                "@message": format!("Partial query failure: {SERVER_SECRET}"),
            }}]});
            let primary = data_table(1, "PrimaryResult", &[("x", "long")], &[json!([1]), failing]);
            (200, v2(primary, DONE))
        }
        (DATABASE, "failing_at_the_end") => {
            let primary = data_table(1, "PrimaryResult", &[("x", "long")], &[json!([1])]);
            let completion = format!(
                r#"{{"FrameType":"DataSetCompletion","HasErrors":true,"Cancelled":false,"OneApiErrors":{}}}"#,
                json!([{"error": {"code": "LowMemoryCondition", "message": format!("low memory ({SERVER_SECRET})")}}])
            );
            (200, v2(primary, &completion))
        }
        (DATABASE, "forbidden_query") => error(
            403,
            "Forbidden",
            None,
            &format!("Principal is not authorized ({SERVER_SECRET})"),
        ),
        (DATABASE, "two_results") => {
            let first = data_table(1, "PrimaryResult", &[("x", "long")], &[json!([1])]);
            let second = data_table(3, "PrimaryResult", &[("y", "long")], &[json!([2])]);
            (200, v2(format!("{first},{second}"), DONE))
        }
        (_, "slow_query") => slow(state, request_id),
        (db, text) if text.ends_with(" | getschema | project ColumnName, ColumnType") => {
            let columns = [("ColumnName", "string"), ("ColumnType", "string")];
            let rows = match (
                db,
                text.trim_end_matches(" | getschema | project ColumnName, ColumnType"),
            ) {
                (DATABASE, "['people']" | "['people_mv']") => PEOPLE.iter().map(|(n, t)| json!([n, t])).collect(),
                ("Other", "['events']") => vec![json!(["at", "datetime"])],
                _ => {
                    return error(
                        400,
                        "General_BadRequest",
                        Some("SEM0100"),
                        &format!("Failed to resolve table expression ({SERVER_SECRET})"),
                    );
                }
            };
            table(&columns, rows, take)
        }
        _ => error(
            400,
            "BadRequest_SyntaxError",
            Some("SYN0002"),
            &format!("Syntax error: SYN0002: Query could not be parsed ({SERVER_SECRET})"),
        ),
    }
}

/// Runs until `.cancel query` names this request, or ten seconds pass.
fn slow(state: &State, request_id: &str) -> (u16, String) {
    state.running.lock().unwrap().push(request_id.to_string());
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if state.cancelled.lock().unwrap().iter().any(|id| id == request_id) {
            state.running.lock().unwrap().retain(|id| id != request_id);
            let primary = data_table(1, "PrimaryResult", &[("done", "long")], &[]);
            let completion = r#"{"FrameType":"DataSetCompletion","HasErrors":false,"Cancelled":true}"#;
            return (200, v2(primary, completion));
        }
        thread::sleep(Duration::from_millis(10));
    }
    state.running.lock().unwrap().retain(|id| id != request_id);
    table(&[("done", "long")], vec![json!([1])], None)
}

/// One v1 management reply table, plus an empty second one as some
/// commands send.
fn v1(columns: &[(&str, &str, &str)], rows: Vec<Json>) -> (u16, String) {
    let columns: Vec<Json> = columns
        .iter()
        .map(|(name, data_type, ty)| json!({"ColumnName": name, "DataType": data_type, "ColumnType": ty}))
        .collect();
    let text = format!(
        r#"{{"Tables":[{{"TableName":"Table_0","Columns":{},"Rows":{}}}]}}"#,
        Json::Array(columns),
        Json::Array(rows)
    );
    (200, text)
}

fn command(state: &State, database: &str, csl: &str) -> (u16, String) {
    if let Some(id) = csl
        .strip_prefix(".cancel query \"")
        .and_then(|rest| rest.strip_suffix('"'))
    {
        state.cancelled.lock().unwrap().push(id.to_string());
        return v1(
            &[
                ("RunningQueryCanceled", "Boolean", "bool"),
                ("ReasonPhrase", "String", "string"),
            ],
            vec![json!([true, "cancelled"])],
        );
    }
    let tables_columns = [
        ("TableName", "String", "string"),
        ("DatabaseName", "String", "string"),
        ("Folder", "String", "string"),
        ("DocString", "String", "string"),
    ];
    match (database, csl) {
        (_, ".show databases") => v1(
            &[
                ("DatabaseName", "String", "string"),
                ("PersistentStorage", "String", "string"),
                ("Version", "String", "string"),
                ("IsCurrent", "Boolean", "bool"),
                ("DatabaseAccessMode", "String", "string"),
            ],
            vec![
                json!([DATABASE, "", "v1.0", true, "ReadWrite"]),
                json!(["Other", "", "v1.0", false, "ReadWrite"]),
                json!(["Secret", "", "v1.0", false, "ReadWrite"]),
            ],
        ),
        (DATABASE, ".show tables") => v1(
            &tables_columns,
            vec![
                json!(["people", DATABASE, "", "People we know"]),
                json!(["we\"ird", DATABASE, "", ""]),
            ],
        ),
        ("Other", ".show tables") => v1(&tables_columns, vec![json!(["events", "Other", "", ""])]),
        (DATABASE, ".show materialized-views") => v1(
            &[
                ("Name", "String", "string"),
                ("SourceTable", "String", "string"),
                ("Query", "String", "string"),
                ("DocString", "String", "string"),
            ],
            vec![json!([
                "people_mv",
                "people",
                "people | summarize count() by name",
                "A view"
            ])],
        ),
        ("Other", ".show materialized-views") => v1(&[("Name", "String", "string")], Vec::new()),
        (DATABASE, ".show table people cslschema") => v1(
            &[("TableName", "String", "string"), ("Schema", "String", "string")],
            vec![json!([
                "people",
                "id:long,name:string,score:real,photo:string,nothing:string"
            ])],
        ),
        _ => error(
            400,
            "BadRequest_SyntaxError",
            Some("SYN0002"),
            &format!("Syntax error: command could not be parsed ({SERVER_SECRET})"),
        ),
    }
}
