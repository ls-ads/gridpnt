//! Loopback RESP peer shared by conformance, privacy and wire tests. Handlers
//! can replace a reply with raw bytes or leave it pending until disconnect.

#![allow(dead_code)]

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gridpnt::backend::redis::Redis;
use gridpnt::config::{self, RedisFlavor};

pub const SERVER_SECRET: &str = "redis_only_fixture_6b9ee41";
type Args = Vec<Vec<u8>>;
type Handler = dyn Fn(u32, &[Vec<u8>]) -> Option<Vec<u8>> + Send + Sync;

pub struct FakeRedis {
    pub port: u16,
    log: Arc<Mutex<Vec<Args>>>,
    connections: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl FakeRedis {
    pub fn start() -> Self {
        Self::with(|_, _| None)
    }

    pub fn with(handler: impl Fn(u32, &[Vec<u8>]) -> Option<Vec<u8>> + Send + Sync + 'static) -> Self {
        Self::listen(Arc::new(handler), None)
    }

    pub fn tls() -> Self {
        use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
        // A self-signed certificate and key used only by this loopback listener.
        let cert = CertificateDer::from(include_bytes!("redis_tls/cert.der").to_vec());
        let key = PrivatePkcs8KeyDer::from(include_bytes!("redis_tls/test-key.der").to_vec());
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key.into())
            .unwrap();
        Self::listen(Arc::new(|_, _| None), Some(Arc::new(config)))
    }

    fn listen(handler: Arc<Handler>, tls: Option<Arc<rustls::ServerConfig>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let connections = Arc::new(AtomicUsize::new(0));
        let (requests, end, count) = (log.clone(), stop.clone(), connections.clone());
        let task = thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let (log, handler, tls, end) = (requests.clone(), handler.clone(), tls.clone(), end.clone());
                let stopping = end.load(Ordering::SeqCst);
                if !stopping {
                    count.fetch_add(1, Ordering::SeqCst);
                }
                thread::spawn(move || -> io::Result<()> {
                    stream.set_nonblocking(false)?;
                    if end.load(Ordering::SeqCst) {
                        return Ok(());
                    }
                    stream.set_read_timeout(Some(Duration::from_secs(8)))?;
                    stream.set_nodelay(true)?;
                    if let Some(config) = tls {
                        let conn = rustls::ServerConnection::new(config).unwrap();
                        serve(rustls::StreamOwned::new(conn, stream), &log, &*handler)
                    } else {
                        serve(stream, &log, &*handler)
                    }
                });
                if stopping {
                    break;
                }
            }
        });
        Self {
            port,
            log,
            connections,
            stop,
            listener: Some(task),
        }
    }

    pub fn commands(&self) -> Vec<Args> {
        self.log.lock().unwrap().clone()
    }
    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
    pub fn settings(&self) -> config::Redis {
        config::Redis {
            flavor: RedisFlavor::Redis,
            host: "127.0.0.1".into(),
            port: self.port,
            user: None,
            database: 0,
            sslmode: None,
            trust_server_certificate: false,
            tls: Default::default(),
            pins: Vec::new(),
            auth: Default::default(),
            cache_name: None,
            serverless: false,
            region: None,
            profile: None,
            nodes: Vec::new(),
        }
    }
    pub fn open(&self) -> Redis {
        Redis::from_config("redis-test".into(), &self.settings())
    }
}

impl Drop for FakeRedis {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(t) = self.listener.take() {
            t.join().unwrap();
        }
    }
}

fn length(line: &str, tag: char) -> io::Result<usize> {
    line.strip_prefix(tag)
        .and_then(|s| s.strip_suffix("\r\n"))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| io::Error::other("malformed test request"))
}

