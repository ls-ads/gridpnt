//! Redis commands consist of byte strings. The wire client sends the argument
//! array produced here, so an escaped newline in a key stays part of the key.

use super::{Kind, Verdict};

pub(super) fn classify(text: &str) -> Verdict {
    let args = match arguments(text) {
        Ok(args) => args,
        Err(reason) => return Verdict::new(Kind::Unknown, reason),
    };
    let Some((command, args)) = args.split_first() else {
        return Verdict::new(Kind::Empty, "nothing to run");
    };
    if allowed(command, args) {
        Verdict::new(Kind::Read, "read")
    } else {
        let reason = match command.as_slice() {
            b"KEYS" => "use SCAN to browse keys incrementally",
            b"INFO" => "INFO exposes server configuration",
            _ => "unrecognised or non-read Redis command or arguments",
        };
        Verdict::new(Kind::Unknown, reason)
    }
}

/// Read one redis-cli-style command. A file may end with a single line ending.
/// Quote punctuation that looks like comments or a second command to use it as data.
pub(crate) fn arguments(text: &str) -> Result<Vec<Vec<u8>>, &'static str> {
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if text
        .chars()
        .any(|c| (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("a Redis command must fit on one line; escape control bytes in quotes");
    }
    let mut bytes = text.as_bytes();
    let mut args = Vec::new();
    while let Some((&byte, rest)) = bytes.split_first() {
        if matches!(byte, b' ' | b'\t') {
            bytes = rest;
            continue;
        }
        let mut arg = Vec::new();
        while let Some((&byte, rest)) = bytes.split_first() {
            match byte {
                b' ' | b'\t' => break,
                b'"' | b'\'' => {
                    bytes = quoted(rest, byte, &mut arg)?;
                    if bytes.first().is_some_and(|b| !matches!(b, b' ' | b'\t')) {
                        return Err("expected whitespace after a quoted Redis argument");
                    }
                    break;
                }
                // BITFIELD_RO accepts an element index such as #10.
                b'#' if arg.is_empty() && rest.first().is_some_and(u8::is_ascii_digit) => arg.push(byte),
                b';' | b'|' | b'#' | b'(' | b')' | b'`' => return Err("quote punctuation in a Redis argument"),
                _ if [b"/*", b"*/", b"//", b"--", b"&&"]
                    .iter()
                    .any(|prefix| bytes.starts_with(*prefix)) =>
                {
                    return Err("quote comment markers and separators in a Redis argument");
                }
                _ => arg.push(byte),
            }
            bytes = rest;
        }
        if args.is_empty() {
            arg.make_ascii_uppercase();
        }
        args.push(arg);
    }
    Ok(args)
}

fn quoted<'a>(mut bytes: &'a [u8], quote: u8, arg: &mut Vec<u8>) -> Result<&'a [u8], &'static str> {
    while let Some((&b, rest)) = bytes.split_first() {
        bytes = rest;
        if b == quote {
            return Ok(bytes);
        }
        if b == b'\\' && (quote == b'"' || bytes.first() == Some(&b'\'')) {
            let (&escaped, rest) = bytes.split_first().ok_or("unfinished escape in a Redis argument")?;
            bytes = rest;
            if escaped == b'x'
                && let [a, b, tail @ ..] = bytes
                && let (Some(high), Some(low)) = ((*a as char).to_digit(16), (*b as char).to_digit(16))
            {
                arg.push((high * 16 + low) as u8);
                bytes = tail;
            } else {
                arg.push(match escaped {
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'b' => 8,
                    b'a' => 7,
                    other => other,
                });
            }
        } else {
            arg.push(b);
        }
    }
    Err("unterminated quoted Redis argument")
}

fn word(arg: &[u8], words: &[&[u8]]) -> bool {
    words.iter().any(|w| arg.eq_ignore_ascii_case(w))
}

/// Each listed option consumes exactly the stated number of arguments.
fn options(mut args: &[Vec<u8>], grammar: &[(&[u8], usize)]) -> bool {
    while let Some((name, rest)) = args.split_first() {
        let Some((_, n)) = grammar.iter().find(|(w, _)| name.eq_ignore_ascii_case(w)) else {
            return false;
        };
        let Some(tail) = rest.get(*n..) else { return false };
        args = tail;
    }
    true
}

fn count(arg: &[u8]) -> Option<usize> {
    std::str::from_utf8(arg).ok()?.parse().ok()
}

