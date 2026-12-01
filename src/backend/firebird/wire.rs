//! A blocking client for Firebird's wire protocol, versions 13 to 18
//! (Firebird 3.0 to 5.0), over TCP with Firebird's own wire encryption.
//! (DB-054, D-042)
//!
//! A connection goes through these steps:
//!
//! 1. `op_connect` offers the protocol versions and starts an SRP login,
//!    sending the client's public key and the wire encryption level.
//! 2. The server answers with its salt and public key; the client sends
//!    its proof (`op_cont_auth`), and the server confirms and lists the
//!    ciphers it offers.
//! 3. `op_crypt` names a cipher; from then on every byte both ways is
//!    encrypted with a key derived from the SRP session key. The server's
//!    first encrypted reply is the proof that it knows the password's
//!    verifier: anyone else could not encrypt it.
//! 4. `op_attach` opens the database, asking for UTF-8 text.
//!
//! Each query then runs in its own read-only transaction: allocate a
//! statement, prepare it with a description of its columns, refuse it
//! unless the server says it is a plain SELECT, execute, fetch rows in
//! batches until one past the cap, read blobs, free the statement and roll
//! the transaction back. Requests that do not depend on each other's
//! replies are sent together to save round trips.
//!
//! The protocol has a cancel message, but a cancel that arrives after the
//! statement finished would cancel the next one instead. gridpnt shuts the
//! socket down instead; the server stops the statement when it sees the
//! connection go, and the next query connects again. On Firebird 4 and 5
//! (protocol 16 and later) the statement also carries the server's own
//! timeout, which ends it and leaves the connection usable.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use super::crypt::{Arc4, ChaCha, StreamCipher};
use super::srp::{self, ClientKey, Plugin};
use super::status;
use super::types::{self, Cell, Column, Description};
use super::xdr::{self, Failure, Outcome, Packet, Slice, Source};
use crate::backend::{ResultSet, Value};

// Operation codes.
const OP_CONNECT: i32 = 1;
const OP_ACCEPT: i32 = 3;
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
const OP_DUMMY: i32 = 71;
const OP_CONT_AUTH: i32 = 92;
const OP_ACCEPT_DATA: i32 = 94;
const OP_CRYPT: i32 = 96;
const OP_CRYPT_KEY_CALLBACK: i32 = 97;
const OP_COND_ACCEPT: i32 = 98;

/// Protocol versions offered: 13 (Firebird 3) to 18 (Firebird 5).
const PROTOCOLS: std::ops::RangeInclusive<u32> = 13..=18;
/// The statement timeout travels with `op_execute` from protocol 16.
const PROTOCOL_STATEMENT_TIMEOUT: u32 = 16;
/// Cursor flags travel with `op_execute` from protocol 18.
const PROTOCOL_CURSOR_FLAGS: u32 = 18;
const CONNECT_VERSION3: i32 = 3;
const ARCH_GENERIC: i32 = 1;
/// Requests and replies strictly in turn: no deferred replies (which the
/// "lazy" type would allow) and no compression.
const PTYPE_BATCH_SEND: i32 = 3;

// Login data items in `op_connect`.
const CNCT_SPECIFIC_DATA: u8 = 7;
const CNCT_PLUGIN_NAME: u8 = 8;
const CNCT_LOGIN: u8 = 9;
const CNCT_PLUGIN_LIST: u8 = 10;
const CNCT_CLIENT_CRYPT: u8 = 11;
const CNCT_USER_VERIFICATION: u8 = 6;
const PLUGIN_LIST: &[u8] = b"Srp256, Srp";
/// Wire encryption levels the client asks for.
const WIRE_CRYPT_DISABLED: u32 = 0;
const WIRE_CRYPT_REQUIRED: u32 = 2;

// Database parameter block items.
const DPB_VERSION1: u8 = 1;
const DPB_USER_NAME: u8 = 28;
const DPB_LC_CTYPE: u8 = 48;
const DPB_SQL_ROLE_NAME: u8 = 60;
const DPB_PROCESS_NAME: u8 = 74;
const DPB_UTF8_FILENAME: u8 = 77;
const DPB_SPECIFIC_AUTH_DATA: u8 = 84;
const DPB_AUTH_PLUGIN_LIST: u8 = 85;
const DPB_AUTH_PLUGIN_NAME: u8 = 86;
const DPB_SET_BIND: u8 = 93;
/// Firebird 4's DECFLOAT and time zone types arrive as the server's own
/// text, which is exact and keeps the zone's name.
const SET_BIND: &[u8] = b"DECFLOAT TO VARCHAR;TIME ZONE TO VARCHAR";

// Transaction parameter block: version 3, read only, read committed with
// record versions (never waits for writers), no waiting on locks.
const TPB_READ_ONLY: &[u8] = &[3, 8, 15, 17, 7];

// Statement types (isc_info_sql_stmt_*).
const STMT_SELECT: i32 = 1;
const DSQL_DROP: i32 = 2;
const SQL_DIALECT_3: i32 = 3;
const INFO_BUFFER: i32 = 65_535;

// Wire encryption key list items.
const TAG_KEY_TYPE: u8 = 0;
const TAG_KEY_PLUGINS: u8 = 1;
const TAG_PLUGIN_SPECIFIC: u8 = 3;

// Blob reading.
const BLOB_INFO_TOTAL_LENGTH: u8 = 6;
/// The most blob handles open at once while reading a batch of rows.
const BLOB_BATCH: usize = 64;
/// The largest segment buffer the protocol allows.
const SEGMENT_BUFFER: usize = 65_535;

/// Rows asked for in one fetch: at most this many bytes of them, counting
/// every text column at its declared width (they travel at their actual
/// length, so a batch is usually much smaller), and at most 1,000 rows.
const FETCH_BYTES: usize = 4 * 1024 * 1024;
const FETCH_MAX_ROWS: usize = 1000;
/// `op_fetch_response` status for the end of the rows.
const FETCH_END: i32 = 100;