fn serve(stream: impl Read + Write, log: &Mutex<Vec<Args>>, handler: &Handler) -> io::Result<()> {
    let mut r = BufReader::new(stream);
    let mut db = 0;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let mut args = Vec::new();
        for _ in 0..length(&line, '*')? {
            line.clear();
            if r.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let len = length(&line, '$')?;
            let mut arg = vec![0; len];
            r.read_exact(&mut arg)?;
            let mut end = [0; 2];
            r.read_exact(&mut end)?;
            if end != *b"\r\n" {
                return Err(io::Error::other("missing delimiter"));
            }
            args.push(arg);
        }
        log.lock().unwrap().push(args.clone());
        let reply = handler(db, &args).unwrap_or_else(|| standard(&args, db));
        if reply.is_empty() {
            let mut eof = [0];
            let _ = r.read(&mut eof);
            return Ok(());
        }
        if args[0] == b"SELECT" && reply == b"+OK\r\n" {
            db = std::str::from_utf8(&args[1]).unwrap().parse().unwrap();
        }
        let w = r.get_mut();
        if args[0] == b"GET" && args[1] == b"drip" {
            for byte in b"+slowly delivered reply\r\n" {
                w.write_all(&[*byte])?;
                w.flush()?;
                thread::sleep(Duration::from_millis(15));
            }
            continue;
        }
        w.write_all(&reply)?;
        w.flush()?;
    }
}

pub fn bulk(bytes: &[u8]) -> Vec<u8> {
    [format!("${}\r\n", bytes.len()).as_bytes(), bytes, b"\r\n"].concat()
}

pub fn array(elements: &[Vec<u8>]) -> Vec<u8> {
    [format!("*{}\r\n", elements.len()).into_bytes(), elements.concat()].concat()
}

pub fn scan_page(next: &str, keys: &[&[u8]]) -> Vec<u8> {
    array(&[
        bulk(next.as_bytes()),
        array(&keys.iter().map(|k| bulk(k)).collect::<Vec<_>>()),
    ])
}

fn standard(args: &[Vec<u8>], db: u32) -> Vec<u8> {
    let key = args.get(1).map(Vec::as_slice).unwrap_or_default();
    match args[0].as_slice() {
        b"HELLO" => b"%2\r\n+proto\r\n:3\r\n+server\r\n+redis\r\n".to_vec(),
        b"AUTH" | b"CLIENT" | b"SELECT" | b"ASKING" => b"+OK\r\n".to_vec(),
        b"PING" => b"+PONG\r\n".to_vec(),
        b"ECHO" => bulk(key),
        b"INFO" => bulk(b"# Keyspace\r\ndb0:keys=9,expires=1\r\ndb2:keys=1,expires=0\r\ndb9:keys=0,expires=0\r\n"),
        b"SCAN" if db == 2 => scan_page("0", &[b"people"]),
        b"SCAN" if key == b"0" => scan_page("74", &[b"people", b"we\"ird", b"list", b"sorted", b"members"]),
        b"SCAN" => scan_page(
            "0",
            &[b"stream", b"doc", b"people", b"hello\xff\0", b"\"ambiguous", b""],
        ),
        b"TYPE" => {
            let ty = match key {
                b"people" if db == 0 => "hash",
                b"list" => "list",
                b"sorted" => "zset",
                b"members" => "set",
                b"stream" => "stream",
                b"doc" => "ReJSON-RL",
                _ => "string",
            };
            format!("+{ty}\r\n").into_bytes()
        }
        b"TTL" if key == b"people" => b":120\r\n".to_vec(),
        b"TTL" => b":-1\r\n".to_vec(),
        b"HGETALL" => format!("%1\r\n+{SERVER_SECRET}\r\n+{SERVER_SECRET}\r\n").into_bytes(),
        b"GET" if key == b"people" && db == 0 || key == b"wrong" => {
            format!("-WRONGTYPE {SERVER_SECRET}\r\n").into_bytes()
        }
        b"GET" if key == b"slow" => Vec::new(),
        b"GET" if key == b"people" => bulk(b"database two"),
        b"GET" => bulk(key),
        b"MGET" => array(&[bulk(b"Ada"), bulk(&[0xff, 0xad]), b"$-1\r\n".to_vec()]),
        // 17 values of 1 MiB: past the shared byte budget (PERF-003).
        b"LRANGE" if key == b"wide" => array(&vec![bulk(&vec![b'x'; 1 << 20]); 17]),
        b"LRANGE" => array(
            &(0..if key == b"five" { 5 } else { 9 })
                .map(|i| bulk(i.to_string().as_bytes()))
                .collect::<Vec<_>>(),
        ),
        _ => b"-ERR unsupported mock command\r\n".to_vec(),
    }
}
