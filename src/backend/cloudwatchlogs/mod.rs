//! Amazon CloudWatch Logs Insights over the CloudWatch Logs API.
//! (DB-045, D-042)
//!
//! - Read-only: the Logs Insights language cannot write, its guard checks
//!   every query (here as well as in `exec`), and gridpnt calls only the
//!   actions in `client`. On the server, an IAM policy that allows only
//!   `logs:DescribeLogGroups`, `logs:GetLogGroupFields`, `logs:StartQuery`,
//!   `logs:GetQueryResults` and `logs:StopQuery` keeps it so.
//!   (SAFE-002, SAFE-004)
//! - Cost: Logs Insights bills every query by the data it scans, so each
//!   query (a preview too) first returns a fixed warning instead of
//!   running, and runs when sent again unchanged (`refuse_once`, shared with DynamoDB's
//!   and Cassandra's warnings). (SAFE-008, D-042)
//! - A query reads the log groups its `-- log groups: <name>, ...` line
//!   names, else the connection's `log_groups`, over the time a `# range`
//!   line asks for, else the last hour (see `guard::logs`). gridpnt removes
//!   both lines before sending the query.
//! - Caps: StartQuery's `limit` is one row past the cap, but at most 10,000,
//!   the most one GetQueryResults reply holds; a full reply of 10,000 then
//!   counts as cut off. (SAFE-005)
//! - Cancel and timeout send StopQuery, which stops the query on the
//!   server; Logs Insights itself ends any query after 60 minutes.
//! - Credentials are AWS environment variables, a `~/.aws` profile or the AWS CLI,
//!   never the config. (SAFE-009)
//!
//! Results become rows: `@timestamp` (ISO 8601 UTC, to the millisecond)
//! first, the other fields in the order the query names them, `@message`
//! last. `@ptr`, the record's internal pointer, is left out. The catalog
//! lists log groups (with their class and stored size), and under each the
//! fields Logs Insights found in its recent events.

mod client;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

pub use client::Credentials;
use client::{Action, Client};
use serde_json::{Value as Json, json};

use super::enterprise::{Operation, http};
use super::logs::{self, CATALOG_CAP, CATALOG_TIMEOUT, Table};
use super::refuse_once::RefuseOnce;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value, Warning};
use crate::config;
use crate::guard;
use crate::guard::logs::is_log_group_name;

/// The warning before a query runs. Privacy mode recognises its fixed wording.
pub const COST_WARNING: &str = "CloudWatch Logs Insights bills every query by the data it scans in the log \
groups and time range it covers. Run the query again to go ahead.";
/// A query that names no log groups, on a connection with no `log_groups`.
pub const NEEDS_LOG_GROUPS: &str = "a Logs Insights query reads the log groups named on its first line, \
`-- log groups: <name>, <name>`, or the connection's `log_groups`";

/// The most rows one GetQueryResults reply holds.
const MAX_ROWS: usize = 10_000;
/// Log groups asked for per DescribeLogGroups page, the API's most.
const PAGE: usize = 50;
/// The first wait for results, and the longest between two asks.
const FIRST_POLL: Duration = Duration::from_millis(250);
const MAX_POLL: Duration = Duration::from_secs(2);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

pub struct CloudWatchLogs {
    client: Client,
    label: String,
    /// The log groups a query reads when it names none.
    log_groups: Vec<String>,
    /// Log group name prefixes to list instead of every log group.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
    warned: RefuseOnce,
}

