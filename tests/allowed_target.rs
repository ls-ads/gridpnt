//! An allowance is bound to one database, the one the connection's own
//! definition names: not the folder `gridpnt mcp` was started in, and not
//! an environment variable the server happens to see. (IFACE-009, IFACE-023)

#[path = "common/pg_mock.rs"]
mod pg_mock;
#[path = "common/snowflake_mock.rs"]
mod snowflake_mock;

#[path = "common/isolated.rs"]
mod isolated;

use pg_mock::{AuthMode, FakePg};
use serde_json::{Value as Json, json};
use snowflake_mock::FakeSnowflake;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("gridpnt-bound-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Every variable these tests set, cleared first so the machine running
/// them cannot change the outcome.
const TARGET_VARIABLES: &[&str] = &[
    "DATABRICKS_HOST",
    "DATABRICKS_CONFIG_PROFILE",
    "DATABRICKS_CONFIG_FILE",
    "DATABRICKS_TOKEN",
    "GOOGLE_CLOUD_PROJECT",
    "GCLOUD_PROJECT",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "AWS_REGION",
    "AWS_DEFAULT_REGION",
    "AWS_PROFILE",
    "AWS_DEFAULT_PROFILE",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "PGPASSFILE",
    "PGPASSWORD",
    "PGUSER",
    "SNOWFLAKE_HOME",
    "SNOWFLAKE_DEFAULT_CONNECTION_NAME",
    "SNOWFLAKE_ACCOUNT",
    "SNOWFLAKE_HOST",
    "SNOWFLAKE_TOKEN",
    "SNOWFLAKE_USER",
    "SNOWFLAKE_ROLE",
    "SNOWFLAKE_WAREHOUSE",
    "SNOWFLAKE_DATABASE",
    "SNOWFLAKE_SCHEMA",
];

/// `gridpnt` started in `cwd`, with `own` as the person's own folder and
/// home (and every other config folder), and `env` set on top of a cleared
/// target environment.
fn gridpnt(own: &Path, cwd: &Path, args: &[&str], env: &[(&str, &str)], input: &str) -> Output {
    let isolated = isolated::Isolated::new("allowed-target");
    let mut cmd = isolated.gridpnt();
    for key in [
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "HOME",
        "USERPROFILE",
    ] {
        cmd.env(key, own);
    }
    cmd.env("GRIDPNT_HOME", own);
    cmd.env("GRIDPNT_TEST_OWN_FOLDER", own);
    cmd.env("GRIDPNT_TEST_OWN_HOME", own);
    for key in TARGET_VARIABLES {
        cmd.env_remove(key);
    }
    for (key, value) in env {
        cmd.env(key, value);
    }
    let mut child = cmd
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The words every refusal for a target from the environment carries.
const REFUSED: &str = "would come from the environment";

#[test]
fn an_allowed_relative_path_is_the_file_beside_connections_ini() {
    let own = Dir::new("relative-own");
    let elsewhere = Dir::new("relative-elsewhere");
    let conn = rusqlite::Connection::open(own.0.join("shop.db")).unwrap();
    conn.execute_batch("CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('beside the ini');")
        .unwrap();
    drop(conn);
    // A decoy of the same name where the server is started.
    let decoy = rusqlite::Connection::open(elsewhere.0.join("shop.db")).unwrap();
    decoy
        .execute_batch("CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('launch folder');")
        .unwrap();
    drop(decoy);
    fs::write(
        own.0.join("connections.ini"),
        "[shop]\ntype = sqlite\npath = shop.db\nallow = content queries\n",
    )
    .unwrap();

    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT body FROM notes"}}});
    let out = gridpnt(
        &own.0,
        &elsewhere.0,
        &["mcp", "shop", "--allow-content", "--allow-queries"],
        &[],
        &format!("{request}\n"),
    );
    let reply: Json = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|line| serde_json::from_str(line).unwrap())
        .unwrap_or(Json::Null);
    let text = reply.to_string();
    assert!(text.contains("beside the ini"), "{text}\n{}", stderr(&out));
    assert!(!text.contains("launch folder"), "{text}");
}

#[test]
fn an_unallowed_relative_path_still_follows_the_launch_folder() {
    let own = Dir::new("unallowed-own");
    let elsewhere = Dir::new("unallowed-elsewhere");
    let conn = rusqlite::Connection::open(elsewhere.0.join("shop.db")).unwrap();
    conn.execute_batch("CREATE TABLE notes (body TEXT);").unwrap();
    drop(conn);
    // An agent holding no power, the defaults denied (IFACE-040), leaves
    // the connection as the person uses it.
    fs::write(
        own.0.join("connections.ini"),
        "[shop]\ntype = sqlite\npath = shop.db\ndeny = queries spend\n",
    )
    .unwrap();
    let out = gridpnt(&own.0, &elsewhere.0, &["mcp", "shop"], &[], "");
    assert!(out.status.success(), "{}", stderr(&out));
}

const DATABRICKS: &str = "[lake]\ntype = databricks\nwarehouse = abc123\n";

#[test]
fn an_allowed_databricks_without_host_is_refused_when_the_environment_names_one() {
    let own = Dir::new("databricks");
    fs::write(own.0.join("connections.ini"), format!("{DATABRICKS}allow = queries\n")).unwrap();
    let env = [
        ("DATABRICKS_HOST", "https://127.0.0.1:1"),
        ("DATABRICKS_TOKEN", "dapi-test"),
    ];
    for flags in [&["mcp", "lake", "--allow-queries"][..], &["mcp", "lake"][..]] {
        let out = gridpnt(&own.0, &own.0, flags, &env, "");
        let error = stderr(&out);
        assert!(!out.status.success(), "{error}");
        assert!(error.contains(REFUSED), "{error}");
        assert!(error.contains("[lake]"), "{error}");
        assert!(error.contains("`host`"), "{error}");
        assert!(error.contains("DATABRICKS_HOST"), "{error}");
    }
}

#[test]
fn a_databricks_with_no_allowance_takes_its_host_from_the_environment_as_before() {
    let own = Dir::new("databricks-none");
    fs::write(
        own.0.join("connections.ini"),
        format!("{DATABRICKS}deny = queries spend\n"),
    )
    .unwrap();
    let env = [
        ("DATABRICKS_HOST", "https://127.0.0.1:1"),
        ("DATABRICKS_TOKEN", "dapi-test"),
    ];
    let out = gridpnt(&own.0, &own.0, &["mcp", "lake"], &env, "");
    assert!(!stderr(&out).contains(REFUSED), "{}", stderr(&out));
}

#[test]
fn an_allowed_bigquery_without_project_is_refused() {
    let own = Dir::new("bigquery");
    fs::write(
        own.0.join("connections.ini"),
        "[bq]\ntype = bigquery\nhost = http://127.0.0.1:1\nallow = queries\n",
    )
    .unwrap();
    let out = gridpnt(
        &own.0,
        &own.0,
        &["mcp", "bq", "--allow-queries"],
        &[("GOOGLE_CLOUD_PROJECT", "someone-elses")],
        "",
    );
    let error = stderr(&out);
    assert!(!out.status.success(), "{error}");
    assert!(error.contains(REFUSED), "{error}");
    assert!(error.contains("`project`"), "{error}");
    assert!(error.contains("GOOGLE_CLOUD_PROJECT"), "{error}");
}

#[test]
fn an_allowed_athena_without_region_is_refused() {
    let own = Dir::new("athena");
    fs::write(
        own.0.join("connections.ini"),
        "[logs]\ntype = athena\nworkgroup = primary\nallow = queries\n",
    )
    .unwrap();
    let env = [
        ("AWS_REGION", "eu-west-1"),
        ("AWS_ACCESS_KEY_ID", "AKIDTEST"),
        ("AWS_SECRET_ACCESS_KEY", "test"),
    ];
    let out = gridpnt(&own.0, &own.0, &["mcp", "logs", "--allow-queries"], &env, "");
    let error = stderr(&out);
    assert!(!out.status.success(), "{error}");
    assert!(error.contains(REFUSED), "{error}");
    assert!(error.contains("`region`"), "{error}");
    assert!(error.contains("AWS_REGION"), "{error}");
}

/// Write a password file for `port` holding `password` where libpq looks
/// in `home`: `~/.pgpass`, and `%APPDATA%\postgresql\pgpass.conf` with
/// `app_data` as APPDATA.
fn pgpass(home: &Path, app_data: &Path, port: u16, password: &str) {
    let line = format!("127.0.0.1:{port}:shop:ann:{password}\n");
    let dot = home.join(".pgpass");
    fs::write(&dot, &line).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dot, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let folder = app_data.join("postgresql");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("pgpass.conf"), &line).unwrap();
}

