//! One outstanding OP_MSG at a time. The operation owns the socket from TLS
//! negotiation through the last reply, so cancellation can interrupt any read.

use rustls::pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use super::{
    auth,
    bson::{Bson, Document, doc},
    codec,
};
use crate::backend::{
    Result,
    auth_ext::TrustAnyServerCert,
    endpoint,
    enterprise::{Operation, http::Job},
};
use crate::config::{MongoDb, SslMode};

trait Transport: Read + Write + Send {}
impl<T: Read + Write + Send> Transport for T {}

pub(super) struct Connection {
    stream: Box<dyn Transport>,
    socket: TcpStream,
    id: i32,
    message_limit: usize,
    bson_limit: usize,
}

/// Plain TCP goes only to this machine, unless `sslmode = disable`.
fn plain(cfg: &MongoDb, host: &str) -> bool {
    match cfg.sslmode {
        Some(SslMode::Require) => false,
        Some(SslMode::Disable) => true,
        _ => endpoint::is_loopback(host),
    }
}

/// A TLS-only server closes a plain connection without replying.
fn tls_hint(error: String, plain: bool) -> String {
    if plain && error.starts_with("MongoDB connection failed") {
        format!("{error} (the server may expect TLS: set `sslmode = require`)")
    } else {
        error
    }
}

fn io_error(e: io::Error) -> String {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "request timed out".into(),
        _ => format!("MongoDB connection failed: {e}"),
    }
}

impl Connection {
    pub fn track(&self, job: &Job) -> Result<()> {
        track(&self.socket, job)
    }

    pub fn open(cfg: &MongoDb, password: Option<&str>, op: &Operation, job: &Job) -> Result<Self> {
        let mut fallback = None;
        let mut last = String::from("no readable MongoDB seed");
        for (host, port) in &cfg.seeds {
            let remaining = op.remaining()?;
            let wait = if cfg.seeds.len() > 1 {
                remaining.min(Duration::from_secs(3))
            } else {
                remaining
            };
            let candidate = Self::connect(cfg, host, *port, wait, job).and_then(|mut conn| {
                let hello = conn.hello(cfg, wait).map_err(|e| tls_hint(e, plain(cfg, host)))?;
                Ok((conn, hello))
            });
            let (conn, hello) = match candidate {
                Ok(pair) => pair,
                Err(err) => {
                    last = err;
                    continue;
                }
            };
            if cfg
                .replica_set
                .as_deref()
                .is_some_and(|s| hello.text("setName") != Some(s))
            {
                last = "MongoDB seed belongs to a different replica set".into();
                continue;
            }
            let yes = |key| hello.get(key) == Some(&Bson::Bool(true));
            if yes("arbiterOnly") || yes("hidden") {
                continue;
            }
            if yes("secondary") || hello.text("msg") == Some("isdbgrid") {
                fallback = Some((conn, hello));
                break;
            }
            if fallback.is_none() && (yes("isWritablePrimary") || yes("ismaster")) {
                fallback = Some((conn, hello));
            }
        }
        let (mut conn, hello) = fallback.ok_or(last)?;
        conn.track(job)?;
        if let Some(user) = &cfg.user {
            let password = password.ok_or("MongoDB user configured: set MONGODB_PASSWORD")?;
            auth::login(&mut conn, &hello, &cfg.auth_source, user, password, op)?;
        }
        Ok(conn)
    }

    fn connect(cfg: &MongoDb, host: &str, port: u16, wait: Duration, job: &Job) -> Result<Self> {
        let plain = plain(cfg, host);
        let mut last = "MongoDB seed has no usable address".to_string();
        for addr in (host, port).to_socket_addrs().map_err(io_error)? {
            if plain && cfg.sslmode != Some(SslMode::Disable) && !addr.ip().is_loopback() {
                continue;
            }
            let socket = match TcpStream::connect_timeout(&addr, wait) {
                Ok(s) => s,
                Err(e) => {
                    last = io_error(e);
                    continue;
                }
            };
            track(&socket, job)?;
            socket.set_nodelay(true).map_err(io_error)?;
            socket.set_read_timeout(Some(wait)).map_err(io_error)?;
            socket.set_write_timeout(Some(wait)).map_err(io_error)?;
            let copy = socket.try_clone().map_err(io_error)?;
            let stream: Box<dyn Transport> = if plain {
                Box::new(copy)
            } else {
                Box::new(tls(copy, host, cfg.trust_server_certificate)?)
            };
            return Ok(Self {
                stream,
                socket,
                id: 0,
                message_limit: codec::MAX_MESSAGE,
                bson_limit: 16 * 1024 * 1024,
            });
        }
        Err(last)
    }