/// Where and how to connect. Holds the password only in memory.
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: Option<String>,
    pub role: Option<String>,
    /// Off only for a server on this machine, by explicit setting.
    pub wire_crypt: bool,
}

/// What one query may use and where its result stops.
pub struct Request<'a> {
    pub sql: &'a str,
    pub row_cap: usize,
    /// Bytes of cell data kept before the result is cut short.
    pub byte_limit: usize,
    /// Text read from a text blob before it is shown cut short.
    pub blob_text_limit: usize,
    /// The server's own statement timeout, where the protocol carries it.
    pub timeout: Duration,
    pub deadline: Instant,
}

/// The socket with its read buffer and the cipher of each direction.
struct Stream {
    socket: TcpStream,
    buffer: Vec<u8>,
    start: usize,
    end: usize,
    receive: Option<Box<dyn StreamCipher>>,
    send: Option<Box<dyn StreamCipher>>,
    deadline: Instant,
}

impl Stream {
    fn new(socket: TcpStream, deadline: Instant) -> Self {
        Stream {
            socket,
            buffer: vec![0; 64 * 1024],
            start: 0,
            end: 0,
            receive: None,
            send: None,
            deadline,
        }
    }

    fn write(&mut self, mut bytes: Vec<u8>) -> Outcome<()> {
        if let Some(cipher) = self.send.as_mut() {
            cipher.apply(&mut bytes);
        }
        let wait = remaining(self.deadline)?;
        self.socket.set_write_timeout(Some(wait)).map_err(io_failure)?;
        self.socket.write_all(&bytes).map_err(io_failure)?;
        self.socket.flush().map_err(io_failure)
    }

    /// Read more from the socket, waiting no longer than the deadline, and
    /// decrypt it as it arrives so the keystream stays in step.
    fn fill(&mut self) -> Outcome<()> {
        let wait = remaining(self.deadline)?;
        self.socket.set_read_timeout(Some(wait)).map_err(io_failure)?;
        let n = self.socket.read(&mut self.buffer).map_err(io_failure)?;
        if n == 0 {
            return Err(Failure::broken("Firebird closed the connection"));
        }
        if let Some(cipher) = self.receive.as_mut() {
            cipher.apply(&mut self.buffer[..n]);
        }
        self.start = 0;
        self.end = n;
        Ok(())
    }

    /// Start encrypting both ways. Nothing unread may be waiting, since it
    /// was sent before the switch.
    fn encrypt(&mut self, send: Box<dyn StreamCipher>, receive: Box<dyn StreamCipher>) -> Outcome<()> {
        if self.start != self.end {
            return Err(Failure::broken("Firebird sent data before wire encryption started"));
        }
        self.send = Some(send);
        self.receive = Some(receive);
        Ok(())
    }
}

impl Source for Stream {
    fn read_into(&mut self, out: &mut [u8]) -> Outcome<()> {
        let mut filled = 0;
        while filled < out.len() {
            if self.start == self.end {
                self.fill()?;
            }
            let n = (self.end - self.start).min(out.len() - filled);
            out[filled..filled + n].copy_from_slice(&self.buffer[self.start..self.start + n]);
            self.start += n;
            filled += n;
        }
        Ok(())
    }
}

/// A generic reply: an object handle, a blob id and data.
struct Reply {
    object: i32,
    data: Vec<u8>,
}

/// One open connection with a database attached.
pub struct Connection {
    stream: Stream,
    protocol: u32,
    database: i32,
    /// The wire cipher in use, or `None` for an unencrypted loopback
    /// connection.
    pub cipher: Option<&'static str>,
    attached: bool,
    /// Set when a reply was left half read, so nothing more can be sent.
    broken: bool,
}

/// The SRP login in progress: the key sent first and the session key once
/// the server's data has been answered.
struct Login {
    key: ClientKey,
    account: String,
    password: Option<String>,
    session_key: Option<Vec<u8>>,
}

impl Login {
    /// What to send for the server's `data` under `plugin`: the public key
    /// when the server asks for it (no data, as when it chose a different
    /// plugin than the client offered), otherwise the proof, as hex text.
    fn answer(&mut self, plugin_name: &[u8], data: &[u8]) -> Outcome<(Plugin, String)> {
        let plugin = Plugin::from_name(plugin_name).ok_or_else(|| {
            Failure::broken(format!(
                "Firebird asked for the {} login, but gridpnt supports only Srp256 and Srp",
                String::from_utf8_lossy(plugin_name)
            ))
        })?;
        if data.is_empty() {
            return Ok((plugin, self.key.public_hex()));
        }
        let password = self
            .password
            .as_deref()
            .ok_or_else(|| Failure::broken("Firebird asks for a password: set ISC_PASSWORD or FIREBIRD_PASSWORD"))?;
        let proof = self
            .key
            .prove(plugin, &self.account, password, data)
            .map_err(Failure::Broken)?;
        self.session_key = Some(proof.session_key);
        Ok((plugin, hex_upper(&proof.proof)))
    }
}

/// How the handshake ended.
enum Handshake {
    /// Logged in (with encryption started, if asked for); the login data,
    /// if any, still to send with the attach request.
    Done(Option<(Plugin, String)>),
    /// Without encryption the login finishes in the attach request, which
    /// cannot carry a public key; the server chose another plugin than the
    /// one offered, so connect again offering that one.
    Offer(Plugin),
}

impl Connection {
    /// Connect, log in, start wire encryption and attach the database.
    pub fn open(target: &Target, deadline: Instant) -> Outcome<Self> {
        match Self::open_offering(target, deadline, Plugin::Srp256)? {
            Ok(connection) => Ok(connection),
            Err(plugin) => match Self::open_offering(target, deadline, plugin)? {
                Ok(connection) => Ok(connection),
                Err(_) => Err(Failure::broken("Firebird kept asking for another login plugin")),
            },
        }
    }