/// The person's own folder, whose HOME, USERPROFILE and APPDATA are a decoy
/// holding the password `decoy`, and a home the operating system reports
/// (the test build's GRIDPNT_TEST_OWN_HOME) holding `real`.
fn two_homes(test: &str, port: u16, allow: &str) -> (Dir, Dir) {
    let own = Dir::new(&format!("{test}-own"));
    let real = Dir::new(&format!("{test}-os-home"));
    fs::write(
        own.0.join("connections.ini"),
        format!(
            "[shop]\ntype = postgres\nhost = 127.0.0.1\nport = {port}\ndatabase = shop\nuser = ann\nsslmode = disable\n{allow}"
        ),
    )
    .unwrap();
    pgpass(&own.0, &own.0, port, "decoy");
    pgpass(&real.0, &real.0.join("AppData").join("Roaming"), port, "real");
    (own, real)
}

#[test]
fn an_allowed_connection_reads_pgpass_from_the_home_the_system_reports() {
    let server = FakePg::start(AuthMode::Cleartext, "real");
    let (own, real) = two_homes("pgpass-allowed", server.port, "allow = queries\n");
    let os_home = real.0.to_string_lossy().into_owned();
    for flags in [&["mcp", "shop", "--allow-queries"][..], &["mcp", "shop"][..]] {
        let out = gridpnt(&own.0, &own.0, flags, &[("GRIDPNT_TEST_OWN_HOME", &os_home)], "");
        assert!(out.status.success(), "{flags:?}: {}", stderr(&out));
    }

    // The decoy alone is never used: with the system's home holding no
    // password, sign-in fails rather than falling back to HOME.
    let decoy = FakePg::start(AuthMode::Cleartext, "decoy");
    let (own, _real) = two_homes("pgpass-decoy", decoy.port, "allow = queries\n");
    let empty = Dir::new("pgpass-empty-home");
    let empty_home = empty.0.to_string_lossy().into_owned();
    let out = gridpnt(
        &own.0,
        &own.0,
        &["mcp", "shop", "--allow-queries"],
        &[("GRIDPNT_TEST_OWN_HOME", &empty_home)],
        "",
    );
    assert!(!out.status.success(), "the decoy HOME's password was used");
}

