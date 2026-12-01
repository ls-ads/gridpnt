//! Splunk Enterprise and Splunk Cloud over the REST API on the management
//! port, queried with SPL. (DB-046, D-042)
//!
//! - Read-only: the SPL guard allows only commands that read and checks
//!   every search (here as well as in `exec`), and gridpnt calls only the
//!   operations in `client`. On the server, a role that imports no other
//!   role and holds only `search` (with `get_metadata` for the catalog's
//!   source types and `input_file` for `inputlookup`), its indexes limited
//!   by `srchIndexesAllowed`, keeps it so. Importing the built-in `user`
//!   role would bring `run_collect`, `run_mcollect`, `output_file`,
//!   `run_sendalert`, `run_dump`, `run_custom_command` and
//!   `rest_access_server_endpoints`, which let commands write or act, and an
//!   imported capability cannot be taken away. (SAFE-002, SAFE-004)
//! - A query runs as a search job (`exec_mode=normal`): gridpnt starts it,
//!   asks for its state until it is done, then reads its results. The text
//!   before the first `|` goes to the `search` command, as Splunk's own
//!   search bar sends it. A `# range` line (see `guard::logs`) sets how far
//!   back the job reaches; without one it covers the last hour, as the
//!   other log stores do, unless the search sets `earliest=` itself.
//! - Caps: the job keeps at most one result past the cap (`max_count`) and
//!   gridpnt reads that many (`count`), so an extra one shows the result was
//!   cut off; a job Splunk finalized early is marked cut off too. Splunk
//!   stops a job at gridpnt's timeout (`max_time`) even if gridpnt has gone,
//!   and keeps a finished one for two minutes (`timeout`). Cancel and
//!   timeout cancel the job. (SAFE-005)
//! - Credentials: `SPLUNK_TOKEN`, an authentication token sent as a bearer
//!   token, or `user` with `SPLUNK_PASSWORD`. (SAFE-009)
//!
//! Results become rows in the order Splunk lists their fields, with `_time`
//! first (as ISO 8601 UTC) and `_raw` last. Splunk's bookkeeping fields
//! (`_bkt`, `_cd`, `_si` ...) are left out, as Splunk's own pages leave them
//! out, unless the query names one. A field with several values shows them
//! as a JSON list.
//!
//! The catalog lists the indexes this user may search; under each, the
//! source types found in it (`| metadata type=sourcetypes`, a search job
//! of its own); under each source type, the fields every event has. Field
//! names Splunk extracts from the events' text are data, so privacy mode
//! shows positional names when a result holds one the query did not write.
//! (D-024)

mod client;
mod time;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

pub use client::Credentials;
use client::{Client, Endpoint};
use serde_json::Value as Json;

use super::enterprise::{Operation, http};
use super::json_stream::Reply;
use super::logs::{self, CATALOG_CAP, CATALOG_TIMEOUT, Table};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value};
use crate::config;
use crate::guard::{self, spl};

/// How long Splunk keeps a finished job (`timeout`): time enough to read
/// its results, and not so long that they linger on the server.
const KEEP_FINISHED_JOB: Duration = Duration::from_secs(120);
/// The first wait for a job, and the longest between two asks.
const FIRST_POLL: Duration = Duration::from_millis(100);
const MAX_POLL: Duration = Duration::from_secs(1);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);

/// The fields every event has, listed under each source type.
const EVENT_FIELDS: [(&str, &str); 5] = [
    ("_time", "timestamp"),
    ("host", "field"),
    ("source", "field"),
    ("sourcetype", "field"),
    ("_raw", "text"),
];

