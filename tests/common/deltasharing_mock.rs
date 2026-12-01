//! A loopback Delta Sharing server and the file store its presigned URLs
//! point at.
//!
//! The sharing server (on `http_mock::Server`) answers share `sales`:
//! schemas (in two pages), all tables, a table's metadata and its files.
//! The file store serves Parquet files the test wrote, answering `HEAD` and
//! byte ranges as object storage does, since DuckDB reads in ranges. Each
//! file URL carries a signature, as a presigned URL would.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

pub const TOKEN: &str = "share-token";
/// A value only the server knows: in its errors.
pub const SERVER_SECRET: &str = "CANARY_SHARING_SERVER_SIDE_42";
/// The signature on every presigned URL: a credential in itself.
pub const SIGNATURE: &str = "PRESIGNED_SIGNATURE_9f8e7d";

pub struct FakeSharing {
    pub server: Server,
    pub files: FileStore,
}

impl FakeSharing {
    /// `files` maps a file's name to its bytes.
    pub fn start(files: HashMap<String, Vec<u8>>) -> Self {
        let files = FileStore::start(files);
        let base = files.url();
        FakeSharing {
            server: Server::start(move |request| answer(request, &base)),
            files,
        }
    }

    /// The sharing endpoint, as a profile file holds it.
    pub fn endpoint(&self) -> String {
        format!("{}/delta-sharing", self.server.url)
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }
}

fn ok(body: Json) -> Response {
    Response::json(200, &body)
}

fn error(status: u16, code: &str) -> Response {
    Response::json(
        status,
        &json!({"errorCode": code, "message": format!("{code} {SERVER_SECRET}")}),
    )
}

fn lines(values: &[Json]) -> Response {
    let text: Vec<String> = values.iter().map(Json::to_string).collect();
    Response::text(200, "application/x-ndjson", text.join("\n") + "\n")
}

fn metadata(schema: &Json, partitions: &[&str]) -> Json {
    json!({"metaData": {"id": "t", "format": {"provider": "parquet"},
        "schemaString": schema.to_string(), "partitionColumns": partitions}})
}

fn answer(request: &Request, files: &str) -> Response {
    if request.header("authorization") != Some(&format!("Bearer {TOKEN}")) {
        return error(401, "UNAUTHENTICATED");
    }
    let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
    let query = request.path.split_once('?').map_or("", |(_, q)| q);
    let Some(rest) = path.strip_prefix("/delta-sharing/shares/sales") else {
        return error(404, "RESOURCE_DOES_NOT_EXIST");
    };
    let people = json!({"type": "struct", "fields": [
        {"name": "id", "type": "long", "nullable": true, "metadata": {}},
        {"name": "name", "type": "string", "nullable": true, "metadata": {}}]});
    let events = json!({"type": "struct", "fields": [
        {"name": "id", "type": "long", "nullable": true, "metadata": {}},
        {"name": "day", "type": "date", "nullable": true, "metadata": {}}]});
    let url = |name: &str| format!("{files}/f/{name}.parquet?X-Amz-Signature={SIGNATURE}");
    let protocol = json!({"protocol": {"minReaderVersion": 1}});
    match (request.method.as_str(), rest) {
        ("GET", "/schemas") if query.is_empty() => {
            ok(json!({"items": [{"name": "default", "share": "sales"}], "nextPageToken": "page 2"}))
        }
        ("GET", "/schemas") => ok(json!({"items": [{"name": "archive", "share": "sales"}]})),
        ("GET", "/all-tables") => ok(json!({"items": [
            {"name": "people", "schema": "default", "share": "sales"},
            {"name": "events", "schema": "default", "share": "sales"},
            {"name": "empty", "schema": "default", "share": "sales"},
            {"name": "broken", "schema": "default", "share": "sales"},
            {"name": "people", "schema": "archive", "share": "sales"}]})),
        ("GET", "/schemas/default/tables/people/metadata") => lines(&[protocol, metadata(&people, &[])]),
        ("GET", "/schemas/default/tables/events/metadata") => lines(&[protocol, metadata(&events, &["day"])]),
        ("POST", "/schemas/default/tables/people/query") | ("POST", "/schemas/archive/tables/people/query") => {
            lines(&[
                protocol,
                metadata(&people, &[]),
                json!({"file": {"url": url("people"), "id": "1", "partitionValues": {}, "size": 1}}),
            ])
        }
        ("POST", "/schemas/default/tables/events/query") => lines(&[
            protocol,
            metadata(&events, &["day"]),
            json!({"file": {"url": url("events1"), "id": "1", "partitionValues": {"day": "2026-01-01"}, "size": 1}}),
            json!({"file": {"url": url("events2"), "id": "2", "partitionValues": {"day": "2026-01-02"}, "size": 1}}),
        ]),
        ("POST", "/schemas/default/tables/empty/query") => lines(&[protocol, metadata(&people, &[])]),
        ("POST", "/schemas/default/tables/broken/query") => lines(&[
            protocol,
            metadata(&people, &[]),
            json!({"file": {"url": url("missing"), "id": "1", "partitionValues": {}, "size": 1}}),
        ]),
        _ => error(404, "RESOURCE_DOES_NOT_EXIST"),
    }
}