    /// `open` offering `plugin` first; `Err` names the plugin to offer instead.
    fn open_offering(target: &Target, deadline: Instant, plugin: Plugin) -> Outcome<std::result::Result<Self, Plugin>> {
        let socket = connect(target, deadline)?;
        if !target.wire_crypt {
            let peer = socket.peer_addr().map_err(io_failure)?;
            if !peer.ip().is_loopback() {
                return Err(Failure::broken(format!(
                    "refusing an unencrypted connection to {peer}: `wire_crypt = off` is only for a Firebird server on this machine"
                )));
            }
        }
        let mut connection = Connection {
            stream: Stream::new(socket, deadline),
            protocol: 0,
            database: 0,
            cipher: None,
            attached: false,
            broken: false,
        };
        let mut login = Login {
            key: ClientKey::generate().map_err(Failure::Broken)?,
            account: srp::account_name(&target.user),
            password: target.password.clone(),
            session_key: None,
        };
        let dpb_auth = match connection.handshake(target, &mut login, plugin)? {
            Handshake::Done(dpb_auth) => dpb_auth,
            Handshake::Offer(other) if other != plugin => return Ok(Err(other)),
            Handshake::Offer(_) => {
                return Err(Failure::broken("Firebird did not accept the login plugin it asked for"));
            }
        };
        connection.attach(target, &mut login, dpb_auth)?;
        Ok(Ok(connection))
    }

    /// Steps 1 to 3: protocol, login and wire encryption, offering `offered`.
    fn handshake(&mut self, target: &Target, login: &mut Login, offered: Plugin) -> Outcome<Handshake> {
        let crypt_level = if target.wire_crypt {
            WIRE_CRYPT_REQUIRED
        } else {
            WIRE_CRYPT_DISABLED
        };
        let identification = user_identification(&target.user, offered, &login.key.public_hex(), crypt_level)
            .map_err(Failure::Broken)?;
        let mut packet = Packet::new(OP_CONNECT);
        packet
            .int(OP_ATTACH)
            .int(CONNECT_VERSION3)
            .int(ARCH_GENERIC)
            .bytes(target.database.as_bytes())
            .int(PROTOCOLS.count() as i32)
            .bytes(&identification);
        for (weight, version) in PROTOCOLS.enumerate() {
            // The version has its top bit set to tell Firebird from
            // InterBase; XDR carries it widened with its sign.
            packet
                .int(i32::from((0x8000 | version) as u16 as i16))
                .int(ARCH_GENERIC)
                .int(0)
                .int(PTYPE_BATCH_SEND)
                .int(2 * (weight as i32 + 1));
        }
        self.stream.write(packet.finish())?;

        let op = self.read_op()?;
        match op {
            OP_REJECT => {
                return Err(Failure::broken(format!(
                    "the server at {}:{} does not speak Firebird's wire protocol 13 or later: gridpnt supports Firebird 3, 4 and 5",
                    target.host, target.port
                )));
            }
            OP_RESPONSE => {
                self.reply_body()?;
                return Err(Failure::broken("Firebird refused the connection without saying why"));
            }
            OP_ACCEPT => {
                return Err(Failure::broken(
                    "Firebird accepted the connection without an SRP login, so there is no key to encrypt it with",
                ));
            }
            OP_ACCEPT_DATA | OP_COND_ACCEPT => {}
            other => return Err(unexpected(other)),
        }
        let version = self.stream.int()? as u32 & 0xFFFF;
        let _architecture = self.stream.int()?;
        let _accept_type = self.stream.int()?;
        let mut data = self.stream.bytes()?;
        let mut plugin = self.stream.bytes()?;
        let authenticated = self.stream.int()? != 0;
        let mut keys = self.stream.bytes()?;
        if version & 0x8000 == 0 || !PROTOCOLS.contains(&(version & 0x7FFF)) {
            return Err(Failure::broken(format!(
                "Firebird chose protocol {} which gridpnt did not offer",
                version & 0x7FFF
            )));
        }
        self.protocol = version & 0x7FFF;

        if op == OP_ACCEPT_DATA {
            // A server asked for encryption answers op_cond_accept; this
            // reply is the unencrypted path, which must not be followed.
            if target.wire_crypt {
                return Err(Failure::broken(
                    "Firebird did not start wire encryption, which gridpnt requires (set `wire_crypt = off` only for a server on this machine)",
                ));
            }
            // The login, if not yet complete, finishes with the attach
            // request.
            if authenticated {
                return Ok(Handshake::Done(None));
            }
            if data.is_empty()
                && let Some(chosen) = Plugin::from_name(&plugin)
            {
                return Ok(Handshake::Offer(chosen));
            }
            return login.answer(&plugin, &data).map(|answer| Handshake::Done(Some(answer)));
        }

        // op_cond_accept: answer until the server confirms the login.
        let mut confirmed = authenticated;
        for _ in 0..4 {
            if confirmed {
                break;
            }
            let (chosen, answer) = login.answer(&plugin, &data)?;
            self.send_cont_auth(chosen, &answer)?;
            match self.read_op()? {
                OP_CONT_AUTH => {
                    data = self.stream.bytes()?;
                    plugin = self.stream.bytes()?;
                    let _list = self.stream.bytes()?;
                    let _keys = self.stream.bytes()?;
                }
                OP_RESPONSE => {
                    keys = self.reply_body()?.data;
                    confirmed = true;
                }
                other => return Err(unexpected(other)),
            }
        }
        if !confirmed {
            return Err(Failure::broken("Firebird asked for more login steps than SRP needs"));
        }
        if !target.wire_crypt {
            return Ok(Handshake::Done(None));
        }
        let session_key = login
            .session_key
            .clone()
            .ok_or_else(|| Failure::broken("Firebird finished the login without an SRP key to encrypt with"))?;
        self.start_encryption(&keys, &session_key)?;
        Ok(Handshake::Done(None))
    }

    fn send_cont_auth(&mut self, plugin: Plugin, answer: &str) -> Outcome<()> {
        let mut packet = Packet::new(OP_CONT_AUTH);
        packet
            .bytes(answer.as_bytes())
            .bytes(plugin.name().as_bytes())
            .bytes(PLUGIN_LIST)
            .bytes(&[]);
        self.stream.write(packet.finish())
    }

