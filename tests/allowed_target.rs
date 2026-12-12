//! An allowance is bound to one database, the one the connection's own
//! definition names: not the folder `gridpnt mcp` was started in, and not
//! an environment variable the server happens to see. (IFACE-009, IFACE-023)

use serde_json::{Value as Json, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
];

/// `gridpnt` started in `cwd`, with `own` as the person's own folder (and
/// every other config folder), and `env` set on top of a cleared target
/// environment.
fn gridpnt(own: &Path, cwd: &Path, args: &[&str], env: &[(&str, &str)], input: &str) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gridpnt"));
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
    fs::write(own.0.join("connections.ini"), "[shop]\ntype = sqlite\npath = shop.db\n").unwrap();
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
    fs::write(own.0.join("connections.ini"), DATABRICKS).unwrap();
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