impl CloudWatchLogs {
    pub fn new(label: String, creds: Credentials, log_groups: &[String], pins: &[String]) -> Self {
        CloudWatchLogs {
            client: Client::new(creds),
            label,
            log_groups: log_groups.to_vec(),
            pins: pins.to_vec(),
            epoch: Arc::default(),
            warned: RefuseOnce::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::CloudWatchLogs) -> Result<Self> {
        Ok(Self::new(
            label,
            Credentials::from_config(cfg)?,
            &cfg.log_groups,
            &cfg.pins,
        ))
    }

    /// One catalog request, cancellable like a query.
    fn admin(&self, action: Action, body: Json) -> Result<Json> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.call(action, &body, op.remaining()?))
    }

    /// Every log group, or those whose names start with a pin.
    fn groups(&self) -> Result<Vec<CatalogNode>> {
        let prefixes: Vec<Option<&str>> = if self.pins.is_empty() {
            vec![None]
        } else {
            self.pins.iter().map(|p| Some(p.as_str())).collect()
        };
        let mut seen = HashSet::new();
        let mut nodes = Vec::new();
        for prefix in prefixes {
            let mut token: Option<String> = None;
            // Bounded, so a server that always sends a token cannot loop forever.
            for _ in 0..=CATALOG_CAP / PAGE {
                let mut body = json!({ "limit": PAGE });
                if let Some(prefix) = prefix {
                    body["logGroupNamePrefix"] = json!(prefix);
                }
                if let Some(token) = &token {
                    body["nextToken"] = json!(token);
                }
                let reply = self.admin(Action::DescribeLogGroups, body)?;
                for group in reply["logGroups"].as_array().into_iter().flatten() {
                    let Some(name) = group["logGroupName"].as_str() else {
                        continue;
                    };
                    if seen.insert(name.to_string()) {
                        nodes.push(CatalogNode {
                            name: name.to_string(),
                            kind: NodeKind::Table,
                            detail: describe(group),
                            has_children: true,
                        });
                    }
                }
                match reply["nextToken"].as_str() {
                    Some(next) if !next.is_empty() && nodes.len() < CATALOG_CAP => token = Some(next.to_string()),
                    _ => break,
                }
            }
        }
        nodes.truncate(CATALOG_CAP);
        Ok(nodes)
    }

    /// The fields Logs Insights found in the group's recent events:
    /// `@timestamp` first and `@message` last, as a query shows them.
    fn fields(&self, group: &str) -> Result<Vec<CatalogNode>> {
        let reply = self.admin(Action::GetLogGroupFields, json!({ "logGroupName": group }))?;
        let mut fields: Vec<(String, String)> = reply["logGroupFields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|field| {
                let name = field["name"].as_str()?.to_string();
                let detail = match field["percent"].as_u64() {
                    Some(percent) => format!("in {percent}% of events"),
                    None => "field".to_string(),
                };
                Some((name, detail))
            })
            .collect();
        let place = |name: &str| match name {
            "@timestamp" => 0,
            "@message" => 2,
            _ => 1,
        };
        fields.sort_by(|(a, _), (b, _)| place(a).cmp(&place(b)).then_with(|| a.cmp(b)));
        Ok(fields
            .into_iter()
            .map(|(name, detail)| CatalogNode {
                name,
                kind: NodeKind::Column,
                detail,
                has_children: false,
            })
            .collect())
    }
}

/// A log group's class and stored size, such as `STANDARD, 1.2 GB stored`.
fn describe(group: &Json) -> String {
    let stored = group["storedBytes"]
        .as_u64()
        .map(|bytes| format!("{} stored", size(bytes)));
    [group["logGroupClass"].as_str().map(str::to_string), stored]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
}

/// A byte count such as `1.2 GB`.
fn size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Ask Logs Insights to stop query `id`. Best effort: it may have ended.
fn stop(client: &Client, id: &str) {
    let _ = client.call(Action::StopQuery, &json!({ "queryId": id }), STOP_TIMEOUT);
}

/// Wait for query `id` to finish and read its rows. `asked` is the `limit`
/// it was started with, for telling a cut-off reply.
fn wait_and_read(client: &Client, id: &str, cap: usize, asked: usize, op: &Operation) -> Result<ResultSet> {
    let mut pause = FIRST_POLL;
    loop {
        // A query takes a moment to start, so the first ask waits too.
        thread::sleep(pause.min(op.remaining()?));
        let reply = client.call(Action::GetQueryResults, &json!({ "queryId": id }), op.remaining()?)?;
        match reply["status"].as_str().unwrap_or("") {
            "Complete" => return rows(&reply["results"], cap, asked),
            "Scheduled" | "Running" => {}
            "Failed" => return Err("[CloudWatch QueryFailed] the query failed".into()),
            "Cancelled" => return Err("[CloudWatch QueryCancelled] the query was stopped".into()),
            "Timeout" => return Err("[CloudWatch QueryTimeout] the query ran past Logs Insights' 60 minutes".into()),
            _ => return Err("[CloudWatch QueryUnknown] the query's status is unknown".into()),
        }
        pause = (pause * 3 / 2).min(MAX_POLL);
    }
}

/// Result rows: `@timestamp` first, `@message` last, `@ptr` left out.
fn rows(results: &Json, cap: usize, asked: usize) -> Result<ResultSet> {
    let results = match results {
        Json::Array(results) => results.as_slice(),
        Json::Null => &[],
        _ => return Err("[CloudWatch bad_reply] results is not a list".into()),
    };
    let mut table = Table::new("@timestamp", "@message", "field");
    let mut truncated = logs::cut_off(results.len(), cap, asked);
    for result in results.iter().take(cap) {
        let fields = result.as_array().into_iter().flatten().filter_map(|field| {
            let name = field["field"].as_str()?;
            if name == "@ptr" {
                return None;
            }
            let value = field["value"].as_str().map_or(Value::Null, |text| {
                Value::Text(if name == "@timestamp" {
                    iso(text)
                } else {
                    text.to_string()
                })
            });
            Some((name.to_string(), value))
        });
        if !table.push(fields) {
            truncated = true;
            break;
        }
    }
    Ok(table.finish(truncated))
}