fn allowed(cmd: &[u8], a: &[Vec<u8>]) -> bool {
    let n = a.len();
    match cmd {
        b"PING" => n <= 1,
        b"TIME" | b"DBSIZE" => n == 0,
        b"GET" | b"STRLEN" | b"TYPE" | b"TTL" | b"PTTL" | b"EXPIRETIME" | b"PEXPIRETIME" | b"HGETALL" | b"HKEYS"
        | b"HVALS" | b"HLEN" | b"LLEN" | b"SMEMBERS" | b"SCARD" | b"ZCARD" | b"XLEN" | b"ECHO" | b"FT.INFO" => n == 1,
        b"HGET" | b"HEXISTS" | b"HSTRLEN" | b"LINDEX" | b"SISMEMBER" | b"ZSCORE" | b"GETBIT" => n == 2,
        b"GETRANGE" | b"SUBSTR" | b"LRANGE" | b"ZCOUNT" | b"ZLEXCOUNT" => n == 3,
        b"MGET" | b"EXISTS" | b"SINTER" | b"SUNION" | b"SDIFF" => n >= 1,
        b"HMGET" | b"SMISMEMBER" | b"ZMSCORE" | b"GEOPOS" | b"GEOHASH" => n >= 2,
        b"SRANDMEMBER" | b"JSON.TYPE" | b"JSON.STRLEN" | b"JSON.ARRLEN" | b"JSON.OBJKEYS" => (1..=2).contains(&n),
        b"JSON.GET" => n >= 1,
        b"HRANDFIELD" | b"ZRANDMEMBER" => {
            (1..=2).contains(&n)
                || (n == 3
                    && a[2].eq_ignore_ascii_case(if cmd == b"HRANDFIELD" {
                        b"WITHVALUES"
                    } else {
                        b"WITHSCORES"
                    }))
        }
        b"LPOS" => n >= 2 && options(&a[2..], &[(b"RANK", 1), (b"COUNT", 1), (b"MAXLEN", 1)]),
        b"SCAN" => n >= 1 && options(&a[1..], &[(b"MATCH", 1), (b"COUNT", 1), (b"TYPE", 1)]),
        b"HSCAN" => n >= 2 && options(&a[2..], &[(b"MATCH", 1), (b"COUNT", 1), (b"NOVALUES", 0)]),
        b"SSCAN" | b"ZSCAN" => n >= 2 && options(&a[2..], &[(b"MATCH", 1), (b"COUNT", 1)]),
        b"ZRANGE" | b"ZRANGEBYSCORE" | b"ZRANGEBYLEX" | b"ZREVRANGE" | b"ZREVRANGEBYSCORE" | b"ZREVRANGEBYLEX" => {
            n >= 3
                && options(
                    &a[3..],
                    &[
                        (b"WITHSCORES", 0),
                        (b"BYSCORE", 0),
                        (b"BYLEX", 0),
                        (b"REV", 0),
                        (b"LIMIT", 2),
                    ],
                )
        }
        b"ZRANK" | b"ZREVRANK" => n == 2 || (n == 3 && a[2].eq_ignore_ascii_case(b"WITHSCORE")),
        b"ZINTER" | b"ZUNION" | b"ZDIFF" | b"SINTERCARD" | b"ZINTERCARD" => set_operation(cmd, a),
        b"XRANGE" | b"XREVRANGE" => n >= 3 && options(&a[3..], &[(b"COUNT", 1)]),
        b"XINFO" => match a {
            [op, _] => word(op, &[b"STREAM", b"GROUPS"]),
            [op, _, _] if op.eq_ignore_ascii_case(b"CONSUMERS") => true,
            [op, _, full, rest @ ..] => {
                op.eq_ignore_ascii_case(b"STREAM")
                    && full.eq_ignore_ascii_case(b"FULL")
                    && options(rest, &[(b"COUNT", 1)])
            }
            _ => false,
        },
        b"OBJECT" => n == 2 && word(&a[0], &[b"ENCODING", b"REFCOUNT", b"IDLETIME", b"FREQ"]),
        b"MEMORY" => n >= 2 && a[0].eq_ignore_ascii_case(b"USAGE") && options(&a[2..], &[(b"SAMPLES", 1)]),
        b"GEODIST" => n == 3 || (n == 4 && word(&a[3], &[b"M", b"KM", b"FT", b"MI"])),
        b"GEOSEARCH" | b"GEORADIUS_RO" | b"GEORADIUSBYMEMBER_RO" => {
            let tail = match cmd {
                b"GEOSEARCH" => geo_area(a),
                b"GEORADIUS_RO" => a.get(5..),
                _ => a.get(4..),
            };
            tail.is_some_and(|tail| {
                options(
                    tail,
                    &[
                        (b"COUNT", 1),
                        (b"ANY", 0),
                        (b"ASC", 0),
                        (b"DESC", 0),
                        (b"WITHCOORD", 0),
                        (b"WITHDIST", 0),
                        (b"WITHHASH", 0),
                    ],
                )
            })
        }
        b"BITCOUNT" => matches!(n, 1 | 3) || (n == 4 && word(&a[3], &[b"BIT", b"BYTE"])),
        b"BITPOS" => (2..=4).contains(&n) || (n == 5 && word(&a[4], &[b"BIT", b"BYTE"])),
        b"BITFIELD_RO" => {
            n >= 4
                && a[1..]
                    .chunks(3)
                    .all(|part| part.len() == 3 && part[0].eq_ignore_ascii_case(b"GET"))
        }
        b"LCS" => {
            n >= 2
                && options(
                    &a[2..],
                    &[(b"LEN", 0), (b"IDX", 0), (b"MINMATCHLEN", 1), (b"WITHMATCHLEN", 0)],
                )
        }
        b"SORT_RO" => {
            n >= 1
                && options(
                    &a[1..],
                    &[
                        (b"BY", 1),
                        (b"LIMIT", 2),
                        (b"GET", 1),
                        (b"ASC", 0),
                        (b"DESC", 0),
                        (b"ALPHA", 0),
                    ],
                )
        }
        b"TS.GET" => n == 1 || (n == 2 && a[1].eq_ignore_ascii_case(b"LATEST")),
        // Module and Redis 8 reads (DB-042). None of these has an option that
        // writes, so only their arity is checked; the backend also asks the
        // server whether it flags each one read-only.
        b"TS.RANGE" | b"TS.REVRANGE" => n >= 3,
        b"TS.MRANGE" | b"TS.MREVRANGE" => n >= 4,
        b"TS.MGET" | b"FT.SEARCH" | b"FT.EXPLAIN" | b"JSON.MGET" | b"BF.MEXISTS" | b"CF.MEXISTS" | b"CMS.QUERY"
        | b"TOPK.QUERY" | b"TDIGEST.QUANTILE" | b"TDIGEST.CDF" | b"TDIGEST.RANK" | b"TDIGEST.REVRANK"
        | b"TDIGEST.BYRANK" | b"TDIGEST.BYREVRANK" => n >= 2,
        // An aggregation cursor lives on the server until deleted.
        b"FT.AGGREGATE" => n >= 2 && !a.iter().any(|arg| arg.eq_ignore_ascii_case(b"WITHCURSOR")),
        b"TS.QUERYINDEX" => n >= 1,
        b"TS.INFO" | b"BF.INFO" | b"JSON.OBJLEN" | b"TOPK.LIST" | b"VRANDMEMBER" => (1..=2).contains(&n),
        b"FT.SYNDUMP" | b"BF.CARD" | b"CF.INFO" | b"CMS.INFO" | b"TOPK.INFO" | b"TDIGEST.MIN" | b"TDIGEST.MAX"
        | b"TDIGEST.INFO" | b"VCARD" | b"VDIM" | b"VINFO" => n == 1,
        b"FT.TAGVALS" | b"BF.EXISTS" | b"CF.EXISTS" | b"CF.COUNT" | b"VGETATTR" | b"VISMEMBER" => n == 2,
        b"VEMB" | b"VLINKS" => (2..=3).contains(&n),
        b"TDIGEST.TRIMMED_MEAN" => n == 3,
        b"VSIM" => n >= 3,
        b"FT._LIST" | b"GRAPH.LIST" => n == 0,
        // FalkorDB refuses any write inside a read-only query.
        b"GRAPH.RO_QUERY" => n >= 2,
        _ => false,
    }
}