pub struct Splunk {
    client: Client,
    label: String,
    /// Index names to list instead of every index.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Splunk {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Splunk {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Splunk) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    /// The indexes this user may search, or the pinned ones. A name that is
    /// not plain is left out, since gridpnt writes it into searches.
    fn indexes(&self) -> Result<Vec<CatalogNode>> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let client = self.client.clone();
        let params = [("output_mode", "json".to_string()), ("count", "0".to_string())];
        let reply = http::run(&op, move |op, _| {
            client.json(Endpoint::Indexes, &params, op.remaining()?)
        })?;
        Ok(reply["entry"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| !flag(&entry["content"]["disabled"]))
            .filter_map(|entry| {
                let name = entry["name"].as_str()?;
                let wanted = self.pins.is_empty() || self.pins.iter().any(|pin| pin == name);
                (wanted && spl::is_plain_name(name)).then(|| CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Schema,
                    detail: events(&entry["content"]["totalEventCount"]),
                    has_children: true,
                })
            })
            .take(CATALOG_CAP)
            .collect())
    }

    /// The source types found in `index` over all time.
    fn sourcetypes(&self, index: &str) -> Result<Vec<CatalogNode>> {
        if !spl::is_plain_name(index) {
            return Err("[Splunk bad_name] not a plain index name".into());
        }
        let found = self.run(
            &format!("| metadata type=sourcetypes index={index}"),
            None,
            CATALOG_CAP,
            CATALOG_TIMEOUT,
        )?;
        let column = |name: &str| found.columns.iter().position(|c| c == name);
        let Some(names) = column("sourcetype") else {
            return Ok(Vec::new());
        };
        let counts = column("totalCount");
        Ok(found
            .rows
            .iter()
            .filter_map(|row| {
                let Value::Text(name) = &row[names] else {
                    return None;
                };
                let detail = match counts.map(|i| &row[i]) {
                    Some(Value::Text(count)) => format!("{count} events"),
                    _ => String::new(),
                };
                Some(CatalogNode {
                    name: name.clone(),
                    kind: NodeKind::Table,
                    detail,
                    has_children: true,
                })
            })
            .collect())
    }

    /// Run `query` (the text after its header lines) as a search job over
    /// the last `range` (all time when `None`), keeping at most `cap` rows.
    /// The guard checks every job, the catalog's too.
    fn run(&self, query: &str, range: Option<Duration>, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Spl, query);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let mut form = vec![
            ("search", spl::job_search(query)),
            ("exec_mode", "normal".to_string()),
            ("output_mode", "json".to_string()),
            // One result past the cap shows the result was cut off.
            ("max_count", cap.saturating_add(1).to_string()),
            ("max_time", timeout.as_secs().max(1).to_string()),
            ("timeout", KEEP_FINISHED_JOB.as_secs().to_string()),
        ];
        if let Some(range) = range {
            form.push(("earliest_time", format!("-{}s", range.as_secs().max(1))));
            form.push(("latest_time", "now".to_string()));
        }
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        let query = query.to_string();
        http::run(&op, move |op, job| {
            let started = client.json(Endpoint::Jobs, &form, op.submission_timeout()?)?;
            let sid = started["sid"]
                .as_str()
                .filter(|sid| client::is_sid(sid))
                .ok_or("[Splunk bad_reply] the reply has no plain job id")?
                .to_string();
            let (stopper, stop_sid) = (client.clone(), sid.clone());
            // Cancel and timeout cancel the job on the server as well.
            job.track(move || cancel(&stopper, &stop_sid))?;
            let result = wait_and_read(&client, &sid, &query, cap, &op);
            job.finished(&op, &result);
            result
        })
    }
}

/// Ask Splunk to cancel job `sid`. Best effort: it may have ended.
fn cancel(client: &Client, sid: &str) {
    let form = [("action", "cancel".to_string()), ("output_mode", "json".to_string())];
    let _ = client.json(Endpoint::Control(sid), &form, CANCEL_TIMEOUT);
}

