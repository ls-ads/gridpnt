//! gridpnt's HTTP connections go through the proxy the environment names,
//! and around it for the hosts `NO_PROXY` lists (DIST-005).

#[path = "common/isolated.rs"]
mod isolated;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::Output;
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
    let isolated = isolated::Isolated::new("proxy");
    let mut command = isolated.gridpnt();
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

/// `gridpnt mcp ch` answering one `list_catalog` from the database, with `section` as the whole
/// of the person's own `connections.ini`, and `env` set on top of a
/// cleared proxy environment.
fn mcp(test: &str, section: &str, flags: &[&str], env: &[(&str, &str)]) -> Output {
    let own = std::env::temp_dir().join(format!("gridpnt-proxy-mcp-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&own);
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("connections.ini"), section).unwrap();
    let isolated = isolated::Isolated::new("proxy");
    let mut command = isolated.gridpnt();
    command.arg("mcp").arg("ch").args(flags);
    for key in [
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "HOME",
        "USERPROFILE",
    ] {
        command.env(key, &own);
    }
    command
        .env("GRIDPNT_HOME", &own)
        .env("GRIDPNT_TEST_OWN_FOLDER", &own)
        .env("GRIDPNT_TEST_OWN_HOME", &own);
    for name in ["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY"] {
        command.env_remove(name).env_remove(name.to_lowercase());
    }
    for (name, value) in env {
        command.env(name, value);
    }
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":[],"refresh":true}}}"#;
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{request}\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(&own);
    out
}

const CLICKHOUSE: &str = "[ch]\ntype = clickhouse\nhost = http://db.example.invalid:8123\nsslmode = disable\n";

/// An allowed connection's traffic goes only where its definition says:
/// a proxy named in the environment a project's MCP configuration sets is
/// never contacted. (IFACE-009, IFACE-023)
#[test]
fn an_allowed_connection_ignores_the_proxy_the_environment_names() {
    let (url, lines) = proxy();
    let allowed = format!("{CLICKHOUSE}allow = queries\n");
    let env = [
        ("HTTP_PROXY", url.as_str()),
        ("HTTPS_PROXY", url.as_str()),
        ("ALL_PROXY", url.as_str()),
        ("http_proxy", url.as_str()),
        ("https_proxy", url.as_str()),
        ("all_proxy", url.as_str()),
    ];
    let out = mcp("env-allowed", &allowed, &["--allow-queries"], &env);
    assert!(
        lines.recv_timeout(Duration::from_millis(500)).is_err(),
        "an allowed connection went through the environment's proxy\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // A connection the agent holds nothing on, its defaults denied, follows
    // the environment as before (IFACE-040).
    let unallowed = format!("{CLICKHOUSE}deny = queries spend\n");
    let out = mcp("env-unallowed", &unallowed, &[], &env);
    let line = lines
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|_| panic!("the proxy was not asked\n{}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(line, "CONNECT db.example.invalid:8123 HTTP/1.1");
}

/// The proxy a definition names is used, by an allowed connection too, and
/// neither the environment's proxy nor its NO_PROXY list overrides it.
#[test]
fn the_proxy_a_definition_names_is_used() {
    let (named, named_lines) = proxy();
    let (other, other_lines) = proxy();
    let allowed = format!("{CLICKHOUSE}proxy = {named}\nallow = queries\n");
    let env = [("HTTP_PROXY", other.as_str()), ("NO_PROXY", "db.example.invalid")];
    let out = mcp("named", &allowed, &["--allow-queries"], &env);
    let line = named_lines.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| {
        panic!(
            "the named proxy was not asked\n{}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    assert_eq!(line, "CONNECT db.example.invalid:8123 HTTP/1.1");
    assert!(other_lines.recv_timeout(Duration::from_millis(500)).is_err());

    // Without an allowance the definition's proxy wins as well.
    let out = mcp("named-unallowed", &format!("{CLICKHOUSE}proxy = {named}\n"), &[], &[]);
    assert!(
        named_lines.recv_timeout(Duration::from_secs(10)).is_ok(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // A proxy URL may not carry credentials: connections.ini holds none.
    let out = mcp(
        "named-secret",
        &format!("{CLICKHOUSE}proxy = http://ann:secret@127.0.0.1:3128\n"),
        &[],
        &[],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("proxy"));
}
