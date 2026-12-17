//! Loopback HiveServer2 for integration and conformance tests, speaking
//! TCLIService with gridpnt's own Thrift codec. It serves the binary
//! transport with SASL PLAIN framing or without (NOSASL), or the HTTP
//! transport through `http_mock`. Statements run "asynchronously": RUNNING
//! on their first status poll, then FINISHED (a slow one stays RUNNING until
//! cancelled). Results are columnar and paged by `maxRows`.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::http_mock::{Response, Server};
use gridpnt::backend::hive::thrift::{self, BOOL, CALL, DOUBLE, I32, I64, REPLY, STRING, STRUCT, Struct, Value as T};
use gridpnt::backend::hive::{Endpoint, TransportKind};

/// A value only the server knows: in every error reply and in one table.
pub const SERVER_SECRET: &str = "CANARY_HIVE_SERVER_SIDE_42";
pub const USER: &str = "analyst";
pub const PASSWORD: &str = "pw";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Sasl,
    NoSasl,
    Http,
}

/// One column of a canned result: its name, TTypeId, and values.
#[derive(Clone)]
enum Col {
    I32(&'static str, Vec<Option<i32>>),
    I64(&'static str, i32, Vec<Option<i64>>),
    Double(&'static str, Vec<Option<f64>>),
    Str(&'static str, i32, Vec<Option<String>>),
    Bin(&'static str, Vec<Option<Vec<u8>>>),
    Bool(&'static str, Vec<Option<bool>>),
}

impl Col {
    fn len(&self) -> usize {
        match self {
            Col::I32(_, v) => v.len(),
            Col::I64(_, _, v) => v.len(),
            Col::Double(_, v) => v.len(),
            Col::Str(_, _, v) => v.len(),
            Col::Bin(_, v) => v.len(),
            Col::Bool(_, v) => v.len(),
        }
    }

    fn desc(&self, position: i32) -> T {
        let (name, type_id) = match self {
            Col::I32(n, _) => (*n, 3),
            Col::I64(n, t, _) => (*n, *t),
            Col::Double(n, _) => (*n, 6),
            Col::Str(n, t, _) => (*n, *t),
            Col::Bin(n, _) => (*n, 9),
            Col::Bool(n, _) => (*n, 0),
        };
        let primitive = Struct::new().with(1, T::I32(type_id));
        let entry = Struct::new().with(1, T::Struct(primitive));
        let type_desc = Struct::new().with(1, T::List(STRUCT, vec![T::Struct(entry)]));
        T::Struct(
            Struct::new()
                .with(1, T::string(name))
                .with(2, T::Struct(type_desc))
                .with(3, T::I32(position)),
        )
    }

    /// A TColumn holding rows `from..to`.
    fn slice(&self, from: usize, to: usize) -> T {
        fn typed<V>(kind: i16, elem: u8, values: &[Option<V>], make: impl Fn(&V) -> T, zero: T) -> T {
            let mut nulls = vec![0u8; values.len().div_ceil(8)];
            let list = values
                .iter()
                .enumerate()
                .map(|(i, v)| match v {
                    Some(v) => make(v),
                    None => {
                        nulls[i / 8] |= 1 << (i % 8);
                        zero.clone()
                    }
                })
                .collect();
            let column = Struct::new().with(1, T::List(elem, list)).with(2, T::Binary(nulls));
            T::Struct(Struct::new().with(kind, T::Struct(column)))
        }
        match self {
            Col::Bool(_, v) => typed(1, BOOL, &v[from..to], |b| T::Bool(*b), T::Bool(false)),
            Col::I32(_, v) => typed(4, I32, &v[from..to], |n| T::I32(*n), T::I32(0)),
            Col::I64(_, _, v) => typed(5, I64, &v[from..to], |n| T::I64(*n), T::I64(0)),
            Col::Double(_, v) => typed(6, DOUBLE, &v[from..to], |f| T::Double(*f), T::Double(0.0)),
            Col::Str(_, _, v) => typed(7, STRING, &v[from..to], |s| T::string(s), T::string("")),
            Col::Bin(_, v) => typed(8, STRING, &v[from..to], |b| T::Binary(b.clone()), T::Binary(vec![])),
        }
    }
}

struct Operation {
    columns: Vec<Col>,
    offset: usize,
    polls: usize,
    slow: bool,
    cancelled: bool,
    has_result_set: bool,
}

#[derive(Default)]
struct State {
    sessions: Mutex<HashSet<Vec<u8>>>,
    operations: Mutex<HashMap<Vec<u8>, Operation>>,
    cancelled: Mutex<usize>,
    statements: Mutex<Vec<String>>,
    /// (user, database) for every OpenSession.
    opened: Mutex<Vec<(String, Option<String>)>>,
    next: Mutex<u64>,
}

pub struct FakeHive {
    pub mode: Mode,
    pub port: u16,
    pub url: String,
    state: Arc<State>,
    http: Option<Server>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeHive {
    pub fn start(mode: Mode) -> Self {
        let state = Arc::new(State::default());
        let stop = Arc::new(AtomicBool::new(false));
        if mode == Mode::Http {
            let shared = Arc::clone(&state);
            let server = Server::start(move |request| {
                let auth = request.header("authorization").unwrap_or("");
                if auth != basic(USER, PASSWORD) {
                    return Response::text(401, "text/plain", "Unauthorized");
                }
                match thrift::decode(&mut &request.body[..], 1 << 24) {
                    Ok(message) => Response::text(200, "application/x-thrift", answer(&shared, message)),
                    Err(e) => Response::text(400, "text/plain", e),
                }
            });
            let url = format!("{}/cliservice", server.url);
            return FakeHive {
                mode,
                port: 0,
                url,
                state,
                http: Some(server),
                stop,
                handle: None,
            };
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (s_state, s_stop) = (Arc::clone(&state), Arc::clone(&stop));
        let handle = thread::spawn(move || {
            while !s_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = Arc::clone(&s_state);
                        thread::spawn(move || {
                            let _ = serve(stream, &state, mode);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        FakeHive {
            mode,
            port,
            url: String::new(),
            state,
            http: None,
            stop,
            handle: Some(handle),
        }
    }

    /// gridpnt's endpoint for this server.
    pub fn endpoint(&self, password: &str) -> Endpoint {
        let kind = match self.mode {
            Mode::Sasl => TransportKind::Binary { sasl: true },
            Mode::NoSasl => TransportKind::Binary { sasl: false },
            Mode::Http => TransportKind::Http { url: self.url.clone() },
        };
        Endpoint {
            trust: Default::default(),
            engine: "Hive",
            host: "127.0.0.1".into(),
            port: self.port,
            tls: false,
            trust_server_certificate: false,
            kind,
            user: USER.into(),
            password: password.into(),
        }
    }

    /// The server forgets every session, as after a restart.
    pub fn expire_sessions(&self) {
        self.state.sessions.lock().unwrap().clear();
    }

    pub fn cancelled(&self) -> usize {
        *self.state.cancelled.lock().unwrap()
    }

    pub fn statements(&self) -> Vec<String> {
        self.state.statements.lock().unwrap().clone()
    }

    pub fn opened(&self) -> Vec<(String, Option<String>)> {
        self.state.opened.lock().unwrap().clone()
    }
}

impl Drop for FakeHive {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn basic(user: &str, password: &str) -> String {
    format!(
        "Basic {}",
        gridpnt::backend::cloud_auth::base64_encode(format!("{user}:{password}").as_bytes())
    )
}

fn read_full(stream: &mut TcpStream, buf: &mut [u8]) -> std::io::Result<bool> {
    let mut read = 0;
    while read < buf.len() {
        match stream.read(&mut buf[read..]) {
            Ok(0) => return Ok(false),
            Ok(n) => read += n,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn serve(mut stream: TcpStream, state: &State, mode: Mode) -> std::io::Result<()> {
    // Windows Winsock inherits non-blocking mode from the listening socket.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    if mode == Mode::Sasl {
        // START "PLAIN", then COMPLETE with "\0user\0password".
        let mut credentials = None;
        for _ in 0..2 {
            let mut head = [0u8; 5];
            if !read_full(&mut stream, &mut head)? {
                return Ok(());
            }
            let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
            let mut payload = vec![0u8; length];
            if !read_full(&mut stream, &mut payload)? {
                return Ok(());
            }
            if head[0] == 5 {
                credentials = Some(payload);
            }
        }
        let expected = [&[0][..], USER.as_bytes(), &[0], PASSWORD.as_bytes()].concat();
        if credentials.as_deref() != Some(&expected[..]) {
            let reason = b"Error validating the login";
            let mut reply = vec![3];
            reply.extend_from_slice(&(reason.len() as u32).to_be_bytes());
            reply.extend_from_slice(reason);
            return stream.write_all(&reply);
        }
        stream.write_all(&[5, 0, 0, 0, 0])?;
    }
    loop {
        let message = if mode == Mode::Sasl {
            let mut length = [0u8; 4];
            if !read_full(&mut stream, &mut length)? {
                return Ok(());
            }
            let mut frame = vec![0u8; u32::from_be_bytes(length) as usize];
            if !read_full(&mut stream, &mut frame)? {
                return Ok(());
            }
            thrift::decode(&mut &frame[..], 1 << 24)
        } else {
            thrift::decode(&mut stream, 1 << 24)
        };
        let Ok(message) = message else { return Ok(()) };
        let reply = answer(state, message);
        if mode == Mode::Sasl {
            stream.write_all(&(reply.len() as u32).to_be_bytes())?;
        }
        stream.write_all(&reply)?;
    }
}

fn status(code: i32) -> T {
    T::Struct(Struct::new().with(1, T::I32(code)))
}

fn failure(code: i32, sql_state: &str, error: i32, message: &str) -> T {
    T::Struct(
        Struct::new()
            .with(1, T::I32(code))
            .with(3, T::string(sql_state))
            .with(4, T::I32(error))
            .with(
                5,
                T::string(&format!(
                    "{message} ({SERVER_SECRET})\n\tat org.apache.hive.Foo(Foo.java:1)"
                )),
            ),
    )
}

fn handle(id: u64) -> Vec<u8> {
    let mut guid = id.to_be_bytes().to_vec();
    guid.resize(16, 0);
    guid
}

fn op_handle(guid: &[u8], has_result_set: bool) -> T {
    let identifier = Struct::new()
        .with(1, T::Binary(guid.to_vec()))
        .with(2, T::Binary(vec![7; 16]));
    T::Struct(
        Struct::new()
            .with(1, T::Struct(identifier))
            .with(2, T::I32(0))
            .with(3, T::Bool(has_result_set)),
    )
}

fn guid_of(handle: Option<&Struct>) -> Vec<u8> {
    handle
        .and_then(|h| h.strukt(1))
        .and_then(|id| id.binary(1))
        .map(<[u8]>::to_vec)
        .unwrap_or_default()
}

fn strings(name: &'static str, values: &[&str]) -> Col {
    Col::Str(name, 7, values.iter().map(|v| Some(v.to_string())).collect())
}

fn result_for(sql: &str) -> Option<(Vec<Col>, bool)> {
    let numbers = |n: i64| Col::I64("n", 4, (1..=n).map(Some).collect());
    Some(match sql {
        "SELECT 1" => (vec![Col::I32("_c0", vec![Some(1)])], false),
        "SELECT typed_sample" => (
            vec![
                Col::I64("id", 4, vec![Some(1)]),
                Col::Str("name", 7, vec![Some("Ada".into())]),
                Col::Double("score", vec![Some(9.5)]),
                Col::Bin("photo", vec![Some(vec![0xde, 0xad])]),
                Col::Str("nothing", 7, vec![None]),
            ],
            false,
        ),
        "SELECT many_rows" => (vec![numbers(2500)], false),
        "SELECT exact_five" => (vec![numbers(5)], false),
        "SELECT secret FROM vault" => (vec![strings("secret", &[SERVER_SECRET])], false),
        "SELECT amount, ok FROM typed" => (
            vec![
                Col::Str("amount", 15, vec![Some("12.50".into()), None]),
                Col::Bool("ok", vec![Some(true), Some(false)]),
            ],
            false,
        ),
        "SELECT slow_query" => (vec![numbers(1)], true),
        _ => return None,
    })
}

/// The canned result of a metadata request.
fn metadata(method: &str, request: &Struct) -> Vec<Col> {
    let schema = request.string(3).unwrap_or_default();
    let table = request.string(4).unwrap_or_default();
    match method {
        "GetSchemas" => vec![
            strings("TABLE_SCHEM", &["default", "sales"]),
            strings("TABLE_CATALOG", &["", ""]),
        ],
        "GetTables" => {
            let rows: Vec<(&str, &str)> = if schema == "sales" {
                vec![
                    ("adults", "VIEW"),
                    ("people", "TABLE"),
                    ("vault", "TABLE"),
                    ("we\"ird", "TABLE"),
                ]
            } else {
                Vec::new()
            };
            vec![
                strings("TABLE_CAT", &vec![""; rows.len()]),
                strings("TABLE_SCHEM", &vec![schema.as_str(); rows.len()]),
                strings("TABLE_NAME", &rows.iter().map(|r| r.0).collect::<Vec<_>>()),
                strings("TABLE_TYPE", &rows.iter().map(|r| r.1).collect::<Vec<_>>()),
                strings("REMARKS", &vec![""; rows.len()]),
            ]
        }
        "GetColumns" => {
            let rows: Vec<(&str, &str, i32)> = match (schema.as_str(), table.as_str()) {
                ("sales", "people") => vec![("id", "INT", 0), ("name", "STRING", 1), ("amount", "DECIMAL(10,2)", 1)],
                ("sales", "vault") => vec![("secret", "STRING", 1)],
                _ => Vec::new(),
            };
            let n = rows.len();
            vec![
                strings("TABLE_CAT", &vec![""; n]),
                strings("TABLE_SCHEM", &vec![schema.as_str(); n]),
                strings("TABLE_NAME", &vec![table.as_str(); n]),
                strings("COLUMN_NAME", &rows.iter().map(|r| r.0).collect::<Vec<_>>()),
                Col::I32("DATA_TYPE", vec![Some(4); n]),
                strings("TYPE_NAME", &rows.iter().map(|r| r.1).collect::<Vec<_>>()),
                Col::I32("COLUMN_SIZE", vec![None; n]),
                Col::I32("BUFFER_LENGTH", vec![None; n]),
                Col::I32("DECIMAL_DIGITS", vec![None; n]),
                Col::I32("NUM_PREC_RADIX", vec![None; n]),
                Col::I32("NULLABLE", rows.iter().map(|r| Some(r.2)).collect()),
            ]
        }
        "GetPrimaryKeys" if schema == "sales" && table == "people" => vec![
            strings("TABLE_CAT", &[""]),
            strings("TABLE_SCHEM", &["sales"]),
            strings("TABLE_NAME", &["people"]),
            strings("COLUMN_NAME", &["id"]),
        ],
        // The foreign keys of a table, asked for by the foreign table in
        // fields 6 and 7 (CAT-004): one to another schema, one within it.
        "GetCrossReference" => {
            let (fk_schema, fk_table) = (
                request.string(6).unwrap_or_default(),
                request.string(7).unwrap_or_default(),
            );
            let rows: Vec<(&str, &str, &str, &str)> = if (fk_schema.as_str(), fk_table.as_str()) == ("sales", "people")
            {
                vec![
                    ("default", "names", "name", "name"),
                    ("sales", "vault", "secret", "amount"),
                ]
            } else {
                Vec::new()
            };
            let n = rows.len();
            vec![
                strings("PKTABLE_CAT", &vec![""; n]),
                strings("PKTABLE_SCHEM", &rows.iter().map(|r| r.0).collect::<Vec<_>>()),
                strings("PKTABLE_NAME", &rows.iter().map(|r| r.1).collect::<Vec<_>>()),
                strings("PKCOLUMN_NAME", &rows.iter().map(|r| r.2).collect::<Vec<_>>()),
                strings("FKTABLE_CAT", &vec![""; n]),
                strings("FKTABLE_SCHEM", &vec![fk_schema.as_str(); n]),
                strings("FKTABLE_NAME", &vec![fk_table.as_str(); n]),
                strings("FKCOLUMN_NAME", &rows.iter().map(|r| r.3).collect::<Vec<_>>()),
            ]
        }
        _ => vec![strings("COLUMN_NAME", &[])],
    }
}

fn answer(state: &State, message: thrift::Message) -> Vec<u8> {
    assert_eq!(message.kind, CALL);
    let request = message.body.strukt(1).cloned().unwrap_or_default();
    let reply = respond(state, &message.name, &request);
    let result = Struct::new().with(0, T::Struct(reply));
    thrift::encode(&message.name, REPLY, message.seq, &result)
}

fn respond(state: &State, method: &str, request: &Struct) -> Struct {
    if method == "OpenSession" {
        let session = handle(10_000 + state.sessions.lock().unwrap().len() as u64);
        state.sessions.lock().unwrap().insert(session.clone());
        let database = request.map(4).and_then(|pairs| {
            pairs.iter().find_map(|(k, v)| match (k, v) {
                (T::Binary(k), T::Binary(v)) if k == b"use:database" => Some(String::from_utf8_lossy(v).into_owned()),
                _ => None,
            })
        });
        state
            .opened
            .lock()
            .unwrap()
            .push((request.string(2).unwrap_or_default(), database));
        let identifier = Struct::new()
            .with(1, T::Binary(session))
            .with(2, T::Binary(vec![9; 16]));
        return Struct::new()
            .with(1, status(0))
            .with(2, T::I32(9))
            .with(3, T::Struct(Struct::new().with(1, T::Struct(identifier))));
    }
    let session_methods = [
        "ExecuteStatement",
        "GetSchemas",
        "GetTables",
        "GetColumns",
        "GetPrimaryKeys",
        "GetCrossReference",
        "CloseSession",
    ];
    if session_methods.contains(&method) {
        let session = guid_of(request.strukt(1));
        if !state.sessions.lock().unwrap().contains(&session) {
            return Struct::new().with(1, failure(4, "HY000", 0, "Invalid SessionHandle: SessionHandle [x]"));
        }
    }
    let new_operation = |columns: Vec<Col>, slow: bool, has_result_set: bool| {
        let mut next = state.next.lock().unwrap();
        *next += 1;
        let guid = handle(*next);
        state.operations.lock().unwrap().insert(
            guid.clone(),
            Operation {
                columns,
                offset: 0,
                polls: 0,
                slow,
                cancelled: false,
                has_result_set,
            },
        );
        Struct::new()
            .with(1, status(0))
            .with(2, op_handle(&guid, has_result_set))
    };
    match method {
        "ExecuteStatement" => {
            let sql = request.string(2).unwrap_or_default();
            state.statements.lock().unwrap().push(sql.clone());
            match result_for(&sql) {
                Some((columns, slow)) => new_operation(columns, slow, true),
                None => Struct::new().with(
                    1,
                    failure(
                        3,
                        "42S02",
                        10001,
                        "Error while compiling statement: FAILED: SemanticException [Error 10001]: Line 1:14 Table not found 'nosuch'",
                    ),
                ),
            }
        }
        "GetSchemas" | "GetTables" | "GetColumns" | "GetPrimaryKeys" | "GetCrossReference" => {
            new_operation(metadata(method, request), false, true)
        }
        "GetOperationStatus" => {
            let guid = guid_of(request.strukt(1));
            let mut operations = state.operations.lock().unwrap();
            let Some(op) = operations.get_mut(&guid) else {
                return Struct::new().with(1, failure(4, "HY000", 0, "Invalid OperationHandle"));
            };
            op.polls += 1;
            // RUNNING on the first poll; a slow statement until it is cancelled.
            let state_code = if op.cancelled {
                3
            } else if op.polls == 1 || op.slow {
                1
            } else {
                2
            };
            Struct::new().with(1, status(0)).with(2, T::I32(state_code))
        }
        "GetResultSetMetadata" => {
            let guid = guid_of(request.strukt(1));
            let operations = state.operations.lock().unwrap();
            let columns: Vec<T> = operations
                .get(&guid)
                .map(|op| {
                    op.columns
                        .iter()
                        .enumerate()
                        .map(|(i, c)| c.desc(i as i32 + 1))
                        .collect()
                })
                .unwrap_or_default();
            let schema = Struct::new().with(1, T::List(STRUCT, columns));
            Struct::new().with(1, status(0)).with(2, T::Struct(schema))
        }
        "FetchResults" => {
            let guid = guid_of(request.strukt(1));
            let max = request.i64(3).unwrap_or(1000).max(1) as usize;
            let mut operations = state.operations.lock().unwrap();
            let Some(op) = operations.get_mut(&guid) else {
                return Struct::new().with(1, failure(4, "HY000", 0, "Invalid OperationHandle"));
            };
            let total = op.columns.first().map_or(0, Col::len);
            let (from, to) = (op.offset.min(total), (op.offset + max).min(total));
            op.offset = to;
            let columns: Vec<T> = op.columns.iter().map(|c| c.slice(from, to)).collect();
            let rowset = Struct::new()
                .with(1, T::I64(from as i64))
                .with(2, T::List(STRUCT, vec![]))
                .with(3, T::List(STRUCT, columns));
            Struct::new()
                .with(1, status(0))
                .with(2, T::Bool(to < total))
                .with(3, T::Struct(rowset))
        }
        "CancelOperation" => {
            let guid = guid_of(request.strukt(1));
            if let Some(op) = state.operations.lock().unwrap().get_mut(&guid) {
                op.cancelled = true;
            }
            *state.cancelled.lock().unwrap() += 1;
            Struct::new().with(1, status(0))
        }
        "CloseOperation" => {
            state.operations.lock().unwrap().remove(&guid_of(request.strukt(1)));
            Struct::new().with(1, status(0))
        }
        "CloseSession" => Struct::new().with(1, status(0)),
        other => Struct::new().with(1, failure(3, "HY000", 0, &format!("unknown method {other}"))),
    }
}