    /// Step 3: name a cipher from the server's list, switch both directions
    /// to it, and read the server's first encrypted reply.
    fn start_encryption(&mut self, keys: &[u8], session_key: &[u8]) -> Outcome<()> {
        let choice = choose_cipher(keys, session_key)?;
        let mut packet = Packet::new(OP_CRYPT);
        packet.bytes(choice.name.as_bytes()).bytes(b"Symmetric");
        self.stream.write(packet.finish())?;
        self.stream.encrypt(choice.send, choice.receive)?;
        // Someone without the password's verifier cannot encrypt this.
        match self.read_op() {
            Ok(OP_RESPONSE) => {}
            Ok(_) | Err(Failure::Broken(_)) => {
                return Err(Failure::broken(format!(
                    "Firebird's first reply encrypted with {} could not be read: the server dropped the connection or did not derive the same key",
                    choice.name
                )));
            }
            Err(other) => return Err(other),
        }
        self.reply_body()?;
        self.cipher = Some(choice.name);
        Ok(())
    }

    /// Step 4: attach the database, finishing the login here when the
    /// server asked for it.
    fn attach(&mut self, target: &Target, login: &mut Login, auth: Option<(Plugin, String)>) -> Outcome<()> {
        let mut dpb = vec![DPB_VERSION1];
        let mut put = |tag: u8, value: &[u8]| xdr::put_item(&mut dpb, tag, value).map_err(Failure::Broken);
        put(DPB_LC_CTYPE, b"UTF8")?;
        put(DPB_USER_NAME, target.user.as_bytes())?;
        put(DPB_UTF8_FILENAME, &[])?;
        put(DPB_PROCESS_NAME, b"gridpnt")?;
        if let Some(role) = &target.role {
            // The server takes the role exactly as sent, so fold it as SQL
            // folds a name: upper case unless written in double quotes.
            put(DPB_SQL_ROLE_NAME, srp::account_name(role).as_bytes())?;
        }
        if let Some((plugin, answer)) = &auth {
            put(DPB_AUTH_PLUGIN_NAME, plugin.name().as_bytes())?;
            put(DPB_AUTH_PLUGIN_LIST, PLUGIN_LIST)?;
            put(DPB_SPECIFIC_AUTH_DATA, answer.as_bytes())?;
        }
        // Only Firebird 4 and later know these types and this item.
        if self.protocol >= PROTOCOL_STATEMENT_TIMEOUT {
            put(DPB_SET_BIND, SET_BIND)?;
        }
        let mut packet = Packet::new(OP_ATTACH);
        packet.int(0).bytes(target.database.as_bytes()).bytes(&dpb);
        self.stream.write(packet.finish())?;
        // Without wire encryption the server may still ask for more login
        // steps here.
        for _ in 0..4 {
            match self.read_op()? {
                OP_RESPONSE => {
                    self.database = self.reply_body()?.object;
                    self.attached = true;
                    return Ok(());
                }
                OP_CONT_AUTH => {
                    let data = self.stream.bytes()?;
                    let plugin = self.stream.bytes()?;
                    let _list = self.stream.bytes()?;
                    let _keys = self.stream.bytes()?;
                    let (chosen, answer) = login.answer(&plugin, &data)?;
                    self.send_cont_auth(chosen, &answer)?;
                }
                other => return Err(unexpected(other)),
            }
        }
        Err(Failure::broken("Firebird asked for more login steps than SRP needs"))
    }

    /// The socket, so cancel can shut it down from another thread.
    pub fn socket(&self) -> io::Result<TcpStream> {
        self.stream.socket.try_clone()
    }

    /// Whether the server can stop statements itself (Firebird 4 and later).
    pub fn has_statement_timeout(&self) -> bool {
        self.protocol >= PROTOCOL_STATEMENT_TIMEOUT
    }

    pub fn protocol(&self) -> u32 {
        self.protocol
    }

    /// Run one statement in its own read-only transaction.
    pub fn query(&mut self, request: &Request) -> Outcome<ResultSet> {
        self.stream.deadline = request.deadline;
        let outcome = self.query_in_transaction(request);
        if let Err(Failure::Broken(_)) = &outcome {
            self.broken = true;
        }
        outcome
    }

    fn query_in_transaction(&mut self, request: &Request) -> Outcome<ResultSet> {
        // A transaction and a statement handle, asked for together.
        let mut transaction = Packet::new(OP_TRANSACTION);
        transaction.int(self.database).bytes(TPB_READ_ONLY);
        let mut allocate = Packet::new(OP_ALLOCATE_STATEMENT);
        allocate.int(self.database);
        self.write_all(&mut [transaction, allocate])?;
        let tr = self.reply();
        let stmt = self.reply();
        let (tr, stmt) = match (tr, stmt) {
            (Ok(tr), Ok(stmt)) => (tr.object, stmt.object),
            (Err(e), Ok(stmt)) => return Err(self.cleanup_after(e, Some(stmt.object), None)),
            (Ok(tr), Err(e)) => return Err(self.cleanup_after(e, None, Some(tr.object))),
            (Err(e), Err(_)) => return Err(e),
        };
        let outcome = self.run_statement(tr, stmt, request);
        if let Err(Failure::Broken(_)) = outcome {
            return outcome;
        }
        // Free the statement and end the transaction whatever happened; an
        // error while doing so matters only if the statement succeeded.
        match (outcome, self.finish(Some(stmt), Some(tr))) {
            (_, Err(Failure::Broken(e))) => Err(Failure::Broken(e)),
            (Ok(result), Ok(())) => Ok(result),
            (Ok(_), Err(e)) | (Err(e), _) => Err(e),
        }
    }

    /// Free what was allocated before `error`, which is what the caller
    /// sees unless the connection broke meanwhile.
    fn cleanup_after(&mut self, error: Failure, stmt: Option<i32>, tr: Option<i32>) -> Failure {
        match self.finish(stmt, tr) {
            Err(Failure::Broken(broken)) => Failure::Broken(broken),
            _ => error,
        }
    }

