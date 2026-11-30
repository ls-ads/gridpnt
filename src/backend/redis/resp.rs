//! RESP primitives. Read aggregate headers separately so the grid can stop
//! in the middle of a reply and discard the connection at either result cap.

use std::fmt;
use std::io::{self, BufRead, Read, Write};

pub(super) const BYTE_LIMIT: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_BULK: usize = 512 * 1024 * 1024;

#[derive(Debug)]
pub(super) enum Error {
    Server { code: String, message: String },
    Broken(String),
    Limit,
}

impl Error {
    /// An error element can be followed by more elements of the same reply.
    /// Keep its code for privacy, but discard the unfinished connection.
    pub fn inside_aggregate(self) -> Self {
        match self {
            Self::Server { .. } => Self::Broken(self.to_string()),
            other => other,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Server { code, message } => write!(f, "[Redis {code}] {message}"),
            Self::Broken(s) => f.write_str(s),
            Self::Limit => f.write_str("Redis reply exceeds the size limit"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Self::Broken("timed out".into()),
            _ => Self::Broken(format!("Redis connection lost: {e}")),
        }
    }
}

pub(super) type Result<T> = std::result::Result<T, Error>;

pub(super) fn invalid(reason: &str) -> Error {
    Error::Broken(format!("invalid Redis reply: {reason}"))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Group {
    Array,
    Map,
    Set,
}

#[derive(Debug)]
pub(super) enum Reply {
    Bytes(Vec<u8>),
    Int(i64),
    Double(f64),
    Big(String),
    Bool(bool),
    Null,
    Group(Group, Vec<Reply>),
}

pub(super) enum Head {
    Scalar(Reply),
    Group(Group, usize), // number of wire values (twice the pair count for maps)
}

pub(super) fn encode(out: &mut Vec<u8>, args: &[impl AsRef<[u8]>]) -> Result<()> {
    write!(out, "*{}\r\n", args.len())?;
    for arg in args {
        let arg = arg.as_ref();
        write!(out, "${}\r\n", arg.len())?;
        out.extend_from_slice(arg);
        out.extend_from_slice(b"\r\n");
    }
    Ok(())
}

/// Read through CRLF without allocating for a length the peer merely claimed.
fn line(r: &mut impl BufRead, limit: usize) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    let n = r.take(limit as u64 + 2).read_until(b'\n', &mut line)?;
    if !line.ends_with(b"\r\n") {
        return Err(if n == limit + 2 {
            Error::Limit
        } else {
            invalid("missing CRLF")
        });
    }
    line.truncate(n - 2);
    if line.contains(&b'\r') {
        return Err(invalid("CR in a simple string"));
    }
    Ok(line)
}

fn number<T: std::str::FromStr>(bytes: &[u8]) -> Result<T> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid("invalid number"))
}

fn length(bytes: &[u8]) -> Result<usize> {
    if !bytes.iter().all(u8::is_ascii_digit) {
        return Err(invalid("invalid length"));
    }
    number(bytes)
}

fn server_error(bytes: &[u8]) -> Error {
    let text = String::from_utf8_lossy(bytes);
    let (word, message) = text.split_once(' ').unwrap_or((&text, ""));
    if !word.is_empty() && word.len() <= 32 && word.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') {
        Error::Server {
            code: word.into(),
            message: message.into(),
        }
    } else {
        Error::Server {
            code: "ERR".into(),
            message: text.into_owned(),
        }
    }
}

fn bulk(r: &mut impl BufRead, len: usize, budget: usize) -> Result<Vec<u8>> {
    if len > MAX_BULK {
        return Err(invalid("bulk length out of range"));
    }
    if len > budget {
        return Err(Error::Limit);
    }
    let mut out = Vec::new();
    r.take(len as u64).read_to_end(&mut out)?;
    let mut end = [0; 2];
    r.read_exact(&mut end)?;
    if out.len() != len || end != *b"\r\n" {
        return Err(invalid("incomplete bulk string"));
    }
    Ok(out)
}

pub(super) fn head(r: &mut impl BufRead, budget: usize) -> Result<Head> {
    header(r, budget, 0)
}

