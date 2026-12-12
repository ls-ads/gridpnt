//! Amazon CloudWatch Logs Insights against a loopback CloudWatch Logs API. (DB-045)

#[path = "common/cloudwatchlogs_mock.rs"]
mod cloudwatchlogs_mock;
#[path = "common/http_mock.rs"]
mod http_mock;

use std::thread;
use std::time::Duration;

use cloudwatchlogs_mock::FakeCloudWatch;
use gridpnt::backend::cloud_auth::AwsCredentials;
use gridpnt::backend::cloudwatchlogs::{COST_WARNING, CloudWatchLogs, Credentials, NEEDS_LOG_GROUPS};
use gridpnt::backend::{Backend, Limits, NodeKind, ResultSet, Value};
use gridpnt::config;
use gridpnt::exec;

fn open_with(server: &FakeCloudWatch, log_groups: &[&str], pins: &[&str]) -> CloudWatchLogs {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        region: "us-east-1".into(),
        aws: AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
        },
        trust_server_certificate: false,
    };
    let strings = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    CloudWatchLogs::new("aws".into(), creds, &strings(log_groups), &strings(pins))
}

fn open(server: &FakeCloudWatch) -> CloudWatchLogs {
    open_with(server, &["people"], &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

/// Run `text` as a person would: refused once with the cost warning, then
/// run when sent again.
fn confirm(cw: &mut CloudWatchLogs, text: &str, limits: &Limits) -> Result<ResultSet, String> {
    assert_eq!(exec::run_within(cw, text, limits).unwrap_err(), COST_WARNING);
    exec::run_within(cw, text, limits)
}

fn names(nodes: &[gridpnt::backend::CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

#[test]
fn the_catalog_pages_through_log_groups_and_lists_their_fields() {
    let server = FakeCloudWatch::start();
    let mut cw = open(&server);
    let groups = cw.children(&[]).unwrap();
    assert_eq!(names(&groups), cloudwatchlogs_mock::groups());
    assert_eq!(server.actions(), ["DescribeLogGroups", "DescribeLogGroups"]);
    assert!(groups.iter().all(|g| g.kind == NodeKind::Table && g.has_children));
    assert_eq!(groups[0].detail, "STANDARD, 2.0 KB stored");
    let pinned = open_with(&server, &[], &["/ecs/", "peo"]).children(&[]).unwrap();
    assert_eq!(names(&pinned), ["/ecs/web", "people"]);

    let fields = cw.children(&["people".into()]).unwrap();
    assert_eq!(names(&fields), ["@timestamp", "@logStream", "level", "@message"]);
    assert_eq!(fields[2].detail, "in 40% of events");
    assert_eq!(
        cw.preview_sql(&["people".into()]).unwrap(),
        "-- log groups: people\nfields @timestamp, @message\n| sort @timestamp desc"
    );
    assert!(cw.relation_sql(&["bad name".into()]).is_none());
    // Every request is a signed POST of one of the five allowed actions.
    for request in server.requests() {
        assert_eq!((request.method.as_str(), request.path.as_str()), ("POST", "/"));
        assert!(
            request
                .header("authorization")
                .unwrap()
                .contains("/us-east-1/logs/aws4_request")
        );
        assert_eq!(request.header("content-type"), Some("application/x-amz-json-1.1"));
    }
}

#[test]
fn every_query_is_refused_once_with_a_cost_warning_and_runs_when_repeated() {
    let server = FakeCloudWatch::start();
    let mut cw = open(&server);
    let text = "fields @timestamp, @message";
    assert_eq!(exec::run(&mut cw, text).unwrap_err(), COST_WARNING);
    assert!(server.started().is_empty(), "the warning comes before any query starts");
    exec::run(&mut cw, text).unwrap();
    assert_eq!(server.started().len(), 1);
    // Once it ran, the same query is warned about again.
    assert_eq!(exec::run(&mut cw, text).unwrap_err(), COST_WARNING);
    // Another query in between starts afresh.
    assert_eq!(exec::run(&mut cw, "stats count(*)").unwrap_err(), COST_WARNING);
    assert_eq!(exec::run(&mut cw, text).unwrap_err(), COST_WARNING);
    assert_eq!(server.started().len(), 1);
    // A preview is billed too.
    let preview = exec::preview(&mut cw, &["people".into()]).unwrap_err();
    assert_eq!(preview, COST_WARNING);
    exec::preview(&mut cw, &["people".into()]).unwrap();
}

#[test]
fn queries_name_their_log_groups_and_range_and_ask_for_one_row_past_the_cap() {
    let server = FakeCloudWatch::start();
    let mut cw = open(&server);
    let text = "-- log groups: /ecs/web, people\n# range 6h\nfields @timestamp, @message | filter @message like /many/";
    let rs = confirm(&mut cw, text, &limits(5)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    let body = server.started().pop().unwrap();
    assert_eq!(body["logGroupNames"], serde_json::json!(["/ecs/web", "people"]));
    assert_eq!(body["limit"], 6);
    let span = body["endTime"].as_u64().unwrap() - body["startTime"].as_u64().unwrap();
    assert_eq!(span, 6 * 3600);
    // The header lines are gridpnt's, not the query's.
    assert_eq!(
        body["queryString"],
        "fields @timestamp, @message | filter @message like /many/"
    );

    // The connection's log groups, the last hour, and at most 10,000 rows.
    let rs = confirm(&mut cw, "fields @message | filter @message like /five/", &exec::LIMITS).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, false));
    let body = server.started().pop().unwrap();
    assert_eq!(body["logGroupNames"], serde_json::json!(["people"]));
    assert_eq!(body["limit"], 10_000);
    assert_eq!(
        body["endTime"].as_u64().unwrap() - body["startTime"].as_u64().unwrap(),
        3600
    );

    // With no log groups anywhere, nothing is sent and nothing is warned.
    let mut bare = open_with(&server, &[], &[]);
    let before = server.requests().len();
    assert_eq!(exec::run(&mut bare, "fields @message").unwrap_err(), NEEDS_LOG_GROUPS);
    assert_eq!(server.requests().len(), before);
}

#[test]
fn results_put_the_time_first_and_leave_out_the_pointer() {
    let server = FakeCloudWatch::start();
    let mut cw = open(&server);
    let rs = confirm(
        &mut cw,
        "fields @timestamp, level, @message | sort @timestamp desc",
        &limits(10),
    )
    .unwrap();
    assert_eq!(rs.columns, ["@timestamp", "level", "@message"]);
    assert_eq!(rs.column_types, ["timestamp", "field", "text"]);
    assert_eq!(rs.rows[0][0], Value::Text("2023-11-14T22:13:20.000Z".into()));
    assert_eq!(rs.rows[0][2], Value::Text("world".into()));
    let stats = confirm(&mut cw, "stats count() by level", &limits(10)).unwrap();
    assert_eq!(stats.columns, ["level", "count()"]);
}

#[test]
fn a_query_still_running_is_asked_about_again() {
    let server = FakeCloudWatch::start();
    let mut cw = open(&server);
    confirm(&mut cw, "fields @message | filter @message like /twice/", &limits(10)).unwrap();
    let polls = server.actions().iter().filter(|a| *a == "GetQueryResults").count();
    assert_eq!(polls, 2);
}

#[test]
fn failures_and_server_errors_carry_a_fixed_prefix() {
    let server = FakeCloudWatch::start();
    let mut cw = open(&server);
    let error = confirm(&mut cw, "fields @message | filter @message like /fail/", &limits(10)).unwrap_err();
    assert!(error.starts_with("[CloudWatch QueryFailed]"), "{error}");
    let error = confirm(&mut cw, "fields @message | filter @message like /boom/", &limits(10)).unwrap_err();
    assert!(
        error.starts_with("[CloudWatch MalformedQueryException] unexpected"),
        "{error}"
    );
}

#[test]
fn cancel_and_timeout_stop_the_query_on_the_server() {
    let server = FakeCloudWatch::start();
    let mut cw = open(&server);
    let text = "fields @message | filter @message like /slow/";
    assert_eq!(exec::run(&mut cw, text).unwrap_err(), COST_WARNING);
    let cancel = cw.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(400));
        cancel();
    });
    assert_eq!(exec::run(&mut cw, text).unwrap_err(), "cancelled");
    killer.join().unwrap();
    assert!(http_mock::wait_until(|| server.stopped(0)), "StopQuery after cancel");

    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(700),
    };
    let error = confirm(&mut cw, text, &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(http_mock::wait_until(|| server.stopped(1)), "StopQuery after timeout");
}

