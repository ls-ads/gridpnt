//! Connection settings and how Databricks credentials are found.

use gridpnt::backend::databricks::auth::{Credentials, TokenSource, normalise_host, resolve};
use gridpnt::config::{
    self, AgentPolicy, Kind, MssqlAuth, MysqlAuth, PostgresAuth, Powers, SnowflakeAuth, SslMode, parse_ini,
};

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
    assert_eq!(connections[0].kind.pins(), ["main.sales", "main.finance", "analytics"]);

    assert_eq!(connections[1].env, None);
    assert!(connections[1].kind.pins().is_empty());
    assert!(matches!(&connections[1].kind, Kind::Sqlite { path } if path.to_str() == Some("/tmp/scratch.db")));
}

#[test]
fn duckdb_connections_require_a_path_and_refuse_write_mode() {
    let settings = "[sales]\ntype = duckdb\npath = sales.parquet";
    let connections = config::connections(&parse_ini(settings)).unwrap();
    assert!(matches!(&connections[0].kind, Kind::DuckDb { path } if path.to_str() == Some("sales.parquet")));
    assert!(!connections[0].write);
    let err = config::connections(&parse_ini("[sales]\ntype = duckdb")).unwrap_err();
    assert!(err.contains("needs `path = ...`"));
    let err = config::connections(&parse_ini(&format!("{settings}\nwrite = on"))).unwrap_err();
    assert!(err.contains("writes are not supported for DuckDB yet"));
}

#[test]
fn mistakes_in_a_connection_are_explained() {
    let missing = config::connections(&parse_ini("[work]\ntype = databricks")).unwrap_err();
    assert_eq!(missing, "connection [work] needs `warehouse = ...`");

    let unknown = config::connections(&parse_ini("[x]\ntype = missing_engine")).unwrap_err();
    assert_eq!(unknown, "connection [x] has unknown type `missing_engine`");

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

    let mysql_no_pw =
        config::connections(&parse_ini("[my]\ntype = mysql\nhost = localhost\npassword = secret")).unwrap_err();
    assert!(mysql_no_pw.contains("must not store `password`"), "{mysql_no_pw}");

    let mysql_bad_auth =
        config::connections(&parse_ini("[my]\ntype = mariadb\nhost = localhost\nauth = bogus")).unwrap_err();
    assert!(mysql_bad_auth.contains("invalid `auth`"), "{mysql_bad_auth}");
}