    /// Drop the statement and roll the transaction back, sent together.
    fn finish(&mut self, stmt: Option<i32>, tr: Option<i32>) -> Outcome<()> {
        let mut packets = Vec::new();
        if let Some(stmt) = stmt {
            let mut free = Packet::new(OP_FREE_STATEMENT);
            free.int(stmt).int(DSQL_DROP);
            packets.push(free);
        }
        if let Some(tr) = tr {
            let mut rollback = Packet::new(OP_ROLLBACK);
            rollback.int(tr);
            packets.push(rollback);
        }
        let count = packets.len();
        self.write_all(&mut packets)?;
        let mut first_error = None;
        for _ in 0..count {
            if let Err(e) = self.reply() {
                if let Failure::Broken(_) = e {
                    return Err(e);
                }
                first_error.get_or_insert(e);
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn run_statement(&mut self, tr: i32, stmt: i32, request: &Request) -> Outcome<ResultSet> {
        let description = self.prepare(tr, stmt, request.sql)?;
        if description.statement_type != STMT_SELECT {
            return Err(Failure::Refused(refusal(description.statement_type)));
        }
        if description.inputs > 0 {
            return Err(Failure::Refused(
                "the statement has ? parameters, which gridpnt does not send: write the values into the statement"
                    .into(),
            ));
        }
        if let Some(column) = description.columns.iter().find(|c| !c.is_supported()) {
            return Err(Failure::Refused(format!(
                "column {} has a type gridpnt cannot read ({})",
                column.name,
                column.type_name()
            )));
        }
        let columns = description.columns;

        // Execute and ask for the first rows in one go.
        let mut execute = Packet::new(OP_EXECUTE);
        execute.int(stmt).int(tr).bytes(&[]).int(0).int(0);
        if self.protocol >= PROTOCOL_STATEMENT_TIMEOUT {
            execute.uint(request.timeout.as_millis().clamp(1, u128::from(u32::MAX)) as u32);
        }
        if self.protocol >= PROTOCOL_CURSOR_FLAGS {
            execute.uint(0);
        }
        let blr = types::output_blr(&columns);
        let row_size: usize = columns.iter().map(Column::wire_size).sum::<usize>().max(1);
        let batch = |kept: usize| {
            (FETCH_BYTES / row_size)
                .clamp(1, FETCH_MAX_ROWS)
                .min(request.row_cap + 1 - kept)
                .max(1)
        };
        let fetch = |count: usize| {
            let mut p = Packet::new(OP_FETCH);
            p.int(stmt).bytes(&blr).int(0).int(count as i32);
            p
        };
        self.write_all(&mut [execute, fetch(batch(0))])?;
        if let Err(e) = self.reply() {
            // The fetch sent with it is answered too (with an error, as no
            // cursor opened); read that answer so the next request is in
            // step.
            if !matches!(e, Failure::Broken(_))
                && let Err(Failure::Broken(broken)) = self.fetch_batch(&columns)
            {
                return Err(Failure::Broken(broken));
            }
            return Err(e);
        }

        let mut rows: Vec<Vec<Cell>> = Vec::new();
        let mut bytes = 0usize;
        let mut truncated = false;
        loop {
            let (end, batch_rows) = self.fetch_batch(&columns)?;
            for row in batch_rows {
                if rows.len() == request.row_cap || bytes >= request.byte_limit {
                    truncated = true;
                    continue;
                }
                bytes += cells_size(&row);
                rows.push(row);
            }
            if end || truncated {
                break;
            }
            if rows.len() == request.row_cap {
                // One more row would mean more were there; ask for it.
                self.write_all(&mut [fetch(1)])?;
                let (_, extra) = self.fetch_batch(&columns)?;
                truncated = !extra.is_empty();
                break;
            }
            self.write_all(&mut [fetch(batch(rows.len()))])?;
        }

        let mut result = ResultSet {
            columns: columns.iter().map(|c| c.name.clone()).collect(),
            column_types: columns.iter().map(Column::type_name).collect(),
            rows: Vec::with_capacity(rows.len()),
            truncated,
        };
        let kept = self.read_blobs(tr, &mut rows, request, bytes)?;
        if kept < rows.len() {
            rows.truncate(kept);
            result.truncated = true;
        }
        result.rows = rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|cell| match cell {
                        Cell::Value(v) => v,
                        Cell::Blob { .. } => Value::Null,
                    })
                    .collect()
            })
            .collect();
        Ok(result)
    }

    /// Prepare `sql` and read the server's description of it.
    fn prepare(&mut self, tr: i32, stmt: i32, sql: &str) -> Outcome<Description> {
        let mut prepare = Packet::new(OP_PREPARE_STATEMENT);
        prepare
            .int(tr)
            .int(stmt)
            .int(SQL_DIALECT_3)
            .bytes(sql.as_bytes())
            .bytes(&types::describe_items())
            .int(INFO_BUFFER);
        self.write_all(&mut [prepare])?;
        let mut description = Description::default();
        let mut next = description.read(&self.reply()?.data)?;
        // A wide result may not fit in one reply; ask for the rest.
        while let Some(from) = next {
            let mut info = Packet::new(OP_INFO_SQL);
            info.int(stmt)
                .int(0)
                .bytes(&types::continue_items(from))
                .int(INFO_BUFFER);
            self.write_all(&mut [info])?;
            let before = from;
            next = description.read(&self.reply()?.data)?;
            if next == Some(before) {
                return Err(Failure::broken(
                    "Firebird's statement description did not fit in a reply",
                ));
            }
        }
        if !description.is_complete() {
            return Err(Failure::broken("Firebird described fewer columns than it announced"));
        }
        Ok(description)
    }

