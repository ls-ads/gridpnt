//! Loopback CQL server (native protocol v4) for integration and conformance
//! tests: STARTUP, optional password login, catalog tables, paged results,
//! errors, and a query that never answers, so that cancel and timeout must
//! work by shutting the socket.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// A value only the server knows; it is in every error message.
pub const SERVER_SECRET: &str = "CANARY_CQL_SERVER_VALUE_7";

#[derive(Debug, Clone)]
pub struct Query {
    pub cql: String,
    pub page_size: i32,
    pub paging_state: Option<Vec<u8>>,
}

#[derive(Default)]
struct State {
    queries: Mutex<Vec<Query>>,
    /// SASL PLAIN tokens received.
    logins: Mutex<Vec<Vec<u8>>>,
    password: Mutex<Option<String>>,
    connections: AtomicUsize,
    /// Answer like YugabyteDB's YCQL: see `FakeCql::as_yugabyte`.
    yugabyte: AtomicBool,
    /// Amazon Keyspaces' SigV4 login: the key id, secret and region it
    /// checks signatures against.
    sigv4: Mutex<Option<(String, String, String)>>,
    /// Whether each signed login it checked was right.
    sigv4_checks: Mutex<Vec<bool>>,
}

/// The nonce the mock's SigV4 challenge carries.
pub const NONCE: &str = "0123456789abcdef0123456789abcdef";

