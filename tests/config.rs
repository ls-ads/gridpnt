//! Connection settings and how Databricks credentials are found.

use gridpnt::backend::databricks::auth::{Credentials, TokenSource, normalise_host, resolve};
use gridpnt::config::{self, AgentPolicy, Kind, SslMode, parse_ini};

const HOST: &str = "https://adb-1.azuredatabricks.net";

#[test]
fn connections_are_read_from_ini_text() {
    let sections = parse_ini(
        "# my connections
         [work]
         type = databricks
         profile = DEFAULT      ; from ~/.databrickscfg
         warehouse = abc123
         env = prod
         pin = main.sales, main.finance ,analytics

         [scratch]
         type = sqlite
         path = /tmp/scratch.db",
    );
    let connections = config::connections(&sections).unwrap();

    assert_eq!(connections[0].name, "work");
    assert_eq!(connections[0].env.as_deref(), Some("prod"));
    let Kind::Databricks(work) = &connections[0].kind else {
        panic!("not databricks")
    };
    assert_eq!(work.profile.as_deref(), Some("DEFAULT"));
    assert_eq!(work.warehouse, "abc123");
    assert_eq!(work.pins, ["main.sales", "main.finance", "analytics"]);

    assert_eq!(connections[1].env, None);
    assert!(matches!(&connections[1].kind, Kind::Sqlite { path } if path.to_str() == Some("/tmp/scratch.db")));
}

#[test]
fn mistakes_in_a_connection_are_explained() {
    let missing = config::connections(&parse_ini("[work]\ntype = databricks")).unwrap_err();
    assert_eq!(missing, "connection [work] needs `warehouse = ...`");

    let unknown = config::connections(&parse_ini("[x]\ntype = oracle")).unwrap_err();
    assert_eq!(unknown, "connection [x] has unknown type `oracle`");

    let pg_no_pw = config::connections(&parse_ini(
        "[pg]\ntype = postgres\nhost = localhost\ndatabase = app\npassword = secret",
    ))
    .unwrap_err();
    assert!(pg_no_pw.contains("must not store `password`"), "{pg_no_pw}");

    let pg_bad_ssl = config::connections(&parse_ini(
        "[pg]\ntype = postgres\nhost = localhost\ndatabase = app\nsslmode = bogus",
    ))
    .unwrap_err();
    assert!(pg_bad_ssl.contains("invalid `sslmode`"), "{pg_bad_ssl}");

    let mssql_no_pw = config::connections(&parse_ini(
        "[ms]\ntype = mssql\nhost = localhost\ndatabase = app\npassword = secret",
    ))
    .unwrap_err();
    assert!(mssql_no_pw.contains("must not store `password`"), "{mssql_no_pw}");
}

#[test]
fn mssql_connections_parse_with_defaults_and_options() {
    let sections = parse_ini(
        "[ms_prod]
         type = mssql
         host = sql.example.com
         port = 1434
         database = analytics
         user = readonly
         sslmode = require
         pin = dbo, sales.orders
         env = prod

         [ms_local]
         type = sqlserver
         host = localhost
         database = dev",
    );
    let conns = config::connections(&sections).unwrap();
    let Kind::Mssql(prod) = &conns[0].kind else {
        panic!("not mssql")
    };
    assert_eq!(prod.host, "sql.example.com");
    assert_eq!(prod.port, 1434);
    assert_eq!(prod.database, "analytics");
    assert_eq!(prod.user.as_deref(), Some("readonly"));
    assert_eq!(prod.sslmode, Some(SslMode::Require));
    assert_eq!(prod.pins, ["dbo", "sales.orders"]);

    let Kind::Mssql(local) = &conns[1].kind else {
        panic!("not mssql")
    };
    assert_eq!(local.port, 1433);
    assert_eq!(local.sslmode, None);
    assert!(local.pins.is_empty());
}

#[test]
fn postgres_connections_parse_with_defaults_and_options() {
    let sections = parse_ini(
        "[pg_prod]
         type = postgres
         host = db.example.com
         port = 5433
         database = analytics
         user = readonly
         sslmode = require
         pin = public, analytics.events
         env = prod

         [pg_local]
         type = postgres
         host = localhost
         database = dev",
    );
    let conns = config::connections(&sections).unwrap();
    let Kind::Postgres(prod) = &conns[0].kind else {
        panic!("not postgres")
    };
    assert_eq!(prod.host, "db.example.com");
    assert_eq!(prod.port, 5433);
    assert_eq!(prod.database, "analytics");
    assert_eq!(prod.user.as_deref(), Some("readonly"));
    assert_eq!(prod.sslmode, Some(SslMode::Require));
    assert_eq!(prod.pins, ["public", "analytics.events"]);

    let Kind::Postgres(local) = &conns[1].kind else {
        panic!("not postgres")
    };
    assert_eq!(local.port, 5432);
    assert_eq!(local.sslmode, None);
    assert!(local.pins.is_empty());
}

fn settings(host: Option<&str>, profile: Option<&str>) -> config::Databricks {
    config::Databricks {
        host: host.map(str::to_string),
        profile: profile.map(str::to_string),
        warehouse: "wh".into(),
        pins: Vec::new(),
    }
}

fn no_env(_: &str) -> Option<String> {
    None
}