#[test]
fn mysql_and_mariadb_connections_parse_with_defaults_and_options() {
    let sections = parse_ini(
        "[my_prod]
         type = mysql
         host = db.example.com
         port = 3307
         database = app
         user = readonly
         auth = aws
         sslmode = require
         sslcert = /etc/certs/my.crt
         sslkey = /etc/certs/my.key
         pin = app, billing.invoices
         env = prod

         [maria_local]
         type = mariadb
         host = /run/mysqld/mysqld.sock
         trust_server_certificate = on

         [my_azure]
         type = mysql
         host = contoso.mysql.database.azure.com
         auth = azure",
    );
    let conns = config::connections(&sections).unwrap();

    let Kind::Mysql(prod) = &conns[0].kind else {
        panic!("not mysql")
    };
    assert_eq!(prod.host, "db.example.com");
    assert_eq!(prod.port, 3307);
    assert_eq!(prod.database.as_deref(), Some("app"));
    assert_eq!(prod.user.as_deref(), Some("readonly"));
    assert_eq!(prod.auth, MysqlAuth::Aws);
    assert_eq!(prod.sslmode, Some(SslMode::Require));
    assert_eq!(
        prod.sslcert.as_deref().and_then(|p| p.to_str()),
        Some("/etc/certs/my.crt")
    );
    assert_eq!(
        prod.sslkey.as_deref().and_then(|p| p.to_str()),
        Some("/etc/certs/my.key")
    );
    assert!(!prod.trust_server_certificate);
    assert_eq!(prod.pins, ["app", "billing.invoices"]);

    let Kind::Mysql(maria) = &conns[1].kind else {
        panic!("not mysql")
    };
    assert_eq!(maria.host, "/run/mysqld/mysqld.sock");
    assert_eq!(maria.port, 3306);
    assert_eq!(maria.database, None);
    assert_eq!(maria.auth, MysqlAuth::Standard);
    assert!(maria.trust_server_certificate);

    let Kind::Mysql(az) = &conns[2].kind else {
        panic!("not mysql")
    };
    assert_eq!(az.auth, MysqlAuth::Azure);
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
        tls: Default::default(),
        host: host.map(str::to_string),
        profile: profile.map(str::to_string),
        client_id: None,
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
            tls: Default::default(),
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
fn allow_defaults_to_no_power_and_refuses_what_it_replaced() {
    let sections = parse_ini(
        "[default_conn]
         type = sqlite
         path = /tmp/a.db

         [both]
         type = sqlite
         path = /tmp/b.db
         allow = content queries

         [commas]
         type = sqlite
         path = /tmp/c.db
         allow = spend,queries

         [nothing]
         type = sqlite
         path = /tmp/d.db
         allow = none",
    );
    let conns = config::connections(&sections).unwrap();
    assert_eq!(conns[0].allow, Powers::default());
    assert_eq!(conns[1].allow.names(), ["content", "queries"]);
    assert_eq!(conns[2].allow.names(), ["queries", "spend"]);
    assert_eq!(conns[3].allow, Powers::default());
    assert_eq!(conns[1].allow.to_setting(), "content queries");
    assert_eq!(conns[3].allow.to_setting(), "none");

    // An agent with no power sees only names, types and counts.
    let strict = AgentPolicy::granted(&Powers::default());
    assert!(strict.privacy && !strict.comments && !strict.queries);
    let open = AgentPolicy::granted(&conns[1].allow);
    assert!(!open.privacy && open.comments && open.queries);

    let typo = config::connections(&parse_ini("[bad]\ntype = sqlite\npath = /tmp/x.db\nallow = contents")).unwrap_err();
    assert!(typo.contains("`contents` is not a power"), "{typo}");

    // The settings `allow` replaced each granted something by themselves;
    // they are refused with the fix rather than ignored.
    for old in ["agent_privacy = off", "agent_comments = on", "agent_queries = on"] {
        let refused =
            config::connections(&parse_ini(&format!("[old]\ntype = sqlite\npath = /tmp/x.db\n{old}"))).unwrap_err();
        assert!(refused.contains("is replaced by `allow`"), "{refused}");
        assert!(refused.contains("gridpnt config set old --allow"), "{refused}");
    }

    // `write` defaults to false (read-only) and requires explicit `write = on`.
    assert!(!conns[0].write);
    let writable = config::connections(&parse_ini("[rw]\ntype = sqlite\npath = /tmp/rw.db\nwrite = on")).unwrap();
    assert!(writable[0].write);
    let bad_write =
        config::connections(&parse_ini("[badw]\ntype = sqlite\npath = /tmp/rw.db\nwrite = maybe")).unwrap_err();
    assert!(bad_write.contains("invalid `write`"), "{bad_write}");
}

#[test]
fn a_power_is_granted_only_where_the_persons_own_file_allows_it() {
    let dir = std::env::temp_dir().join(format!("gridpnt-grant-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("connections.ini");
    std::fs::write(&file, "[warehouse]\ntype = sqlite\npath = /tmp/w.db\nallow = queries\n").unwrap();

    let queries = Powers::parse("queries").unwrap();
    assert_eq!(config::grant(&queries, &file, "warehouse").unwrap(), queries);
    assert_eq!(
        config::grant(&Powers::default(), &file, "warehouse").unwrap(),
        Powers::default()
    );

    let both = Powers::parse("content queries").unwrap();
    let refused = config::grant(&both, &file, "warehouse").unwrap_err();
    assert!(
        refused.contains("--allow-content is not allowed for [warehouse]"),
        "{refused}"
    );
    assert!(refused.contains(&file.display().to_string()), "{refused}");
    assert!(
        refused.contains("gridpnt config set warehouse --allow content,queries"),
        "{refused}"
    );

    let elsewhere = config::grant(&queries, &file, "other").unwrap_err();
    assert!(elsewhere.contains("not allowed for [other]"), "{elsewhere}");
    let missing = config::grant(&queries, &dir.join("absent.ini"), "warehouse").unwrap_err();
    assert!(missing.contains("not allowed"), "{missing}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn enterprise_auth_options_parse_and_refuse_plaintext_secrets() {
    let sections = parse_ini(
        "[ms_win]
         type = mssql
         host = sql01\\SQLEXPRESS
         database = sales
         auth = windows
         spn = MSSQLSvc/sql01.corp.local:1433
         trust_server_certificate = on

         [ms_ntlm]
         type = mssql
         host = sql02.corp.local
         database = sales
         user = CORP\\alice
         auth = ntlm

         [ms_entra]
         type = mssql
         host = contoso.database.windows.net
         database = analytics
         auth = entra

         [pg_cert]
         type = postgres
         host = pg.corp.local
         database = app
         sslcert = /etc/certs/client.crt
         sslkey = /etc/certs/client.key
         spn = postgres/pg.corp.local

         [pg_azure]
         type = postgres
         host = pg.postgres.database.azure.com
         database = app
         auth = azure

         [pg_aws]
         type = postgres
         host = mydb.us-east-1.rds.amazonaws.com
         database = app
         auth = aws

         [dbx_sp]
         type = databricks
         host = https://adb-1.azuredatabricks.net
         client_id = sp-1234
         warehouse = wh99",
    );
    let conns = config::connections(&sections).unwrap();

    let Kind::Mssql(win) = &conns[0].kind else { panic!() };
    assert_eq!(win.port, 0); // Named instance defaults to SQL Browser UDP 1434 discovery
    assert_eq!(win.auth, MssqlAuth::Integrated);
    assert_eq!(win.spn.as_deref(), Some("MSSQLSvc/sql01.corp.local:1433"));
    assert!(win.trust_server_certificate);

    let Kind::Mssql(ntlm) = &conns[1].kind else { panic!() };
    assert_eq!(ntlm.port, 1433);
    assert_eq!(ntlm.auth, MssqlAuth::Ntlm);
    assert!(!ntlm.trust_server_certificate);

    let Kind::Mssql(entra) = &conns[2].kind else { panic!() };
    assert_eq!(entra.auth, MssqlAuth::Entra);

    let Kind::Postgres(pg_cert) = &conns[3].kind else {
        panic!()
    };
    assert_eq!(pg_cert.auth, PostgresAuth::Standard);
    assert_eq!(
        pg_cert.sslcert.as_deref().and_then(|p| p.to_str()),
        Some("/etc/certs/client.crt")
    );
    assert_eq!(
        pg_cert.sslkey.as_deref().and_then(|p| p.to_str()),
        Some("/etc/certs/client.key")
    );
    assert_eq!(pg_cert.spn.as_deref(), Some("postgres/pg.corp.local"));

    let Kind::Postgres(pg_az) = &conns[4].kind else {
        panic!()
    };
    assert_eq!(pg_az.auth, PostgresAuth::Azure);

    let Kind::Postgres(pg_aws) = &conns[5].kind else {
        panic!()
    };
    assert_eq!(pg_aws.auth, PostgresAuth::Aws);

    let Kind::Databricks(dbx) = &conns[6].kind else {
        panic!()
    };
    assert_eq!(dbx.client_id.as_deref(), Some("sp-1234"));

    // Plaintext Databricks secrets in connections.ini are rejected. (SAFE-009)
    let err = config::connections(&parse_ini(
        "[dbx]\ntype = databricks\nwarehouse = wh\nclient_secret = topsecret",
    ))
    .unwrap_err();
    assert!(err.contains("must not store secrets"), "{err}");

    let err_tok =
        config::connections(&parse_ini("[dbx]\ntype = databricks\nwarehouse = wh\ntoken = dapi999")).unwrap_err();
    assert!(err_tok.contains("must not store secrets"), "{err_tok}");
}

#[test]
fn databricks_resolves_oauth_m2m_only_for_matching_host() {
    let env = |name: &str| match name {
        "DATABRICKS_CLIENT_ID" => Some("cid-1".to_string()),
        "DATABRICKS_CLIENT_SECRET" => Some("csec-1".to_string()),
        _ => None,
    };
    let found = resolve(&settings(Some(HOST), None), &env, &[]).unwrap();
    assert_eq!(
        found.source,
        TokenSource::OAuthM2m {
            tls: Default::default(),
            host: HOST.into(),
            client_id: "cid-1".into(),
            client_secret: "csec-1".into(),
        }
    );

    // M2M secret bound to another DATABRICKS_HOST is never sent to a different workspace.
    let scoped_env = |name: &str| match name {
        "DATABRICKS_HOST" => Some(HOST.to_string()),
        "DATABRICKS_CLIENT_ID" => Some("cid-1".to_string()),
        "DATABRICKS_CLIENT_SECRET" => Some("csec-1".to_string()),
        _ => None,
    };
    let other = "https://other.cloud.databricks.com";
    let found = resolve(&settings(Some(other), None), &scoped_env, &[]).unwrap();
    assert_eq!(
        found.source,
        TokenSource::Cli {
            host: other.into(),
            profile: None
        }
    );
}

#[test]
fn snowflake_connections_parse_and_refuse_plaintext_secrets() {
    let text = "\
[sf_pat]
type = snowflake
account = myorg-free
user = andrew
warehouse = COMPUTE_WH
role = PUBLIC
database = SNOWFLAKE_SAMPLE_DATA
schema = TPCH_SF1
auth = pat
pin = SNOWFLAKE_SAMPLE_DATA.TPCH_SF1

[sf_kp]
type = snowflake
profile = prod
auth = keypair
private_key_file = ~/.snowflake/prod.p8
write = on
env = prod

[sf_az]
type = snowflake
account = corp-prod
auth = azure
oauth_resource = api://snowflake-app/session:role:ANALYST
";
    let conns = config::connections(&parse_ini(text)).unwrap();
    assert_eq!(conns.len(), 3);
    let Kind::Snowflake(sf_pat) = &conns[0].kind else {
        panic!("expected Snowflake")
    };
    assert_eq!(sf_pat.account.as_deref(), Some("myorg-free"));
    assert_eq!(sf_pat.warehouse.as_deref(), Some("COMPUTE_WH"));
    assert_eq!(sf_pat.auth, SnowflakeAuth::Pat);
    assert_eq!(sf_pat.pins, ["SNOWFLAKE_SAMPLE_DATA.TPCH_SF1"]);

    let Kind::Snowflake(sf_kp) = &conns[1].kind else {
        panic!("expected Snowflake")
    };
    assert_eq!(sf_kp.profile.as_deref(), Some("prod"));
    assert_eq!(sf_kp.auth, SnowflakeAuth::KeyPair);
    assert!(conns[1].write);

    let Kind::Snowflake(sf_az) = &conns[2].kind else {
        panic!("expected Snowflake")
    };
    assert_eq!(sf_az.auth, SnowflakeAuth::Azure);
    assert_eq!(
        sf_az.oauth_resource.as_deref(),
        Some("api://snowflake-app/session:role:ANALYST")
    );

    // Plaintext secrets in connections.ini are refused (SAFE-009).
    for bad in [
        "[sf]\ntype = snowflake\naccount = a\ntoken = secret",
        "[sf]\ntype = snowflake\naccount = a\npassword = secret",
        "[sf]\ntype = snowflake\naccount = a\nprivate_key = PEM",
        "[sf]\ntype = snowflake\naccount = a\nclient_secret = secret",
    ] {
        let err = config::connections(&parse_ini(bad)).unwrap_err();
        assert!(err.contains("must not store secrets"), "{bad}: {err}");
    }
}

#[test]
fn wave1_clickhouse_bigquery_trino_athena_parse_and_refuse_secrets() {
    let text = "
[ch]
type = clickhouse
host = https://abc.clickhouse.cloud:8443
user = analyst
database = events
pin = events.clicks

[bq]
type = bigquery
project = my-gcp-proj
location = US
credentials_file = ~/.config/gcp/sa.json
max_bytes_billed = 10737418240
pin = analytics

[tr]
type = trino
host = https://trino.internal:8443
user = alice
catalog = iceberg
schema = sales

[pr]
type = presto
host = http://127.0.0.1:8080

[ath]
type = athena
region = us-east-1
profile = analytics
workgroup = primary
output_location = s3://bucket/athena/
catalog = AwsDataCatalog
database = sales
";
    let conns = config::connections(&parse_ini(text)).unwrap();
    assert_eq!(conns.len(), 5);
    assert!(matches!(&conns[0].kind, Kind::ClickHouse(c) if c.database.as_deref() == Some("events")));
    assert!(matches!(&conns[1].kind, Kind::BigQuery(b) if b.max_bytes_billed == Some(10_737_418_240)));
    assert!(matches!(&conns[2].kind, Kind::Trino(t) if !t.presto_headers));
    assert!(matches!(&conns[3].kind, Kind::Trino(t) if t.presto_headers));
    assert!(matches!(&conns[4].kind, Kind::Athena(a) if a.workgroup.as_deref() == Some("primary")));

    for bad in [
        "[ch]\ntype = clickhouse\nhost = 127.0.0.1\npassword = secret",
        "[ch]\ntype = clickhouse\nhost = 127.0.0.1\napi_key = secret",
        "[bq]\ntype = bigquery\nproject = p\nprivate_key = PEM",
        "[tr]\ntype = trino\nhost = 127.0.0.1\npassword = secret",
        "[ath]\ntype = athena\nregion = us-east-1\nsecret_access_key = secret",
    ] {
        let err = config::connections(&parse_ini(bad)).unwrap_err();
        assert!(err.contains("must not store"), "{bad}: {err}");
    }
}

#[test]
fn wave2_libsql_redshift_dialect_aliases_and_motherduck_parse_and_refuse_secrets() {
    let text = "
[turso_prod]
type = turso
host = libsql://mydb-org.turso.io
pin = users, orders

[rs_serverless]
type = redshift
database = analytics
workgroup = prod-wg
region = us-east-1
pin = public, sales.orders

[rs_provisioned]
type = redshift
database = dev
cluster = prod-cluster
db_user = analyst
secret_arn = arn:aws:secretsmanager:us-east-1:123456789012:secret:rs

[crdb]
type = cockroachdb
host = crdb.internal
database = app

[tidb]
type = tidb
host = tidb.internal

[sr]
type = starrocks
host = sr.internal

[fab]
type = fabric
host = xyz.datawarehouse.fabric.microsoft.com
database = lakehouse
auth = entra

[md]
type = motherduck
path = md:sample_data
";
    let conns = config::connections(&parse_ini(text)).unwrap();
    assert_eq!(conns.len(), 8);
    assert!(
        matches!(&conns[0].kind, Kind::LibSql(l) if l.host == "libsql://mydb-org.turso.io" && l.pins == ["users", "orders"])
    );
    assert!(
        matches!(&conns[1].kind, Kind::Redshift(r) if r.workgroup.as_deref() == Some("prod-wg") && r.database == "analytics")
    );
    assert!(
        matches!(&conns[2].kind, Kind::Redshift(r) if r.cluster.as_deref() == Some("prod-cluster") && r.db_user.as_deref() == Some("analyst"))
    );
    assert!(matches!(&conns[3].kind, Kind::Postgres(p) if p.port == 26257));
    assert!(matches!(&conns[4].kind, Kind::Mysql(m) if m.port == 4000));
    assert!(matches!(&conns[5].kind, Kind::Mysql(m) if m.port == 9030));
    assert!(matches!(&conns[6].kind, Kind::Mssql(m) if m.port == 1433 && m.auth == MssqlAuth::Entra));
    assert!(matches!(&conns[7].kind, Kind::DuckDb { path } if path.to_str() == Some("md:sample_data")));

    // Secret & structural refusals.
    for bad in [
        "[ls]\ntype = libsql\nhost = 127.0.0.1\ntoken = secret",
        "[rs]\ntype = redshift\ndatabase = dev\nworkgroup = wg\npassword = secret",
        "[rs]\ntype = redshift\ndatabase = dev\nworkgroup = wg\nsecret_arn = raw-password-not-arn",
        "[rs]\ntype = redshift\ndatabase = dev",
        "[rs]\ntype = redshift\ndatabase = dev\nworkgroup = wg\ncluster = cl",
        "[md]\ntype = motherduck\npath = md:db?motherduck_token=eyJabc",
        "[md]\ntype = motherduck\npath = md:db\nmotherduck_token = eyJabc",
    ] {
        assert!(
            config::connections(&parse_ini(bad)).is_err(),
            "expected refusal for: {bad}"
        );
    }
}

#[test]
fn enterprise_sql_transports_are_selected_and_validated() {
    use config::{Db2, Hana, Oracle};
    let parse = |text: &str| config::connections(&parse_ini(&format!("[test]\n{text}"))).map(|mut c| c.remove(0));
    let c=parse("type=oracle\nhost=https://db.example/ords\nuser=REPORT\nschema=app\npin=APP, LAB.T\ntrust_server_certificate=on").unwrap();
    assert!(
        matches!(c.kind,Kind::Oracle(s) if s.trust_server_certificate && s.pins==["APP","LAB.T"] && matches!(&s.transport,Oracle::Ords{url} if url=="https://db.example/ords/app/_/sql"))
    );
    for target in [
        "connect=//db.example:1521/service",
        "host=alias",
        "mode=sqlcl\nconnect=alias",
    ] {
        assert!(
            matches!(parse(&format!("type=oracle\n{target}")).unwrap().kind,Kind::Oracle(s) if matches!(&s.transport,Oracle::Sqlcl{..}))
        );
    }
    assert!(
        matches!(parse("type=db2\nmode=rest\nhost=db.example:50050\ndatabase=SAMPLE").unwrap().kind,Kind::Db2(s) if matches!(&s.transport,Db2::Rest {ssl:true,port:50000,..}))
    );
    assert!(
        matches!(parse("type=db2\nmode=cli\ndatabase=SAMPLE").unwrap().kind,Kind::Db2(s) if matches!(&s.transport,Db2::Clp{..}))
    );
    assert!(
        matches!(parse("type=db2\nmode=cli\nhost=db.example\nport=50001\ndatabase=SAMPLE").unwrap().kind,Kind::Db2(s) if matches!(&s.transport,Db2::ClpPlus{target,..} if target=="db.example:50001/SAMPLE"))
    );
    assert!(
        matches!(parse("type=saphana\nuserstore_key=REPORTING").unwrap().kind,Kind::Hana(s) if matches!(&s.transport,Hana::Hdbsql{key:Some(_),..}))
    );
    assert!(
        matches!(parse("type=hana\nhost=[::1]:30015").unwrap().kind,Kind::Hana(s) if matches!(&s.transport,Hana::Hdbsql{node:Some(n),..} if n=="[::1]:30015"))
    );
    for kind in ["oracle", "db2", "hana"] {
        for secret in [
            "password",
            "access_token",
            "TOKEN",
            "secret",
            "client_secret",
            "client-secret",
            "pwd",
            "HDB_PASSWORD",
            "api_key",
            "private_key",
        ] {
            let err = parse(&format!(
                "type={kind}\nhost=https://db.example\nuser=reader\n{secret}=fixture"
            ))
            .unwrap_err();
            assert!(err.contains("must not store") && !err.contains("fixture"));
        }
        for host in [
            "http://db.example",
            "http://localhost.example",
            "http://127.0.0.1@db.example",
            "https://reader:fixture@db.example",
            "https://db.example/?token=fixture",
        ] {
            assert!(
                parse(&format!("type={kind}\nhost={host}\nuser=reader")).is_err(),
                "{host}"
            );
        }
        for (host, ssl) in [
            ("http://[::1]:3456", ""),
            ("http://127.0.0.1", ""),
            ("http://db.example", "sslmode=disable"),
        ] {
            parse(&format!("type={kind}\nhost={host}\nuser=reader\n{ssl}")).unwrap();
        }
        assert!(parse(&format!("type={kind}\nmode=typo\nhost=https://db.example")).is_err());
    }
    for bad in [
        "type=oracle\nconnect=user/pw@target",
        "type=hana\nhost=example:30015\nport=30016",
        "type=db2\ncli=other\ndatabase=SAMPLE",
        "type=db2\nmode=rest\nhost=db.example\ndb_port=99999",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn wire_connections_take_a_ca_file_and_a_server_name() {
    let sections = parse_ini(
        "[rds]
         type = postgres
         host = mydb.abc123.eu-west-1.rds.amazonaws.com
         database = app
         sslrootcert = /etc/ssl/rds/global-bundle.pem

         [cloudsql]
         type = mysql
         host = 10.0.0.7
         ssl_ca = /keys/server-ca.pem
         tls_server_name = my-project:europe-west1:db

         [cassandra]
         type = cassandra
         host = 10.1.2.3
         tls_server_name = node1.cassandra.example.com

         [selfsigned]
         type = postgres
         host = pg.test
         database = dev
         trust_server_certificate = on",
    );
    let conns = config::connections(&sections).unwrap();
    let Kind::Postgres(rds) = &conns[0].kind else {
        panic!("not postgres")
    };
    assert_eq!(
        rds.tls.ca_file.as_deref(),
        Some(std::path::Path::new("/etc/ssl/rds/global-bundle.pem"))
    );
    assert!(!rds.trust_server_certificate);
    let Kind::Mysql(cloudsql) = &conns[1].kind else {
        panic!("not mysql")
    };
    assert_eq!(
        cloudsql.tls.ca_file.as_deref(),
        Some(std::path::Path::new("/keys/server-ca.pem"))
    );
    assert_eq!(cloudsql.tls.server_name.as_deref(), Some("my-project:europe-west1:db"));
    let Kind::Cassandra(cassandra) = &conns[2].kind else {
        panic!("not cassandra")
    };
    assert_eq!(
        cassandra.tls.server_name.as_deref(),
        Some("node1.cassandra.example.com")
    );
    assert_eq!(cassandra.tls.ca_file, None);
    let Kind::Postgres(selfsigned) = &conns[3].kind else {
        panic!("not postgres")
    };
    assert!(selfsigned.trust_server_certificate);

    let both = parse_ini(
        "[x]
         type = redis
         host = cache.example.com
         ssl_ca = a.pem
         sslrootcert = b.pem",
    );
    let error = config::connections(&both).unwrap_err();
    assert!(error.contains("both `ssl_ca` and `sslrootcert`"), "{error}");
}

#[test]
fn aurora_dsql_and_cloud_sql_logins_parse_with_their_defaults() {
    let sections = parse_ini(
        "[dsql]
         type = dsql
         host = abc123.dsql.us-east-1.on.aws

         [dsql_reader]
         type = aurora-dsql
         host = abc123.dsql.us-east-1.on.aws
         user = reader

         [cloudsql_pg]
         type = postgres
         host = 10.20.0.3
         database = app
         user = me@example.com
         auth = gcloud

         [cloudsql_mysql]
         type = mysql
         host = 10.20.0.4
         user = me
         auth = cloudsql",
    );
    let conns = config::connections(&sections).unwrap();
    let Kind::Postgres(dsql) = &conns[0].kind else {
        panic!("not postgres")
    };
    assert_eq!(dsql.auth, PostgresAuth::Dsql);
    assert_eq!(dsql.database, "postgres");
    assert_eq!(dsql.user.as_deref(), Some("admin"));
    assert_eq!(dsql.port, 5432);
    let Kind::Postgres(reader) = &conns[1].kind else {
        panic!("not postgres")
    };
    assert_eq!(reader.user.as_deref(), Some("reader"));
    let Kind::Postgres(pg) = &conns[2].kind else {
        panic!("not postgres")
    };
    assert_eq!(pg.auth, PostgresAuth::Gcloud);
    let Kind::Mysql(my) = &conns[3].kind else {
        panic!("not mysql")
    };
    assert_eq!(my.auth, MysqlAuth::Gcloud);
    assert_eq!(
        gridpnt::backend::auth_ext::dsql_region("abc123.dsql.eu-west-2.on.aws"),
        Some("eu-west-2")
    );
    assert_eq!(gridpnt::backend::auth_ext::dsql_region("db.example.com"), None);
}

/// The HTTP connections take the same CA file and server name as the wire
/// ones, for their HTTPS. (DB-039)
#[test]
fn http_connections_take_a_ca_file_and_a_server_name() {
    let sections = parse_ini(
        "[ch]
         type = clickhouse
         host = https://10.0.0.7:8443
         ssl_ca = /keys/ca.pem
         tls_server_name = ch.internal

         [trino]
         type = trino
         host = https://10.0.0.8
         sslrootcert = /keys/ca.pem

         [es]
         type = elasticsearch
         host = https://10.0.0.9:9200
         tls_server_name = es.internal

         [druid]
         type = druid
         host = https://10.0.0.10
         ssl_ca = /keys/ca.pem",
    );
    let conns = config::connections(&sections).unwrap();
    let ca = Some(std::path::Path::new("/keys/ca.pem"));
    let Kind::ClickHouse(ch) = &conns[0].kind else {
        panic!("not clickhouse")
    };
    assert_eq!(
        (ch.tls.ca_file.as_deref(), ch.tls.server_name.as_deref()),
        (ca, Some("ch.internal"))
    );
    let Kind::Trino(trino) = &conns[1].kind else {
        panic!("not trino")
    };
    assert_eq!(
        (trino.tls.ca_file.as_deref(), trino.tls.server_name.as_deref()),
        (ca, None)
    );
    let Kind::Search(es) = &conns[2].kind else {
        panic!("not elasticsearch")
    };
    assert_eq!(
        (es.tls.ca_file.as_deref(), es.tls.server_name.as_deref()),
        (None, Some("es.internal"))
    );
    let Kind::Druid(druid) = &conns[3].kind else {
        panic!("not druid")
    };
    assert_eq!(druid.tls.ca_file.as_deref(), ca);
}
