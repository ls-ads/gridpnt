//! Loopback Firebird server (wire protocol 13 to 18) for integration and
//! conformance tests: an SRP login checked with gridpnt's own SRP code
//! playing the server, wire encryption with Arc4 or ChaCha, prepared
//! statements with column descriptions, rows in the packed format, blobs,
//! errors, a statement type check, and a query that never answers, so
//! cancel and timeout must work.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gridpnt::backend::firebird::bigint::BigUint;
use gridpnt::backend::firebird::crypt::{Arc4, ChaCha, StreamCipher};
use gridpnt::backend::firebird::srp::{Group, Plugin, ServerKey};

/// A value only the server knows; it is in every error it sends.
pub const SERVER_SECRET: &str = "CANARY_FIREBIRD_SERVER_VALUE_9";
pub const USER: &str = "READER";
pub const PASSWORD: &str = "fb-secret";
const SALT: &[u8] = b"9F3C1A2B4D5E6F708192A3B4C5D6E7F8091A2B3C4D5E6F708192A3B4C5D6E7F";

// Operation codes.
const OP_CONNECT: i32 = 1;
const OP_ACCEPT_DATA: i32 = 94;
const OP_COND_ACCEPT: i32 = 98;
const OP_REJECT: i32 = 4;
const OP_DISCONNECT: i32 = 6;
const OP_RESPONSE: i32 = 9;
const OP_ATTACH: i32 = 19;
const OP_DETACH: i32 = 21;
const OP_TRANSACTION: i32 = 29;
const OP_ROLLBACK: i32 = 31;
const OP_GET_SEGMENT: i32 = 36;
const OP_CLOSE_BLOB: i32 = 39;
const OP_INFO_BLOB: i32 = 43;
const OP_OPEN_BLOB2: i32 = 56;
const OP_ALLOCATE_STATEMENT: i32 = 62;
const OP_EXECUTE: i32 = 63;
const OP_FETCH: i32 = 65;
const OP_FETCH_RESPONSE: i32 = 66;
const OP_FREE_STATEMENT: i32 = 67;
const OP_PREPARE_STATEMENT: i32 = 68;
const OP_INFO_SQL: i32 = 70;
const OP_CONT_AUTH: i32 = 92;
const OP_CRYPT: i32 = 96;

// Error codes the mock sends.
const DSQL_ERROR: i32 = 335_544_569;
const SQLERR: i32 = 335_544_436;
const FIELD_ERR: i32 = 335_544_578;
const RANDOM: i32 = 335_544_382;
const TOKEN_UNKNOWN: i32 = 335_544_634;
const LOGIN: i32 = 335_544_472;
const CANCELLED: i32 = 335_544_794;
const STATEMENT_TIMEOUT: i32 = 335_545_129;
const WIRE_CRYPT_INCOMPATIBLE: i32 = 335_545_064;
const CONVERT_ERROR: i32 = 335_544_334;

// SQL types.
pub const SQL_VARYING: u32 = 448;
pub const SQL_TEXT: u32 = 452;
pub const SQL_DOUBLE: u32 = 480;
pub const SQL_FLOAT: u32 = 482;
pub const SQL_LONG: u32 = 496;
pub const SQL_SHORT: u32 = 500;
pub const SQL_TIMESTAMP: u32 = 510;
pub const SQL_BLOB: u32 = 520;
pub const SQL_TYPE_TIME: u32 = 560;
pub const SQL_TYPE_DATE: u32 = 570;
pub const SQL_INT64: u32 = 580;
pub const SQL_INT128: u32 = 32752;
pub const SQL_BOOLEAN: u32 = 32764;

/// How the server is set up.
#[derive(Clone)]
pub struct Options {
    /// The protocol version accepted (13 to 18), or 0 to reject the
    /// connection as an old server would.
    pub protocol: u32,
    /// The login plugin the server prefers.
    pub plugin: Plugin,
    /// Ciphers offered, in order (`ChaCha64`, `ChaCha`, `Arc4`).
    pub ciphers: Vec<&'static str>,
    /// `WireCrypt`: 0 disabled, 1 enabled, 2 required.
    pub wire_crypt: u32,
    /// Answer with the unencrypted login path whatever the client asked,
    /// as a server trying to avoid encryption would.
    pub skip_encryption: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            protocol: 17,
            plugin: Plugin::Srp256,
            ciphers: vec!["ChaCha64", "ChaCha", "Arc4"],
            wire_crypt: 2,
            skip_encryption: false,
        }
    }
}

