//! Real pipes, a launcher and a grandchild. The fixture credentials are process
//! input and the hdbsql batch file must disappear on every exit path.
use super::dir::Dir;
use super::enterprise_mock::backend;
use gridpnt::backend::enterprise::Credentials;
use gridpnt::backend::{Backend, Limits, Value};
use gridpnt::exec;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::thread;
use std::time::{Duration, Instant};

/// A stand-in for every vendor client in `dir`: it keeps its arguments,
/// standard input, environment and any batch file beside itself.
fn install_fake(dir: &std::path::Path) -> std::path::PathBuf {
    let fake = dir.join("vendor client");
    fs::write(
        &fake,
        r#"#!/bin/sh
base=$(dirname "$0")
printf '%s\n' "$@" > "$base/args"
cat > "$base/input"
env > "$base/env"
if [ -e "$base/stall" ]; then
  sleep 30 &
  child=$!
  echo "$child" > "$base/child"
  wait "$child"
  exit
fi
case "$1" in
  -quiet)
    while [ "$1" != "-I" ]; do shift; done
    cp "$2" "$base/batch"
    echo "$2" > "$base/file"
    ;;
  *) echo 'GRIDPNT_RESULT_BEGIN' ;;
esac
if [ -e "$base/fail" ]; then
  case "$1" in
    -I) echo '* 259: private_fixture' >&2 ;;
    -S) echo 'ORA-00942: private_fixture' ;;
    *) echo 'SQL0204N private_fixture' ;;
  esac
  exit 1
fi
case "$1" in
  -st|-nw) printf 'ID    FULL NAME\n----- -----------\n1     two words\n2     next\n' ;;
  *) printf '"ID","FULL NAME"\r\n1,"two, ""words"""\r\n2,"next"\r\n' ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    // The one vendor client gridpnt may start here (src/host_program.rs).
    gridpnt::host_program::allow_for_tests(&fake);
    fake
}

/// The connection settings that point `kind` at the stand-in client.
fn client_settings(kind: &str, classic: bool, fake: &std::path::Path) -> String {
    match kind {
        "oracle" => format!("connect=//db.example:1521/demo\nsqlcl_path={}", fake.display()),
        "db2" if classic => format!("cli=db2\ndatabase=SAMPLE\ncli_path={}", fake.display()),
        "db2" => format!(
            "cli=clpplus\nhost=db.example\nport=50001\ndatabase=SAMPLE\ncli_path={}",
            fake.display()
        ),
        _ => format!("host=db.example:30015\ndatabase=TENANT\nhdbsql_path={}", fake.display()),
    }
}