fn set_operation(cmd: &[u8], args: &[Vec<u8>]) -> bool {
    let Some((first, rest)) = args.split_first() else {
        return false;
    };
    let Some(keys) = count(first).filter(|n| *n > 0) else {
        return false;
    };
    let Some(tail) = rest.get(keys..) else { return false };
    match cmd {
        b"SINTERCARD" | b"ZINTERCARD" => options(tail, &[(b"LIMIT", 1)]),
        b"ZDIFF" => options(tail, &[(b"WITHSCORES", 0)]),
        _ => options(tail, &[(b"WEIGHTS", keys), (b"AGGREGATE", 1), (b"WITHSCORES", 0)]),
    }
}

/// Arguments after the mandatory origin and search area in GEOSEARCH.
fn geo_area(a: &[Vec<u8>]) -> Option<&[Vec<u8>]> {
    let area = match a {
        [_, from, _, rest @ ..] if from.eq_ignore_ascii_case(b"FROMMEMBER") => rest,
        [_, from, _, _, rest @ ..] if from.eq_ignore_ascii_case(b"FROMLONLAT") => rest,
        _ => return None,
    };
    match area {
        [by, _, unit, rest @ ..]
            if by.eq_ignore_ascii_case(b"BYRADIUS") && word(unit, &[b"M", b"KM", b"FT", b"MI"]) =>
        {
            Some(rest)
        }
        [by, _, _, unit, rest @ ..]
            if by.eq_ignore_ascii_case(b"BYBOX") && word(unit, &[b"M", b"KM", b"FT", b"MI"]) =>
        {
            Some(rest)
        }
        _ => None,
    }
}
