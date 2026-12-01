//! Loopback Splunk REST API (the management port) for integration and
//! conformance tests.
//!
//! Serves the five operations gridpnt calls, as Splunk answers them with
//! `output_mode=json`: `POST /services/search/v2/jobs` (a form; 201 with
//! `{"sid": ...}`), `GET /services/search/v2/jobs/<sid>` (the job's state
//! under `entry[0].content`), `GET .../<sid>/results` (`fields`, then at
//! most `count` and `max_count` of the `results`), `POST .../<sid>/control`
//! with `action=cancel`, and `GET /services/data/indexes`. Errors are
//! `{"messages": [{"type": ..., "text": ...}]}` with an HTTP status, and a
//! cancelled job is gone (404), as in Splunk. Words in a search pick its
//! fate: `slow` runs until cancelled, `twice` answers its first state ask
//! with 204 and no body, as Splunk may before a job is ready, `jobfail`
//! fails, `syntax_error` is refused when the job is created,
//! and `badsid` answers with a job id that is not plain; `many`, `five`,
//! `typed`, `vault`, `people`, `stats`, `makeresults` and `| metadata ...
//! index=<name>` pick its results, and a final `| table a, b` keeps only
//! those fields. Every request must carry `Authorization: Bearer
//! splunk-token`.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error, in one event, and in the
/// name of a field Splunk extracted from that event's text.
pub const SERVER_SECRET: &str = "CANARY_SPLUNK_SERVER_SIDE_42";
pub const TOKEN: &str = "Bearer splunk-token";

struct Job {
    sid: String,
    /// The form the job was started with.
    form: Vec<(String, String)>,
    polls: usize,
    cancelled: bool,
}

impl Job {
    fn get(&self, key: &str) -> String {
        self.form
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }
}

#[derive(Default)]
struct State {
    jobs: Vec<Job>,
}

pub struct FakeSplunk {
    pub server: Server,
    state: Arc<Mutex<State>>,
}