    /// Read one fetch's rows. Returns whether the cursor is at its end.
    fn fetch_batch(&mut self, columns: &[Column]) -> Outcome<(bool, Vec<Vec<Cell>>)> {
        let mut rows = Vec::new();
        loop {
            match self.read_op()? {
                OP_FETCH_RESPONSE => {
                    let status = self.stream.int()?;
                    let count = self.stream.int()?;
                    if count == 0 {
                        return Ok((status == FETCH_END, rows));
                    }
                    rows.push(types::read_row(&mut self.stream, columns)?);
                }
                OP_RESPONSE => {
                    // An error part-way through the rows.
                    self.reply_body()?;
                    return Ok((true, rows));
                }
                other => return Err(unexpected(other)),
            }
        }
    }

    /// Read the blobs the rows refer to, in batches with their requests
    /// sent together: text blobs as text up to a bound, others by size.
    /// Returns how many rows fit in the byte limit.
    fn read_blobs(&mut self, tr: i32, rows: &mut [Vec<Cell>], request: &Request, mut bytes: usize) -> Outcome<usize> {
        let positions: Vec<(usize, usize)> = rows
            .iter()
            .enumerate()
            .flat_map(|(r, row)| {
                row.iter()
                    .enumerate()
                    .filter(|(_, cell)| matches!(cell, Cell::Blob { .. }))
                    .map(move |(c, _)| (r, c))
            })
            .collect();
        for chunk in positions.chunks(BLOB_BATCH) {
            let ids: Vec<([u8; 8], bool)> = chunk
                .iter()
                .map(|&(r, c)| match rows[r][c] {
                    Cell::Blob { id, text } => (id, text),
                    Cell::Value(_) => ([0; 8], false),
                })
                .collect();
            let values = self.read_blob_batch(tr, &ids, request.blob_text_limit)?;
            for (&(r, c), value) in chunk.iter().zip(values) {
                if let Value::Text(t) = &value {
                    bytes += t.len();
                }
                if bytes > request.byte_limit && r > 0 {
                    return Ok(r);
                }
                rows[r][c] = Cell::Value(value);
            }
        }
        Ok(rows.len())
    }

    fn read_blob_batch(&mut self, tr: i32, ids: &[([u8; 8], bool)], text_limit: usize) -> Outcome<Vec<Value>> {
        // Open them all.
        let mut opens: Vec<Packet> = ids
            .iter()
            .map(|(id, _)| {
                let mut p = Packet::new(OP_OPEN_BLOB2);
                p.bytes(&[]).int(tr).quad(id);
                p
            })
            .collect();
        self.write_all(&mut opens)?;
        let mut handles = Vec::with_capacity(ids.len());
        let mut first_error = None;
        for _ in ids {
            match self.reply() {
                Ok(reply) => handles.push(Some(reply.object)),
                Err(Failure::Server(e)) => {
                    handles.push(None);
                    first_error.get_or_insert(e);
                }
                Err(broken) => return Err(broken),
            }
        }
        // For each: its total length, and the first segments of a text blob.
        let mut asks = Vec::new();
        for (handle, (_, text)) in handles.iter().zip(ids) {
            let Some(handle) = handle else { continue };
            let mut info = Packet::new(OP_INFO_BLOB);
            info.int(*handle).int(0).bytes(&[BLOB_INFO_TOTAL_LENGTH]).int(64);
            asks.push(info);
            if *text {
                let mut get = Packet::new(OP_GET_SEGMENT);
                get.int(*handle)
                    .int(text_limit.clamp(1, SEGMENT_BUFFER) as i32)
                    .bytes(&[]);
                asks.push(get);
            }
        }
        self.write_all(&mut asks)?;
        let mut values = Vec::with_capacity(ids.len());
        for (handle, (_, text)) in handles.iter().zip(ids) {
            if handle.is_none() {
                values.push(Value::Null);
                continue;
            }
            let total = match self.reply() {
                Ok(reply) => blob_length(&reply.data),
                Err(Failure::Server(e)) => {
                    first_error.get_or_insert(e);
                    0
                }
                Err(broken) => return Err(broken),
            };
            if *text {
                let segments = match self.reply() {
                    Ok(reply) => segments(&reply.data),
                    Err(Failure::Server(e)) => {
                        first_error.get_or_insert(e);
                        Vec::new()
                    }
                    Err(broken) => return Err(broken),
                };
                values.push(blob_text(&segments, total, text_limit));
            } else {
                values.push(Value::Blob(total));
            }
        }
        // Close them all.
        let mut closes: Vec<Packet> = handles
            .iter()
            .flatten()
            .map(|handle| {
                let mut p = Packet::new(OP_CLOSE_BLOB);
                p.int(*handle);
                p
            })
            .collect();
        let count = closes.len();
        self.write_all(&mut closes)?;
        for _ in 0..count {
            if let Err(Failure::Broken(e)) = self.reply() {
                return Err(Failure::Broken(e));
            }
        }
        match first_error {
            Some(e) => Err(Failure::Server(e)),
            None => Ok(values),
        }
    }

    fn write_all(&mut self, packets: &mut [Packet]) -> Outcome<()> {
        let mut bytes = Vec::new();
        for packet in packets {
            bytes.extend_from_slice(&packet.finish());
        }
        if bytes.is_empty() {
            return Ok(());
        }
        self.stream.write(bytes)
    }

    /// The next operation code, skipping the server's keep-alive packets.
    fn read_op(&mut self) -> Outcome<i32> {
        loop {
            match self.stream.int()? {
                OP_DUMMY => continue,
                OP_CRYPT_KEY_CALLBACK => {
                    return Err(Failure::broken(
                        "the database is encrypted and its server asks the client for the key, which gridpnt does not hold",
                    ));
                }
                op => return Ok(op),
            }
        }
    }

    /// Read a generic reply, which must be `op_response`.
    fn reply(&mut self) -> Outcome<Reply> {
        match self.read_op()? {
            OP_RESPONSE => self.reply_body(),
            other => Err(unexpected(other)),
        }
    }