pub struct FakeCql {
    pub port: u16,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeCql {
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
                        state.connections.fetch_add(1, Ordering::SeqCst);
                        thread::spawn(move || {
                            let _ = serve(stream, &state);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        FakeCql {
            port,
            state,
            stop,
            handle: Some(handle),
        }
    }

    /// Ask for this password (user `reader`) before anything else.
    pub fn require_password(&self, password: &str) {
        *self.state.password.lock().unwrap() = Some(password.into());
    }

    /// Answer like YugabyteDB's YCQL: its Cassandra-compatible release
    /// version and its own `system_platform` keyspace beside the others.
    pub fn as_yugabyte(&self) {
        self.state.yugabyte.store(true, Ordering::SeqCst);
    }

    /// Ask for Amazon Keyspaces' SigV4 login, and check each signed answer
    /// against these credentials with the mock's own SigV4 arithmetic.
    pub fn require_sigv4(&self, access_key: &str, secret: &str, region: &str) {
        *self.state.sigv4.lock().unwrap() = Some((access_key.into(), secret.into(), region.into()));
    }

    /// Whether each SigV4 answer the mock checked was correctly signed.
    pub fn sigv4_checks(&self) -> Vec<bool> {
        self.state.sigv4_checks.lock().unwrap().clone()
    }

    pub fn queries(&self) -> Vec<Query> {
        self.state.queries.lock().unwrap().clone()
    }

    pub fn logins(&self) -> Vec<Vec<u8>> {
        self.state.logins.lock().unwrap().clone()
    }

    pub fn connections(&self) -> usize {
        self.state.connections.load(Ordering::SeqCst)
    }
}

impl Drop for FakeCql {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve(mut stream: TcpStream, state: &State) -> std::io::Result<()> {
    // Windows Winsock inherits non-blocking mode from the listening socket.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    loop {
        let mut header = [0u8; 9];
        if read_all(&mut stream, &mut header).is_err() {
            return Ok(()); // The client went away (or cancel shut the socket).
        }
        let stream_id = [header[2], header[3]];
        let opcode = header[4];
        let length = u32::from_be_bytes(header[5..9].try_into().unwrap()) as usize;
        let mut body = vec![0u8; length];
        if read_all(&mut stream, &mut body).is_err() {
            return Ok(());
        }
        let sigv4 = state.sigv4.lock().unwrap().clone();
        let reply = match opcode {
            // Keyspaces names Cassandra's password authenticator, and the
            // client answers it with SigV4 instead.
            0x01 if sigv4.is_some() => (0x03, string("org.apache.cassandra.auth.PasswordAuthenticator")),
            0x0F if let Some((key, secret, region)) = &sigv4 => {
                let token = body.get(4..).unwrap_or_default();
                if token == b"SigV4\0\0" {
                    let challenge = format!("nonce={NONCE}");
                    let mut out = (challenge.len() as i32).to_be_bytes().to_vec();
                    out.extend_from_slice(challenge.as_bytes());
                    (0x0E, out)
                } else {
                    let right = check_sigv4(&String::from_utf8_lossy(token), key, secret, region);
                    state.sigv4_checks.lock().unwrap().push(right);
                    if right {
                        (0x10, (-1i32).to_be_bytes().to_vec())
                    } else {
                        (0x00, error(0x0100, "Authentication failure: SigV4 signature mismatch"))
                    }
                }
            }
            0x01 if state.password.lock().unwrap().is_some() => {
                (0x03, string("org.apache.cassandra.auth.PasswordAuthenticator"))
            }
            0x01 => (0x02, Vec::new()),
            0x0F => {
                let token = body.get(4..).unwrap_or_default().to_vec();
                state.logins.lock().unwrap().push(token.clone());
                let expected = state.password.lock().unwrap().clone().unwrap_or_default();
                if token == [b"\0reader\0".as_slice(), expected.as_bytes()].concat() {
                    (0x10, (-1i32).to_be_bytes().to_vec())
                } else {
                    (
                        0x00,
                        error(0x0100, "Provided username reader and/or password are incorrect"),
                    )
                }
            }
            0x07 => {
                let query = parse_query(&body);
                state.queries.lock().unwrap().push(query.clone());
                let special = if state.yugabyte.load(Ordering::SeqCst) {
                    yugabyte_answer(&query)
                } else {
                    None
                };
                match special.or_else(|| answer(&query)) {
                    Some(reply) => reply,
                    // Never answer: only cancel or a timeout ends this.
                    None => {
                        let mut sink = [0u8; 1];
                        let _ = stream.read(&mut sink);
                        return Ok(());
                    }
                }
            }
            other => (0x00, error(0x000A, &format!("unexpected opcode {other}"))),
        };
        let (opcode, body) = reply;
        let mut frame = vec![0x84, 0, stream_id[0], stream_id[1], opcode];
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(&body);
        stream.write_all(&frame)?;
    }
}

fn read_all(stream: &mut TcpStream, buf: &mut [u8]) -> std::io::Result<()> {
    let mut at = 0;
    while at < buf.len() {
        let n = stream.read(&mut buf[at..])?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        at += n;
    }
    Ok(())
}

fn parse_query(body: &[u8]) -> Query {
    let len = i32::from_be_bytes(body[0..4].try_into().unwrap()) as usize;
    let cql = String::from_utf8_lossy(&body[4..4 + len]).to_string();
    let mut at = 4 + len + 2; // consistency
    let flags = body[at];
    at += 1;
    let mut page_size = -1;
    if flags & 0x04 != 0 {
        page_size = i32::from_be_bytes(body[at..at + 4].try_into().unwrap());
        at += 4;
    }
    let paging_state = (flags & 0x08 != 0).then(|| {
        let n = i32::from_be_bytes(body[at..at + 4].try_into().unwrap()) as usize;
        body[at + 4..at + 4 + n].to_vec()
    });
    Query {
        cql,
        page_size,
        paging_state,
    }
}

/// Check a Keyspaces SigV4 answer (`signature=…,access_key=…,amzdate=…`)
/// for the mock's nonce, written apart from gridpnt's signer so the two
/// check each other.
fn check_sigv4(answer: &str, key: &str, secret: &str, region: &str) -> bool {
    use sha2::{Digest, Sha256};
    let field = |name: &str| {
        answer
            .split(',')
            .find_map(|part| part.strip_prefix(&format!("{name}=")))
            .unwrap_or_default()
            .to_string()
    };
    let (signature, amzdate) = (field("signature"), field("amzdate"));
    if field("access_key") != key || amzdate.len() != 24 {
        return false;
    }
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let hmac = |k: &[u8], data: &[u8]| -> Vec<u8> {
        let mut block = [0u8; 64];
        if k.len() > 64 {
            block[..32].copy_from_slice(&Sha256::digest(k));
        } else {
            block[..k.len()].copy_from_slice(k);
        }
        let inner: Vec<u8> = block.iter().map(|b| b ^ 0x36).chain(data.iter().copied()).collect();
        let inner = Sha256::digest(&inner);
        let outer: Vec<u8> = block.iter().map(|b| b ^ 0x5c).chain(inner.iter().copied()).collect();
        Sha256::digest(&outer).to_vec()
    };
    // 2020-06-09T22:41:51.226Z -> 20200609
    let day: String = amzdate[..10].chars().filter(|c| *c != '-').collect();
    let scope = format!("{day}/{region}/cassandra/aws4_request");
    let canonical = format!(
        "PUT\n/authenticate\nX-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential={key}%2F{}&X-Amz-Date={}&X-Amz-Expires=900\nhost:cassandra\n\nhost\n{}",
        scope.replace('/', "%2F"),
        amzdate.replace(':', "%3A"),
        hex(&Sha256::digest(NONCE.as_bytes()))
    );
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{amzdate}\n{scope}\n{}",
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let mut k = hmac(format!("AWS4{secret}").as_bytes(), day.as_bytes());
    for part in [region, "cassandra", "aws4_request"] {
        k = hmac(&k, part.as_bytes());
    }
    hex(&hmac(&k, to_sign.as_bytes())) == signature
}

fn string(text: &str) -> Vec<u8> {
    let mut out = (text.len() as u16).to_be_bytes().to_vec();
    out.extend_from_slice(text.as_bytes());
    out
}

fn error(code: i32, message: &str) -> Vec<u8> {
    let mut out = code.to_be_bytes().to_vec();
    out.extend_from_slice(&string(message));
    out
}

/// Type ids from the protocol.
const INT: u16 = 0x0009;
const TEXT: u16 = 0x000D;
const DOUBLE: u16 = 0x0007;
const BLOB: u16 = 0x0003;

/// A rows result: `columns` of (name, type), rows of optional cells, and an
/// optional paging state.
fn rows(columns: &[(&str, u16)], data: &[Vec<Option<Vec<u8>>>], paging_state: Option<&[u8]>) -> (u8, Vec<u8>) {
    let mut out = 2i32.to_be_bytes().to_vec();
    let flags: i32 = 0x0001 | if paging_state.is_some() { 0x0002 } else { 0 };
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&(columns.len() as i32).to_be_bytes());
    if let Some(state) = paging_state {
        out.extend_from_slice(&(state.len() as i32).to_be_bytes());
        out.extend_from_slice(state);
    }
    out.extend_from_slice(&string("ks"));
    out.extend_from_slice(&string("t"));
    for (name, ty) in columns {
        out.extend_from_slice(&string(name));
        out.extend_from_slice(&ty.to_be_bytes());
    }
    out.extend_from_slice(&(data.len() as i32).to_be_bytes());
    for row in data {
        for cell in row {
            match cell {
                Some(bytes) => {
                    out.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                    out.extend_from_slice(bytes);
                }
                None => out.extend_from_slice(&(-1i32).to_be_bytes()),
            }
        }
    }
    (0x08, out)
}

fn int(n: i32) -> Option<Vec<u8>> {
    Some(n.to_be_bytes().to_vec())
}

fn text(s: &str) -> Option<Vec<u8>> {
    Some(s.as_bytes().to_vec())
}

/// `n` integer rows, served in pages of the size asked for.
fn paged(query: &Query, n: i32) -> (u8, Vec<u8>) {
    let start = query
        .paging_state
        .as_ref()
        .map_or(0, |s| i32::from_be_bytes(s[..4].try_into().unwrap()));
    let size = if query.page_size > 0 { query.page_size } else { 5000 };
    let end = (start + size).min(n);
    let data: Vec<_> = (start..end).map(|i| vec![int(i)]).collect();
    let next = (end < n).then(|| end.to_be_bytes());
    rows(&[("i", INT)], &data, next.as_ref().map(|s| s.as_slice()))
}

/// YugabyteDB's own replies, where they differ from Cassandra's.
fn yugabyte_answer(query: &Query) -> Option<(u8, Vec<u8>)> {
    Some(match query.cql.trim() {
        "SELECT release_version FROM system.local" => {
            rows(&[("release_version", TEXT)], &[vec![text("3.9-SNAPSHOT")]], None)
        }
        "SELECT keyspace_name FROM system_schema.keyspaces" => rows(
            &[("keyspace_name", TEXT)],
            &[
                vec![text("system_platform")],
                vec![text("shop")],
                vec![text("system")],
                vec![text("system_schema")],
                vec![text("system_auth")],
                vec![text("sales")],
            ],
            None,
        ),
        _ => return None,
    })
}

fn answer(query: &Query) -> Option<(u8, Vec<u8>)> {
    let cql = query.cql.trim();
    Some(match cql {
        "SELECT 1" | "SELECT now() FROM system.local" => rows(&[("ok", INT)], &[vec![int(1)]], None),
        "SELECT keyspace_name FROM system_schema.keyspaces" => rows(
            &[("keyspace_name", TEXT)],
            &[
                vec![text("shop")],
                vec![text("system")],
                vec![text("system_auth")],
                vec![text("sales")],
            ],
            None,
        ),
        c if c.starts_with("SELECT table_name, comment FROM system_schema.tables WHERE keyspace_name = 'shop'") => {
            rows(
                &[("table_name", TEXT), ("comment", TEXT)],
                &[vec![text("people"), text("who")], vec![text("we\"ird"), text("")]],
                None,
            )
        }
        c if c.starts_with("SELECT table_name, comment FROM system_schema.tables") => rows(
            &[("table_name", TEXT), ("comment", TEXT)],
            &[vec![text("orders"), None]],
            None,
        ),
        c if c.starts_with("SELECT view_name FROM system_schema.views WHERE keyspace_name = 'shop'") => {
            rows(&[("view_name", TEXT)], &[vec![text("people_by_name")]], None)
        }
        c if c.starts_with("SELECT view_name FROM system_schema.views") => rows(&[("view_name", TEXT)], &[], None),
        c if c.starts_with("SELECT column_name, type, kind, position, clustering_order FROM system_schema.columns") => {
            rows(
                &[
                    ("column_name", TEXT),
                    ("type", TEXT),
                    ("kind", TEXT),
                    ("position", INT),
                    ("clustering_order", TEXT),
                ],
                &[
                    vec![text("name"), text("text"), text("regular"), int(-1), text("none")],
                    vec![
                        text("joined"),
                        text("timestamp"),
                        text("clustering"),
                        int(0),
                        text("desc"),
                    ],
                    vec![text("id"), text("int"), text("partition_key"), int(0), text("none")],
                    vec![
                        text("region"),
                        text("text"),
                        text("partition_key"),
                        int(1),
                        text("none"),
                    ],
                    vec![text("tags"), text("set<text>"), text("static"), int(-1), text("none")],
                ],
                None,
            )
        }
        "SELECT typed_sample" => rows(
            &[("i", INT), ("s", TEXT), ("r", DOUBLE), ("b", BLOB), ("n", TEXT)],
            &[vec![
                int(1),
                text("Ada"),
                Some(9.5f64.to_be_bytes().to_vec()),
                Some(vec![0xde, 0xad]),
                None,
            ]],
            None,
        ),
        "SELECT many_rows" => paged(query, 7),
        "SELECT exact_five" => paged(query, 5),
        "SELECT twelve_thousand" => paged(query, 12_000),
        "SELECT * FROM t WHERE v > 1 ALLOW FILTERING" => rows(&[("v", INT)], &[vec![int(2)]], None),
        "SELECT slow_query" => return None,
        _ => (
            0x00,
            error(0x2200, &format!("Undefined column in [{cql}] near {SERVER_SECRET}")),
        ),
    })
}
