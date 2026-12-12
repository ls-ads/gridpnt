//! Handing SQL to a running gridpnt from another process.

#[path = "common/dir.rs"]
mod dir;

#[path = "common/isolated.rs"]
mod isolated;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use dir::Dir;
use gridpnt::config::parse_ini;
use gridpnt::remote::{Listener, listen_in, send_in};

#[test]
fn sql_reaches_the_running_instance() {
    let dir = Dir::new("basic");
    let (delivered, inbox) = mpsc::channel();
    let _listener = listen_in(&dir.0, "work", move |sql| delivered.send(sql).unwrap()).unwrap();

    send_in(&dir.0, "SELECT 1;\n-- with a comment\n", None).unwrap();
    assert_eq!(
        inbox.recv_timeout(Duration::from_secs(2)).unwrap(),
        "SELECT 1;\n-- with a comment\n"
    );
}

#[test]
fn writes_are_refused_before_they_are_delivered() {
    let dir = Dir::new("refuse");
    let (delivered, inbox) = mpsc::channel();
    let _listener = listen_in(&dir.0, "work", move |sql| delivered.send(sql).unwrap()).unwrap();

    let error = send_in(&dir.0, "DROP TABLE t", None).unwrap_err();
    assert!(error.starts_with("refused (read-only)"), "{error}");
    assert!(inbox.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn the_wrong_secret_is_denied() {
    let dir = Dir::new("secret");
    let (delivered, inbox) = mpsc::channel();
    let _listener = listen_in(&dir.0, "work", move |sql| delivered.send(sql).unwrap()).unwrap();

    // Find the port the way another local user could: it is not secret.
    let file = std::fs::read_dir(&dir.0).unwrap().next().unwrap().unwrap().path();
    let announced = parse_ini(&std::fs::read_to_string(file).unwrap());
    let port: u16 = announced[0].get("port").unwrap().parse().unwrap();
    assert_eq!(announced[0].get("secret").unwrap().len(), 64);

    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(b"not-the-secret\nSELECT 1").unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();

    assert_eq!(reply, "denied");
    assert!(inbox.recv_timeout(Duration::from_millis(200)).is_err());
}

#[cfg(unix)]
#[test]
fn the_secret_file_is_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new("private");
    let _listener = listen_in(&dir.0, "work", |_| {}).unwrap();

    let file = std::fs::read_dir(&dir.0).unwrap().next().unwrap().unwrap().path();
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(&dir.0).unwrap().permissions().mode() & 0o777, 0o700);
}

#[test]
fn with_nothing_running_the_sender_is_told() {
    let dir = Dir::new("none");
    let error = send_in(&dir.0, "SELECT 1", None).unwrap_err();
    assert!(error.starts_with("no running gridpnt found"), "{error}");
}

#[test]
fn a_stopped_instance_is_forgotten() {
    let dir = Dir::new("stale");
    let listener = listen_in(&dir.0, "work", |_| {}).unwrap();
    drop(listener);
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
}

#[test]
fn a_name_that_matches_nothing_is_reported() {
    let dir = Dir::new("named");
    let _listener = listen_in(&dir.0, "work", |_| {}).unwrap();
    let error = send_in(&dir.0, "SELECT 1", Some("elsewhere")).unwrap_err();
    assert!(error.starts_with("no running gridpnt found"), "{error}");
    assert!(send_in(&dir.0, "SELECT 1", Some("work")).is_ok());
}

/// Give each listener its own PID in the shared directory, as it would have
/// if the test had opened two terminals.
fn announce_process(dir: &Path, pid: u32, label: &str) -> (Listener, mpsc::Receiver<String>) {
    let own_dir = dir.join(pid.to_string());
    let (delivered, inbox) = mpsc::channel();
    let listener = listen_in(&own_dir, label, move |sql| delivered.send(sql).unwrap()).unwrap();
    let file = own_dir.join(format!("{}.ini", std::process::id()));
    std::fs::copy(file, dir.join(format!("{pid}.ini"))).unwrap();
    (listener, inbox)
}

#[test]
fn identically_named_instances_can_each_receive_a_query() {
    let dir = Dir::new("duplicates");
    let (_first, first) = announce_process(&dir.0, 101, "work");
    let (_second, second) = announce_process(&dir.0, 202, "work");

    for target in [None, Some("work")] {
        let message = send_in(&dir.0, "SELECT 0", target).unwrap_err();
        assert!(message.contains("--to pid:101"), "{message}");
        assert!(message.contains("--to pid:202"), "{message}");
    }
    assert!(first.try_recv().is_err());
    assert!(second.try_recv().is_err());

    let (_other, other) = announce_process(&dir.0, 303, "sales");
    let message = send_in(&dir.0, "SELECT 0", Some("work")).unwrap_err();
    assert!(!message.contains("pid:303"), "{message}");
    send_in(&dir.0, "SELECT 3", Some("sales")).unwrap();
    assert_eq!(other.try_recv().unwrap(), "SELECT 3");
    send_in(&dir.0, "SELECT 2", Some("pid:202")).unwrap();
    send_in(&dir.0, "SELECT 1", Some("pid:101")).unwrap();
    assert_eq!(first.try_recv().unwrap(), "SELECT 1");
    assert_eq!(second.try_recv().unwrap(), "SELECT 2");
    assert!(send_in(&dir.0, "SELECT 0", Some("pid:404")).is_err());
    assert!(first.try_recv().is_err());
    assert!(second.try_recv().is_err());
}