/// Wait for job `sid` to finish, then read at most `cap` of its results.
fn wait_and_read(client: &Client, sid: &str, query: &str, cap: usize, op: &Operation) -> Result<ResultSet> {
    let mut pause = FIRST_POLL;
    let finalized = loop {
        // A job takes a moment to start, so the first ask waits too.
        thread::sleep(pause.min(op.remaining()?));
        let state = client.json(
            Endpoint::Job(sid),
            &[("output_mode", "json".to_string())],
            op.remaining()?,
        )?;
        let content = &state["entry"][0]["content"];
        let dispatch = content["dispatchState"].as_str().unwrap_or("");
        if flag(&content["isFailed"]) || dispatch == "FAILED" {
            return Err(failure(&content["messages"]));
        }
        if flag(&content["isDone"]) || dispatch == "DONE" {
            // Stopped early, by `max_count` or `max_time`.
            break flag(&content["isFinalized"]);
        }
        if matches!(
            dispatch,
            "INTERNAL_CANCEL" | "USER_CANCEL" | "BAD_INPUT_CANCEL" | "QUIT"
        ) {
            return Err("[Splunk cancelled] the search job was cancelled on the server".into());
        }
        pause = (pause * 3 / 2).min(MAX_POLL);
    };
    let reply = client.results(sid, cap, op.remaining()?)?;
    rows(reply, query, cap, finalized)
}

/// `[Splunk <TYPE>] message` for a failed job, from the most serious of
/// the messages it left. Only a plain upper-case type reaches the prefix.
fn failure(messages: &Json) -> String {
    match client::first_message(messages) {
        Some((kind, text)) if (1..=16).contains(&kind.len()) && kind.bytes().all(|b| b.is_ascii_uppercase()) => {
            format!("[Splunk {kind}] {text}")
        }
        Some((_, text)) => format!("[Splunk failed] {text}"),
        None => "[Splunk failed] the search job failed".into(),
    }
}

/// Results as rows: fields in Splunk's order, `_time` first and `_raw`
/// last, bookkeeping fields left out unless the query names them.
fn rows(reply: Reply, query: &str, cap: usize, finalized: bool) -> Result<ResultSet> {
    let results = match reply.field {
        Json::Array(results) => results,
        Json::Null => Vec::new(),
        _ => return Err("[Splunk bad_reply] results is not a list".into()),
    };
    // `fields` names them in Splunk's order, as strings or as `{"name": ...}`;
    // a field a result holds besides follows.
    let mut names: Vec<String> = reply
        .other
        .get("fields")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|field| field.as_str().or_else(|| field["name"].as_str()))
        .map(str::to_string)
        .collect();
    for name in reply.columns {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.retain(|name| shown(name, query));
    let mut table = Table::new("_time", "_raw", "field");
    table.declare(names.iter().cloned());
    let mut truncated = results.len() > cap || reply.stopped || finalized;
    for result in results.iter().take(cap) {
        let fields = names
            .iter()
            .filter_map(|name| result.get(name).map(|cell| (name.clone(), value(name, cell))));
        if !table.push(fields) {
            truncated = true;
            break;
        }
    }
    Ok(table.finish(truncated))
}

/// Splunk's bookkeeping fields start with `_`; all but `_time` and `_raw`
/// are left out unless the query names one.
fn shown(name: &str, query: &str) -> bool {
    !name.starts_with('_') || name == "_time" || name == "_raw" || spl::mentions(query, name)
}

/// One cell. Splunk sends text; a field with several values is a list.
fn value(name: &str, cell: &Json) -> Value {
    match cell {
        Json::Null => Value::Null,
        Json::String(text) if name == "_time" => Value::Text(time::utc(text)),
        Json::String(text) => Value::Text(text.clone()),
        other => Value::Text(other.to_string()),
    }
}

/// A JSON flag that Splunk may write as `true` or as `"1"`.
fn flag(value: &Json) -> bool {
    value.as_bool().unwrap_or(false) || value.as_i64() == Some(1) || matches!(value.as_str(), Some("1" | "true"))
}

/// `12345 events` from a count Splunk sends as a number or as text.
fn events(count: &Json) -> String {
    let count = count.as_u64().or_else(|| count.as_str().and_then(|c| c.parse().ok()));
    count.map_or_else(String::new, |count| format!("{count} events"))
}