    fn reply_body(&mut self) -> Outcome<Reply> {
        let object = self.stream.int()?;
        let _blob_id = self.stream.array::<8>()?;
        let data = self.stream.bytes()?;
        match status::read(&mut self.stream)? {
            Some(error) => Err(Failure::Server(error)),
            None => Ok(Reply { object, data }),
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Say goodbye so the server frees the attachment at once; the
        // replies are not waited for.
        if self.broken || !self.attached {
            return;
        }
        self.stream.deadline = Instant::now() + Duration::from_secs(2);
        let mut detach = Packet::new(OP_DETACH);
        detach.int(self.database);
        let mut bytes = detach.finish();
        bytes.extend_from_slice(&Packet::new(OP_DISCONNECT).finish());
        let _ = self.stream.write(bytes);
    }
}

/// Why a statement that is not a plain SELECT is refused.
fn refusal(statement_type: i32) -> String {
    let what = match statement_type {
        2 => "an INSERT",
        3 => "an UPDATE",
        4 => "a DELETE",
        5 => "DDL",
        8 => "a procedure or block execution",
        9 | 10 | 11 | 14 => "transaction control",
        12 => "a SELECT that locks rows (FOR UPDATE or WITH LOCK)",
        13 => "a sequence change",
        _ => "not a plain SELECT",
    };
    format!("refused (read-only): Firebird describes this statement as {what}")
}

/// The cipher chosen from the server's key list, one for each direction.
struct CipherChoice {
    name: &'static str,
    send: Box<dyn StreamCipher>,
    receive: Box<dyn StreamCipher>,
}

/// Prefer ChaCha with a 64-bit counter, then ChaCha, then Arc4, among the
/// plugins the server offers for the SRP key.
fn choose_cipher(keys: &[u8], session_key: &[u8]) -> Outcome<CipherChoice> {
    let mut offered: Vec<String> = Vec::new();
    let mut nonces: Vec<(String, Vec<u8>)> = Vec::new();
    let mut symmetric = false;
    let mut i = 0;
    while i + 2 <= keys.len() {
        let tag = keys[i];
        let len = usize::from(keys[i + 1]);
        let Some(value) = keys.get(i + 2..i + 2 + len) else {
            break;
        };
        i += 2 + len;
        match tag {
            TAG_KEY_TYPE => symmetric = value == b"Symmetric",
            TAG_KEY_PLUGINS if symmetric => offered.extend(
                String::from_utf8_lossy(value)
                    .split([' ', ',', '\t'])
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            ),
            TAG_PLUGIN_SPECIFIC => {
                if let Some(nul) = value.iter().position(|&b| b == 0) {
                    nonces.push((
                        String::from_utf8_lossy(&value[..nul]).into_owned(),
                        value[nul + 1..].to_vec(),
                    ));
                }
            }
            _ => {}
        }
    }
    let nonce = |name: &str| nonces.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_slice());
    let offers = |name: &str| offered.iter().any(|o| o == name);
    for name in ["ChaCha64", "ChaCha"] {
        if offers(name)
            && let Some(iv) = nonce(name)
            && let (Some(send), Some(receive)) = (ChaCha::firebird(session_key, iv), ChaCha::firebird(session_key, iv))
        {
            return Ok(CipherChoice {
                name: if name == "ChaCha64" { "ChaCha64" } else { "ChaCha" },
                send: Box::new(send),
                receive: Box::new(receive),
            });
        }
    }
    if offers("Arc4") {
        return Ok(CipherChoice {
            name: "Arc4",
            send: Box::new(Arc4::new(session_key)),
            receive: Box::new(Arc4::new(session_key)),
        });
    }
    Err(Failure::broken(format!(
        "Firebird offers no wire encryption gridpnt supports (it offers: {}); gridpnt supports ChaCha64, ChaCha and Arc4",
        if offered.is_empty() {
            "none".to_string()
        } else {
            offered.join(", ")
        }
    )))
}

/// The login data of `op_connect`: the user, the SRP plugin and its public
/// key, and the encryption level. Each item is a tag, a length and a value;
/// the key is longer than one item holds, so it goes in numbered pieces.
fn user_identification(
    user: &str,
    plugin: Plugin,
    public_hex: &str,
    crypt_level: u32,
) -> std::result::Result<Vec<u8>, String> {
    let mut out = Vec::new();
    xdr::put_item(&mut out, CNCT_LOGIN, user.as_bytes())?;
    xdr::put_item(&mut out, CNCT_PLUGIN_NAME, plugin.name().as_bytes())?;
    xdr::put_item(&mut out, CNCT_PLUGIN_LIST, PLUGIN_LIST)?;
    for (n, piece) in public_hex.as_bytes().chunks(254).enumerate() {
        let mut numbered = vec![n as u8];
        numbered.extend_from_slice(piece);
        xdr::put_item(&mut out, CNCT_SPECIFIC_DATA, &numbered)?;
    }
    xdr::put_item(&mut out, CNCT_CLIENT_CRYPT, &crypt_level.to_le_bytes())?;
    xdr::put_item(&mut out, CNCT_USER_VERIFICATION, &[])?;
    Ok(out)
}

/// A blob's total length from an `op_info_blob` reply.
fn blob_length(info: &[u8]) -> usize {
    let mut i = 0;
    while i + 3 <= info.len() {
        let tag = info[i];
        if tag == types::INFO_END {
            break;
        }
        let len = usize::from(u16::from_le_bytes([info[i + 1], info[i + 2]]));
        let Some(value) = info.get(i + 3..i + 3 + len) else {
            break;
        };
        if tag == BLOB_INFO_TOTAL_LENGTH {
            return usize::try_from(xdr::vax_integer(value)).unwrap_or(0);
        }
        i += 3 + len;
    }
    0
}

/// The bytes of an `op_get_segment` reply: segments, each with a two-byte
/// length, lowest byte first.
fn segments(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut r = Slice::new(data);
    while !r.is_empty() {
        let Ok(len) = r.array::<2>() else { break };
        let len = usize::from(u16::from_le_bytes(len));
        let mut piece = vec![0u8; len];
        if r.read_into(&mut piece).is_err() {
            break;
        }
        out.extend_from_slice(&piece);
    }
    out
}