#[test]
fn a_connection_name_that_looks_like_an_id_can_be_selected_literally() {
    let dir = Dir::new("literal");
    let (_first, first) = announce_process(&dir.0, 101, "pid:202");
    let (_second, second) = announce_process(&dir.0, 202, "name:work");

    send_in(&dir.0, "SELECT 1", Some("name:pid:202")).unwrap();
    send_in(&dir.0, "SELECT 2", Some("pid:202")).unwrap();
    send_in(&dir.0, "SELECT 3", Some("name:name:work")).unwrap();
    assert_eq!(first.try_recv().unwrap(), "SELECT 1");
    assert_eq!(second.try_recv().unwrap(), "SELECT 2");
    assert_eq!(second.try_recv().unwrap(), "SELECT 3");
}

#[test]
fn oversized_and_non_utf8_requests_are_rejected_without_crashing_listener() {
    let dir = Dir::new("fuzz");
    let (delivered, inbox) = mpsc::channel();
    let _listener = listen_in(&dir.0, "work", move |sql| delivered.send(sql).unwrap()).unwrap();

    let file = std::fs::read_dir(&dir.0).unwrap().next().unwrap().unwrap().path();
    let announced = parse_ini(&std::fs::read_to_string(file).unwrap());
    let port: u16 = announced[0].get("port").unwrap().parse().unwrap();
    let secret = announced[0].get("secret").unwrap().to_string();

    // Non-UTF-8 payload gets rejected cleanly.
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(&[0xff, 0xfe, b'\n', 0x80]).unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert_eq!(reply, "invalid utf-8");

    // >4 MiB payload is refused outright instead of truncated and executed.
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut huge = format!("{secret}\nSELECT '").into_bytes();
    huge.resize(4 * 1024 * 1024 + 64, b'a');
    huge.push(b'\'');
    let _ = stream.write_all(&huge);
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    assert_eq!(reply, "request too large");
    assert!(inbox.recv_timeout(Duration::from_millis(150)).is_err());

    // Listener stays healthy afterwards.
    send_in(&dir.0, "SELECT 7", Some("work")).unwrap();
    assert_eq!(inbox.recv_timeout(Duration::from_secs(2)).unwrap(), "SELECT 7");
}

#[test]
fn write_enabled_listener_forwards_single_writes_but_refuses_multi_statement() {
    let dir = Dir::new("remote-write");
    let (delivered, inbox) = mpsc::channel();
    let _listener =
        gridpnt::remote::listen_in_with_write(&dir.0, "dev", true, gridpnt::guard::QueryLanguage::Sql, move |sql| {
            delivered.send(sql).unwrap()
        })
        .unwrap();

    // Single write/DDL is delivered to the TUI (which requires typed confirmation).
    send_in(&dir.0, "DELETE FROM people WHERE id = 1", Some("dev")).unwrap();
    assert_eq!(
        inbox.recv_timeout(Duration::from_secs(2)).unwrap(),
        "DELETE FROM people WHERE id = 1"
    );

    // Multi-statement input is still refused before delivery.
    let err = send_in(
        &dir.0,
        "DELETE FROM people WHERE id = 1; DROP TABLE people",
        Some("dev"),
    )
    .unwrap_err();
    assert!(err.starts_with("refused:"), "{err}");
    assert!(inbox.try_recv().is_err());
}

/// The whole hand-off as an editor keymap uses it: the `gridpnt send`
/// program, in another process, delivers a file and then standard input to
/// a running gridpnt by its connection's name (EDIT-002).
#[test]
fn the_send_command_reaches_a_running_gridpnt() {
    let home = Dir::new("send-command");
    let run = home.0.join("cache").join("run");
    std::fs::create_dir_all(&run).unwrap();
    let (delivered, inbox) = mpsc::channel();
    let _listener = listen_in(&run, "work", move |sql| delivered.send(sql).unwrap()).unwrap();
    let send = |args: &[&str], input: &str| {
        let isolated = isolated::Isolated::new("remote");
        let mut child = isolated
            .gridpnt()
            .arg("send")
            .args(args)
            .env("GRIDPNT_HOME", &home.0)
            .env("XDG_RUNTIME_DIR", "")
            .stdin(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };

    let file = home.0.join("report.sql");
    std::fs::write(&file, "SELECT name\nFROM people;\n").unwrap();
    send(&["--to", "work", file.to_str().unwrap()], "");
    assert_eq!(
        inbox.recv_timeout(Duration::from_secs(5)).unwrap(),
        "SELECT name\nFROM people;\n"
    );

    send(&["--to", "work"], "SELECT 2");
    assert_eq!(inbox.recv_timeout(Duration::from_secs(5)).unwrap(), "SELECT 2");
}
