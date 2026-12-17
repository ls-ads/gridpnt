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
    let section = format!("[ch]\ntype = clickhouse\nhost = {host}\nuser = reader\nsslmode = disable\n");
    run_on(&section, "ch", "select 1", env)
}

/// `query run NAME STATEMENT` with `section` as the whole connections.ini,
/// `env` set, and every proxy variable otherwise cleared.
fn run_on(section: &str, name: &str, statement: &str, env: &[(&str, &str)]) -> Output {
    let isolated = isolated::Isolated::new("proxy");
    let home = isolated.root().join("gridpnt-home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("connections.ini"), section).unwrap();
    let mut command = isolated.gridpnt();
    command
        .args(["query", "run", name, statement])
        .env("GRIDPNT_HOME", &home);
    clear_proxy_variables(&mut command);
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().unwrap()
}

/// Every proxy variable, in either case, taken away from `command`.
fn clear_proxy_variables(command: &mut std::process::Command) {
    for name in ["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY"] {
        command.env_remove(name).env_remove(name.to_lowercase());
    }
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
    clear_proxy_variables(&mut command);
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

/// Each proxy variable, in capitals or in lower case, sends the command
/// line's HTTP traffic through the proxy on its own, and `no_proxy` in
/// lower case lets a host it lists go around it (DIST-005).
#[test]
fn every_proxy_variable_is_honoured_in_either_case() {
    let (url, lines) = proxy();
    for variable in [
        "ALL_PROXY",
        "all_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
    ] {
        let out = run("http://db.example.invalid:8123", &[(variable, &url)]);
        let line = lines.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| {
            panic!(
                "{variable} alone did not send the request through the proxy\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert_eq!(line, "CONNECT db.example.invalid:8123 HTTP/1.1", "{variable}");
    }
    for (variable, bypass) in [
        ("ALL_PROXY", "no_proxy"),
        ("all_proxy", "NO_PROXY"),
        ("https_proxy", "no_proxy"),
    ] {
        run(
            "http://db.example.invalid:8123",
            &[(variable, &url), (bypass, "db.example.invalid")],
        );
        assert!(
            lines.recv_timeout(Duration::from_millis(500)).is_err(),
            "{bypass} was ignored beside {variable}"
        );
    }
}

/// Another HTTP database, whose client is made by the shared endpoint
/// code rather than by ClickHouse's own, follows the same variables.
#[test]
fn another_http_database_goes_through_the_proxy_too() {
    let (url, lines) = proxy();
    let prometheus = "[prom]\ntype = prometheus\nhost = http://metrics.example.invalid:9090\nsslmode = disable\n";
    let out = run_on(prometheus, "prom", "up", &[("http_proxy", &url)]);
    let line = lines.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| {
        panic!(
            "Prometheus did not go through the proxy\n{}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    assert_eq!(line, "CONNECT metrics.example.invalid:9090 HTTP/1.1");
    run_on(
        prometheus,
        "prom",
        "up",
        &[("HTTP_PROXY", &url), ("NO_PROXY", "metrics.example.invalid")],
    );
    assert!(
        lines.recv_timeout(Duration::from_millis(500)).is_err(),
        "NO_PROXY was ignored"
    );
}

/// The language server, reading a connection's catalog for completion,
/// sends that traffic through the proxy the environment names as well.
#[test]
fn the_language_server_goes_through_the_proxy() {
    let (url, lines) = proxy();
    let isolated = isolated::Isolated::new("proxy-lsp");
    let home = isolated.root().join("gridpnt-home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("connections.ini"), CLICKHOUSE).unwrap();
    let mut command = isolated.gridpnt();
    command.args(["lsp", "ch"]).env("GRIDPNT_HOME", &home);
    clear_proxy_variables(&mut command);
    command.env("HTTP_PROXY", &url);
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let send = |stdin: &mut std::process::ChildStdin, body: &str| {
        let _ = write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len());
        let _ = stdin.flush();
    };
    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#,
    );
    send(&mut stdin, r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#);
    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///q.sql","languageId":"sql","version":1,"text":"SELECT * FROM "}}}"#,
    );
    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///q.sql"},"position":{"line":0,"character":14}}}"#,
    );
    let asked = lines.recv_timeout(Duration::from_secs(20));
    let _ = child.kill();
    let _ = child.wait();
    let line = asked.expect("the language server did not go through the proxy");
    assert_eq!(line, "CONNECT db.example.invalid:8123 HTTP/1.1");
}

/// Every HTTP client in the source takes its proxy from
/// `backend::proxy::for_agent`, which follows the environment unless the
/// connection is bound to the proxy its definition names, or to none
/// (DIST-005, IFACE-023); a client that left the proxy unset would follow
/// the environment even for an allowed connection.
#[test]
fn every_http_client_takes_its_proxy_from_one_place() {
    let mut problems = Vec::new();
    let mut pending = vec![std::path::PathBuf::from("src")];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            for (number, line) in lines.iter().enumerate() {
                if line.contains("config_builder()") {
                    let settings = &lines[number..(number + 8).min(lines.len())];
                    if !settings
                        .iter()
                        .any(|l| l.contains(".proxy(crate::backend::proxy::for_agent())"))
                    {
                        problems.push(format!("{}:{} sets no proxy::for_agent()", path.display(), number + 1));
                    }
                }
                if line.contains("Proxy::try_from_env(") && !path.ends_with(std::path::Path::new("backend/proxy.rs")) {
                    problems.push(format!(
                        "{}:{} reads the environment's proxy itself",
                        path.display(),
                        number + 1
                    ));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// With a local database, nothing gridpnt runs sends anything anywhere
/// (ENG-008): every proxy variable names a proxy that records what it is
/// asked, and the command line (help, version, a query, the catalog, the
/// connection list, status, tools), the language server and the MCP server
/// each run against a SQLite file without asking it once. Every HTTP client
/// takes its proxy from the environment here (the test above shows each
/// does), so a report sent over HTTP to any host would reach the proxy.
#[test]
fn nothing_is_sent_anywhere_when_the_database_is_local() {
    let (url, lines) = proxy();
    let isolated = isolated::Isolated::new("no-telemetry");
    let home = isolated.root().join("gridpnt-home");
    std::fs::create_dir_all(&home).unwrap();
    let db = isolated.root().join("shop.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("CREATE TABLE orders (id INTEGER PRIMARY KEY, total REAL);")
        .unwrap();
    std::fs::write(
        home.join("connections.ini"),
        format!("[shop]\ntype = sqlite\npath = {}\n", db.display()),
    )
    .unwrap();
    let env: Vec<(String, &str)> = ["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY"]
        .iter()
        .flat_map(|name| [(name.to_string(), url.as_str()), (name.to_lowercase(), url.as_str())])
        .collect();
    let command = |args: &[&str]| {
        let mut command = isolated.gridpnt();
        command.args(args).env("GRIDPNT_HOME", &home);
        clear_proxy_variables(&mut command);
        for (name, value) in &env {
            command.env(name, value);
        }
        command
    };
    for args in [
        &["--version"][..],
        &["--help"],
        &["query", "run", "shop", "select count(*) from orders"],
        &["catalog", "list", "shop"],
        &["config", "list"],
        &["status", "shop"],
        &["tools", "shop"],
    ] {
        let out = command(args).output().unwrap();
        assert!(
            out.status.success(),
            "gridpnt {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    // A short session with each server: start, answer, end.
    let session = |args: &[&str], input: String| {
        let mut child = command(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(!out.stdout.is_empty(), "gridpnt {args:?} answered nothing");
    };
    let mcp = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":[]}}}"#,
    ]
    .map(|line| format!("{line}\n"))
    .concat();
    session(&["mcp", "shop"], mcp);
    let framed = |body: &str| format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let lsp = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#,
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///q.sql","languageId":"sql","version":1,"text":"SELECT * FROM "}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///q.sql"},"position":{"line":0,"character":14}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"shutdown"}"#,
        r#"{"jsonrpc":"2.0","method":"exit"}"#,
    ]
    .map(framed)
    .concat();
    session(&["lsp", "shop"], lsp);

    assert!(
        lines.recv_timeout(Duration::from_millis(500)).is_err(),
        "gridpnt sent something with only a local database open"
    );
}