/// Text from a text blob, ending with a note of its full size when only
/// the first part was read.
fn blob_text(bytes: &[u8], total: usize, limit: usize) -> Value {
    if total <= bytes.len() && bytes.len() <= limit {
        return Value::Text(String::from_utf8_lossy(bytes).into_owned());
    }
    let mut cut = bytes.len().min(limit);
    // Never split a character.
    while cut > 0 && std::str::from_utf8(&bytes[..cut]).is_err() {
        cut -= 1;
    }
    let shown = String::from_utf8_lossy(&bytes[..cut]);
    Value::Text(format!("{shown}… [{} bytes]", total.max(bytes.len())))
}

/// Bytes a row of cells holds, for the result's byte limit.
fn cells_size(row: &[Cell]) -> usize {
    row.iter()
        .map(|cell| match cell {
            Cell::Value(Value::Text(t) | Value::Decimal(t)) => t.len(),
            _ => 8,
        })
        .sum()
}

fn hex_upper(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn connect(target: &Target, deadline: Instant) -> Outcome<TcpStream> {
    let failed = |e: io::Error| {
        Failure::broken(format!(
            "cannot connect to Firebird at {}:{}: {e}",
            target.host, target.port
        ))
    };
    let host = target.host.trim_start_matches('[').trim_end_matches(']');
    let addrs = (host, target.port).to_socket_addrs().map_err(failed)?;
    let mut last = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, remaining(deadline)?) {
            Ok(socket) => {
                socket.set_nodelay(true).map_err(failed)?;
                return Ok(socket);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(failed(last.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "no address for host")
    })))
}

fn remaining(deadline: Instant) -> Outcome<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| Failure::broken("timed out"))
}

fn io_failure(e: io::Error) -> Failure {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Failure::broken("timed out"),
        _ => Failure::broken(format!("connection lost: {e}")),
    }
}

fn unexpected(op: i32) -> Failure {
    Failure::broken(format!("Firebird sent an unexpected message ({op})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_data_splits_the_key_into_numbered_pieces() {
        let key = "A".repeat(300);
        let data = user_identification("reader", Plugin::Srp256, &key, WIRE_CRYPT_REQUIRED).unwrap();
        // Login, plugin name and list first.
        assert_eq!(&data[..8], &[CNCT_LOGIN, 6, b'r', b'e', b'a', b'd', b'e', b'r']);
        let first = data.iter().position(|&b| b == CNCT_SPECIFIC_DATA).unwrap();
        assert_eq!(&data[first..first + 3], &[CNCT_SPECIFIC_DATA, 255, 0]);
        let second = first + 2 + 255;
        assert_eq!(&data[second..second + 3], &[CNCT_SPECIFIC_DATA, 47, 1]);
        let crypt = second + 2 + 47;
        assert_eq!(&data[crypt..crypt + 6], &[CNCT_CLIENT_CRYPT, 4, 2, 0, 0, 0]);
        assert_eq!(&data[crypt + 6..], &[CNCT_USER_VERIFICATION, 0]);
        assert!(user_identification(&"u".repeat(300), Plugin::Srp, &key, 0).is_err());
    }

    #[test]
    fn ciphers_are_chosen_by_preference_among_those_offered() {
        let key = [7u8; 20];
        let list = |plugins: &str, nonces: &[(&str, &[u8])]| {
            let mut out = vec![TAG_KEY_TYPE, 9];
            out.extend_from_slice(b"Symmetric");
            out.push(TAG_KEY_PLUGINS);
            out.push(plugins.len() as u8);
            out.extend_from_slice(plugins.as_bytes());
            for (name, nonce) in nonces {
                let mut value = name.as_bytes().to_vec();
                value.push(0);
                value.extend_from_slice(nonce);
                out.push(TAG_PLUGIN_SPECIFIC);
                out.push(value.len() as u8);
                out.extend_from_slice(&value);
            }
            out
        };
        let both = list("ChaCha64 ChaCha Arc4", &[("ChaCha64", &[1; 8]), ("ChaCha", &[2; 16])]);
        assert_eq!(choose_cipher(&both, &key).unwrap().name, "ChaCha64");
        let chacha = list("ChaCha, Arc4", &[("ChaCha", &[2; 16])]);
        assert_eq!(choose_cipher(&chacha, &key).unwrap().name, "ChaCha");
        // Firebird 3 offers only Arc4 and sends no nonces.
        assert_eq!(choose_cipher(&list("Arc4", &[]), &key).unwrap().name, "Arc4");
        // ChaCha without its nonce cannot be used.
        assert_eq!(choose_cipher(&list("ChaCha Arc4", &[]), &key).unwrap().name, "Arc4");
        let none = choose_cipher(&list("Rot13", &[]), &key).err().unwrap().message();
        assert!(none.contains("Rot13"), "{none}");
        assert!(choose_cipher(&[], &key).is_err());
    }

    #[test]
    fn blob_replies_give_length_and_text() {
        assert_eq!(
            blob_length(&[BLOB_INFO_TOTAL_LENGTH, 4, 0, 0x10, 0x27, 0, 0, types::INFO_END]),
            10_000
        );
        assert_eq!(blob_length(&[types::INFO_END]), 0);
        let mut data = 3u16.to_le_bytes().to_vec();
        data.extend_from_slice(b"abc");
        data.extend_from_slice(&2u16.to_le_bytes());
        data.extend_from_slice(b"de");
        assert_eq!(segments(&data), b"abcde");
        assert_eq!(blob_text(b"abcde", 5, 100), Value::Text("abcde".into()));
        assert_eq!(
            blob_text("aé".as_bytes(), 1000, 2),
            Value::Text("a… [1000 bytes]".into())
        );
    }

    #[test]
    fn non_selects_are_refused_by_what_the_server_says_they_are() {
        assert!(refusal(12).starts_with("refused (read-only)") && refusal(12).contains("WITH LOCK"));
        assert!(refusal(8).contains("procedure"));
        assert!(refusal(99).contains("not a plain SELECT"));
    }
}