#[derive(Default)]
struct State {
    connections: AtomicUsize,
    /// Every statement prepared.
    prepared: Mutex<Vec<String>>,
    /// The cipher each connection chose, if any.
    ciphers: Mutex<Vec<String>>,
    /// The statement timeout sent with each execute (protocol 16+).
    timeouts: Mutex<Vec<u32>>,
    /// Transaction parameter blocks received.
    tpbs: Mutex<Vec<Vec<u8>>>,
    /// Database parameter blocks received.
    dpbs: Mutex<Vec<Vec<u8>>>,
    /// Logins that failed.
    failed_logins: AtomicUsize,
    /// Fetch sizes asked for.
    fetches: Mutex<Vec<i32>>,
    /// Blob handles still open, and how many were opened in all.
    open_blobs: AtomicUsize,
    blobs_opened: AtomicUsize,
}

pub struct FakeFirebird {
    pub port: u16,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeFirebird {
    pub fn start() -> Self {
        Self::start_with(Options::default())
    }

    pub fn start_with(options: Options) -> Self {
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
                        let options = options.clone();
                        state.connections.fetch_add(1, Ordering::SeqCst);
                        thread::spawn(move || {
                            let _ = serve(stream, &state, &options);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        FakeFirebird {
            port,
            state,
            stop,
            handle: Some(handle),
        }
    }

    pub fn connections(&self) -> usize {
        self.state.connections.load(Ordering::SeqCst)
    }

    pub fn prepared(&self) -> Vec<String> {
        self.state.prepared.lock().unwrap().clone()
    }

    pub fn ciphers(&self) -> Vec<String> {
        self.state.ciphers.lock().unwrap().clone()
    }

    pub fn timeouts(&self) -> Vec<u32> {
        self.state.timeouts.lock().unwrap().clone()
    }

    pub fn tpbs(&self) -> Vec<Vec<u8>> {
        self.state.tpbs.lock().unwrap().clone()
    }

    pub fn dpbs(&self) -> Vec<Vec<u8>> {
        self.state.dpbs.lock().unwrap().clone()
    }

    pub fn failed_logins(&self) -> usize {
        self.state.failed_logins.load(Ordering::SeqCst)
    }

    pub fn fetches(&self) -> Vec<i32> {
        self.state.fetches.lock().unwrap().clone()
    }

    pub fn open_blobs(&self) -> usize {
        self.state.open_blobs.load(Ordering::SeqCst)
    }

    pub fn blobs_opened(&self) -> usize {
        self.state.blobs_opened.load(Ordering::SeqCst)
    }
}

impl Drop for FakeFirebird {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// The socket with the ciphers once wire encryption starts.
struct Conn {
    stream: TcpStream,
    receive: Option<Box<dyn StreamCipher>>,
    send: Option<Box<dyn StreamCipher>>,
}

impl Conn {
    fn read_exact(&mut self, buf: &mut [u8]) -> std::io::Result<()> {
        let mut at = 0;
        while at < buf.len() {
            let n = self.stream.read(&mut buf[at..])?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            at += n;
        }
        if let Some(cipher) = self.receive.as_mut() {
            cipher.apply(buf);
        }
        Ok(())
    }

    fn int(&mut self) -> std::io::Result<i32> {
        let mut b = [0u8; 4];
        self.read_exact(&mut b)?;
        Ok(i32::from_be_bytes(b))
    }

    fn bytes(&mut self) -> std::io::Result<Vec<u8>> {
        let len = self.int()? as u32 as usize;
        if len > 1 << 20 {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let mut out = vec![0u8; len + (4 - len % 4) % 4];
        self.read_exact(&mut out)?;
        out.truncate(len);
        Ok(out)
    }

    fn send(&mut self, mut bytes: Vec<u8>) -> std::io::Result<()> {
        if let Some(cipher) = self.send.as_mut() {
            cipher.apply(&mut bytes);
        }
        self.stream.write_all(&bytes)
    }
}

/// XDR for replies.
#[derive(Default)]
struct Out(Vec<u8>);

impl Out {
    fn int(&mut self, v: i32) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.int(b.len() as i32);
        self.0.extend_from_slice(b);
        self.0.extend(std::iter::repeat_n(0, (4 - b.len() % 4) % 4));
        self
    }

    fn raw(&mut self, b: &[u8]) -> &mut Self {
        self.0.extend_from_slice(b);
        self
    }
}

/// An `op_response` with `object`, `data` and a status vector of error
/// codes (none for success) with string arguments after the last.
fn response(object: i32, data: &[u8], codes: &[i32], args: &[&str]) -> Vec<u8> {
    let mut out = Out::default();
    out.int(OP_RESPONSE).int(object).raw(&[0; 8]).bytes(data);
    if codes.is_empty() {
        out.int(1).int(0);
    }
    for code in codes {
        out.int(1).int(*code);
    }
    for arg in args {
        out.int(2).bytes(arg.as_bytes());
    }
    out.int(0);
    out.0
}

fn ok(object: i32, data: &[u8]) -> Vec<u8> {
    response(object, data, &[], &[])
}

/// One output column.
#[derive(Clone)]
pub struct Col {
    pub name: &'static str,
    pub sql_type: u32,
    pub sub_type: i32,
    pub scale: i32,
    pub length: u32,
}

const fn col(name: &'static str, sql_type: u32, sub_type: i32, scale: i32, length: u32) -> Col {
    Col {
        name,
        sql_type,
        sub_type,
        scale,
        length,
    }
}

/// A value already in its wire form, or null.
type Cell = Option<Vec<u8>>;

fn int(v: i32) -> Cell {
    Some(v.to_be_bytes().to_vec())
}

fn long(v: i64) -> Cell {
    Some(v.to_be_bytes().to_vec())
}

fn double(v: f64) -> Cell {
    Some(v.to_be_bytes().to_vec())
}

fn varchar(text: &str) -> Cell {
    let mut out = Out::default();
    out.bytes(text.as_bytes());
    Some(out.0)
}

/// A fixed-length CHAR in UTF8: `chars * 4` bytes padded with spaces.
fn char_utf8(text: &str, chars: usize) -> Cell {
    let mut bytes = text.as_bytes().to_vec();
    bytes.resize(chars * 4, b' ');
    bytes.extend(std::iter::repeat_n(0, (4 - bytes.len() % 4) % 4));
    Some(bytes)
}

fn blob(id: u32) -> Cell {
    let mut out = vec![0u8; 4];
    out.extend_from_slice(&id.to_be_bytes());
    Some(out)
}

/// A result: columns, rows, the statement type and parameter count.
struct Canned {
    columns: Vec<Col>,
    rows: Vec<Vec<Cell>>,
    statement_type: i32,
    inputs: i32,
    /// Fail when executed, as a sort that divides by zero does.
    fails_on_open: bool,
}

fn select(columns: Vec<Col>, rows: Vec<Vec<Cell>>) -> Canned {
    Canned {
        columns,
        rows,
        statement_type: 1,
        inputs: 0,
        fails_on_open: false,
    }
}

/// What a statement answers, or `None` for one the server never finishes.
enum Answer {
    Rows(Canned),
    Error(Vec<i32>, Vec<String>),
    Slow,
}

/// Blob contents by id.
fn blob_content(id: u32) -> Vec<u8> {
    match id {
        1 => vec![0xDE, 0xAD],
        2 => "first note héllo".as_bytes().to_vec(),
        3 => "x".repeat(50_000).into_bytes(),
        n if n >= 100 => format!("row {} {SERVER_SECRET}", n - 100).into_bytes(),
        _ => Vec::new(),
    }
}

fn answer(sql: &str) -> Answer {
    let upper = sql.to_ascii_uppercase();
    let people = || {
        vec![
            col("ID", SQL_LONG, 0, 0, 4),
            col("NAME", SQL_VARYING, 4, 0, 200),
            col("SCORE", SQL_DOUBLE, 0, 0, 8),
            col("PHOTO", SQL_BLOB, 0, 0, 8),
            col("NOTHING", SQL_LONG, 0, 0, 4),
        ]
    };
    if upper.contains("FROM RDB$RELATIONS") {
        let cols = vec![
            col("TRIM", SQL_VARYING, 4, 0, 252),
            col("RDB$RELATION_TYPE", SQL_SHORT, 0, 0, 2),
            col("CAST", SQL_VARYING, 4, 0, 8000),
        ];
        return Answer::Rows(select(
            cols,
            vec![
                vec![varchar("ADULTS"), int(1), None],
                vec![varchar("PEOPLE"), int(0), varchar("who we know")],
                // A name created in quotes keeps its lower case.
                vec![varchar("people"), int(0), None],
                vec![varchar("we\"ird"), int(0), None],
            ],
        ));
    }
    if upper.contains("FROM RDB$RELATION_CONSTRAINTS") {
        let cols = vec![
            col("TRIM", SQL_VARYING, 4, 0, 252),
            col("TRIM", SQL_VARYING, 4, 0, 44),
            col("TRIM", SQL_VARYING, 4, 0, 252),
            col("TRIM", SQL_VARYING, 4, 0, 252),
        ];
        let rows = if sql.contains("'we\"ird'") {
            // A foreign key from `we"ird` to PEOPLE's primary key (CAT-004).
            vec![vec![
                varchar("Mixed Case"),
                varchar("FOREIGN KEY"),
                varchar("PEOPLE"),
                varchar("ID"),
            ]]
        } else if upper.contains("'PEOPLE'") {
            vec![vec![varchar("ID"), varchar("PRIMARY KEY"), None, None]]
        } else {
            Vec::new()
        };
        return Answer::Rows(select(cols, rows));
    }
    if upper.contains("FROM RDB$RELATION_FIELDS") {
        let cols = vec![
            col("TRIM", SQL_VARYING, 4, 0, 252),
            col("RDB$FIELD_TYPE", SQL_SHORT, 0, 0, 2),
            col("RDB$FIELD_SUB_TYPE", SQL_SHORT, 0, 0, 2),
            col("RDB$FIELD_LENGTH", SQL_SHORT, 0, 0, 2),
            col("RDB$FIELD_PRECISION", SQL_SHORT, 0, 0, 2),
            col("RDB$FIELD_SCALE", SQL_SHORT, 0, 0, 2),
            col("RDB$CHARACTER_LENGTH", SQL_SHORT, 0, 0, 2),
            col("RDB$CHARACTER_SET_ID", SQL_SHORT, 0, 0, 2),
            col("COALESCE", SQL_SHORT, 0, 0, 2),
            col("RDB$DIMENSIONS", SQL_SHORT, 0, 0, 2),
        ];
        let field = |name: &str,
                     kind: i32,
                     sub: i32,
                     len: i32,
                     precision: i32,
                     scale: i32,
                     chars: Option<i32>,
                     charset: i32,
                     not_null: i32| {
            vec![
                varchar(name),
                int(kind),
                int(sub),
                int(len),
                int(precision),
                int(scale),
                chars.and_then(int),
                int(charset),
                int(not_null),
                None,
            ]
        };
        let rows = if upper.contains("'PEOPLE'") {
            vec![
                field("ID", 8, 0, 4, 0, 0, None, 0, 1),
                field("NAME", 37, 0, 200, 0, 0, Some(50), 4, 1),
                field("SCORE", 27, 0, 8, 0, 0, None, 0, 0),
                field("PHOTO", 261, 0, 8, 0, 0, None, 0, 0),
                field("PRICE", 16, 1, 8, 18, -2, None, 0, 0),
            ]
        } else if sql.contains("'we\"ird'") {
            vec![field("Mixed Case", 8, 0, 4, 0, 0, None, 0, 0)]
        } else if sql.contains("'ADULTS'") {
            vec![field("ID", 8, 0, 4, 0, 0, None, 0, 0)]
        } else {
            Vec::new()
        };
        return Answer::Rows(select(cols, rows));
    }
    let one = |name: &'static str, n: i32| select(vec![col(name, SQL_LONG, 0, 0, 4)], vec![vec![int(n)]]);
    match sql.trim() {
        "SELECT 1 FROM RDB$DATABASE" | "SELECT 1" => Answer::Rows(one("CONSTANT", 1)),
        "SELECT typed_sample" => Answer::Rows(select(
            people(),
            vec![vec![int(1), varchar("Ada"), double(9.5), blob(1), None]],
        )),
        "SELECT many_rows" => Answer::Rows(select(
            vec![col("N", SQL_LONG, 0, 0, 4)],
            (1..=12).map(|n| vec![int(n)]).collect(),
        )),
        "SELECT twelve_thousand" => Answer::Rows(select(
            vec![col("N", SQL_LONG, 0, 0, 4)],
            (1..=12_000).map(|n| vec![int(n)]).collect(),
        )),
        "SELECT exact_five" => Answer::Rows(select(
            vec![col("N", SQL_LONG, 0, 0, 4)],
            (1..=5).map(|n| vec![int(n)]).collect(),
        )),
        "SELECT slow_query" => Answer::Slow,
        "SELECT all_types" => {
            let cols = vec![
                col("SMALL", SQL_SHORT, 0, 0, 2),
                col("BIG", SQL_INT64, 0, 0, 8),
                col("PRICE", SQL_INT64, 0, -2, 8),
                col("HUGE", SQL_INT128, 0, -3, 16),
                col("RATIO", SQL_FLOAT, 0, 0, 4),
                col("JOINED", SQL_TYPE_DATE, 0, 0, 4),
                col("WAKES", SQL_TYPE_TIME, 0, 0, 4),
                col("SEEN", SQL_TIMESTAMP, 0, 0, 8),
                col("ACTIVE", SQL_BOOLEAN, 0, 0, 1),
                col("CODE", SQL_TEXT, 4, 0, 20),
                col("TAG", SQL_TEXT, 1, 0, 4),
                col("NOTE", SQL_BLOB, 1, 0, 8),
                col("LONG_NOTE", SQL_BLOB, 1, 0, 8),
                col("DF", SQL_VARYING, 4, 0, 168),
            ];
            let mut huge = (-1234567i128).to_be_bytes().to_vec();
            huge.truncate(16);
            let time = ((7 * 3600 + 8 * 60 + 9) * 10_000 + 1234) as u32;
            let mut stamp = 60_436i32.to_be_bytes().to_vec();
            stamp.extend_from_slice(&time.to_be_bytes());
            Answer::Rows(select(
                cols,
                vec![vec![
                    int(-7),
                    long(i64::MAX),
                    long(12345),
                    Some(huge),
                    Some(1.1f32.to_be_bytes().to_vec()),
                    int(60_436),
                    Some(time.to_be_bytes().to_vec()),
                    Some(stamp),
                    Some(vec![1, 0, 0, 0]),
                    char_utf8("ab", 5),
                    Some(vec![1, 2, 3, 4]),
                    blob(2),
                    blob(3),
                    varchar("1E+30"),
                ]],
            ))
        }
        "SELECT blob_rows" => Answer::Rows(select(
            vec![col("N", SQL_LONG, 0, 0, 4), col("NOTE", SQL_BLOB, 1, 0, 8)],
            (0..150).map(|n| vec![int(n), blob(100 + n as u32)]).collect(),
        )),
        "SELECT fails_on_open" => Answer::Rows(Canned {
            fails_on_open: true,
            ..select(vec![col("N", SQL_LONG, 0, 0, 4)], Vec::new())
        }),
        "SELECT locked_rows" => Answer::Rows(Canned {
            statement_type: 12,
            ..select(people(), Vec::new())
        }),
        "SELECT with_param" => Answer::Rows(Canned {
            inputs: 1,
            ..select(people(), Vec::new())
        }),
        "SELECT bad_cast" => Answer::Error(vec![CONVERT_ERROR], vec![format!("{SERVER_SECRET}@example.com")]),
        "SELECT nope" => Answer::Error(
            vec![DSQL_ERROR, SQLERR, FIELD_ERR, RANDOM],
            vec![format!("NOPE {SERVER_SECRET}")],
        ),
        _ => Answer::Error(vec![DSQL_ERROR, TOKEN_UNKNOWN], vec![SERVER_SECRET.to_string()]),
    }
}

/// The description reply to a prepare.
fn describe(canned: &Canned) -> Vec<u8> {
    let mut info = vec![21, 4, 0];
    info.extend_from_slice(&canned.statement_type.to_le_bytes());
    info.extend_from_slice(&[5, 7, 4, 0]);
    info.extend_from_slice(&canned.inputs.to_le_bytes());
    // One end marker per parameter: nothing more was asked about them.
    info.extend(std::iter::repeat_n(8u8, canned.inputs as usize));
    info.extend_from_slice(&[4, 7, 4, 0]);
    info.extend_from_slice(&(canned.columns.len() as i32).to_le_bytes());
    for (i, c) in canned.columns.iter().enumerate() {
        let mut item = |tag: u8, value: &[u8]| {
            info.push(tag);
            info.extend_from_slice(&(value.len() as u16).to_le_bytes());
            info.extend_from_slice(value);
        };
        item(9, &(i as i32 + 1).to_le_bytes());
        item(11, &((c.sql_type | 1) as i32).to_le_bytes());
        item(12, &c.sub_type.to_le_bytes());
        item(13, &c.scale.to_le_bytes());
        item(14, &(c.length as i32).to_le_bytes());
        item(16, c.name.as_bytes());
        item(19, c.name.as_bytes());
        info.push(8);
    }
    info.push(1);
    info
}

/// One row in the packed format: the null bitmap, then the values.
fn row(cells: &[Cell]) -> Vec<u8> {
    let mut bitmap = vec![0u8; cells.len().div_ceil(8)];
    for (i, cell) in cells.iter().enumerate() {
        if cell.is_none() {
            bitmap[i / 8] |= 1 << (i % 8);
        }
    }
    bitmap.extend(std::iter::repeat_n(0, (4 - bitmap.len() % 4) % 4));
    for cell in cells.iter().flatten() {
        bitmap.extend_from_slice(cell);
    }
    bitmap
}

/// The SRP login: returns the session key and whether the client asked
/// for encryption, or `None` after refusing it.
fn serve(stream: TcpStream, state: &State, options: &Options) -> std::io::Result<()> {
    // Windows Winsock inherits non-blocking mode from the listening socket.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    let mut conn = Conn {
        stream,
        receive: None,
        send: None,
    };
    if conn.int()? != OP_CONNECT {
        return Ok(());
    }
    let _operation = conn.int()?;
    let _version = conn.int()?;
    let _arch = conn.int()?;
    let _file = conn.bytes()?;
    let count = conn.int()?;
    let user_id = conn.bytes()?;
    for _ in 0..count * 5 {
        conn.int()?;
    }
    if options.protocol == 0 {
        return conn.send(Out::default().int(OP_REJECT).0.clone());
    }
    // The login items: tag, length, value.
    let mut login = String::new();
    let mut client_plugin = String::new();
    let mut public_hex = String::new();
    let mut client_crypt = 1u32;
    let mut i = 0;
    while i + 2 <= user_id.len() {
        let (tag, len) = (user_id[i], user_id[i + 1] as usize);
        let value = user_id.get(i + 2..i + 2 + len).unwrap_or_default();
        match tag {
            9 => login = String::from_utf8_lossy(value).into_owned(),
            8 => client_plugin = String::from_utf8_lossy(value).into_owned(),
            7 => public_hex.push_str(&String::from_utf8_lossy(value.get(1..).unwrap_or_default())),
            11 => client_crypt = u32::from_le_bytes(value.try_into().unwrap_or([1, 0, 0, 0])),
            _ => {}
        }
        i += 2 + len;
    }
    let accepted = (0x8000u32 | options.protocol) as u16 as i16 as i32;
    // Client and server encryption levels must be compatible.
    if (client_crypt == 2 && options.wire_crypt == 0) || (client_crypt == 0 && options.wire_crypt == 2) {
        return conn.send(response(0, &[], &[WIRE_CRYPT_INCOMPATIBLE], &[]));
    }
    let encrypt = client_crypt > 0 && options.wire_crypt > 0;
    let account = login.to_ascii_uppercase();
    let password = if account == USER { PASSWORD } else { "no such user" };
    let group = Group::new();
    let server = ServerKey::new(group.verifier(&account, password, SALT), &[0x5A; 32]);
    let plugin = options.plugin;
    let mut data = if client_plugin == plugin.name() {
        server.data(SALT)
    } else {
        Vec::new()
    };
    let op = if encrypt && !options.skip_encryption {
        OP_COND_ACCEPT
    } else {
        OP_ACCEPT_DATA
    };
    let mut accept = Out::default();
    accept
        .int(op)
        .int(accepted)
        .int(1)
        .int(3)
        .bytes(&data)
        .bytes(plugin.name().as_bytes())
        .int(0)
        .bytes(&[]);
    conn.send(accept.0)?;

    let check_proof = |public_hex: &str, proof_hex: &str| -> Option<Vec<u8>> {
        let key = server.session_key(public_hex)?;
        let expected = server.expected_proof(plugin, &account, SALT, public_hex, &key)?;
        let given = BigUint::from_hex(proof_hex)?;
        (given == BigUint::from_bytes_be(&expected)).then_some(key)
    };

    let mut session_key = None;
    if encrypt {
        // op_cont_auth until the proof arrives.
        loop {
            if conn.int()? != OP_CONT_AUTH {
                return Ok(());
            }
            let answer = String::from_utf8_lossy(&conn.bytes()?).into_owned();
            let _name = conn.bytes()?;
            let _list = conn.bytes()?;
            let _keys = conn.bytes()?;
            if data.is_empty() {
                // The client's key for the plugin the server chose.
                public_hex = answer;
                data = server.data(SALT);
                let mut more = Out::default();
                more.int(OP_CONT_AUTH)
                    .bytes(&data)
                    .bytes(plugin.name().as_bytes())
                    .bytes(b"Srp256, Srp")
                    .bytes(&[]);
                conn.send(more.0)?;
                continue;
            }
            match check_proof(&public_hex, &answer) {
                Some(key) => {
                    session_key = Some(key);
                    break;
                }
                None => {
                    state.failed_logins.fetch_add(1, Ordering::SeqCst);
                    return conn.send(response(0, &[], &[LOGIN], &[]));
                }
            }
        }
        conn.send(ok(0, &key_list(&options.ciphers)))?;
        // op_crypt: the cipher named, then both directions switch.
        if conn.int()? != OP_CRYPT {
            return Ok(());
        }
        let name = String::from_utf8_lossy(&conn.bytes()?).into_owned();
        let _key_name = conn.bytes()?;
        let key = session_key.clone().unwrap_or_default();
        let (send, receive): (Box<dyn StreamCipher>, Box<dyn StreamCipher>) = match name.as_str() {
            "Arc4" => (Box::new(Arc4::new(&key)), Box::new(Arc4::new(&key))),
            "ChaCha64" => (
                Box::new(ChaCha::firebird(&key, &[8u8; 8]).unwrap()),
                Box::new(ChaCha::firebird(&key, &[8u8; 8]).unwrap()),
            ),
            "ChaCha" => (
                Box::new(ChaCha::firebird(&key, &chacha_iv()).unwrap()),
                Box::new(ChaCha::firebird(&key, &chacha_iv()).unwrap()),
            ),
            _ => return Ok(()),
        };
        state.ciphers.lock().unwrap().push(name);
        conn.send = Some(send);
        conn.receive = Some(receive);
        conn.send(ok(0, &[]))?;
    }

    // op_attach, finishing the login here on an unencrypted connection.
    if conn.int()? != OP_ATTACH {
        return Ok(());
    }
    let _db = conn.int()?;
    let _file = conn.bytes()?;
    let dpb = conn.bytes()?;
    state.dpbs.lock().unwrap().push(dpb.clone());
    if session_key.is_none() {
        let proof = dpb_item(&dpb, 84).map(|v| String::from_utf8_lossy(&v).into_owned());
        if proof.and_then(|p| check_proof(&public_hex, &p)).is_none() {
            state.failed_logins.fetch_add(1, Ordering::SeqCst);
            return conn.send(response(0, &[], &[LOGIN], &[]));
        }
    }
    conn.send(ok(1, &[]))?;
    session(&mut conn, state, options)
}

/// The requests of an attached connection.
fn session(conn: &mut Conn, state: &State, options: &Options) -> std::io::Result<()> {
    let mut statements: HashMap<i32, (Canned, usize)> = HashMap::new();
    let mut next_handle = 10;
    let mut timeout_ms = 0u32;
    let mut blobs: HashMap<i32, (Vec<u8>, usize)> = HashMap::new();
    loop {
        let op = match conn.int() {
            Ok(op) => op,
            Err(_) => return Ok(()), // The client went away (or cancel shut the socket).
        };
        match op {
            OP_TRANSACTION => {
                let _db = conn.int()?;
                state.tpbs.lock().unwrap().push(conn.bytes()?);
                next_handle += 1;
                conn.send(ok(next_handle, &[]))?;
            }
            OP_ALLOCATE_STATEMENT => {
                let _db = conn.int()?;
                next_handle += 1;
                conn.send(ok(next_handle, &[]))?;
            }
            OP_PREPARE_STATEMENT => {
                let _tr = conn.int()?;
                let stmt = conn.int()?;
                let _dialect = conn.int()?;
                let sql = String::from_utf8_lossy(&conn.bytes()?).into_owned();
                let _items = conn.bytes()?;
                let _buffer = conn.int()?;
                state.prepared.lock().unwrap().push(sql.clone());
                match answer(&sql) {
                    Answer::Rows(canned) => {
                        conn.send(ok(0, &describe(&canned)))?;
                        statements.insert(stmt, (canned, 0));
                    }
                    Answer::Slow => {
                        let canned = select(vec![col("N", SQL_LONG, 0, 0, 4)], Vec::new());
                        conn.send(ok(0, &describe(&canned)))?;
                        statements.insert(
                            stmt,
                            (
                                Canned {
                                    statement_type: -1,
                                    ..canned
                                },
                                0,
                            ),
                        );
                    }
                    Answer::Error(codes, args) => {
                        let args: Vec<&str> = args.iter().map(String::as_str).collect();
                        conn.send(response(0, &[], &codes, &args))?;
                    }
                }
            }
            OP_INFO_SQL => {
                let _stmt = conn.int()?;
                let _inc = conn.int()?;
                let _items = conn.bytes()?;
                let _buffer = conn.int()?;
                conn.send(ok(0, &[1]))?;
            }
            OP_EXECUTE => {
                let stmt = conn.int()?;
                let _tr = conn.int()?;
                let _blr = conn.bytes()?;
                let _msg = conn.int()?;
                let _messages = conn.int()?;
                if options.protocol >= 16 {
                    timeout_ms = conn.int()? as u32;
                    state.timeouts.lock().unwrap().push(timeout_ms);
                }
                if options.protocol >= 18 {
                    let _cursor_flags = conn.int()?;
                }
                if let Some(entry) = statements.get_mut(&stmt) {
                    entry.1 = 0;
                    if entry.0.fails_on_open {
                        // The cursor never opens, so the fetch fails too.
                        statements.remove(&stmt);
                        conn.send(response(0, &[], &[335_544_321, 335_544_778], &[]))?;
                        continue;
                    }
                }
                conn.send(ok(0, &[]))?;
            }
            OP_FETCH => {
                let stmt = conn.int()?;
                let _blr = conn.bytes()?;
                let _msg = conn.int()?;
                let count = conn.int()?;
                state.fetches.lock().unwrap().push(count);
                let Some((canned, at)) = statements.get_mut(&stmt) else {
                    conn.send(response(0, &[], &[DSQL_ERROR], &[]))?;
                    continue;
                };
                if canned.statement_type == -1 {
                    // Never answer: only cancel or a timeout ends this.
                    if options.protocol >= 16 && timeout_ms > 0 {
                        conn.stream
                            .set_read_timeout(Some(Duration::from_millis(u64::from(timeout_ms))))?;
                        let mut sink = [0u8; 1];
                        match conn.stream.read(&mut sink) {
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                                ) =>
                            {
                                conn.stream.set_read_timeout(Some(Duration::from_secs(20)))?;
                                conn.send(response(0, &[], &[CANCELLED, STATEMENT_TIMEOUT], &[]))?;
                                continue;
                            }
                            _ => return Ok(()),
                        }
                    }
                    conn.stream.set_read_timeout(None)?;
                    let mut sink = [0u8; 1];
                    let _ = conn.stream.read(&mut sink);
                    return Ok(());
                }
                let mut out = Vec::new();
                let mut sent = 0;
                while sent < count && *at < canned.rows.len() {
                    out.extend_from_slice(&OP_FETCH_RESPONSE.to_be_bytes());
                    out.extend_from_slice(&0i32.to_be_bytes());
                    out.extend_from_slice(&1i32.to_be_bytes());
                    out.extend_from_slice(&row(&canned.rows[*at]));
                    *at += 1;
                    sent += 1;
                }
                let end: i32 = if *at >= canned.rows.len() { 100 } else { 0 };
                out.extend_from_slice(&OP_FETCH_RESPONSE.to_be_bytes());
                out.extend_from_slice(&end.to_be_bytes());
                out.extend_from_slice(&0i32.to_be_bytes());
                conn.send(out)?;
            }
            OP_FREE_STATEMENT => {
                let stmt = conn.int()?;
                let _option = conn.int()?;
                statements.remove(&stmt);
                conn.send(ok(0, &[]))?;
            }
            OP_ROLLBACK => {
                let _tr = conn.int()?;
                conn.send(ok(0, &[]))?;
            }
            OP_OPEN_BLOB2 => {
                let _bpb = conn.bytes()?;
                let _tr = conn.int()?;
                let mut id = [0u8; 8];
                conn.read_exact(&mut id)?;
                let id = u32::from_be_bytes(id[4..8].try_into().unwrap());
                next_handle += 1;
                blobs.insert(next_handle, (blob_content(id), 0));
                state.open_blobs.fetch_add(1, Ordering::SeqCst);
                state.blobs_opened.fetch_add(1, Ordering::SeqCst);
                conn.send(ok(next_handle, &[]))?;
            }
            OP_INFO_BLOB => {
                let handle = conn.int()?;
                let _inc = conn.int()?;
                let _items = conn.bytes()?;
                let _buffer = conn.int()?;
                let total = blobs.get(&handle).map_or(0, |(content, _)| content.len());
                let mut info = vec![6, 4, 0];
                info.extend_from_slice(&(total as i32).to_le_bytes());
                info.push(1);
                conn.send(ok(0, &info))?;
            }
            OP_GET_SEGMENT => {
                let handle = conn.int()?;
                let length = conn.int()? as u32 as usize;
                let _segment = conn.bytes()?;
                let Some((content, at)) = blobs.get_mut(&handle) else {
                    conn.send(response(0, &[], &[RANDOM], &["bad blob"]))?;
                    continue;
                };
                let take = (content.len() - *at).min(length.saturating_sub(2)).min(32_000);
                let mut data = (take as u16).to_le_bytes().to_vec();
                data.extend_from_slice(&content[*at..*at + take]);
                *at += take;
                let status = if *at >= content.len() { 2 } else { 0 };
                conn.send(ok(status, &data))?;
            }
            OP_CLOSE_BLOB => {
                let handle = conn.int()?;
                if blobs.remove(&handle).is_some() {
                    state.open_blobs.fetch_sub(1, Ordering::SeqCst);
                }
                conn.send(ok(0, &[]))?;
            }
            OP_DETACH => {
                let _db = conn.int()?;
                conn.send(ok(0, &[]))?;
            }
            OP_DISCONNECT => return Ok(()),
            _ => return Ok(()),
        }
    }
}

/// Firebird's 16-byte IV for the `ChaCha` plugin: 12 random bytes, then a
/// zero counter.
fn chacha_iv() -> [u8; 16] {
    let mut iv = [6u8; 16];
    iv[12..].fill(0);
    iv
}

/// The key list sent after the login: the key type, the plugins, and each
/// ChaCha plugin's IV.
fn key_list(ciphers: &[&str]) -> Vec<u8> {
    let mut out = vec![0, 9];
    out.extend_from_slice(b"Symmetric");
    let plugins = ciphers.join(" ");
    out.push(1);
    out.push(plugins.len() as u8);
    out.extend_from_slice(plugins.as_bytes());
    for cipher in ciphers {
        let iv: &[u8] = match *cipher {
            "ChaCha64" => &[8u8; 8],
            "ChaCha" => &chacha_iv(),
            _ => continue,
        };
        let mut value = cipher.as_bytes().to_vec();
        value.push(0);
        value.extend_from_slice(iv);
        out.push(3);
        out.push(value.len() as u8);
        out.extend_from_slice(&value);
    }
    out
}

/// The value of a parameter block item.
pub fn dpb_item(dpb: &[u8], tag: u8) -> Option<Vec<u8>> {
    let mut i = 1;
    while i + 2 <= dpb.len() {
        let (t, len) = (dpb[i], dpb[i + 1] as usize);
        let value = dpb.get(i + 2..i + 2 + len)?;
        if t == tag {
            return Some(value.to_vec());
        }
        i += 2 + len;
    }
    None
}
