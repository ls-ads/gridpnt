//! Loopback etcd v3 JSON gateway for integration and conformance tests.
//! (DB-052)
//!
//! Serves `POST /v3/auth/authenticate` (user `reader` with `PASSWORD`,
//! answering a new token each time and accepting only the newest) and
//! `POST /v3/kv/range` over a fixed, sorted set of keys: one key, or a
//! range (`range_end`, a zero byte meaning every key from there on), with
//! `limit` (and `more`), `keys_only` and `revision` (compacted below 3, in
//! the future above 1000). 64-bit numbers are strings and zero values are
//! left out, as the gateway writes them. Errors use the gateway's
//! `{"error", "code", "message"}` shape, with a value only the server knows
//! in every message. Keys under `/denied/` are refused, and a range of
//! `slow/` keys takes five seconds. Anything else is 404.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub use super::http_mock::{Request, Response, Server};
use gridpnt::backend::cloud_auth::base64_encode;
use gridpnt::backend::etcd::Credentials;
use serde_json::{Map, Value as Json, json};

/// A value only the server knows: in every error message.
pub const SERVER_SECRET: &str = "CANARY_ETCD_SERVER_SIDE_42";
/// A value stored under `/vault/secret`.
pub const CELL_SECRET: &str = "CANARY_ETCD_CELL_77";
pub const USER: &str = "reader";
pub const PASSWORD: &str = "etcd-test-password";

pub struct FakeEtcd {
    pub server: Server,
    /// The number of the newest token handed out.
    tokens: Arc<AtomicU64>,
}

impl FakeEtcd {
    /// A cluster with authentication on.
    pub fn start() -> Self {
        Self::with_auth(true)
    }

    /// A cluster without authentication.
    pub fn open() -> Self {
        Self::with_auth(false)
    }

    fn with_auth(auth: bool) -> Self {
        let tokens = Arc::new(AtomicU64::new(0));
        let issued = Arc::clone(&tokens);
        FakeEtcd {
            server: Server::start(move |request| answer(request, auth, &issued)),
            tokens,
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// Forget every token handed out so far, as etcd does after a while.
    pub fn expire_tokens(&self) {
        self.tokens.fetch_add(1, Ordering::SeqCst);
    }

    pub fn credentials(&self) -> Credentials {
        Credentials {
            tls: Default::default(),
            base_url: self.url(),
            login: Some((USER.into(), PASSWORD.into())),
            trust_server_certificate: false,
        }
    }

    pub fn last_range(&self) -> Json {
        self.requests()
            .into_iter()
            .rev()
            .find(|r| r.path == "/v3/kv/range")
            .map(|r| r.json())
            .unwrap_or(Json::Null)
    }
}

/// One key: its value, create and mod revisions, version and lease.
struct Kv {
    key: Vec<u8>,
    value: Vec<u8>,
    create: i64,
    modified: i64,
    version: i64,
    lease: i64,
}

fn kv(key: &str, value: &[u8], create: i64, version: i64, lease: i64) -> Kv {
    Kv {
        key: key.as_bytes().to_vec(),
        value: value.to_vec(),
        create,
        modified: create + version - 1,
        version,
        lease,
    }
}

fn store() -> Vec<Kv> {
    let mut keys = vec![
        kv("/app/config/port", b"8080", 10, 1, 0),
        kv("/app/name", b"gridpnt", 11, 2, 0),
        kv("/denied/x", b"x", 12, 1, 0),
        kv("/vault/secret", CELL_SECRET.as_bytes(), 13, 1, 0),
        kv("people", b"Ada", 14, 1, 0),
        kv("slow/1", b"x", 15, 1, 0),
        // 0xff 0xfe is not UTF-8.
        kv("typed/bin", &[0xff, 0xfe], 16, 1, 0),
        kv("typed/text", b"Ada", 17, 3, 7),
        kv("we\"ird", b"x", 18, 1, 0),
    ];
    keys.extend((0..5).map(|n| kv(&format!("five/{n}"), n.to_string().as_bytes(), 20 + n, 1, 0)));
    keys.extend((0..12).map(|n| kv(&format!("numbers/{n:02}"), n.to_string().as_bytes(), 30 + n, 1, 0)));
    // More keys under one prefix than the catalog reads in one request.
    keys.extend((0..600).map(|n| kv(&format!("bulk/{n:04}"), b"x", 100 + n, 1, 0)));
    keys.sort_by(|a, b| a.key.cmp(&b.key));
    keys
}

fn error(status: u16, code: u64, message: &str) -> Response {
    let message = format!("{message} {SERVER_SECRET}");
    Response::json(status, &json!({"error": message, "code": code, "message": message}))
}

fn answer(request: &Request, auth: bool, tokens: &AtomicU64) -> Response {
    let body = request.json();
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/v3/auth/authenticate") => {
            if body["name"] == USER && body["password"] == PASSWORD {
                let n = tokens.fetch_add(1, Ordering::SeqCst) + 1;
                Response::json(
                    200,
                    &json!({"header": {"cluster_id": "1", "member_id": "2", "revision": "100", "raft_term": "3"},
                        "token": format!("tok-{n}")}),
                )
            } else {
                error(400, 3, "etcdserver: authentication failed, invalid user ID or password")
            }
        }
        ("POST", "/v3/kv/range") => {
            if auth {
                let newest = format!("tok-{}", tokens.load(Ordering::SeqCst));
                match request.header("authorization") {
                    None => return error(400, 3, "etcdserver: user name is empty"),
                    Some(token) if token != newest => return error(401, 16, "etcdserver: invalid auth token"),
                    Some(_) => {}
                }
            }
            range(&body)
        }
        _ => Response::text(404, "text/plain", "404 page not found"),
    }
}

