//! JSON-RPC 2.0 over stdio with LSP's `Content-Length` framing, and the
//! outbox that writes answers.
//!
//! Requests are answered on worker threads, so they may finish in any
//! order. LSP asks that answers come back in roughly the order the
//! requests did, so the outbox holds an answer until every earlier one is
//! written. Notifications (diagnostics) go out at once.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::sync::Mutex;

use serde_json::{Value as Json, json};

/// Hard cap on a single incoming message body (16 MiB).
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

// JSON-RPC and LSP error codes.
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const REQUEST_CANCELLED: i64 = -32800;
pub const REQUEST_FAILED: i64 = -32803;

/// Read one `Content-Length`-framed message. Returns `Ok(None)` at EOF.
pub fn read_message(input: &mut impl BufRead) -> io::Result<Option<Json>> {
    let mut content_length: Option<usize> = None;
    let mut header = String::new();
    loop {
        header.clear();
        let read = input.read_line(&mut header)?;
        if read == 0 {
            return Ok(None);
        }
        let line = header.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            let len: usize = value
                .trim()
                .parse()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length"))?;
            if len > MAX_MESSAGE_BYTES {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "LSP message too large"));
            }
            content_length = Some(len);
        }
    }
    let length = content_length.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length"))?;
    let mut body = vec![0u8; length];
    input.read_exact(&mut body)?;
    let parsed = serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(parsed))
}

/// Write one `Content-Length`-framed message and flush it.
pub fn write_message(output: &mut impl Write, message: &Json) -> io::Result<()> {
    let body = serde_json::to_vec(message).map_err(io::Error::other)?;
    write!(output, "Content-Length: {}\r\n\r\n", body.len())?;
    output.write_all(&body)?;
    output.flush()
}

pub fn ok(id: Json, result: Json) -> Json {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn error(id: Json, code: i64, message: &str) -> Json {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// An error that also carries `data`, which an editor plugin can act on
/// while other editors just show the message.
pub fn error_with_data(id: Json, code: i64, message: &str, data: Json) -> Json {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message, "data": data } })
}

pub fn notification(method: &str, params: Json) -> Json {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

/// Writes answers in request order and notifications at once.
pub struct Outbox<W: Write> {
    inner: Mutex<Inner<W>>,
}

struct Inner<W> {
    writer: W,
    /// The sequence number of the next answer to write.
    next: u64,
    /// Answers that finished before an earlier one.
    waiting: BTreeMap<u64, Json>,
    /// The first write that failed; nothing more is written after it.
    failed: Option<io::Error>,
}

impl<W: Write> Outbox<W> {
    pub fn new(writer: W) -> Self {
        Outbox {
            inner: Mutex::new(Inner {
                writer,
                next: 0,
                waiting: BTreeMap::new(),
                failed: None,
            }),
        }
    }

    /// The answer to the request numbered `sequence` (numbered from 0 in
    /// the order the requests arrived, each exactly once).
    pub fn answer(&self, sequence: u64, message: Json) {
        let mut inner = self.lock();
        inner.waiting.insert(sequence, message);
        loop {
            let next = inner.next;
            let Some(message) = inner.waiting.remove(&next) else {
                break;
            };
            inner.next += 1;
            inner.write(&message);
        }
    }

    pub fn notify(&self, message: Json) {
        self.lock().write(&message);
    }

    /// The first write error, if any.
    pub fn finish(self) -> io::Result<()> {
        let inner = self.inner.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner());
        match inner.failed {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner<W>> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl<W: Write> Inner<W> {
    fn write(&mut self, message: &Json) {
        if self.failed.is_none()
            && let Err(error) = write_message(&mut self.writer, message)
        {
            self.failed = Some(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_leave_in_request_order() {
        let outbox = Outbox::new(Vec::new());
        outbox.answer(1, ok(json!(2), json!("second")));
        outbox.notify(notification("note", json!({})));
        outbox.answer(0, ok(json!(1), json!("first")));
        let mut written = std::io::Cursor::new(outbox.inner.into_inner().unwrap().writer);
        let mut order = Vec::new();
        while let Some(message) = read_message(&mut written).unwrap() {
            order.push(message["result"].as_str().unwrap_or("note").to_string());
        }
        assert_eq!(order, ["note", "first", "second"]);
    }
}