#[test]
fn only_logs_insights_reaches_the_server() {
    let server = FakeCloudWatch::start();
    let mut cw = open(&server);
    for bad in [
        "DELETE FROM logs",
        "SELECT * FROM logs",
        "fields @message | SOURCE logGroups(namePrefix: ['/aws'])",
        "fields @message | join other on id",
        "fields @message;",
        "# range 1h step 1m\nfields @message",
        "-- log groups: bad name\nfields @message",
    ] {
        let error = cw.query(bad, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{bad}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn connections_parse_and_signatures_go_only_to_aws() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    for ty in ["cloudwatchlogs", "cloudwatch", "logs-insights"] {
        let ok = parse(&format!(
            "[c]\ntype = {ty}\nregion = eu-west-1\nlog_groups = /aws/lambda/api, /ecs/web\npin = /aws/\n"
        ))
        .unwrap();
        let config::Kind::CloudWatchLogs(cfg) = &ok[0].kind else {
            panic!("not a CloudWatch Logs connection")
        };
        assert_eq!(cfg.log_groups, ["/aws/lambda/api", "/ecs/web"]);
        assert_eq!(cfg.pins, ["/aws/"]);
    }
    for (text, expected) in [
        ("[x]\ntype = cloudwatch\nlog_groups = bad name\n", "invalid log group"),
        (
            "[x]\ntype = cloudwatch\naws_secret_access_key = k\n",
            "must not store AWS credentials",
        ),
        ("[x]\ntype = cloudwatch\ntoken = t\n", "must not store AWS credentials"),
        (
            "[x]\ntype = cloudwatch\nwrite = on\n",
            "only reads from CloudWatch Logs",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let many: Vec<String> = (0..51).map(|i| format!("g{i}")).collect();
    let error = parse(&format!("[x]\ntype = cloudwatch\nlog_groups = {}\n", many.join(", "))).unwrap_err();
    assert!(error.contains("more than 50"), "{error}");

    let creds = |host: &str| {
        let conns = parse(&format!("[c]\ntype = cloudwatch\nregion = eu-west-1\nhost = {host}\n")).unwrap();
        let config::Kind::CloudWatchLogs(cfg) = &conns[0].kind else {
            panic!("not a CloudWatch Logs connection")
        };
        Credentials::from_config(cfg)
    };
    for host in ["https://logs.evil.example", "https://amazonaws.com.evil.example"] {
        let error = creds(host).err().unwrap();
        assert!(error.contains("refusing to sign"), "{host}: {error}");
    }
    // A test server on this machine works even without AWS credentials.
    let local = creds("http://127.0.0.1:9").ok().unwrap();
    assert_eq!(local.base_url, "http://127.0.0.1:9");
    assert_eq!(local.region, "eu-west-1");
}
