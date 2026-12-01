//! An etcd read, as one strict JSON object. (DB-052, D-042)
//!
//! gridpnt reads etcd through one call only, the range read of its JSON
//! gateway (`POST /v3/kv/range`), so a query names what to read and nothing
//! else:
//!
//! - `key`: one key; or `prefix`: every key that starts with it (`""` for
//!   every key). Exactly one of the two.
//! - `limit`: the most keys to return (0, or none, leaves only gridpnt's
//!   row cap);
//! - `revision`: read the store as it was at that revision;
//! - `keys_only`: leave the values out.
//!
//! Keys are text here and bytes on the server: gridpnt sends their UTF-8
//! bytes. There is no way to name a put, a delete, a transaction, a lease or
//! a watch, and unknown or repeated keys, wrong types and trailing text are
//! refused.

use super::json::{self as strict, Json};
use super::{Kind, Verdict};

/// A checked read of a range of keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    /// The first key to read.
    pub key: Vec<u8>,
    /// One past the last key to read; `None` reads `key` alone, and a single
    /// zero byte reads every key from `key` on (etcd's own convention).
    pub range_end: Option<Vec<u8>>,
    /// The user's own limit, if any.
    pub limit: Option<u64>,
    pub revision: Option<i64>,
    pub keys_only: bool,
}

/// The keys an etcd read may hold. The language server offers exactly
/// these.
pub const KEYS: &[&str] = &["key", "prefix", "limit", "revision", "keys_only"];

pub(super) fn classify(text: &str) -> Verdict {
    match parse(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

/// Check `text` and return the range it reads.
pub fn parse(text: &str) -> Result<Range, String> {
    let Json::Object(pairs) = strict::parse(text)? else {
        return Err("an etcd query is one JSON object, such as {\"prefix\": \"/app/\"}".into());
    };
    let mut key = None;
    let mut prefix = None;
    let mut limit = None;
    let mut revision = None;
    let mut keys_only = false;
    for (name, value) in &pairs {
        if !KEYS.contains(&name.as_str()) {
            return Err(format!(
                "`{name}` is not part of an etcd read (name `key` or `prefix`, with `limit`, `revision` or `keys_only`)"
            ));
        }
        match (name.as_str(), value) {
            ("key", Json::String(k)) if !k.is_empty() => key = Some(k.clone()),
            ("key", _) => return Err("`key` names one key, a string that is not empty".into()),
            ("prefix", Json::String(p)) => prefix = Some(p.clone()),
            ("prefix", _) => return Err("`prefix` is a string (\"\" for every key)".into()),
            // etcd reads 0 as "no limit"; gridpnt's cap still applies.
            ("limit", Json::Integer(n)) if *n >= 0 => limit = (*n > 0).then_some(*n as u64),
            ("limit", _) => return Err("`limit` is a whole number, 0 or more".into()),
            ("revision", Json::Integer(n)) if *n > 0 => revision = Some(*n),
            ("revision", _) => return Err("`revision` is a whole number, 1 or more".into()),
            ("keys_only", Json::Bool(b)) => keys_only = *b,
            ("keys_only", _) => return Err("`keys_only` is true or false".into()),
            _ => {
                return Err(format!(
                    "`{name}` is not part of an etcd read (name `key` or `prefix`, with `limit`, `revision` or `keys_only`)"
                ));
            }
        }
    }
    let (key, range_end) = match (key, prefix) {
        (Some(key), None) => (key.into_bytes(), None),
        (None, Some(prefix)) => {
            let prefix = prefix.into_bytes();
            let end = prefix_end(&prefix).unwrap_or_else(|| vec![0]);
            // An empty key is not a key to etcd; one zero byte is the first.
            let start = if prefix.is_empty() { vec![0] } else { prefix };
            (start, Some(end))
        }
        (Some(_), Some(_)) => return Err("name either `key` or `prefix`, not both".into()),
        (None, None) => return Err("name a `key` or a `prefix`, as in {\"prefix\": \"/app/\"}".into()),
    };
    Ok(Range {
        key,
        range_end,
        limit,
        revision,
        keys_only,
    })
}

/// The first key after every key that starts with `prefix`: the prefix with
/// its trailing 0xff bytes dropped and its last byte raised by one. `None`
/// when no such key exists (an empty prefix, or one of 0xff bytes only).
pub fn prefix_end(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut end = prefix.to_vec();
    while let Some(last) = end.pop() {
        if last < 0xff {
            end.push(last + 1);
            return Some(end);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prefix_reads_up_to_the_next_key_after_it() {
        let range = parse(r#"{"prefix": "/app/", "limit": 5, "keys_only": true}"#).unwrap();
        assert_eq!(range.key, b"/app/");
        assert_eq!(range.range_end.as_deref(), Some(&b"/app0"[..]));
        assert_eq!((range.limit, range.keys_only), (Some(5), true));
        let all = parse(r#"{"prefix": ""}"#).unwrap();
        assert_eq!((all.key, all.range_end), (vec![0], Some(vec![0])));
        let one = parse(r#"{"key": "/app/name", "revision": 7, "limit": 0}"#).unwrap();
        assert_eq!((one.range_end, one.revision, one.limit), (None, Some(7), None));
        assert_eq!(prefix_end(b"a\xff\xff"), Some(b"b".to_vec()));
        assert_eq!(prefix_end(b"\xff"), None);
        assert_eq!(prefix_end(b""), None);
    }
}
