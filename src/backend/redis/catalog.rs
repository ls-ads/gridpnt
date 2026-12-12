//! Database numbers and key names are separate path components. Keep keys as
//! bytes until the catalog boundary; its string names must round-trip.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use super::resp::{self, BYTE_LIMIT, Error, Reply, Result, invalid};
use super::{rows, wire::Connection};
use crate::backend::{CatalogNode, NodeKind};
use crate::guard::redis::arguments;

const KEY_CAP: usize = 10_000;
pub(super) const INCOMPLETE: &str = "[Key list incomplete — narrow the pin patterns]";
const BATCH_SIZE: usize = 64;
/// The most SCAN calls one listing sends. A pattern that matches little in
/// a large keyspace would otherwise walk all of it page by page, and on a
/// service that bills each command (ElastiCache Serverless, Upstash) that
/// is an unbounded sweep nobody confirmed. 100 calls of COUNT 1000 look at
/// about 100,000 keys; past that the list says it is incomplete. (SAFE-008)
const SCAN_CALLS: usize = 100;
/// The most keys one listing asks the type and TTL of, two commands each.
/// The keys found past them are listed without a type, and the list says
/// it is incomplete; opening one asks its type then. (SAFE-008)
const TYPED_KEYS: usize = 500;
/// What a key listed without its type says.
const UNTYPED: &str = "type not asked";

/// The commands one listing may still send, SCAN, TYPE and TTL together,
/// shared by every primary of a cluster: at most `SCAN_CALLS` scans and
/// `TYPED_KEYS` keys typed, 1,100 commands in all. (SAFE-008)
pub(super) struct Budget {
    scans: usize,
    typed: usize,
}

impl Budget {
    pub fn new() -> Self {
        Budget {
            scans: SCAN_CALLS,
            typed: TYPED_KEYS,
        }
    }
}

pub(super) fn databases(conn: &mut Connection, configured: u32) -> Result<Vec<CatalogNode>> {
    let mut dbs = BTreeSet::from([configured]);
    match conn.command(&["INFO", "keyspace"]) {
        Ok(Reply::Bytes(info)) => {
            let info = std::str::from_utf8(&info).map_err(|_| invalid("invalid keyspace info"))?;
            for line in info.lines() {
                if let Some((db, stats)) = line.strip_prefix("db").and_then(|s| s.split_once(':'))
                    && let Ok(db) = db.parse::<u32>()
                    && stats
                        .split(',')
                        .filter_map(|s| s.strip_prefix("keys="))
                        .any(|n| n.parse::<u64>().is_ok_and(|n| n > 0))
                {
                    dbs.insert(db);
                }
            }
        }
        // INFO often needs a separate privilege. The configured database is still usable.
        Err(Error::Server { code, .. }) if code == "NOPERM" => {}
        Err(e) => return Err(e),
        Ok(_) => return Err(invalid("expected INFO keyspace text")),
    }
    Ok(dbs
        .into_iter()
        .map(|n| CatalogNode {
            name: n.to_string(),
            kind: NodeKind::Schema,
            detail: String::new(),
            has_children: true,
        })
        .collect())
}

#[derive(Default)]
pub(super) struct Keys {
    names: BTreeSet<Vec<u8>>,
    incomplete: bool,
}

pub(super) fn scan(conn: &mut Connection, pins: &[String], budget: &mut Budget) -> Result<Keys> {
    let mut keys = Keys::default();
    let mut bytes = BYTE_LIMIT;
    let default_pattern = ["*".to_string()];
    for pattern in if pins.is_empty() { &default_pattern } else { pins } {
        let mut cursor = "0".to_string();
        loop {
            if budget.scans == 0 {
                keys.incomplete = true;
                return Ok(keys);
            }
            budget.scans -= 1;
            conn.send(&["SCAN", &cursor, "MATCH", pattern, "COUNT", "1000"])?;
            let r = conn.reader();
            let first = resp::head(r, BYTE_LIMIT)?;
            let (next, count) = rows::scan_body(r, first)?;
            for _ in 0..count {
                match resp::read(r, BYTE_LIMIT) {
                    Ok(Reply::Bytes(key)) => {
                        if keys.names.contains(&key) {
                            continue;
                        }
                        // The longest display spelling has four characters per byte.
                        let display_bytes = name(&key).len();
                        if keys.names.len() < KEY_CAP && display_bytes <= bytes {
                            bytes -= display_bytes;
                            keys.names.insert(key);
                            continue;
                        }
                    }
                    Err(Error::Limit) => {}
                    Err(e) => return Err(e.inside_aggregate()),
                    Ok(_) => return Err(invalid("expected a key in SCAN")),
                }
                keys.incomplete = true;
                conn.discard = true; // remaining scan entries may still be on the socket
                return Ok(keys);
            }
            if next == "0" {
                break;
            }
            cursor = next;
        }
    }
    Ok(keys)
}

#[derive(Clone, Copy)]
pub(super) enum KeyType {
    String,
    Hash,
    List,
    Set,
    Zset,
    Stream,
    Json,
    Other,
}