/// Files served as object storage serves them: `HEAD`, and `GET` of the
/// whole file or a byte range.
pub struct FileStore {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    pub hits: Arc<Mutex<Vec<String>>>,
}

impl FileStore {
    fn start(files: HashMap<String, Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(Mutex::new(Vec::new()));
        let files = Arc::new(files);
        let (done, seen) = (Arc::clone(&stop), Arc::clone(&hits));
        let handle = thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (files, seen) = (Arc::clone(&files), Arc::clone(&seen));
                        thread::spawn(move || {
                            let _ = serve(stream, &files, &seen);
                        });
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        FileStore {
            port,
            stop,
            handle: Some(handle),
            hits,
        }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for FileStore {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve(mut stream: TcpStream, files: &HashMap<String, Vec<u8>>, hits: &Mutex<Vec<String>>) -> std::io::Result<()> {
    // Windows Winsock inherits non-blocking mode from the listening socket.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = match stream.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        };
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&buf[..n]);
        if raw.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&raw).to_string();
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("").to_string();
    let target = first.next().unwrap_or("").to_string();
    hits.lock().unwrap().push(format!("{method} {target}"));
    let range = head
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(k, _)| k.trim().eq_ignore_ascii_case("range"))
        })
        .and_then(|(_, v)| v.trim().strip_prefix("bytes="))
        .and_then(|r| r.split_once('-'))
        .map(|(a, b)| (a.trim().parse::<usize>().ok(), b.trim().parse::<usize>().ok()));
    let (path, signature) = target.split_once('?').unwrap_or((target.as_str(), ""));
    let name = path.strip_prefix("/f/").and_then(|n| n.strip_suffix(".parquet"));
    let file = name
        .and_then(|n| files.get(n))
        .filter(|_| signature == format!("X-Amz-Signature={SIGNATURE}"));
    let Some(bytes) = file else {
        let body = b"<Error><Code>AccessDenied</Code></Error>";
        let head = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        if method != "HEAD" {
            stream.write_all(body)?;
        }
        return Ok(());
    };
    let total = bytes.len();
    let (status, start, end) = match range {
        Some((Some(a), b)) if a < total => {
            let end = b.map_or(total - 1, |b| b.min(total - 1));
            ("206 Partial Content", a, end)
        }
        Some((None, Some(suffix))) if suffix > 0 => ("206 Partial Content", total.saturating_sub(suffix), total - 1),
        _ => ("200 OK", 0, total.saturating_sub(1)),
    };
    let body = if total == 0 { &bytes[..0] } else { &bytes[start..=end] };
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n",
        if method == "HEAD" { total } else { body.len() }
    );
    if status.starts_with("206") {
        head.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if method != "HEAD" {
        stream.write_all(body)?;
    }
    stream.flush()
}
