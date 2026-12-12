//! One blocking RESP connection. An operation owns its deadline from DNS
//! through the last read. Cancel can close the socket even during login.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use super::redirect::{self, Node, Route};
use super::resp::{self, BYTE_LIMIT, Error, Group, Reply, Result, invalid};
use crate::backend::{Cancel, ResultSet, endpoint};
use crate::config::{Redis, SslMode, TlsTrust};

#[derive(Default)]
struct Active {
    generation: u64,
    socket: Option<TcpStream>,
}

#[derive(Clone)]
struct Operation {
    active: Arc<Mutex<Active>>,
    generation: u64,
    deadline: Instant,
}

impl Operation {
    fn remaining(&self) -> Result<Duration> {
        if self.active.lock().unwrap().generation != self.generation {
            return Err(Error::Broken("cancelled".into()));
        }
        Ok(time_left(self.deadline)?)
    }

    fn attach(&self, socket: &TcpStream) -> Result<()> {
        let mut active = self.active.lock().unwrap();
        if active.generation != self.generation {
            return Err(Error::Broken("cancelled".into()));
        }
        active.socket = Some(socket.try_clone()?);
        Ok(())
    }
}

fn time_left(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

/// Recalculate the timeout on each OS read, including reads inside rustls.
/// A peer cannot extend a deadline by sending one byte at a time.
struct TimedSocket {
    socket: TcpStream,
    deadline: Instant,
}

impl Read for TimedSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(time_left(self.deadline)?))?;
        self.socket.read(buf)
    }
}
impl Write for TimedSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(time_left(self.deadline)?))?;
        self.socket.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

enum Stream {
    Plain(TimedSocket),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TimedSocket>>),
}
impl Stream {
    fn socket(&mut self) -> &mut TimedSocket {
        match self {
            Self::Plain(s) => s,
            Self::Tls(s) => &mut s.sock,
        }
    }
}
impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

/// Open a socket to `cfg`'s host, or to `pinned`, the addresses a redirect
/// was checked against, when given.
fn connect(cfg: &Redis, pinned: Option<&[SocketAddr]>, op: &Operation) -> Result<TcpStream> {
    let (tx, rx) = mpsc::sync_channel(1);
    let host = cfg.host.clone();
    let port = cfg.port;
    let pinned = pinned.map(<[SocketAddr]>::to_vec);
    let dial = op.clone();
    // The platform resolver can block. Its worker only opens a socket; it
    // never receives credentials or a command if the operation has ended.
    thread::spawn(move || {
        let outcome = (|| {
            let mut last = io::Error::other("no addresses for Redis host");
            let addrs = match pinned {
                Some(addrs) => addrs,
                None => (host.as_str(), port).to_socket_addrs()?.collect(),
            };
            for addr in addrs {
                match TcpStream::connect_timeout(&addr, dial.remaining()?) {
                    Ok(s) => return Ok(s),
                    Err(e) => last = e,
                }
            }
            Err(last.into())
        })();
        let _ = tx.send(outcome);
    });
    loop {
        match rx.recv_timeout(op.remaining()?.min(Duration::from_millis(50))) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return Err(Error::Broken("could not open Redis socket".into())),
        }
    }
}

/// Resolve `host` off this thread, giving up at `deadline`: the platform
/// resolver can block.
fn resolve_until(host: &str, port: u16, deadline: Instant) -> std::result::Result<Vec<SocketAddr>, String> {
    let (tx, rx) = mpsc::sync_channel(1);
    let name = host.to_string();
    thread::spawn(move || {
        let _ = tx.send((name.as_str(), port).to_socket_addrs().map(Iterator::collect::<Vec<_>>));
    });
    let wait = time_left(deadline).map_err(|_| "timed out".to_string())?;
    match rx.recv_timeout(wait) {
        Ok(Ok(addrs)) if !addrs.is_empty() => Ok(addrs),
        Ok(Ok(_)) => Err(format!("no addresses for Redis host `{host}`")),
        Ok(Err(e)) => Err(format!("cannot resolve Redis host `{host}`: {e}")),
        Err(_) => Err("timed out".into()),
    }
}

