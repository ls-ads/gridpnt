//! gridpnt's HTTP connections go through the proxy the environment names,
//! and around it for the hosts `NO_PROXY` lists (DIST-005).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Command, Output};
use std::sync::mpsc;
use std::time::Duration;

/// A proxy that records the first line of each request and answers 502.
fn proxy() -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (seen, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            let mut reader = BufReader::new(&stream);
            if reader.read_line(&mut line).is_ok() {
                let _ = seen.send(line.trim_end().to_string());
            }
            let mut stream = &stream;
            let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    (url, lines)
}

/// `query run` on a ClickHouse connection at `host`, with `env` set and
/// every proxy variable otherwise cleared.
fn run(host: &str, env: &[(&str, &str)]) -> Output {
    let home = std::env::temp_dir().join(format!("gridpnt-proxy-{}-{}", std::process::id(), env.len()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("connections.ini"),
        format!("[ch]\ntype = clickhouse\nhost = {host}\nuser = reader\nsslmode = disable\n"),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_gridpnt"));
    command
        .args(["query", "run", "ch", "select 1"])
        .env("GRIDPNT_HOME", &home);
    for name in ["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY"] {
        command.env_remove(name).env_remove(name.to_lowercase());
    }
    for (name, value) in env {
        command.env(name, value);
    }
    let out = command.output().unwrap();
    let _ = std::fs::remove_dir_all(&home);
    out
}

#[test]
fn http_connections_go_through_the_proxy_the_environment_names() {
    let (url, lines) = proxy();
    run("http://db.example.invalid:8123", &[("HTTP_PROXY", &url)]);
    let line = lines
        .recv_timeout(Duration::from_secs(10))
        .expect("the proxy was asked");
    // ureq tunnels through the proxy whether the connection is TLS or not.
    assert_eq!(line, "CONNECT db.example.invalid:8123 HTTP/1.1");

    run("https://db.example.invalid", &[("HTTPS_PROXY", &url)]);
    let line = lines
        .recv_timeout(Duration::from_secs(10))
        .expect("the proxy was asked");
    assert_eq!(line, "CONNECT db.example.invalid:443 HTTP/1.1");

    // A host NO_PROXY lists is reached directly, never through the proxy.
    run(
        "http://db.example.invalid:8123",
        &[("HTTP_PROXY", &url), ("NO_PROXY", "db.example.invalid")],
    );
    assert!(
        lines.recv_timeout(Duration::from_millis(500)).is_err(),
        "NO_PROXY was ignored"
    );
}