/// Logs Insights' `2024-01-02 03:04:05.678` (UTC) as `2024-01-02T03:04:05.678Z`.
fn iso(time: &str) -> String {
    match time.split_once(' ') {
        Some((date, clock)) if date.len() == 10 && !clock.is_empty() && !clock.ends_with('Z') => {
            format!("{date}T{clock}Z")
        }
        _ => time.to_string(),
    }
}

/// Whether `name` can stand bare in a query: `@timestamp`, `a.b` and the like.
fn plain(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_' || b == b'@')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b"_.@".contains(&b))
}

impl Backend for CloudWatchLogs {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn take_warning(&mut self) -> Option<Warning> {
        self.warned.take_warning()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.groups(),
            [group] => self.fields(group),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        format!("`{name}`")
    }

    fn ident_needs_quoting(&self, name: &str) -> bool {
        !plain(name)
    }

    /// The line that makes a query read the log group at `path`.
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [group] = path else { return None };
        is_log_group_name(group).then(|| format!("-- log groups: {group}"))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let relation = self.relation_sql(path)?;
        Some(format!(
            "{relation}\nfields @timestamp, @message\n| sort @timestamp desc"
        ))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        let fields = if columns.is_empty() {
            "@timestamp, @message".to_string()
        } else {
            columns.join(", ")
        };
        format!("{relation}\nfields {fields}\n| sort @timestamp desc")
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::LogsInsights, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let (header, query) = guard::logs::split(text)?;
        let groups = header.log_groups.unwrap_or_else(|| self.log_groups.clone());
        if groups.is_empty() {
            return Err(NEEDS_LOG_GROUPS.into());
        }
        // Every query is billed, so it runs only when sent twice in a row.
        self.warned.check(text, COST_WARNING, Warning::Money)?;
        let range = header.range.map_or(logs::DEFAULT_RANGE, |r| r.range);
        let end = logs::now().as_secs();
        let cap = limits.row_cap;
        // One row past the cap shows the result was cut off.
        let limit = cap.saturating_add(1).min(MAX_ROWS);
        let body = json!({
            "logGroupNames": groups,
            "startTime": end.saturating_sub(range.as_secs().max(1)),
            "endTime": end,
            "queryString": query.trim(),
            "limit": limit,
        });
        let op = Operation::new(&self.epoch, limits.timeout);
        let client = self.client.clone();
        http::run(&op, move |op, job| {
            let started = client.call(Action::StartQuery, &body, op.submission_timeout()?)?;
            let id = http::id(&started["queryId"]).ok_or("[CloudWatch bad_reply] the reply has no query id")?;
            let (stopper, stop_id) = (client.clone(), id.clone());
            // Cancel and timeout stop the query on the server as well.
            job.track(move || stop(&stopper, &stop_id))?;
            let result = wait_and_read(&client, &id, cap, limit, &op);
            job.finished(&op, &result);
            result
        })
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::LogsInsights
    }

    /// Every query is billed, and refused once with a warning first.
    fn warns_of_cost(&self) -> Option<crate::backend::billing::Warns> {
        Some(crate::backend::billing::Warns::EveryQuery)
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
    use super::*;

    #[test]
    fn rows_put_the_time_first_and_leave_out_the_pointer() {
        let results = json!([
            [{"field": "@timestamp", "value": "2024-01-02 03:04:05.678"},
             {"field": "@message", "value": "hello"},
             {"field": "level", "value": "info"},
             {"field": "@ptr", "value": "CmAKJgoiMTIz"}],
            [{"field": "level", "value": "warn"}],
        ]);
        let rs = rows(&results, 10, 11).unwrap();
        assert_eq!(rs.columns, ["@timestamp", "level", "@message"]);
        assert_eq!(rs.rows[0][0], Value::Text("2024-01-02T03:04:05.678Z".into()));
        assert_eq!(rs.rows[1], [Value::Null, Value::Text("warn".into()), Value::Null]);
        assert!(!rs.truncated);
        assert!(rows(&results, 1, 2).unwrap().truncated);
        assert!(rows(&json!({"x": 1}), 1, 2).is_err());
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_234_567_890), "1.2 GB");
        assert_eq!(
            describe(&json!({"logGroupClass": "STANDARD", "storedBytes": 2048})),
            "STANDARD, 2.0 KB stored"
        );
        assert!(plain("@timestamp") && plain("kubernetes.pod_name") && !plain("my-field") && !plain("1x"));
    }
}