    fn hello(&mut self, cfg: &MongoDb, wait: Duration) -> Result<Document> {
        let query = |name: &str| {
            let mut d = doc!(name => 1,"helloOk" => true);
            if let Some(user) = &cfg.user {
                d.push("saslSupportedMechs", format!("{}.{user}", cfg.auth_source));
            }
            d
        };
        let result = self.request("admin", query("hello"), wait);
        let hello = match result {
            Err(e) if e.starts_with("[MongoDB CommandNotFound]") || e.starts_with("[MongoDB 59]") => {
                self.request("admin", query("isMaster"), wait)?
            }
            other => other?,
        };
        if let Some(v) = hello.get("maxWireVersion")
            && v.integer().is_none_or(|n| n < 6)
        {
            return Err("MongoDB server does not support OP_MSG".into());
        }
        for (key, limit, min) in [
            ("maxMessageSizeBytes", &mut self.message_limit, 26),
            ("maxBsonObjectSize", &mut self.bson_limit, 5),
        ] {
            if let Some(v) = hello.get(key) {
                let n = v
                    .integer()
                    .and_then(|i| usize::try_from(i).ok())
                    .filter(|n| *n >= min)
                    .ok_or("invalid MongoDB hello size limit")?;
                *limit = (*limit).min(n);
            }
        }
        Ok(hello)
    }

    pub fn request(&mut self, db: &str, mut command: Document, wait: Duration) -> Result<Document> {
        self.socket.set_read_timeout(Some(wait)).map_err(io_error)?;
        self.socket.set_write_timeout(Some(wait)).map_err(io_error)?;
        command.push("$db", db);
        let body = codec::encode(&command)?;
        let length = 21 + body.len();
        if length > self.message_limit || body.len() > self.bson_limit {
            return Err("MongoDB command exceeds server size limit".into());
        }
        self.id = self.id.wrapping_add(1);
        let mut header = Vec::with_capacity(21);
        for v in [length as i32, self.id, 0, 2013, 0] {
            header.extend(v.to_le_bytes());
        }
        header.push(0);
        self.stream.write_all(&header).map_err(io_error)?;
        self.stream.write_all(&body).map_err(io_error)?;
        self.stream.flush().map_err(io_error)?;

        let mut header = [0; 16];
        self.stream.read_exact(&mut header).map_err(io_error)?;
        let word = |at: usize| i32::from_le_bytes(header[at..at + 4].try_into().expect("four header bytes"));
        let length = usize::try_from(word(0)).map_err(|_| "invalid MongoDB reply length")?;
        if !(26..=self.message_limit).contains(&length) || word(8) != self.id || word(12) != 2013 {
            return Err("invalid MongoDB OP_MSG header".into());
        }
        let mut reply = vec![0; length - 16];
        self.stream.read_exact(&mut reply).map_err(io_error)?;
        let flags = u32::from_le_bytes(reply[..4].try_into().expect("four flag bytes"));
        if flags & 0xfffe != 0 || reply[4] != 0 {
            return Err("unexpected MongoDB OP_MSG flags or section".into());
        }
        if flags & 1 != 0 {
            let end = reply.len() - 4;
            if crc32c(&header, &reply[..end]).to_le_bytes() != reply[end..] {
                return Err("invalid MongoDB reply checksum".into());
            }
            reply.truncate(end);
        }
        let doc = codec::decode(&reply[5..])?;
        match doc.get("ok") {
            Some(Bson::Double(1.0) | Bson::Int(1) | Bson::Long(1)) => Ok(doc),
            Some(Bson::Double(0.0) | Bson::Int(0) | Bson::Long(0)) => Err(server_error(&doc)),
            _ => Err("MongoDB reply has no valid command status".into()),
        }
    }
}

fn track(socket: &TcpStream, job: &Job) -> Result<()> {
    let socket = socket.try_clone().map_err(io_error)?;
    job.track(move || {
        let _ = socket.shutdown(Shutdown::Both);
    })
}

fn tls(
    mut socket: TcpStream,
    host: &str,
    trust: bool,
) -> Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>> {
    let err = |e: &dyn std::fmt::Display| format!("MongoDB TLS setup failed: {e}");
    let base = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| err(&e))?;
    let config = if trust {
        base.dangerous()
            .with_custom_certificate_verifier(Arc::new(TrustAnyServerCert))
            .with_no_client_auth()
    } else {
        base.with_platform_verifier()
            .map_err(|e| err(&e))?
            .with_no_client_auth()
    };
    let name = ServerName::try_from(host.to_owned()).map_err(|e| err(&e))?;
    let mut client = rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| err(&e))?;
    while client.is_handshaking() {
        client
            .complete_io(&mut socket)
            .map_err(|e| format!("MongoDB TLS handshake failed: {e}"))?;
    }
    Ok(rustls::StreamOwned::new(client, socket))
}

fn server_error(doc: &Document) -> String {
    let code = doc
        .text("codeName")
        .filter(|s| !s.is_empty() && s.len() <= 80 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .map(str::to_owned)
        .or_else(|| doc.integer("code").map(|n| n.to_string()))
        .unwrap_or_else(|| "Unknown".into());
    format!("[MongoDB {code}] {}", doc.text("errmsg").unwrap_or("command failed"))
}

fn crc32c(header: &[u8], body: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in header.iter().chain(body) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 1 { 0x82f63b78 } else { 0 };
        }
    }
    !crc
}
