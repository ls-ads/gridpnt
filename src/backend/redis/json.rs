//! Render one nested RESP value directly into a size-limited JSON cell.
//! In particular, millions of small array elements need no Rust object tree.

use std::io::{self, BufRead, Write};

use super::resp::{self, Error, Group, Head, Reply, Result, invalid};

pub(super) fn group(r: &mut impl BufRead, kind: Group, count: usize, limit: usize) -> Result<String> {
    let mut out = Json::new(limit);
    out.group(r, kind, count, 0)?;
    String::from_utf8(out.bytes).map_err(|_| invalid("invalid JSON encoding"))
}

struct Json {
    bytes: Vec<u8>,
    limit: usize,
}

impl Json {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }
    fn remaining(&self) -> usize {
        self.limit - self.bytes.len()
    }
    fn push(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > self.remaining() {
            return Err(Error::Limit);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn string(&mut self, text: &str) -> Result<()> {
        serde_json::to_writer(self, text).map_err(|_| Error::Limit)
    }

    /// Return whether this value is a UTF-8 string suitable as a JSON object key.
    fn value(&mut self, r: &mut impl BufRead, depth: usize) -> Result<bool> {
        match resp::header(r, self.remaining(), depth).map_err(Error::inside_aggregate)? {
            Head::Group(kind, count) => self.group(r, kind, count, depth)?,
            Head::Scalar(v) => match v {
                Reply::Bytes(b) => match std::str::from_utf8(&b) {
                    Ok(s) => {
                        self.string(s)?;
                        return Ok(true);
                    }
                    Err(_) => self.string(&format!("<blob {} bytes>", b.len()))?,
                },
                Reply::Null => self.push(b"null")?,
                Reply::Bool(b) => self.push(if b { b"true" } else { b"false" })?,
                Reply::Int(i) => self.push(i.to_string().as_bytes())?,
                Reply::Double(x) if x.is_finite() => serde_json::to_writer(self, &x).map_err(|_| Error::Limit)?,
                Reply::Double(x) => self.string(&x.to_string())?,
                Reply::Big(s) => {
                    // RESP allows a sign. JSON numbers require canonical leading digits.
                    let digits = s.trim_start_matches(['+', '-']).trim_start_matches('0');
                    if digits.is_empty() {
                        self.push(b"0")?;
                    } else {
                        if s.starts_with('-') {
                            self.push(b"-")?;
                        }
                        self.push(digits.as_bytes())?;
                    }
                }
                Reply::Group(..) => return Err(invalid("expected a scalar")),
            },
        }
        Ok(false)
    }

    fn group(&mut self, r: &mut impl BufRead, kind: Group, count: usize, depth: usize) -> Result<()> {
        if kind == Group::Map {
            return self.map(r, count, depth);
        }
        self.push(b"[")?;
        for i in 0..count {
            if i > 0 {
                self.push(b",")?;
            }
            self.value(r, depth + 1)?;
        }
        self.push(b"]")
    }

    fn map(&mut self, r: &mut impl BufRead, count: usize, depth: usize) -> Result<()> {
        // Map keys need not be strings. Buffer their encoded bytes and offsets
        // until we know whether this is a JSON object or an array of pairs.
        let punctuation = if count == 0 { 2 } else { count.saturating_add(1) };
        let mut body = Json::new(self.remaining().checked_sub(punctuation).ok_or(Error::Limit)?);
        let mut ends = Vec::new();
        let mut object = true;
        for _ in 0..count / 2 {
            let string_key = body.value(r, depth + 1)?;
            if object && !string_key {
                object = false;
                // Each pair gets an extra pair of brackets.
                if body.remaining() < count {
                    return Err(Error::Limit);
                }
                body.limit -= count;
            }
            let key_end = body.bytes.len();
            body.value(r, depth + 1)?;
            ends.push((key_end, body.bytes.len()));
        }
        self.push(if object { b"{" } else { b"[" })?;
        let mut start = 0;
        for (key_end, end) in ends {
            if start > 0 {
                self.push(b",")?;
            }
            if !object {
                self.push(b"[")?;
            }
            self.push(&body.bytes[start..key_end])?;
            self.push(if object { b":" } else { b"," })?;
            self.push(&body.bytes[key_end..end])?;
            if !object {
                self.push(b"]")?;
            }
            start = end;
        }
        self.push(if object { b"}" } else { b"]" })
    }
}

impl Write for Json {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.push(bytes).map_err(|_| io::Error::other("JSON cell too large"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