#[test]
fn an_unallowed_connection_reads_pgpass_from_home_as_before() {
    let server = FakePg::start(AuthMode::Cleartext, "decoy");
    let (own, real) = two_homes("pgpass-unallowed", server.port, "deny = queries spend\n");
    let os_home = real.0.to_string_lossy().into_owned();
    let out = gridpnt(
        &own.0,
        &own.0,
        &["mcp", "shop"],
        &[("GRIDPNT_TEST_OWN_HOME", &os_home)],
        "",
    );
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn an_allowed_tilde_path_is_taken_from_the_home_the_system_reports() {
    let own = Dir::new("tilde-own");
    let real = Dir::new("tilde-os-home");
    fs::write(
        own.0.join("connections.ini"),
        "[share]\ntype = deltasharing\nprofile = ~/sales.share\nshare = sales\nallow = queries\n",
    )
    .unwrap();
    // A profile names the sharing server, so a decoy one would move the
    // allowance to another; this one is not even a profile.
    fs::write(own.0.join("sales.share"), "decoy").unwrap();
    fs::write(
        real.0.join("sales.share"),
        r#"{"shareCredentialsVersion": 1, "endpoint": "http://127.0.0.1:1/sharing", "bearerToken": "t"}"#,
    )
    .unwrap();
    let os_home = real.0.to_string_lossy().into_owned();
    let out = gridpnt(
        &own.0,
        &own.0,
        &["mcp", "share", "--allow-queries"],
        &[("GRIDPNT_TEST_OWN_HOME", &os_home)],
        "",
    );
    assert!(out.status.success(), "{}", stderr(&out));
}

/// The first reply on stdout, as JSON.
fn first_reply(out: &Output) -> Json {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|line| serde_json::from_str(line).unwrap())
        .unwrap_or(Json::Null)
}