impl FakeSplunk {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let shared = Arc::clone(&state);
        FakeSplunk {
            server: Server::start(move |request| answer(request, &shared)),
            state,
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The `search` of each job started, in order; job `n` has sid `1700000000.<n>`.
    pub fn searches(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .jobs
            .iter()
            .map(|job| job.get("search"))
            .collect()
    }

    /// One field of the form job `n` was started with, empty when absent.
    pub fn form(&self, n: usize, key: &str) -> String {
        self.state.lock().unwrap().jobs[n].get(key)
    }

    /// Whether job `n` has a field `key` in its form.
    pub fn has(&self, n: usize, key: &str) -> bool {
        self.state.lock().unwrap().jobs[n].form.iter().any(|(k, _)| k == key)
    }

    /// How often job `n`'s state was asked for.
    pub fn polls(&self, n: usize) -> usize {
        self.state.lock().unwrap().jobs[n].polls
    }

    /// Whether job `n` was cancelled.
    pub fn cancelled(&self, n: usize) -> bool {
        self.state.lock().unwrap().jobs.get(n).is_some_and(|job| job.cancelled)
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap_or(b'?'));
            i += 3;
        } else {
            out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `a=1&b=2`, from a query string or a form body.
pub fn params(text: &str) -> Vec<(String, String)> {
    text.split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

fn messages(status: u16, kind: &str, text: &str) -> Response {
    Response::json(status, &json!({ "messages": [{ "type": kind, "text": text }] }))
}

/// Splunk's own fields of an event.
const EVENT_FIELDS: [&str; 9] = [
    "_bkt",
    "_cd",
    "_raw",
    "_si",
    "_time",
    "host",
    "index",
    "source",
    "sourcetype",
];

/// One event `age` seconds before the newest (2023-11-14T22:13:20Z),
/// written as Splunk writes it for a user in UTC-8, with `extra` fields.
fn event(age: u32, sourcetype: &str, raw: &str, extra: &[(&str, &str)]) -> Json {
    let mut event = json!({
        "_bkt": "main~1~ABCD",
        "_cd": format!("1:{age}"),
        "_raw": raw,
        "_si": ["splunk-1", "main"],
        "_time": format!("2023-11-14T14:13:{:02}.000-08:00", 20 - age),
        "host": "web-1",
        "index": "main",
        "source": "/var/log/app.log",
        "sourcetype": sourcetype,
    });
    for (name, value) in extra {
        event[*name] = json!(value);
    }
    event
}

/// The fields list of events with `extra` fields.
fn event_fields(extra: &[&str]) -> Vec<Json> {
    EVENT_FIELDS
        .iter()
        .chain(extra)
        .map(|name| json!({ "name": name }))
        .collect()
}

fn numbered(n: u32) -> (Vec<Json>, Vec<Json>) {
    let rows = (0..n).map(|i| event(i, "app", &format!("line {i}"), &[])).collect();
    (event_fields(&[]), rows)
}

/// The fields and every result of `search`, before any limit.
fn results(search: &str) -> (Vec<Json>, Vec<Json>) {
    if search.starts_with("| metadata") {
        let row = |sourcetype: &str, count: &str| {
            json!({"firstTime": "1699999000", "lastTime": "1700000000", "recentTime": "1700000000",
                   "sourcetype": sourcetype, "totalCount": count, "type": "sourcetypes"})
        };
        let rows = if search.ends_with("index=main") {
            vec![row("people", "3"), row("we\"ird", "1"), row("access_combined", "20")]
        } else if search.ends_with("index=vault") {
            vec![row("secrets", "1")]
        } else {
            Vec::new()
        };
        let fields = [
            "firstTime",
            "lastTime",
            "recentTime",
            "sourcetype",
            "totalCount",
            "type",
        ];
        return (fields.iter().map(|f| json!({ "name": f })).collect(), rows);
    }
    if search.contains("many") {
        return numbered(20);
    }
    if search.contains("five") {
        return numbered(5);
    }
    if search.contains("typed") {
        let rows = vec![
            event(0, "app", "world", &[("level", "warn")]),
            event(1, "app", "hello", &[("level", "info")]),
        ];
        return (event_fields(&["level"]), rows);
    }
    if search.contains("vault") {
        // Splunk extracts `key=value` pairs from the text, so a field's name
        // can be data too.
        let derived = format!("user_{SERVER_SECRET}");
        let raw = format!("password={SERVER_SECRET} {derived}=1");
        let rows = vec![event(0, "secrets", &raw, &[("secret", SERVER_SECRET), (&derived, "1")])];
        return (event_fields(&["secret", &derived]), rows);
    }
    if search.contains("people") {
        let rows = vec![
            event(0, "people", "Ada joined", &[("id", "1"), ("name", "Ada")]),
            event(1, "people", "Grace joined", &[("id", "2"), ("name", "Grace")]),
            event(2, "people", "Linus joined", &[("id", "3"), ("name", "Linus")]),
        ];
        return (event_fields(&["id", "name"]), rows);
    }
    if search.contains("stats") {
        let fields = vec![json!({"name": "host", "groupby_rank": "0"}), json!({"name": "count"})];
        return (fields, vec![json!({"host": "web-1", "count": "3"})]);
    }
    if search.contains("makeresults") {
        return (
            vec![json!({"name": "_time"})],
            vec![json!({"_time": "2023-11-14T14:13:20.000-08:00"})],
        );
    }
    numbered(2)
}

/// A search that ends `| table a, b` keeps only those fields, in that order.
fn table(search: &str, (fields, rows): (Vec<Json>, Vec<Json>)) -> (Vec<Json>, Vec<Json>) {
    let Some((_, list)) = search.split_once("| table ") else {
        return (fields, rows);
    };
    let list = list.split('|').next().unwrap_or(list);
    let wanted: Vec<&str> = list
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|name| !name.is_empty())
        .collect();
    let rows = rows
        .into_iter()
        .map(|row| {
            let kept: serde_json::Map<String, Json> = wanted
                .iter()
                .filter_map(|name| row.get(*name).map(|value| (name.to_string(), value.clone())))
                .collect();
            Json::Object(kept)
        })
        .collect();
    (wanted.iter().map(|name| json!({ "name": name })).collect(), rows)
}

fn answer(request: &Request, state: &Mutex<State>) -> Response {
    if request.header("authorization") != Some(TOKEN) {
        return messages(401, "WARN", "call not properly authenticated");
    }
    let (path, query) = request.path.split_once('?').unwrap_or((request.path.as_str(), ""));
    let query = params(query);
    let body = params(&String::from_utf8_lossy(&request.body));
    let mut state = state.lock().unwrap();
    match (request.method.as_str(), path) {
        ("POST", "/services/search/v2/jobs") => start(body, &mut state),
        ("GET", "/services/data/indexes") => {
            let entry = |name: &str, count: &str, disabled: bool| {
                json!({"name": name, "content": {"datatype": "event", "disabled": disabled,
                       "totalEventCount": count, "currentDBSizeMB": 1}})
            };
            Response::json(
                200,
                &json!({"entry": [
                    entry("_internal", "1000", false),
                    entry("main", "23", false),
                    entry("vault", "1", false),
                    entry("old", "0", true),
                    entry("bad name", "1", false),
                ]}),
            )
        }
        (method, path) if path.starts_with("/services/search/v2/jobs/") => {
            let rest = &path["/services/search/v2/jobs/".len()..];
            let (sid, action) = rest.split_once('/').unwrap_or((rest, ""));
            let Some(job) = state.jobs.iter_mut().find(|job| job.sid == sid && !job.cancelled) else {
                return messages(404, "ERROR", &format!("Unknown sid {SERVER_SECRET}."));
            };
            match (method, action) {
                ("GET", "") => status(job),
                ("GET", "results") => {
                    let (fields, rows) = table(&job.get("search"), results(&job.get("search")));
                    let count: usize = query
                        .iter()
                        .find(|(k, _)| k == "count")
                        .and_then(|(_, v)| v.parse().ok())
                        .unwrap_or(100);
                    let kept: usize = job.get("max_count").parse().unwrap_or(10_000);
                    let rows: Vec<Json> = rows.into_iter().take(count.min(kept)).collect();
                    Response::json(
                        200,
                        &json!({"preview": false, "init_offset": 0, "messages": [], "fields": fields, "results": rows}),
                    )
                }
                ("POST", "control") if body.iter().any(|(k, v)| k == "action" && v == "cancel") => {
                    job.cancelled = true;
                    messages(200, "INFO", "Search job cancelled.")
                }
                _ => messages(400, "ERROR", "unknown action"),
            }
        }
        _ => messages(404, "ERROR", &format!("Not Found {SERVER_SECRET}")),
    }
}

fn start(form: Vec<(String, String)>, state: &mut State) -> Response {
    let search = form
        .iter()
        .find(|(k, _)| k == "search")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    // Splunk runs a search string only when it starts with a command.
    if !(search.starts_with("search ") || search.starts_with('|')) {
        let word = search.split_whitespace().next().unwrap_or("");
        return messages(400, "FATAL", &format!("Unknown search command '{word}'."));
    }
    if search.contains("syntax_error") {
        return messages(
            400,
            "FATAL",
            &format!("Error in 'search' command: Unable to parse the search near '{SERVER_SECRET}'."),
        );
    }
    let sid = if search.contains("badsid") {
        "../../data/indexes".to_string()
    } else {
        format!("1700000000.{}", state.jobs.len())
    };
    state.jobs.push(Job {
        sid: sid.clone(),
        form,
        polls: 0,
        cancelled: false,
    });
    Response::json(201, &json!({ "sid": sid }))
}

fn status(job: &mut Job) -> Response {
    job.polls += 1;
    let search = job.get("search");
    let (_, rows) = results(&search);
    let kept: usize = job.get("max_count").parse().unwrap_or(10_000);
    // Before a job is ready, Splunk may answer 204 with no body.
    if search.contains("twice") && job.polls == 1 {
        return Response::text(204, "application/json", "");
    }
    let (dispatch, done, failed, messages) = if search.contains("slow") {
        ("RUNNING", false, false, json!([]))
    } else if search.contains("jobfail") {
        let text = format!("Error in 'eval' command: The expression is malformed near '{SERVER_SECRET}'.");
        ("FAILED", true, true, json!([{ "type": "FATAL", "text": text }]))
    } else {
        ("DONE", true, false, json!([]))
    };
    Response::json(
        200,
        &json!({"entry": [{"name": job.sid, "content": {
            "sid": job.sid,
            "dispatchState": dispatch,
            "isDone": done,
            "isFailed": failed,
            // Splunk stops a job early once it holds `max_count` results.
            "isFinalized": done && rows.len() > kept,
            "messages": messages,
        }}]}),
    )
}