impl KeyType {
    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "string" => Self::String,
            "hash" => Self::Hash,
            "list" => Self::List,
            "set" => Self::Set,
            "zset" => Self::Zset,
            "stream" => Self::Stream,
            "rejson-rl" | "json" => Self::Json,
            _ => Self::Other,
        }
    }
    pub fn preview(self, key: &str) -> String {
        match self {
            Self::String => format!("GET {key}"),
            Self::Hash => format!("HGETALL {key}"),
            Self::List => format!("LRANGE {key} 0 999"),
            Self::Set => format!("SSCAN {key} 0 COUNT 1000"),
            Self::Zset => format!("ZRANGE {key} 0 999 WITHSCORES"),
            Self::Stream => format!("XRANGE {key} - + COUNT 1000"),
            Self::Json => format!("JSON.GET {key}"),
            Self::Other => format!("TYPE {key}"),
        }
    }
}

pub(super) type Types = BTreeMap<String, KeyType>;

/// The keys found, each with its type and TTL while the budget lasts, and
/// whether the list is incomplete: keys left unfound, or listed untyped.
/// The caller sorts them and adds `incomplete_notice` once.
pub(super) fn details(
    conn: &mut Connection,
    keys: Keys,
    budget: &mut Budget,
) -> Result<(Vec<CatalogNode>, Types, bool)> {
    let mut nodes = Vec::new();
    let mut types = Types::new();
    let mut keys_vec: Vec<_> = keys.names.into_iter().collect();
    let mut incomplete = keys.incomplete;
    // Past the budget, keys are listed by name alone.
    let untyped = keys_vec.split_off(budget.typed.min(keys_vec.len()));
    budget.typed -= keys_vec.len();
    if !untyped.is_empty() {
        incomplete = true;
    }
    for key in &untyped {
        nodes.push(CatalogNode {
            name: name(key),
            detail: UNTYPED.into(),
            kind: NodeKind::Table,
            has_children: false,
        });
    }
    for batch in keys_vec.chunks(BATCH_SIZE) {
        let mut commands = Vec::new();
        for key in batch {
            for cmd in [b"TYPE".as_slice(), b"TTL"] {
                resp::encode(&mut commands, &[cmd, key])?;
            }
        }
        conn.send_frames(&commands)?;
        // An error in this pipeline leaves unread replies. Reconnect before
        // executing any other query on that connection.
        conn.discard = true;
        for key in batch {
            let ty = type_name(resp::read(conn.reader(), 256)?)?;
            let Reply::Int(ttl) = resp::read(conn.reader(), 32)? else {
                return Err(invalid("expected a TTL"));
            };
            if ty == "none" || ttl == -2 {
                continue;
            }
            let name = name(key);
            types.insert(name.clone(), KeyType::parse(&ty));
            nodes.push(CatalogNode {
                name,
                detail: if ttl >= 0 { format!("{ty}, TTL {ttl}s") } else { ty },
                kind: NodeKind::Table,
                has_children: false,
            });
        }
        conn.discard = false;
    }
    Ok((nodes, types, incomplete))
}

/// The entry that ends a listing that is incomplete.
pub(super) fn incomplete_notice() -> CatalogNode {
    CatalogNode {
        name: INCOMPLETE.into(),
        kind: NodeKind::Schema,
        has_children: false,
        detail: String::new(),
    }
}

pub(super) fn type_name(reply: Reply) -> Result<String> {
    match reply {
        Reply::Bytes(b) if b.len() <= 256 => String::from_utf8(b).map_err(|_| invalid("invalid TYPE name")),
        _ => Err(invalid("expected a key type")),
    }
}

/// Print ordinary key names literally. Encoded names always start with a
/// double quote, including the spelling of a key that itself starts with one.
pub(super) fn name(key: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(key)
        && !s.is_empty()
        && !s.starts_with('"')
        && s != INCOMPLETE
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        s.into()
    } else {
        quoted(key)
    }
}

pub(super) fn key_bytes(name: &str) -> Option<Vec<u8>> {
    if name == INCOMPLETE {
        return None;
    }
    if !name.starts_with('"') {
        return Some(name.as_bytes().to_vec());
    }
    let mut args = arguments(&format!("GET {name}")).ok()?;
    if args.len() == 2 { args.pop() } else { None }
}

pub(super) fn quote(key: &[u8]) -> String {
    if !key.is_empty()
        && key.iter().all(|b| b.is_ascii_alphanumeric() || b"_:.@/-".contains(b))
        && !key.windows(2).any(|p| matches!(p, b"--" | b"//"))
    {
        return String::from_utf8_lossy(key).into_owned();
    }
    quoted(key)
}

fn quoted(key: &[u8]) -> String {
    let mut out = String::from("\"");
    for &b in key {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(b as char),
            _ => write!(out, "\\x{b:02X}").expect("writing a String"),
        }
    }
    out.push('"');
    out
}