pub(super) fn requires_tls(host: &str, peer: IpAddr, mode: Option<SslMode>) -> bool {
    match mode {
        Some(SslMode::Disable) => false,
        Some(SslMode::Require) => true,
        _ => !(endpoint::is_loopback(host) && peer.is_loopback()),
    }
}

fn tls(host: &str, trust_any: bool, trust: &TlsTrust, mut socket: TimedSocket) -> Result<Stream> {
    let setup = |e: &dyn std::fmt::Display| Error::Broken(format!("Redis TLS setup failed: {e}"));
    let config = crate::backend::tls::verifier(trust_any, trust)
        .map_err(|e| setup(&e))?
        .with_no_client_auth();
    let name = crate::backend::tls::server_name(host, trust).map_err(|e| setup(&e))?;
    let mut conn = rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| setup(&e))?;
    while conn.is_handshaking() {
        conn.complete_io(&mut socket)
            .map_err(|e| Error::Broken(crate::backend::tls::handshake_failed("Redis", &e)))?;
    }
    Ok(Stream::Tls(Box::new(rustls::StreamOwned::new(conn, socket))))
}

pub(super) struct Connection {
    io: BufReader<Stream>,
    database: u32,
    pub discard: bool,
}

impl Connection {
    fn open(cfg: &Redis, pinned: Option<&[SocketAddr]>, password: Option<&str>, op: &Operation) -> Result<Self> {
        let socket = connect(cfg, pinned, op)?;
        op.attach(&socket)?;
        socket.set_nodelay(true)?;
        let use_tls = requires_tls(&cfg.host, socket.peer_addr()?.ip(), cfg.sslmode);
        let timed = TimedSocket {
            socket,
            deadline: op.deadline,
        };
        let stream = if use_tls {
            tls(&cfg.host, cfg.trust_server_certificate, &cfg.tls, timed)?
        } else {
            Stream::Plain(timed)
        };
        let mut conn = Self {
            io: BufReader::new(stream),
            database: 0,
            discard: false,
        };
        let token = super::token::login_token(cfg, use_tls).map_err(Error::Broken)?;
        let password = token.as_deref().or(password);
        conn.login(cfg, password).map_err(|e| match e {
            // A TLS port closes a plain connection without replying.
            Error::Broken(message) if !use_tls && message.starts_with("Redis connection lost") => Error::Broken(
                format!("{message} (the server may expect TLS: set `sslmode = require` or use rediss://)"),
            ),
            other => other,
        })?;
        conn.select(cfg.database)?;
        for cmd in [["CLIENT", "SETNAME", "gridpnt"], ["CLIENT", "NO-TOUCH", "ON"]] {
            match conn.command(&cmd) {
                Ok(_) | Err(Error::Server { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(conn)
    }

    fn login(&mut self, cfg: &Redis, password: Option<&str>) -> Result<()> {
        let mut hello = vec!["HELLO", "3"];
        let user = cfg.user.as_deref().unwrap_or("default");
        // Even a passwordless named ACL user must authenticate. Otherwise
        // Redis silently runs its commands with the default user's permissions.
        let authenticate = password.is_some() || user != "default";
        let password = password.unwrap_or_default();
        if authenticate {
            hello.extend(["AUTH", user, password]);
        }
        match self.command(&hello) {
            Ok(Reply::Group(Group::Map, fields))
                if fields
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .any(|p| matches!((&p[0], &p[1]), (Reply::Bytes(k), Reply::Int(3)) if k == b"proto")) =>
            {
                return Ok(());
            }
            Ok(_) => return Err(invalid("expected HELLO protocol version 3")),
            Err(Error::Server { code, message }) if code == "NOPROTO" || (code == "ERR" && hello_unknown(&message)) => {
            }
            Err(e) => return Err(login_error(e, cfg)),
        }
        if authenticate {
            let mut auth = vec!["AUTH"];
            if let Some(user) = &cfg.user {
                auth.push(user);
            }
            auth.push(password);
            ok(self.command(&auth).map_err(|e| login_error(e, cfg))?)?;
        }
        Ok(())
    }

    fn select(&mut self, db: u32) -> Result<()> {
        if db != self.database {
            ok(self.command(&["SELECT", &db.to_string()])?)?;
            self.database = db;
        }
        Ok(())
    }

    pub fn send(&mut self, args: &[impl AsRef<[u8]>]) -> Result<()> {
        let mut frame = Vec::new();
        resp::encode(&mut frame, args)?;
        self.send_frames(&frame)
    }
    pub fn send_frames(&mut self, bytes: &[u8]) -> Result<()> {
        self.io.get_mut().write_all(bytes)?;
        Ok(self.io.get_mut().flush()?)
    }
    pub fn reader(&mut self) -> &mut impl BufRead {
        &mut self.io
    }

    pub fn command(&mut self, args: &[impl AsRef<[u8]>]) -> Result<Reply> {
        self.send(args)?;
        resp::read(&mut self.io, BYTE_LIMIT)
    }

    pub fn query(&mut self, args: &[Vec<u8>], cap: usize) -> Result<ResultSet> {
        self.send(args)?;
        let result = super::rows::read(&mut self.io, args, cap)?;
        self.discard = result.truncated;
        Ok(result)
    }
}

fn hello_unknown(message: &str) -> bool {
    let mut words = message.split_ascii_whitespace();
    words.next().is_some_and(|w| w.eq_ignore_ascii_case("unknown"))
        && words.next().is_some_and(|w| w.eq_ignore_ascii_case("command"))
        && words
            .next()
            .is_none_or(|w| w.trim_matches(['\'', '"', '`', ',']).eq_ignore_ascii_case("HELLO"))
}

fn ok(reply: Reply) -> Result<()> {
    match reply {
        Reply::Bytes(v) if v == b"OK" => Ok(()),
        _ => Err(invalid("expected OK")),
    }
}

fn login_error(e: Error, cfg: &Redis) -> Error {
    match e {
        Error::Server { code, .. } => Error::Server {
            code,
            message: format!(
                "Redis login failed; check the ACL user and {} or REDISCLI_AUTH",
                cfg.flavor.password_var()
            ),
        },
        other => other,
    }
}

pub(super) struct Session {
    pub cfg: Redis,
    password: Option<String>,
    /// The addresses a redirected node was checked against; `None` for the
    /// configured host, which is resolved as it is dialled.
    pinned: Option<Vec<SocketAddr>>,
    connection: Option<Connection>,
    active: Arc<Mutex<Active>>,
}

impl Session {
    pub fn new(cfg: &Redis) -> Self {
        let password = [cfg.flavor.password_var(), "REDISCLI_AUTH"]
            .into_iter()
            .find_map(|var| std::env::var(var).ok().filter(|s| !s.is_empty()));
        Self {
            cfg: cfg.clone(),
            password,
            pinned: None,
            connection: None,
            active: Arc::default(),
        }
    }

    /// A session with a node `redirect::admit` let through, dialling only
    /// the addresses it checked.
    pub fn for_node(node: Node) -> Self {
        let mut session = Self::new(&node.cfg);
        session.pinned = Some(node.addrs);
        session
    }

    pub fn canceller(&self) -> Cancel {
        let state = self.active.clone();
        Box::new(move || {
            let mut active = state.lock().unwrap();
            active.generation = active.generation.wrapping_add(1);
            if let Some(s) = &active.socket {
                let _ = s.shutdown(Shutdown::Both);
            }
        })
    }

    pub fn run<T>(
        &mut self,
        db: u32,
        timeout: Duration,
        f: impl FnOnce(&mut Connection) -> Result<T>,
    ) -> crate::backend::Result<T> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or("Redis timeout out of range")?;
        let op = Operation {
            active: self.active.clone(),
            generation: self.active.lock().unwrap().generation,
            deadline,
        };
        let outcome = (|| {
            if self.connection.is_none() {
                self.connection = Some(Connection::open(
                    &self.cfg,
                    self.pinned.as_deref(),
                    self.password.as_deref(),
                    &op,
                )?);
            }
            let conn = self.connection.as_mut().expect("connection just opened");
            let socket = conn.io.get_mut().socket();
            op.attach(&socket.socket)?;
            socket.deadline = deadline;
            conn.select(db)?;
            f(conn)
        })();
        let mut active = self.active.lock().unwrap();
        active.socket = None;
        let cancelled = active.generation != op.generation;
        let timed_out = Instant::now() >= deadline || matches!(&outcome, Err(Error::Broken(s)) if s == "timed out");
        if cancelled
            || timed_out
            || self.connection.as_ref().is_some_and(|c| c.discard)
            || matches!(&outcome, Err(Error::Broken(_) | Error::Limit))
        {
            self.connection = None;
        }
        if cancelled {
            return Err("cancelled".into());
        }
        if timed_out {
            return Err(format!("timed out after {} s", timeout.as_secs_f64()));
        }
        outcome.map_err(|e| e.to_string())
    }

    /// `run`, following a cluster's `MOVED` and `ASK` redirects to the node
    /// that owns the key, at most five hops, and only to nodes
    /// `redirect::admit` lets have the credentials. (DB-042)
    pub fn run_redirected<T>(
        &mut self,
        db: u32,
        timeout: Duration,
        f: impl Fn(&mut Connection) -> Result<T>,
    ) -> crate::backend::Result<T> {
        const HOPS: usize = 5;
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or("Redis timeout out of range")?;
        let mut outcome = self.run(db, timeout, &f);
        for hop in 0..=HOPS {
            let Some((ask, host, port)) = outcome.as_ref().err().and_then(|e| redirect(e)) else {
                return outcome;
            };
            let shown = redirect::shown(&host, port);
            if hop == HOPS {
                return Err(format!(
                    "stopped after five redirects: the cluster kept moving the key, last to `{shown}`"
                ));
            }
            // Every hop is judged against the configured connection, so a
            // chain cannot launder a host through an admitted one.
            let node = redirect::admit(&self.cfg, &host, port, &mut |h, p| resolve_until(h, p, deadline))?;
            let by_certificate = matches!(node.route, Route::Certificate(_));
            let name = node.cfg.tls.server_name.clone().unwrap_or_default();
            let remaining = deadline.saturating_duration_since(Instant::now());
            outcome = Session::for_node(node).run(db, remaining, |conn| {
                if ask {
                    conn.command(&["ASKING"])?;
                }
                f(conn)
            });
            // A certificate refused, read by its reason, or a handshake that
            // failed some other way: either way the node is not followed.
            if by_certificate
                && let Err(e) = &outcome
                && (crate::backend::tls::certificate_refusal(e).is_some()
                    || e.starts_with("Redis TLS handshake failed"))
            {
                return Err(format!(
                    "refusing to follow the Redis redirect to `{shown}`: its certificate does not verify for `{name}`, and it is not listed in the connection's `nodes` setting"
                ));
            }
        }
        outcome
    }

    /// The primaries of a Redis Cluster that may have the credentials, or
    /// `None` when the server is not one. A primary `redirect::admit`
    /// refuses ends the listing with its reason. (DB-042)
    pub fn primaries(&mut self, timeout: Duration) -> crate::backend::Result<Option<Vec<Node>>> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or("Redis timeout out of range")?;
        let nodes = match self.run(0, timeout, |conn| conn.command(&["CLUSTER", "NODES"])) {
            Ok(Reply::Bytes(text)) => String::from_utf8_lossy(&text).into_owned(),
            Ok(_) => return Err("unexpected CLUSTER NODES reply".into()),
            // Not a cluster, or not allowed to ask: browse this node alone.
            Err(_) => return Ok(None),
        };
        cluster_primaries(&nodes)
            .into_iter()
            .map(|(host, port)| redirect::admit(&self.cfg, &host, port, &mut |h, p| resolve_until(h, p, deadline)))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map(Some)
    }
}

/// A `MOVED` or `ASK` error's target: whether it was `ASK`, then the node.
fn redirect(error: &str) -> Option<(bool, String, u16)> {
    let (ask, rest) = if let Some(rest) = error.strip_prefix("[Redis MOVED] ") {
        (false, rest)
    } else {
        (true, error.strip_prefix("[Redis ASK] ")?)
    };
    let target = rest.split_whitespace().nth(1)?;
    let (host, port) = target.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    Some((ask, host.to_string(), port.parse().ok()?))
}

/// `host`/`port` of each healthy primary in `CLUSTER NODES` output, using a
/// node's announced host name when it has one.
fn cluster_primaries(nodes: &str) -> Vec<(String, u16)> {
    nodes
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let flags = fields.get(2)?;
            let primary = flags.split(',').any(|f| f == "master");
            let unhealthy = flags
                .split(',')
                .any(|f| matches!(f, "fail" | "fail?" | "noaddr" | "handshake"));
            if !primary || unhealthy {
                return None;
            }
            // `ip:port@cport` or `ip:port@cport,hostname`.
            let (address, hostname) = fields
                .get(1)?
                .split_once(',')
                .map_or((*fields.get(1)?, None), |(a, h)| (a, Some(h)));
            let (ip_port, _) = address.split_once('@').unwrap_or((address, ""));
            let (ip, port) = ip_port.rsplit_once(':')?;
            let host = hostname.filter(|h| !h.is_empty()).unwrap_or(ip);
            Some((
                host.trim_start_matches('[').trim_end_matches(']').to_string(),
                port.parse().ok()?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cluster_redirects_and_primaries_are_read() {
        assert_eq!(
            redirect("[Redis MOVED] 3999 127.0.0.1:6381"),
            Some((false, "127.0.0.1".into(), 6381))
        );
        assert_eq!(
            redirect("[Redis ASK] 3999 node2.example.com:6379"),
            Some((true, "node2.example.com".into(), 6379))
        );
        assert_eq!(redirect("[Redis ERR] wrong number of arguments"), None);
        let nodes = "\
07c3 127.0.0.1:30004@31004 slave e7d1 0 1426238317239 4 connected
67ed 127.0.0.1:30002@31002 master - 0 1426238316232 2 connected 5461-10922
292f 127.0.0.1:30003@31003 master - 0 1426238318243 3 connected 10923-16383
e7d1 127.0.0.1:30001@31001 myself,master - 0 0 1 connected 0-5460
aaaa 10.0.0.9:6379@16379,cache-0001.example.com master - 0 0 5 connected
bbbb 10.0.0.8:6379@16379 master,fail - 0 0 6 disconnected
";
        assert_eq!(
            cluster_primaries(nodes),
            [
                ("127.0.0.1".to_string(), 30002),
                ("127.0.0.1".to_string(), 30003),
                ("127.0.0.1".to_string(), 30001),
                ("cache-0001.example.com".to_string(), 6379),
            ]
        );
    }

    #[test]
    fn plaintext_requires_a_local_name_and_loopback_peer_or_explicit_disable() {
        let local = "127.0.0.1".parse().unwrap();
        let remote = "192.0.2.10".parse().unwrap();
        assert!(!requires_tls("localhost", local, None));
        assert!(requires_tls("localhost", remote, None));
        assert!(requires_tls("cache.example.org", local, Some(SslMode::Prefer)));
        assert!(requires_tls("cache.example.org", remote, None));
        assert!(requires_tls("localhost", local, Some(SslMode::Require)));
        assert!(!requires_tls("cache.example.org", remote, Some(SslMode::Disable)));
    }
}