pub fn check(kind: &str, classic: bool) {
    let dir = Dir::new(if classic { "classic" } else { kind });
    fs::create_dir_all(&dir.0).unwrap();
    let fake = install_fake(&dir.0);
    let settings = client_settings(kind, classic, &fake);
    let ini = format!("[fake]\ntype={kind}\nuser=reader\nwrite=on\n{settings}");
    let pw = "fixture-stdin-only";
    let creds = || Credentials {
        password: Some(pw.into()),
        token: None,
    };
    let mut db = backend(&ini, creds());
    let caps = Limits {
        row_cap: 1,
        timeout: Duration::from_secs(4),
    };
    let r = db.query("SELECT\n 1 -- one line\n FROM t;", &caps).unwrap();
    assert!(r.truncated);
    assert_eq!(r.columns, ["ID", "FULL NAME"]);
    assert_eq!(
        r.rows[0][1],
        Value::Text(if kind == "db2" { "two words" } else { "two, \"words\"" }.into())
    );
    let args = fs::read_to_string(dir.0.join("args")).unwrap();
    assert!(!args.contains(pw));
    let input = fs::read_to_string(dir.0.join("input")).unwrap();
    assert!(input.contains(pw));
    match kind {
        "oracle" => {
            assert_eq!(args, "-S\n/nolog\n");
            assert!(input.contains("SET TRANSACTION READ ONLY;") && input.contains("SET SQLFORMAT csv"));
        }
        "db2" if classic => assert!(input.contains("CONNECT TO SAMPLE USER reader")),
        "db2" => assert!(input.contains("reader@db.example:50001/SAMPLE")),
        _ => {
            let batch = fs::read_to_string(dir.0.join("batch")).unwrap();
            assert!(batch.starts_with("SET TRANSACTION READ ONLY;") && !batch.contains(pw));
            let path = fs::read_to_string(dir.0.join("file")).unwrap();
            assert!(!std::path::Path::new(path.trim()).exists());
            let mut key = backend(
                &ini.replace("host=db.example:30015", "userstore_key=REPORTING"),
                Credentials::default(),
            );
            key.query("SELECT 1", &caps).unwrap();
            assert!(
                fs::read_to_string(dir.0.join("args"))
                    .unwrap()
                    .contains("-U\nREPORTING\n")
            );
            assert!(fs::read(dir.0.join("input")).unwrap().is_empty());
        }
    }
    fs::write(dir.0.join("fail"), "").unwrap();
    let err = db.query("SELECT 1", &caps).unwrap_err();
    let prefix = match kind {
        "oracle" => "[Oracle ORA-00942]",
        "db2" => "[Db2 SQL-204]",
        _ => "[HANA 259]",
    };
    assert!(err.starts_with(prefix), "{err}");
    fs::remove_file(dir.0.join("fail")).unwrap();
    let exact = Limits { row_cap: 2, ..caps };
    assert!(!db.query("SELECT 1", &exact).unwrap().truncated);
    exec::run_confirmed_write(&mut db, "UPDATE t SET i=1 WHERE id=1").unwrap();
    let path = dir.0.join(if kind == "hana" { "batch" } else { "input" });
    let script = fs::read_to_string(path).unwrap();
    assert!(script.contains("COMMIT") && !script.contains("SET TRANSACTION READ ONLY"));
    fs::write(dir.0.join("stall"), "").unwrap();
    let cancel = db.canceller();
    let marker = dir.0.join("child");
    let watcher = thread::spawn(move || {
        let start = Instant::now();
        while !marker.exists() && start.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(5));
        }
        cancel();
    });
    let start = Instant::now();
    assert_eq!(db.query("SELECT 1", &caps).unwrap_err(), "cancelled");
    watcher.join().unwrap();
    assert!(start.elapsed() < Duration::from_secs(4));
    let short = Limits {
        timeout: Duration::from_millis(100),
        ..caps
    };
    assert!(db.query("SELECT 1", &short).unwrap_err().starts_with("timed out"));
    fs::remove_file(dir.0.join("stall")).unwrap();
    assert!(db.query("SELECT 1", &caps).is_ok());
}

/// One connection's credential never reaches another connection's child
/// process, for every vendor client (IFACE-023): the second child holds
/// only its own password, on its input or in its private batch file, and
/// never in its arguments or environment.
pub fn each_child_gets_only_its_own_credential(kind: &str, classic: bool) {
    let dir = Dir::new(&format!("{kind}-{classic}-two-connections"));
    fs::create_dir_all(&dir.0).unwrap();
    let fake = install_fake(&dir.0);
    let settings = client_settings(kind, classic, &fake);
    let ini = |name: &str| format!("[{name}]\ntype={kind}\nuser=reader\n{settings}");
    let caps = Limits {
        row_cap: 10,
        timeout: Duration::from_secs(4),
    };
    let with = |pw: &str| Credentials {
        password: Some(pw.into()),
        token: None,
    };
    let mut first = backend(&ini("first"), with("first-secret"));
    let mut second = backend(&ini("second"), with("second-secret"));
    first.query("SELECT 1 FROM SYSIBM.SYSDUMMY1", &caps).unwrap();
    second.query("SELECT 1 FROM SYSIBM.SYSDUMMY1", &caps).unwrap();
    let seen = |file: &str| fs::read_to_string(dir.0.join(file)).unwrap_or_default();
    assert!(
        seen("input").contains("second-secret") || seen("batch").contains("second-secret"),
        "{kind}: the child never got its own password"
    );
    for file in ["input", "batch", "args", "env"] {
        assert!(
            !seen(file).contains("first-secret"),
            "{kind}: {file} holds the other connection's password"
        );
    }
    assert!(
        !seen("args").contains("second-secret") && !seen("env").contains("second-secret"),
        "{kind}: the password is in the arguments or environment"
    );
}
