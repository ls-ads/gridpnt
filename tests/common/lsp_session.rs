//! A language server running on a thread of its own, spoken to as an
//! editor would: messages go in through a pipe, and answers and
//! notifications come out as the server writes them.
//!
//! This has its own file rather than living in `common/mod.rs`: a test file
//! that includes a helper it never uses gets an unused-code warning, which
//! CI treats as an error.

#![allow(dead_code)]

use std::io::{self, BufReader, Cursor, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gridpnt::lsp::{self, LspServer};
use serde_json::{Value as Json, json};

/// How long a test waits for any one message before failing.
const PATIENCE: Duration = Duration::from_secs(30);

pub struct Session {
    input: Option<io::PipeWriter>,
    output: Receiver<Json>,
    /// Messages that arrived while waiting for another one.
    backlog: Vec<Json>,
    server: Option<JoinHandle<io::Result<u8>>>,
    next_id: i64,
}

/// Passes each message the server writes to the test.
struct Forward {
    buffer: Vec<u8>,
    to: Sender<Json>,
}

impl Write for Forward {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(data);
        Ok(data.len())
    }

    // The server flushes after every whole message.
    fn flush(&mut self) -> io::Result<()> {
        let mut written = Cursor::new(std::mem::take(&mut self.buffer));
        while let Some(message) = lsp::read_message(&mut written)? {
            let _ = self.to.send(message);
        }
        Ok(())
    }
}

impl Session {
    pub fn start(mut server: LspServer) -> Session {
        let (reader, writer) = io::pipe().expect("a pipe");
        let (to, output) = mpsc::channel();
        let forward = Forward { buffer: Vec::new(), to };
        let server = thread::spawn(move || server.serve(BufReader::new(reader), forward));
        Session {
            input: Some(writer),
            output,
            backlog: Vec::new(),
            server: Some(server),
            next_id: 1,
        }
    }

    pub fn send(&mut self, message: Json) {
        let input = self.input.as_mut().expect("the session is open");
        lsp::write_message(input, &message).expect("the server reads its input");
    }

    pub fn notify(&mut self, method: &str, params: Json) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Send a request; returns its id.
    pub fn request(&mut self, method: &str, params: Json) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// Send a request and wait for its whole answer.
    pub fn call(&mut self, method: &str, params: Json) -> Json {
        let id = self.request(method, params);
        self.answer(id)
    }

    /// Send a request and return the `result` of its answer.
    pub fn result(&mut self, method: &str, params: Json) -> Json {
        let answer = self.call(method, params);
        assert!(answer.get("error").is_none(), "{method} failed: {answer}");
        answer["result"].clone()
    }

    pub fn answer(&mut self, id: i64) -> Json {
        self.wait(|m| m.get("method").is_none() && m.get("id") == Some(&json!(id)))
    }

    /// The next message `wanted` picks, keeping the others for later.
    pub fn wait(&mut self, wanted: impl Fn(&Json) -> bool) -> Json {
        if let Some(at) = self.backlog.iter().position(&wanted) {
            return self.backlog.remove(at);
        }
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self.output.recv_timeout(left).expect("the server answered in time");
            if wanted(&message) {
                return message;
            }
            self.backlog.push(message);
        }
    }

    /// The next diagnostics published for `uri`.
    pub fn diagnostics(&mut self, uri: &str) -> Vec<Json> {
        let message = self.wait(|m| m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri);
        message["params"]["diagnostics"].as_array().cloned().unwrap_or_default()
    }

    /// The editor's hello: `initialize` with `capabilities`, then
    /// `initialized`. Returns the server's capabilities.
    pub fn initialize(&mut self, capabilities: Json) -> Json {
        let reply = self.result("initialize", json!({ "capabilities": capabilities }));
        self.notify("initialized", json!({}));
        reply["capabilities"].clone()
    }

    pub fn open(&mut self, uri: &str, language_id: &str, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": uri, "languageId": language_id, "version": 1, "text": text } }),
        );
    }

    /// Replace the whole text of an open document.
    pub fn replace(&mut self, uri: &str, version: i64, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({ "textDocument": { "uri": uri, "version": version }, "contentChanges": [{ "text": text }] }),
        );
    }

    /// End the session the way an editor does; returns the exit code.
    pub fn finish(mut self) -> u8 {
        self.result("shutdown", Json::Null);
        self.notify("exit", Json::Null);
        drop(self.input.take());
        let server = self.server.take().expect("still running");
        server
            .join()
            .expect("the server thread ended cleanly")
            .expect("no I/O error")
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Ending the input ends the server.
        drop(self.input.take());
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

/// Where `offset` is in `text` as LSP counts it, in UTF-16 or UTF-8.
pub fn position(text: &str, offset: usize, utf8: bool) -> Json {
    let before = &text[..offset];
    let line_start = before.rfind(['\n']).map_or(0, |at| at + 1);
    let line = before.matches('\n').count();
    let column = &before[line_start..];
    let character: usize = if utf8 {
        column.len()
    } else {
        column.chars().map(char::len_utf16).sum()
    };
    json!({ "line": line, "character": character })
}

/// The position just after the first `needle` in `text`.
pub fn after(text: &str, needle: &str, utf8: bool) -> Json {
    let at = text.find(needle).expect("the needle is in the text") + needle.len();
    position(text, at, utf8)
}