impl Backend for Splunk {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.indexes(),
            [index] => self.sourcetypes(index),
            [_, _] => Ok(EVENT_FIELDS
                .iter()
                .map(|(name, detail)| CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Column,
                    detail: detail.to_string(),
                    has_children: false,
                })
                .collect()),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        spl::quote(name)
    }

    /// The search for one source type's events in one index.
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [index, sourcetype] = path else { return None };
        spl::is_plain_name(index).then(|| format!("search index={index} sourcetype={}", spl::quote(sourcetype)))
    }

    /// The search alone shows the newest events.
    fn preview_sql(&self, path: &[String]) -> Option<String> {
        self.relation_sql(path)
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("{relation}\n| head 100")
        } else {
            format!("{relation}\n| table {}\n| head 100", columns.join(", "))
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Spl, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let (header, query) = guard::logs::split(text)?;
        let range = header.range.map_or(logs::DEFAULT_RANGE, |r| r.range);
        self.run(query, Some(range), limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Spl
    }

    fn column_names_from_values(&self, text: &str, columns: &[String]) -> bool {
        spl::names_columns_from_values(text, columns)
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn reply(body: Json, cap: usize) -> Reply {
        crate::backend::json_stream::read(
            "Splunk",
            body.to_string().as_bytes(),
            crate::backend::json_stream::Shape::Field("results"),
            cap,
        )
        .unwrap()
    }

    #[test]
    fn results_keep_splunks_order_with_the_time_first_and_the_event_last() {
        let body = json!({
            "preview": false,
            "fields": [{"name": "_bkt"}, {"name": "_raw"}, {"name": "_time"}, {"name": "host"},
                       {"name": "status", "groupby_rank": "0"}, "tags"],
            "results": [
                {"_bkt": "main~1", "_raw": "GET /a 200", "_time": "2023-11-14T14:13:20.000-08:00",
                 "host": "web-1", "status": "200", "tags": ["a", "b"]},
                {"_raw": "GET /b 500", "_time": "2023-11-14T14:13:19.000-08:00", "host": "web-2", "extra": "x"},
            ],
        });
        let rs = rows(reply(body.clone(), 10), "index=web", 10, false).unwrap();
        assert_eq!(rs.columns, ["_time", "host", "status", "tags", "extra", "_raw"]);
        assert_eq!(
            rs.column_types,
            ["timestamp", "field", "field", "field", "field", "text"]
        );
        assert_eq!(rs.rows[0][0], Value::Text("2023-11-14T22:13:20.000Z".into()));
        assert_eq!(rs.rows[0][3], Value::Text("[\"a\",\"b\"]".into()));
        assert_eq!(rs.rows[1][2], Value::Null);
        assert_eq!(rs.rows[1][4], Value::Text("x".into()));
        assert!(!rs.truncated);
        // A bookkeeping field the query names is shown.
        let named = rows(reply(body.clone(), 10), "index=web | table _bkt, host", 10, false).unwrap();
        assert!(named.columns.contains(&"_bkt".to_string()));
        // One past the cap, or a job Splunk stopped early, is cut off.
        let capped = rows(reply(body.clone(), 1), "index=web", 1, false).unwrap();
        assert!(capped.truncated && capped.rows.len() == 1);
        assert!(rows(reply(body, 10), "index=web", 10, true).unwrap().truncated);
        assert!(rows(reply(json!({"results": {"x": 1}}), 10), "x", 10, false).is_err());
        assert_eq!(
            rows(reply(json!({}), 10), "x", 10, false).unwrap().columns,
            Vec::<String>::new()
        );
    }

    #[test]
    fn failures_name_the_worst_message_type() {
        let messages = json!([{"type": "INFO", "text": "fine"}, {"type": "FATAL", "text": "bad search"}]);
        assert_eq!(failure(&messages), "[Splunk FATAL] bad search");
        assert_eq!(failure(&json!([{"type": "x]y", "text": "odd"}])), "[Splunk failed] odd");
        assert_eq!(failure(&Json::Null), "[Splunk failed] the search job failed");
        assert!(flag(&json!(true)) && flag(&json!("1")) && flag(&json!(1)));
        assert!(!flag(&json!(false)) && !flag(&json!("0")) && !flag(&Json::Null));
        assert_eq!(events(&json!("12")), "12 events");
        assert_eq!(events(&json!(3)), "3 events");
        assert_eq!(events(&Json::Null), "");
    }
}
