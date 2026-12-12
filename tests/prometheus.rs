//! Prometheus and VictoriaMetrics against a loopback Prometheus HTTP API. (DB-033)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/prometheus_mock.rs"]
mod prometheus_mock;

use std::time::Duration;

use gridpnt::backend::prometheus::{Credentials, Prometheus};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use prometheus_mock::{FakePrometheus, TOKEN};

fn open_with(server: &FakePrometheus, auth: &str, series_limit: bool, pins: &[&str]) -> Prometheus {
    let creds = Credentials {
        tls: Default::default(),
        engine: if series_limit { "Prometheus" } else { "VictoriaMetrics" },
        base_url: server.url(),
        authorization: Some(auth.to_string()),
        managed: None,
        tenant: None,
        trust_server_certificate: false,
        series_limit,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    Prometheus::new("monitoring".into(), creds, &pins)
}

fn open(server: &FakePrometheus) -> Prometheus {
    open_with(server, TOKEN, true, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn the_catalog_lists_metrics_with_their_type_and_labels_under_them() {
    let server = FakePrometheus::start();
    let mut prom = open(&server);
    let metrics = prom.children(&[]).unwrap();
    let up = metrics.iter().find(|m| m.name == "up").unwrap();
    assert_eq!((up.kind, up.detail.as_str()), (NodeKind::Table, "gauge"));
    let labels = prom.children(&["people".into()]).unwrap();
    let names: Vec<&str> = labels.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["id", "job", "timestamp", "value"]);
    let pinned = open_with(&server, TOKEN, true, &["http_"]).children(&[]).unwrap();
    assert_eq!(pinned.len(), 1);
}

#[test]
fn instant_queries_carry_a_timeout_and_a_series_limit() {
    let server = FakePrometheus::start();
    let mut prom = open(&server);
    let rs = exec::run_within(&mut prom, "many_rows", &limits(5)).unwrap();
    assert_eq!(rs.rows.len(), 5);
    assert!(rs.truncated);
    let params = server.last_params("/api/v1/query");
    assert!(params.contains(&("limit".into(), "6".into())), "{params:?}");
    assert!(params.contains(&("timeout".into(), "10s".into())), "{params:?}");
    let typed = exec::run(&mut prom, "typed_sample").unwrap();
    assert_eq!(typed.columns, ["__name__", "job", "timestamp", "value"]);
    assert_eq!(typed.rows[0][3], Value::Real(9.5));
    assert_eq!(typed.rows[0][2], Value::Text("2023-11-14T22:13:20.500Z".into()));
    assert_eq!(typed.rows[1][3], Value::Text("NaN".into()));
    let scalar = exec::run(&mut prom, "scalar(up)").unwrap();
    assert_eq!(scalar.columns, ["timestamp", "value"]);
}

#[test]
fn a_range_directive_asks_for_a_range_query() {
    let server = FakePrometheus::start();
    let mut prom = open(&server);
    let rs = exec::run(&mut prom, "# range 1h\nrate(http_requests_total[5m])").unwrap();
    assert_eq!(rs.columns, ["job", "timestamp", "value"]);
    assert_eq!(rs.rows.len(), 6);
    let params = server.last_params("/api/v1/query_range");
    let get = |k: &str| params.iter().find(|(key, _)| key == k).unwrap().1.clone();
    let (start, end): (f64, f64) = (get("start").parse().unwrap(), get("end").parse().unwrap());
    assert!((end - start - 3600.0).abs() < 1.0, "{start} {end}");
    assert_eq!(get("step"), "14.400");
    exec::run(&mut prom, "# range 1h step 1m\nup").unwrap();
    let params = server.last_params("/api/v1/query_range");
    assert!(params.contains(&("step".into(), "60.000".into())), "{params:?}");
}

#[test]
fn errors_carry_the_error_type_and_victoriametrics_gets_no_limit() {
    let server = FakePrometheus::start();
    let mut prom = open(&server);
    let error = exec::run(&mut prom, "rate(nope[5m])").unwrap_err();
    assert!(error.starts_with("[Prometheus bad_data] 1:1: parse error"), "{error}");
    let mut stranger = open_with(&server, "Bearer wrong", true, &[]);
    let error = exec::run(&mut stranger, "up").unwrap_err();
    assert!(error.starts_with("[Prometheus http_401]"), "{error}");
    let mut vm = open_with(&server, TOKEN, false, &[]);
    exec::run(&mut vm, "up").unwrap();
    let params = server.last_params("/api/v1/query");
    assert!(!params.iter().any(|(k, _)| k == "limit"), "{params:?}");
}

#[test]
fn only_promql_reaches_the_server() {
    let server = FakePrometheus::start();
    let mut prom = open(&server);
    for bad in ["DELETE FROM up", "SELECT * FROM up", "up; up", "# range banana\nup"] {
        let error = prom.query(bad, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{bad}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[m]\ntype = victoriametrics\nhost = vm.example.com\npin = http_\n").unwrap();
    let config::Kind::Prometheus(p) = &ok[0].kind else {
        panic!("not a Prometheus connection")
    };
    assert_eq!(p.flavor, config::PromFlavor::VictoriaMetrics);
    assert_eq!(p.flavor.default_port(), 8428);
    assert!(
        parse("[x]\ntype = prometheus\nhost = h\ntoken = t\n")
            .unwrap_err()
            .contains("PROMETHEUS_TOKEN")
    );
    assert!(
        parse("[x]\ntype = prometheus\nhost = h\nwrite = on\n")
            .unwrap_err()
            .contains("only reads")
    );
}

/// A cloud's managed Prometheus is never a VictoriaMetrics server, so its
/// sign-in is refused when the connection is read, not on first use.
#[test]
fn victoriametrics_refuses_a_managed_services_auth() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    for auth in ["aws", "sigv4", "google", "azure"] {
        let error = parse(&format!(
            "[vm]\ntype = victoriametrics\nhost = https://vm.example.com\nauth = {auth}\n"
        ))
        .unwrap_err();
        assert!(
            error.starts_with(&format!("connection [vm]: `auth = {auth}` is for"))
                && error.contains("type = prometheus"),
            "{auth}: {error}"
        );
        // Prometheus itself keeps every managed service.
        parse(&format!(
            "[p]\ntype = prometheus\nhost = https://p.example.com\nauth = {auth}\n"
        ))
        .unwrap();
    }
    for auth in ["standard", "token", "basic"] {
        parse(&format!(
            "[vm]\ntype = victoriametrics\nhost = https://vm.example.com\nauth = {auth}\n"
        ))
        .unwrap();
    }
}

#[test]
fn a_tenant_header_and_sigv4_for_managed_prometheus_ride_on_each_request() {
    use gridpnt::backend::cloud_auth::AwsCredentials;
    use gridpnt::backend::prometheus::Managed;

    let server = FakePrometheus::start();
    let mut prom = Prometheus::new(
        "mimir".into(),
        Credentials {
            tls: Default::default(),
            engine: "Prometheus",
            base_url: server.url(),
            authorization: Some(prometheus_mock::TOKEN.into()),
            managed: None,
            tenant: Some("team-a".into()),
            trust_server_certificate: false,
            series_limit: true,
        },
        &[],
    );
    exec::run(&mut prom, "up").unwrap();
    let last = server.requests().pop().unwrap();
    assert_eq!(last.header("x-scope-orgid"), Some("team-a"));

    let mut amp = Prometheus::new(
        "amp".into(),
        Credentials {
            tls: Default::default(),
            engine: "Prometheus",
            base_url: server.url(),
            authorization: None,
            managed: Some(Managed::Aws {
                creds: AwsCredentials {
                    access_key_id: "AKIDEXAMPLE".into(),
                    secret_access_key: "not-a-real-secret".into(),
                    session_token: Some("session-token".into()),
                },
                region: "us-west-2".into(),
            }),
            tenant: None,
            trust_server_certificate: false,
            series_limit: true,
        },
        &[],
    );
    exec::run(&mut amp, "up").unwrap();
    let last = server.requests().pop().unwrap();
    let authorization = last.header("authorization").unwrap();
    assert!(
        authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/")
            && authorization.contains("/us-west-2/aps/aws4_request"),
        "{authorization}"
    );
    assert_eq!(last.header("x-amz-security-token"), Some("session-token"));
    assert!(last.header("x-amz-date").is_some() && last.header("x-scope-orgid").is_none());
}

#[test]
fn cloud_credentials_go_only_to_their_own_cloud() {
    let sections = gridpnt::config::parse_ini(
        "[amp]
         type = prometheus
         host = https://prometheus.evil.example
         auth = aws

         [gmp]
         type = prometheus
         host = https://evil.example/v1/projects/p/location/global/prometheus
         auth = google

         [azure]
         type = prometheus
         host = https://evil.example
         auth = azure

         [azure_ok]
         type = prometheus
         host = https://ws-abc.eastus.prometheus.monitor.azure.com
         auth = azure",
    );
    let conns = gridpnt::config::connections(&sections).unwrap();
    let creds = |i: usize| {
        let gridpnt::config::Kind::Prometheus(cfg) = &conns[i].kind else {
            panic!("not prometheus")
        };
        Credentials::from_config(cfg)
    };
    for i in 0..3 {
        let error = creds(i).err().unwrap();
        assert!(error.contains("refusing"), "{error}");
    }
    // Azure's token is fetched on the first request, not here.
    assert!(creds(3).is_ok());
}

// DB-040: Thanos and Cortex through the Prometheus backend, against replies
// shaped like each: Thanos's query warnings, Cortex's `/prometheus` prefix
// and its refusal of requests without a tenant. Each browses and queries.
#[test]
fn thanos_and_cortex_browse_and_query_through_the_prometheus_backend() {
    for (engine, server, prefix, tenant) in [
        ("thanos", FakePrometheus::start_thanos(), "", None),
        ("cortex", FakePrometheus::start_cortex(), "/prometheus", Some("team-a")),
    ] {
        let mut prom = Prometheus::new(
            engine.into(),
            Credentials {
                tls: Default::default(),
                engine: "Prometheus",
                base_url: format!("{}{prefix}", server.url()),
                authorization: Some(TOKEN.into()),
                managed: None,
                tenant: tenant.map(str::to_string),
                trust_server_certificate: false,
                series_limit: true,
            },
            &[],
        );
        let metrics: Vec<String> = prom.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
        assert!(metrics.contains(&"up".to_string()), "{engine}: {metrics:?}");
        let rs = exec::run(&mut prom, "up").unwrap();
        assert!(!rs.rows.is_empty(), "{engine}");
        for request in server.requests() {
            assert!(
                request.path.starts_with(&format!("{prefix}/api/v1/")),
                "{engine}: {}",
                request.path
            );
            assert_eq!(request.header("x-scope-orgid"), tenant, "{engine}");
        }
    }

    // Without its tenant, Cortex refuses, and the refusal says so.
    let cortex = FakePrometheus::start_cortex();
    let mut prom = Prometheus::new(
        "cortex".into(),
        Credentials {
            tls: Default::default(),
            engine: "Prometheus",
            base_url: format!("{}/prometheus", cortex.url()),
            authorization: Some(TOKEN.into()),
            managed: None,
            tenant: None,
            trust_server_certificate: false,
            series_limit: true,
        },
        &[],
    );
    let error = exec::run(&mut prom, "up").unwrap_err();
    assert!(error.contains("401") || error.contains("org id"), "{error}");
}
