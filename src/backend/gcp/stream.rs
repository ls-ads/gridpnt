//! Streamed replies from Google's REST APIs, read one message at a time.
//!
//! Google sends a streamed reply as one JSON array of messages, with an
//! error, if any, as the last element: `[{...}, {...}, {"error": {...}}]`.
//! The Spanner emulator's gateway (grpc-gateway) instead sends one object per
//! line: `{"result": message}`, or `{"error": status}` for an error. Both are
//! read here as they arrive, so a large reply never has to fit in memory,
//! and the caller can stop reading at any point (which drops the connection
//! and so ends the server's work on it).

use std::fmt;
use std::io::{BufRead, BufReader, Read};

use serde::Deserializer as _;
use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value as Json;

/// What a reader does with the messages of one reply.
pub(in crate::backend) trait Handler {
    /// One top-level field of a message. The handler must read the value,
    /// with `map.next_value` or `map.next_value_seed`, exactly once.
    fn field<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error>;

    /// The end of one message.
    fn end<E: de::Error>(&mut self) -> Result<(), E>;

    /// True once the handler stopped reading on purpose (for example one row
    /// past the row cap), so the error that stopped it is not a failure.
    fn stopped(&self) -> bool;
}

/// How reading ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::backend) enum Ended {
    /// The whole reply was read.
    Complete,
    /// The handler stopped early on purpose; the rest was not read.
    Stopped,
}

/// The message a handler gives `de::Error::custom` when it stops on purpose.
/// Never shown: `Handler::stopped` says the stop was wanted.
pub(in crate::backend) const STOP: &str = "gridpnt stopped reading";

/// Read every message of a streamed reply from `engine` into `handler`.
pub(in crate::backend) fn read<H: Handler>(engine: &str, body: impl Read, handler: &mut H) -> Result<Ended, String> {
    let mut body = BufReader::new(body);
    // Look at the first character to tell the two framings apart.
    let first = loop {
        let next = body
            .fill_buf()
            .map_err(|e| io_error(engine, &e.to_string()))?
            .first()
            .copied();
        match next {
            None => return Err(format!("[{engine} bad_reply] the reply was empty")),
            Some(b' ' | b'\t' | b'\n' | b'\r') => body.consume(1),
            Some(byte) => break byte,
        }
    };
    let mut state = State { handler, error: None };
    let mut reader = serde_json::Deserializer::from_reader(body);
    let outcome = if first == b'[' {
        (&mut reader)
            .deserialize_seq(Elements(&mut state))
            .and_then(|()| reader.end())
    } else {
        // Objects one after another, each read as it arrives.
        loop {
            match reader.end() {
                Ok(()) => break Ok(()),
                Err(e) if e.is_io() => break Err(e),
                // More text follows: the next object.
                Err(_) => {}
            }
            if let Err(e) = (&mut reader).deserialize_map(Element(&mut state)) {
                break Err(e);
            }
        }
    };
    match outcome {
        Ok(()) => Ok(Ended::Complete),
        Err(_) if state.handler.stopped() => Ok(Ended::Stopped),
        Err(_) if state.error.is_some() => {
            let (status, message) = state.error.unwrap_or_default();
            Err(format!("[{engine} {status}] {message}"))
        }
        Err(e) if e.is_io() => Err(io_error(engine, &e.to_string())),
        Err(e) => Err(format!("[{engine} bad_reply] the reply was not the expected JSON: {e}")),
    }
}

fn io_error(engine: &str, text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if lower.contains("timeout") || lower.contains("timed out") {
        // `enterprise::http::run` turns this into the caller's own timeout message.
        "request timed out".into()
    } else {
        format!("could not read the reply from {engine}: {text}")
    }
}

struct State<'h, H> {
    handler: &'h mut H,
    /// The status and message of an error the server sent in the stream.
    error: Option<(String, String)>,
}

/// Why reading stopped at an error the server sent; never shown, since
/// `State::error` holds the error itself.
const SERVER_ERROR: &str = "the server sent an error";

/// Keys that only an error status has at the top level of an element.
const STATUS_KEYS: &[&str] = &["code", "message", "status", "details"];

/// The array of messages in Google's framing.
struct Elements<'s, 'h, H>(&'s mut State<'h, H>);

impl<'de, H: Handler> Visitor<'de> for Elements<'_, '_, H> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of messages")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element_seed(Element(&mut *self.0))?.is_some() {}
        Ok(())
    }
}

/// One element: a message, `{"result": message}`, or an error.
struct Element<'s, 'h, H>(&'s mut State<'h, H>);