#[test]
fn a_profile_supplies_host_and_token() {
    let profiles = parse_ini(&format!("[DEFAULT]\nhost = {HOST}/\ntoken = dapi123"));
    let found = resolve(&settings(None, None), &no_env, &profiles).unwrap();
    assert_eq!(
        found,
        Credentials {
            host: HOST.into(),
            source: TokenSource::Fixed("dapi123".into())
        }
    );
}

#[test]
fn a_named_profile_must_exist() {
    let error = resolve(&settings(None, Some("WORK")), &no_env, &[]).unwrap_err();
    assert_eq!(error, "profile [WORK] was not found in .databrickscfg");
}

#[test]
fn a_token_is_never_used_with_a_different_host() {
    // The profile's token belongs to HOST; the connection points elsewhere.
    let profiles = parse_ini(&format!("[DEFAULT]\nhost = {HOST}\ntoken = dapi123"));
    let other = "https://other.cloud.databricks.com";
    let found = resolve(&settings(Some(other), None), &no_env, &profiles).unwrap();
    assert_eq!(
        found.source,
        TokenSource::Cli {
            host: other.into(),
            profile: None
        }
    );

    // The same holds for a token in the environment that names its host.
    let env = |name: &str| match name {
        "DATABRICKS_HOST" => Some(HOST.to_string()),
        "DATABRICKS_TOKEN" => Some("dapi-env".to_string()),
        _ => None,
    };
    let found = resolve(&settings(Some(other), None), &env, &[]).unwrap();
    assert_eq!(
        found.source,
        TokenSource::Cli {
            host: other.into(),
            profile: None
        }
    );
}

#[test]
fn the_environment_is_used_when_there_is_no_profile() {
    let env = |name: &str| match name {
        "DATABRICKS_HOST" => Some("adb-1.azuredatabricks.net".to_string()),
        "DATABRICKS_TOKEN" => Some("dapi-env".to_string()),
        _ => None,
    };
    let found = resolve(&settings(None, None), &env, &[]).unwrap();
    assert_eq!(found.host, HOST);
    assert_eq!(found.source, TokenSource::Fixed("dapi-env".into()));
}

#[test]
fn a_browser_login_profile_falls_back_to_the_cli() {
    // After `databricks auth login` the profile holds a host but no token.
    let profiles = parse_ini(&format!("[DEFAULT]\nhost = {HOST}\nauth_type = databricks-cli"));
    let found = resolve(&settings(None, None), &no_env, &profiles).unwrap();
    assert_eq!(
        found.source,
        TokenSource::Cli {
            host: HOST.into(),
            profile: Some("DEFAULT".into())
        }
    );
}

#[test]
fn no_host_anywhere_is_an_error() {
    assert!(
        resolve(&settings(None, None), &no_env, &[])
            .unwrap_err()
            .starts_with("no workspace address")
    );
}

#[test]
fn plain_http_is_refused_except_for_this_machine() {
    assert_eq!(normalise_host("adb-1.azuredatabricks.net/").unwrap(), HOST);
    assert_eq!(
        normalise_host("http://127.0.0.1:8080").unwrap(),
        "http://127.0.0.1:8080"
    );
    assert!(normalise_host("http://adb-1.azuredatabricks.net").is_err());
}

#[test]
fn agent_policy_defaults_to_strict_privacy_and_fails_closed_on_typos() {
    let sections = parse_ini(
        "[default_conn]
         type = sqlite
         path = /tmp/a.db

         [open_dev]
         type = sqlite
         path = /tmp/b.db
         agent_privacy = off

         [open_no_comments]
         type = sqlite
         path = /tmp/c.db
         agent_privacy = off
         agent_comments = off

         [locked_down]
         type = sqlite
         path = /tmp/d.db
         agent_privacy = on
         agent_comments = on
         agent_queries = off",
    );
    let conns = config::connections(&sections).unwrap();
    assert_eq!(
        conns[0].agent,
        AgentPolicy {
            privacy: true,
            comments: false,
            queries: true,
        }
    );
    assert_eq!(
        conns[1].agent,
        AgentPolicy {
            privacy: false,
            comments: true,
            queries: true,
        }
    );
    assert_eq!(
        conns[2].agent,
        AgentPolicy {
            privacy: false,
            comments: false,
            queries: true,
        }
    );
    assert_eq!(
        conns[3].agent,
        AgentPolicy {
            privacy: true,
            comments: true,
            queries: false,
        }
    );

    let typo = config::connections(&parse_ini(
        "[bad]\ntype = sqlite\npath = /tmp/x.db\nagent_privacy = fals",
    ))
    .unwrap_err();
    assert!(typo.contains("invalid `agent_privacy`"), "{typo}");

    // `write` defaults to false (read-only) and requires explicit `write = on`.
    assert!(!conns[0].write);
    let writable = config::connections(&parse_ini("[rw]\ntype = sqlite\npath = /tmp/rw.db\nwrite = on")).unwrap();
    assert!(writable[0].write);
    let bad_write =
        config::connections(&parse_ini("[badw]\ntype = sqlite\npath = /tmp/rw.db\nwrite = maybe")).unwrap_err();
    assert!(bad_write.contains("invalid `write`"), "{bad_write}");
}