fn range(body: &Json) -> Response {
    let key = decode(body["key"].as_str().unwrap_or(""));
    let end = body.get("range_end").map(|e| decode(e.as_str().unwrap_or("")));
    let number = |value: &Json| value.as_i64().or_else(|| value.as_str().and_then(|s| s.parse().ok()));
    let limit = number(&body["limit"]).unwrap_or(0).max(0) as usize;
    let keys_only = body["keys_only"] == true;
    if let Some(revision) = number(&body["revision"]) {
        if revision < 3 {
            return error(400, 11, "etcdserver: mvcc: required revision has been compacted");
        }
        if revision > 1000 {
            return error(400, 11, "etcdserver: mvcc: required revision is a future revision");
        }
    }
    if key.is_empty() {
        return error(400, 3, "etcdserver: key is not provided");
    }
    if key.starts_with(b"/denied/") {
        return error(403, 7, "etcdserver: permission denied");
    }
    if key.starts_with(b"slow/") {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    let store = store();
    let selected: Vec<&Kv> = store
        .iter()
        .filter(|kv| match &end {
            None => kv.key == key,
            Some(end) if end.as_slice() == [0] => kv.key >= key,
            Some(end) => kv.key >= key && kv.key < *end,
        })
        .collect();
    let count = selected.len();
    let more = limit > 0 && count > limit;
    let kept = if limit > 0 {
        &selected[..count.min(limit)]
    } else {
        &selected[..]
    };
    let kvs: Vec<Json> = kept
        .iter()
        .map(|kv| {
            let mut out = Map::new();
            out.insert("key".into(), json!(base64_encode(&kv.key)));
            out.insert("create_revision".into(), json!(kv.create.to_string()));
            out.insert("mod_revision".into(), json!(kv.modified.to_string()));
            out.insert("version".into(), json!(kv.version.to_string()));
            if !keys_only && !kv.value.is_empty() {
                out.insert("value".into(), json!(base64_encode(&kv.value)));
            }
            if kv.lease != 0 {
                out.insert("lease".into(), json!(kv.lease.to_string()));
            }
            Json::Object(out)
        })
        .collect();
    let mut reply = Map::new();
    reply.insert(
        "header".into(),
        json!({"cluster_id": "1", "member_id": "2", "revision": "100", "raft_term": "3"}),
    );
    if !kvs.is_empty() {
        reply.insert("kvs".into(), Json::Array(kvs));
    }
    if more {
        reply.insert("more".into(), json!(true));
    }
    if count > 0 {
        reply.insert("count".into(), json!(count.to_string()));
    }
    Response::json(200, &Json::Object(reply))
}

/// Standard base64, as the gateway writes bytes; bad input decodes to nothing.
pub fn decode(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => continue,
            _ => return Vec::new(),
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    out
}
