//! Azure Monitor Logs against a loopback Logs query API. (DB-043)

#[path = "common/azuremonitor_mock.rs"]
mod azuremonitor_mock;
#[path = "common/http_mock.rs"]
mod http_mock;

use std::time::Duration;

use azuremonitor_mock::{FakeMonitor, WORKSPACE};
use gridpnt::backend::azuremonitor::AzureMonitor;
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;

fn limits(cap: usize) -> Limits {
    Limits {
        row_cap: cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn tables_and_columns_come_from_the_metadata_api() {
    let server = FakeMonitor::start();
    let mut logs = server.backend();
    let tables = logs.children(&[]).unwrap();
    let names: Vec<&str> = tables.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["people", "vault", "we\"ird"]);
    assert!(tables.iter().all(|n| n.kind == NodeKind::Table));
    let columns = logs.children(&["people".into()]).unwrap();
    assert_eq!(columns[0].name, "id");
    assert_eq!(columns[0].detail, "long");
    let pinned = AzureMonitor::new("logs".into(), server.credentials(None), &["people".into()]);
    let mut pinned = pinned;
    assert_eq!(pinned.children(&[]).unwrap().len(), 1);
}

#[test]
fn queries_are_kql_capped_one_row_past_the_limit_and_typed() {
    let server = FakeMonitor::start();
    let mut logs = server.backend();
    let rs = logs.query("range x from 1 to 20 step 1", &limits(5)).unwrap();
    assert_eq!(rs.rows.len(), 5);
    assert!(rs.truncated);
    let sent = server.requests().pop().unwrap().json();
    assert_eq!(sent["query"], "range x from 1 to 20 step 1\n| take 6");
    assert!(sent.get("timespan").is_none());
    let typed = logs
        .query(
            "people | project id, name, score, photo, nothing | where id == 1",
            &limits(10),
        )
        .unwrap();
    assert_eq!(
        typed.rows[0],
        [
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Null,
            Value::Null
        ]
    );
    // A configured time span rides on every query.
    let mut spanned = AzureMonitor::new("logs".into(), server.credentials(Some("P1D")), &[]);
    spanned.query("print ok = 1", &limits(10)).unwrap();
    assert_eq!(server.requests().pop().unwrap().json()["timespan"], "P1D");
    assert!(
        server
            .requests()
            .iter()
            .all(|r| r.path.starts_with(&format!("/v1/workspaces/{WORKSPACE}/")))
    );
}

#[test]
fn writes_control_commands_and_errors_are_handled() {
    let server = FakeMonitor::start();
    let mut logs = server.backend();
    for refused in [
        ".show tables",
        ".set-or-append t <| print 1",
        "people | evaluate python(typeof(*), 'result = df')",
        "externaldata (x:string) ['https://example.com/x.csv']",
    ] {
        let error = logs.query(refused, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{refused}: {error}");
    }
    let error = logs.query("nosuch | take 1", &limits(10)).unwrap_err();
    assert!(error.starts_with("[AzureMonitor SemanticError]"), "{error}");
}

#[test]
fn connection_settings_name_a_workspace_or_an_app_and_keep_tokens_on_azure() {
    let sections = config::parse_ini(
        "[ws]
         type = loganalytics
         workspace = 00000000-1111-2222-3333-444444444444
         timespan = P7D

         [app]
         type = appinsights
         app = abc-123

         [both]
         type = sentinel
         workspace = a
         app = b

         [elsewhere]
         type = azuremonitor
         workspace = a
         host = https://logs.evil.example",
    );
    let first_two = config::connections(&config::parse_ini(
        "[ws]
         type = loganalytics
         workspace = 00000000-1111-2222-3333-444444444444
         timespan = P7D

         [app]
         type = appinsights
         app = abc-123",
    ))
    .unwrap();
    let config::Kind::AzureMonitor(ws) = &first_two[0].kind else {
        panic!("not azure monitor")
    };
    assert_eq!(
        ws.target,
        config::MonitorTarget::Workspace("00000000-1111-2222-3333-444444444444".into())
    );
    assert_eq!(ws.timespan.as_deref(), Some("P7D"));
    let config::Kind::AzureMonitor(app) = &first_two[1].kind else {
        panic!("not azure monitor")
    };
    assert_eq!(app.target, config::MonitorTarget::App("abc-123".into()));
    assert!(
        config::connections(&sections)
            .unwrap_err()
            .contains("one of `workspace")
    );
    let elsewhere = config::connections(&config::parse_ini(
        "[elsewhere]
         type = azuremonitor
         workspace = a
         host = https://logs.evil.example",
    ))
    .unwrap();
    let config::Kind::AzureMonitor(cfg) = &elsewhere[0].kind else {
        panic!("not azure monitor")
    };
    let error = gridpnt::backend::azuremonitor::Credentials::from_config(cfg)
        .err()
        .unwrap();
    assert!(error.contains("refusing to send"), "{error}");
}

#[test]
fn a_write_refusal_names_the_service_being_read() {
    for (target, service) in [
        ("type = loganalytics\nworkspace = a", "Azure Monitor Logs"),
        ("type = sentinel\nworkspace = a", "Azure Monitor Logs"),
        ("type = appinsights\napp = b", "Application Insights"),
    ] {
        let text = format!("[logs]\n{target}\nwrite = on\n");
        let error = config::connections(&config::parse_ini(&text)).unwrap_err();
        assert_eq!(
            error,
            format!("connection [logs]: gridpnt only reads from {service}"),
            "{target}"
        );
    }
}

// DB-043: an Application Insights connection queries /v1/apps/<id>/query on
// the Application Insights host, not a workspace on Log Analytics.
#[test]
fn an_application_insights_app_is_queried_at_its_own_path_and_host() {
    let parsed = config::connections(&config::parse_ini(
        "[app]
         type = appinsights
         app = abc-123",
    ))
    .unwrap();
    let config::Kind::AzureMonitor(cfg) = &parsed[0].kind else {
        panic!("not azure monitor")
    };
    let creds = gridpnt::backend::azuremonitor::Credentials::from_config(cfg).unwrap();
    assert_eq!(creds.base_url, "https://api.applicationinsights.io");
    assert_eq!(creds.path, "/v1/apps/abc-123");

    // The same shape of path, against the loopback API.
    let server = FakeMonitor::start();
    let mut app_creds = server.credentials(None);
    app_creds.path = format!("/v1/apps/{}", azuremonitor_mock::APP);
    let mut app = AzureMonitor::new("app".into(), app_creds, &[]);
    let rs = app.query("print ok = 1", &limits(10)).unwrap();
    assert_eq!(rs.rows, [[Value::Integer(1)]]);
    let tables = app.children(&[]).unwrap();
    assert!(tables.iter().any(|n| n.name == "people"));
    let paths: Vec<String> = server.requests().iter().map(|r| r.path.clone()).collect();
    assert!(
        paths.contains(&format!("/v1/apps/{}/query", azuremonitor_mock::APP)),
        "{paths:?}"
    );
    assert!(paths.iter().all(|p| p.starts_with("/v1/apps/")), "{paths:?}");
}