pub(super) fn header(r: &mut impl BufRead, budget: usize, depth: usize) -> Result<Head> {
    if depth > MAX_DEPTH {
        return Err(invalid("nesting is too deep"));
    }
    loop {
        let mut tag = [0];
        r.read_exact(&mut tag)?;
        let limit = match tag[0] {
            b'+' | b'(' => budget,
            b'-' => 64 * 1024,
            _ => 64,
        };
        let data = line(r, limit).map_err(|e| match e {
            Error::Limit if tag[0] == b'-' => Error::Broken("[Redis ERR] server error too long".into()),
            Error::Limit if !matches!(tag[0], b'+' | b'(') => invalid("RESP header too long"),
            other => other,
        })?;
        let scalar = match (tag[0], data.as_slice()) {
            (b'+', _) => Reply::Bytes(data),
            (b'-', _) => return Err(server_error(&data)),
            (b':', _) => Reply::Int(number(&data)?),
            (b',', _) => Reply::Double(number(&data)?),
            (b'(', digits)
                if digits
                    .strip_prefix(b"-")
                    .or_else(|| digits.strip_prefix(b"+"))
                    .unwrap_or(digits)
                    .iter()
                    .all(u8::is_ascii_digit)
                    && digits.last().is_some_and(u8::is_ascii_digit) =>
            {
                Reply::Big(String::from_utf8(data).map_err(|_| invalid("invalid big number"))?)
            }
            (b'#', b"t") => Reply::Bool(true),
            (b'#', b"f") => Reply::Bool(false),
            (b'_', b"") | (b'$' | b'*', b"-1") => Reply::Null,
            (b'$' | b'=' | b'!', _) => {
                let len = length(&data)?;
                let raw_limit = match tag[0] {
                    b'!' if len > 64 * 1024 => return Err(Error::Broken("[Redis ERR] server error too long".into())),
                    b'!' => 64 * 1024,
                    b'=' => budget.saturating_add(4),
                    _ => budget,
                };
                let mut bytes = bulk(r, len, raw_limit)?;
                if tag[0] == b'!' {
                    return Err(server_error(&bytes));
                }
                if tag[0] == b'=' {
                    if bytes.get(3) != Some(&b':') {
                        return Err(invalid("invalid verbatim string"));
                    }
                    bytes.drain(..4);
                }
                Reply::Bytes(bytes)
            }
            (b'*' | b'~' | b'%' | b'|' | b'>', _) => {
                let n = length(&data)?;
                if n > i32::MAX as usize {
                    return Err(invalid("aggregate length out of range"));
                }
                let (kind, count) = match tag[0] {
                    b'%' | b'|' => (Group::Map, n * 2),
                    b'~' => (Group::Set, n),
                    _ => (Group::Array, n),
                };
                if matches!(tag[0], b'|' | b'>') {
                    // Attributes and unsolicited pushes are outside the command's result.
                    let mut remaining = 64 * 1024;
                    read_group(r, kind, count, &mut remaining, depth)?;
                    continue;
                }
                return Ok(Head::Group(kind, count));
            }
            _ => return Err(invalid("unknown or malformed RESP type")),
        };
        return Ok(Head::Scalar(scalar));
    }
}

pub(super) fn read(r: &mut impl BufRead, mut budget: usize) -> Result<Reply> {
    read_at(r, &mut budget, 0)
}

fn read_at(r: &mut impl BufRead, budget: &mut usize, depth: usize) -> Result<Reply> {
    match header(r, *budget, depth)? {
        Head::Scalar(v) => {
            let used = match &v {
                Reply::Bytes(b) => b.len(),
                Reply::Big(s) => s.len(),
                _ => 0,
            };
            *budget = budget.checked_sub(used).ok_or(Error::Limit)?;
            Ok(v)
        }
        Head::Group(kind, count) => read_group(r, kind, count, budget, depth),
    }
}

fn read_group(r: &mut impl BufRead, kind: Group, count: usize, budget: &mut usize, depth: usize) -> Result<Reply> {
    // A nested aggregate of tiny or empty values still takes memory.
    let overhead = count.checked_mul(std::mem::size_of::<Reply>()).ok_or(Error::Limit)?;
    *budget = budget.checked_sub(overhead).ok_or(Error::Limit)?;
    let mut values = Vec::new();
    for _ in 0..count {
        values.push(read_at(r, budget, depth + 1).map_err(Error::inside_aggregate)?);
    }
    Ok(Reply::Group(kind, values))
}

pub(super) fn cursor(r: &mut impl BufRead) -> Result<String> {
    let Reply::Bytes(bytes) = read(r, 20)? else {
        return Err(invalid("expected a scan cursor"));
    };
    let n: u64 = number(&bytes)?;
    Ok(n.to_string())
}