/// Snowflake's role and warehouse decide what is read and what is billed,
/// so for an allowed connection they are part of the target: the
/// environment may not supply them. (IFACE-009, IFACE-023)
#[test]
fn an_allowed_snowflake_refuses_a_role_or_warehouse_from_the_environment() {
    let own = Dir::new("snowflake-role");
    fs::write(
        own.0.join("connections.ini"),
        "[sf]\ntype = snowflake\naccount = org-acct\nallow = queries\n",
    )
    .unwrap();
    for (variable, setting) in [("SNOWFLAKE_ROLE", "`role`"), ("SNOWFLAKE_WAREHOUSE", "`warehouse`")] {
        let env = [(variable, "SOMEONE_ELSES"), ("SNOWFLAKE_TOKEN", "pat")];
        let out = gridpnt(&own.0, &own.0, &["mcp", "sf", "--allow-queries"], &env, "");
        let error = stderr(&out);
        assert!(!out.status.success(), "{variable}: {error}");
        assert!(error.contains(REFUSED), "{error}");
        assert!(error.contains(setting) && error.contains(variable), "{error}");
    }
}

/// A profile in `~/.snowflake/connections.toml` may sign an allowed
/// connection in, but the database, schema, role and warehouse it names
/// are not used: those come from the definition.
#[test]
fn an_allowed_snowflake_takes_no_target_from_a_profile() {
    let server = FakeSnowflake::start();
    let own = Dir::new("snowflake-profile");
    let home = Dir::new("snowflake-profile-home");
    fs::write(
        own.0.join("connections.ini"),
        format!(
            "[sf]\ntype = snowflake\nhost = {}\nwarehouse = OWN_WH\nallow = queries\n",
            server.url
        ),
    )
    .unwrap();
    let profiles = home.0.join(".snowflake");
    fs::create_dir_all(&profiles).unwrap();
    fs::write(
        profiles.join("connections.toml"),
        format!(
            "default_connection_name = \"work\"\n[work]\nhost = \"{}\"\ntoken = \"pat-test-token\"\n\
             role = \"PROFILE_ROLE\"\nwarehouse = \"PROFILE_WH\"\ndatabase = \"PROFILE_DB\"\nschema = \"PROFILE_SCHEMA\"\n",
            server.url
        ),
    )
    .unwrap();
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT 1"}}});
    let os_home = home.0.to_string_lossy().into_owned();
    let out = gridpnt(
        &own.0,
        &own.0,
        &["mcp", "sf", "--allow-queries"],
        &[("GRIDPNT_TEST_OWN_HOME", &os_home)],
        &format!("{request}\n"),
    );
    let sent: Vec<Json> = server
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter_map(|r| r.body.clone())
        .collect();
    assert!(!sent.is_empty(), "nothing reached Snowflake: {}", stderr(&out));
    for body in &sent {
        let text = body.to_string();
        for planted in ["PROFILE_ROLE", "PROFILE_WH", "PROFILE_DB", "PROFILE_SCHEMA"] {
            assert!(!text.contains(planted), "{planted} was sent: {text}");
        }
    }
    // The profile's token still signed it in.
    assert!(
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.auth_header.as_deref() == Some("Bearer pat-test-token")),
        "{}",
        stderr(&out)
    );
}