impl<'de, H: Handler> DeserializeSeed<'de> for Element<'_, '_, H> {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de, H: Handler> Visitor<'de> for Element<'_, '_, H> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a message object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let state = self.0;
        let mut message_fields = false;
        let mut status = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "result" => map.next_value_seed(Message(&mut *state))?,
                "error" => {
                    let error: Json = map.next_value()?;
                    state.error = Some(
                        super::status_of(&serde_json::json!({ "error": error }))
                            .unwrap_or_else(|| ("UNKNOWN".into(), String::new())),
                    );
                    return Err(de::Error::custom(SERVER_ERROR));
                }
                // A bare status object as an element is an error too.
                key if STATUS_KEYS.contains(&key) => {
                    status.insert(key.to_string(), map.next_value()?);
                }
                _ => {
                    message_fields = true;
                    state.handler.field(&key, &mut map)?;
                }
            }
        }
        if !status.is_empty() && !message_fields {
            state.error =
                Some(super::status_of(&Json::Object(status)).unwrap_or_else(|| ("UNKNOWN".into(), String::new())));
            return Err(de::Error::custom(SERVER_ERROR));
        }
        if message_fields {
            state.handler.end()?;
        }
        Ok(())
    }
}

/// The message inside `{"result": ...}`.
struct Message<'s, 'h, H>(&'s mut State<'h, H>);

impl<'de, H: Handler> DeserializeSeed<'de> for Message<'_, '_, H> {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de, H: Handler> Visitor<'de> for Message<'_, '_, H> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a message object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            self.0.handler.field(&key, &mut map)?;
        }
        self.0.handler.end()
    }
}

/// Skip a field's value.
pub(in crate::backend) fn skip<'de, A: MapAccess<'de>>(map: &mut A) -> Result<(), A::Error> {
    map.next_value::<IgnoredAny>().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Collects each message's `n` values and stops after `limit` messages.
    #[derive(Default)]
    struct Numbers {
        seen: Vec<i64>,
        messages: usize,
        limit: usize,
        stopped: bool,
    }

    impl Handler for Numbers {
        fn field<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            if key == "n" {
                self.seen.push(map.next_value()?);
                Ok(())
            } else {
                skip(map)
            }
        }
        fn end<E: de::Error>(&mut self) -> Result<(), E> {
            self.messages += 1;
            if self.messages == self.limit {
                self.stopped = true;
                return Err(E::custom(STOP));
            }
            Ok(())
        }
        fn stopped(&self) -> bool {
            self.stopped
        }
    }

    fn numbers(body: &str, limit: usize) -> (Result<Ended, String>, Vec<i64>) {
        let mut handler = Numbers {
            limit,
            ..Numbers::default()
        };
        let ended = read("Spanner", body.as_bytes(), &mut handler);
        (ended, handler.seen)
    }

    #[test]
    fn both_framings_are_read_message_by_message() {
        let array = r#" [ {"n": 1, "other": {"x": [1]}}, {"n": 2} ] "#;
        assert_eq!(numbers(array, 0), (Ok(Ended::Complete), vec![1, 2]));
        let lines = "{\"result\": {\"n\": 1}}\n{\"result\": {\"n\": 2}}\n";
        assert_eq!(numbers(lines, 0), (Ok(Ended::Complete), vec![1, 2]));
        // Stopping early needs none of the rest, even when it is cut off.
        assert_eq!(
            numbers(r#"[{"n": 1}, {"n": 2}, {"n": "#, 2),
            (Ok(Ended::Stopped), vec![1, 2])
        );
    }

    #[test]
    fn errors_in_the_stream_keep_their_status() {
        let google = r#"[{"n": 1}, {"error": {"code": 400, "message": "boom", "status": "INVALID_ARGUMENT"}}]"#;
        assert_eq!(numbers(google, 0).0, Err("[Spanner INVALID_ARGUMENT] boom".into()));
        let gateway = "{\"result\": {\"n\": 1}}\n{\"error\": {\"code\": 10, \"message\": \"try again\"}}\n";
        assert_eq!(numbers(gateway, 0).0, Err("[Spanner ABORTED] try again".into()));
        let bare = r#"[{"code": 3, "message": "bad", "details": []}]"#;
        assert_eq!(numbers(bare, 0).0, Err("[Spanner INVALID_ARGUMENT] bad".into()));
    }

    #[test]
    fn hostile_replies_are_errors_not_panics() {
        for body in [
            "",
            "   ",
            "[",
            "[1]",
            "[{\"n\": 1}] x",
            "{\"result\": 5}",
            "nope",
            "[{\"n\": \"x\"}]",
        ] {
            assert!(numbers(body, 0).0.is_err(), "{body:?}");
        }
        let deep = format!("[{}{}]", "{\"a\":".repeat(10_000), "}".repeat(10_000));
        assert!(numbers(&deep, 0).0.is_err());
    }
}