/// AWS_PROFILE picks the account an AWS database is read in, so an allowed
/// connection must name its profile itself while it is set.
#[test]
fn an_allowed_aws_connection_refuses_aws_profile_unless_it_names_one() {
    let own = Dir::new("aws-profile");
    fs::write(
        own.0.join("connections.ini"),
        "[logs]\ntype = athena\nworkgroup = primary\nregion = eu-west-1\nallow = queries\n",
    )
    .unwrap();
    for variable in ["AWS_PROFILE", "AWS_DEFAULT_PROFILE"] {
        let out = gridpnt(
            &own.0,
            &own.0,
            &["mcp", "logs", "--allow-queries"],
            &[(variable, "other")],
            "",
        );
        let error = stderr(&out);
        assert!(!out.status.success(), "{error}");
        assert!(error.contains(REFUSED), "{error}");
        assert!(error.contains("`profile`") && error.contains(variable), "{error}");
    }
    // Named in the definition, the variable decides nothing.
    fs::write(
        own.0.join("connections.ini"),
        "[logs]\ntype = athena\nworkgroup = primary\nregion = eu-west-1\nprofile = mine\nallow = queries\n",
    )
    .unwrap();
    let out = gridpnt(
        &own.0,
        &own.0,
        &["mcp", "logs", "--allow-queries"],
        &[("AWS_PROFILE", "other")],
        "",
    );
    assert!(!stderr(&out).contains(REFUSED), "{}", stderr(&out));
}

/// A catalog cache planted where GRIDPNT_HOME, XDG_CACHE_HOME or
/// LOCALAPPDATA point cannot feed names to an agent on an allowed
/// connection: its cache is read only from the folder the operating system
/// reports.
#[test]
fn an_allowed_connection_reads_no_planted_catalog_cache() {
    let own = Dir::new("planted-cache");
    let home = Dir::new("planted-cache-home");
    fs::write(
        own.0.join("connections.ini"),
        "[ch]\ntype = clickhouse\nhost = http://127.0.0.1:1\nallow = queries\n",
    )
    .unwrap();
    let planted =
        r#"{"stamp":null,"listings":{"":[{"name":"planted_table","kind":"Table","detail":"","has_children":true}]}}"#;
    // GRIDPNT_HOME's cache, and XDG_CACHE_HOME's or LOCALAPPDATA's, which
    // the helper points at the same folder.
    for folder in [own.0.join("cache"), own.0.join("gridpnt")] {
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("catalog-ch.json"), planted).unwrap();
    }
    let request =
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":[]}}});
    let os_home = home.0.to_string_lossy().into_owned();
    let out = gridpnt(
        &own.0,
        &own.0,
        &["mcp", "ch", "--allow-queries"],
        &[("GRIDPNT_TEST_OWN_HOME", &os_home)],
        &format!("{request}\n"),
    );
    let reply = first_reply(&out).to_string();
    assert!(reply != "null", "{}", stderr(&out));
    assert!(!reply.contains("planted_table"), "{reply}");

    // An agent holding nothing, the defaults denied, finds the cache where
    // the environment says, as before (IFACE-040).
    fs::write(
        own.0.join("connections.ini"),
        "[ch]\ntype = clickhouse\nhost = http://127.0.0.1:1\ndeny = queries spend\n",
    )
    .unwrap();
    let out = gridpnt(
        &own.0,
        &own.0,
        &["mcp", "ch"],
        &[("GRIDPNT_TEST_OWN_HOME", &os_home)],
        &format!("{request}\n"),
    );
    assert!(
        first_reply(&out).to_string().contains("planted_table"),
        "{}",
        stderr(&out)
    );
}
