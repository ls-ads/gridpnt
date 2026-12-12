//! DB-021 through the real command framing and guard, against loopback peers.

#[path = "common/dir.rs"]
mod dir;
#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/redis_mock.rs"]
mod redis_mock;
#[path = "common/tls_front.rs"]
mod tls_front;

#[path = "common/isolated.rs"]
mod isolated;

use std::fs;
use std::io::Write;
use std::process::Stdio;
use std::time::{Duration, Instant};

use gridpnt::backend::redis::Redis;
use gridpnt::backend::{Backend, Limits, NodeKind, QueryLanguage, Value};
use gridpnt::config::{self, Kind, RedisFlavor, SslMode};
use gridpnt::{exec, worker};
use redis_mock::{FakeRedis, array, bulk, scan_page};

fn limits(n: usize) -> Limits {
    Limits {
        row_cap: n,
        timeout: Duration::from_secs(5),
    }
}
fn path(db: &str, key: &str) -> Vec<String> {
    vec![db.into(), key.into()]
}

#[test]
fn settings_parse_both_flavors_and_refuse_stored_credentials() {
    let parse = |s: &str| config::connections(&config::parse_ini(&format!("[cache]\n{s}")));
    for (ty, flavor) in [("redis", RedisFlavor::Redis), ("valkey", RedisFlavor::Valkey)] {
        let cfg = parse(&format!("type={ty}\nhost=localhost")).unwrap();
        let Kind::Redis(r) = &cfg[0].kind else {
            panic!("Redis connection expected")
        };
        assert_eq!((r.flavor, r.port, r.database, r.sslmode), (flavor, 6379, 0, None));
        for bad in [
            "password=secret",
            "token=secret",
            "REDISCLI_AUTH=secret",
            "host=rediss://reader:secret@h",
        ] {
            let text = if bad.starts_with("host") {
                bad.to_string()
            } else {
                format!("host=h\n{bad}")
            };
            let err = parse(&format!("type={ty}\n{text}")).unwrap_err();
            assert!(err.contains(flavor.password_var()) && !err.contains("secret"), "{err}");
        }
    }
    let cfg =
        parse("type=valkey\nhost=rediss://[::1]:6380/2\nuser=reader\ntrust_server_certificate=on\npin=user:*,order:*")
            .unwrap();
    let Kind::Redis(r) = &cfg[0].kind else { panic!() };
    assert_eq!(
        (r.host.as_str(), r.port, r.database, r.sslmode),
        ("::1", 6380, 2, Some(SslMode::Require))
    );
    assert_eq!(r.pins, ["user:*", "order:*"]);
    assert!(r.trust_server_certificate);
    assert!(r.nodes.is_empty());
    let cfg = parse("type=redis\nhost=h\nnodes=node-1.example.com:7001, node-2.example.com [::1]:7003\n").unwrap();
    let Kind::Redis(r) = &cfg[0].kind else { panic!() };
    assert_eq!(
        r.nodes,
        [
            ("node-1.example.com".to_string(), Some(7001)),
            ("node-2.example.com".to_string(), None),
            ("::1".to_string(), Some(7003)),
        ]
    );
    for bad in ["nodes=h:0", "nodes=h:x", "nodes=[::1", "nodes=a@b"] {
        assert!(parse(&format!("type=redis\nhost=h\n{bad}")).is_err(), "{bad}");
    }
    for host in [
        "https://cache.example",
        "redis://cache.example",
        "rediss://h:bad",
        "rediss://h/abc",
        "rediss://h/?secret=fixture",
    ] {
        assert!(
            parse(&format!("type=redis\nhost={host}\nport=6379\ndatabase=0")).is_err(),
            "{host}"
        );
    }
    for bad in [
        "write=on",
        "database=-1",
        "database=1;2",
        "port=65536",
        "sslmode=disable",
    ] {
        assert!(parse(&format!("type=redis\nhost=rediss://h\n{bad}")).is_err(), "{bad}");
    }
}

#[test]
fn discovery_key_types_ttls_quoting_and_database_scoped_previews() {
    let server = FakeRedis::start();
    let mut r = server.open();
    let roots = r.children(&[]).unwrap();
    assert_eq!(roots.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["0", "2"]);
    assert!(roots.iter().all(|n| n.kind == NodeKind::Schema && n.has_children));
    let keys = r.children(&["0".into()]).unwrap();
    assert!(keys.iter().all(|k| k.kind == NodeKind::Table && !k.has_children));
    let people: Vec<_> = keys.iter().filter(|k| k.name == "people").collect();
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].detail, "hash, TTL 120s");
    assert!(r.children(&path("0", "people")).unwrap().is_empty());
    for (key, cmd) in [
        ("people", "HGETALL people"),
        ("list", "LRANGE list 0 999"),
        ("members", "SSCAN members 0 COUNT 1000"),
        ("sorted", "ZRANGE sorted 0 999 WITHSCORES"),
        ("stream", "XRANGE stream - + COUNT 1000"),
        ("doc", "JSON.GET doc"),
        ("we\"ird", r#"GET "we\"ird""#),
    ] {
        assert_eq!(r.preview_sql(&path("0", key)).as_deref(), Some(cmd));
        assert_eq!(worker::select_skeleton(&mut r, None, &path("0", key)).unwrap(), cmd);
    }
    for (display, expected) in [
        (r#""hello\xFF\x00""#, &b"hello\xff\0"[..]),
        (r#""\"ambiguous""#, b"\"ambiguous"),
        (r#""""#, b""),
    ] {
        assert!(keys.iter().any(|k| k.name == display), "{display}: {keys:?}");
        exec::preview(&mut r, &path("0", display)).unwrap();
        assert_eq!(server.commands().last().unwrap()[1], expected);
    }
    // Same key in two databases, including a cold path whose type is unknown.
    assert_eq!(
        exec::preview(&mut r, &path("2", "people")).unwrap().rows[0],
        [Value::Text("database two".into())]
    );
    assert!(
        exec::run(&mut r, "GET people")
            .unwrap_err()
            .starts_with("[Redis WRONGTYPE]")
    );
    assert_eq!(
        worker::select_skeleton(&mut r, None, &path("0", "people")).unwrap(),
        "HGETALL people"
    );
    assert!(server.commands().iter().any(|a| a[0] == b"SCAN" && a[1] == b"74"));
}

#[test]
fn denied_info_empty_scan_pages_and_overlapping_pins() {
    let server = FakeRedis::with(|_, a| match a[0].as_slice() {
        b"INFO" => Some(b"-NOPERM missing INFO\r\n".to_vec()),
        b"SCAN" if a[1] == b"0" => Some(scan_page("9", &[])),
        b"SCAN" => Some(scan_page("0", &[b"user:1", b"user:1"])),
        _ => None,
    });
    let mut cfg = server.settings();
    cfg.database = 3;
    cfg.pins = vec!["user:*".into(), "user:1".into()];
    let mut r = Redis::from_config("cache".into(), &cfg);
    assert_eq!(r.children(&[]).unwrap()[0].name, "3");
    let keys = r.children(&["3".into()]).unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].name, "user:1");
    let scans: Vec<_> = server.commands().into_iter().filter(|a| a[0] == b"SCAN").collect();
    assert_eq!(scans.len(), 4);
    assert!(
        scans
            .iter()
            .all(|a| a[2] == b"MATCH" && a[4] == b"COUNT" && a[5] == b"1000")
    );
    assert_eq!((&scans[0][3], &scans[2][3]), (&b"user:*".to_vec(), &b"user:1".to_vec()));
}

#[test]
fn catalog_stops_after_ten_thousand_distinct_keys_and_marks_the_list() {
    let server = FakeRedis::with(|_, args| {
        (args[0] == b"SCAN").then(|| {
            let keys: Vec<_> = (0..10_005).map(|i| bulk(format!("k{i}").as_bytes())).collect();
            array(&[bulk(b"123"), array(&keys)])
        })
    });
    let mut redis = server.open();
    let keys = redis.children(&["0".into()]).unwrap();
    assert_eq!(keys.iter().filter(|k| k.kind == NodeKind::Table).count(), 10_000);
    let notice = keys.last().unwrap();
    assert!(notice.name.contains("incomplete") && !notice.has_children);
    assert!(redis.preview_sql(&path("0", &notice.name)).is_none());
    assert_eq!(server.commands().iter().filter(|a| a[0] == b"SCAN").count(), 1);
}

/// A pin pattern that matches little in a large keyspace makes SCAN walk
/// the whole of it, page after empty page. On a service that bills each
/// command that is an unbounded sweep, so a listing sends a fixed number
/// of SCAN calls at most and then says the list is incomplete (SAFE-008).
#[test]
fn catalog_sends_a_fixed_number_of_scans_however_sparse_the_keyspace() {
    let server = FakeRedis::with(|_, args| (args[0] == b"SCAN").then(|| scan_page("7", &[])));
    let mut redis = server.open();
    let keys = redis.children(&["0".into()]).unwrap();
    let notice = keys.last().unwrap();
    assert!(notice.name.contains("incomplete") && !notice.has_children);
    let scans = server.commands().iter().filter(|a| a[0] == b"SCAN").count();
    assert_eq!(scans, 100);
}

#[test]
fn direct_queries_check_the_guard_and_frame_exact_argument_bytes() {
    let server = FakeRedis::start();
    let mut r = server.open();
    assert_eq!(r.query_language(), QueryLanguage::Redis);
    assert!(!r.supports_sql_lsp() && !r.supports_sql_profiling());
    for s in ["SET a b", "GET a\nFLUSHDB", "CONFIG GET *", "INFO", "EVAL_RO x 0"] {
        assert!(r.query(s, &limits(5)).unwrap_err().starts_with("refused (read-only)"));
    }
    assert!(server.commands().is_empty());
    for (s, bytes) in [
        (r#"eChO "\n\r\t\b\a\\\"\x00\xFF""#, &b"\n\r\t\x08\x07\\\"\0\xff"[..]),
        (r#"ECHO 'it\'s\n'"#, b"it's\\n"),
        (r#"ECHO "a; SET a b""#, b"a; SET a b"),
    ] {
        exec::run(&mut r, s).unwrap();
        assert_eq!(server.commands().last().unwrap(), &[b"ECHO".to_vec(), bytes.to_vec()]);
    }
}

#[test]
fn maps_aggregates_cursor_and_scalar_types_keep_their_shapes() {
    let server = FakeRedis::with(|_, args| {
        let raw: &[u8] = match (args[0].as_slice(), args.get(1)?.as_slice()) {
            (b"GET", b"verbatim") => b"=9\r\ntxt:hello\r\n",
            (b"GET", b"nested") => b"~2\r\n%1\r\n+k\r\n*3\r\n#t\r\n_\r\n,2.5\r\n$2\r\n\xfe\xff\r\n",
            (b"GET", b"mixed_map") => b"*1\r\n%2\r\n+k\r\n:1\r\n:12\r\n(+999999999999999999999999\r\n",
            (b"GET", b"boolean") => b"#f\r\n",
            (b"GET", b"double") => b",9.5\r\n",
            (b"GET", b"int") => b":35\r\n",
            (b"GET", b"big") => b"(999999999999999999999999\r\n",
            (b"GET", b"nil") => b"$-1\r\n",
            (b"GET", b"attrs") => b">2\r\n+notice\r\n+hi\r\n|1\r\n+x\r\n:1\r\n+answer\r\n",
            (b"HGETALL", b"old") => b"*4\r\n+f\r\n+v\r\n+g\r\n+x\r\n",
            (b"HSCAN", _) => b"*2\r\n$1\r\n4\r\n*2\r\n+a\r\n+b\r\n",
            (b"SSCAN", _) => b"*2\r\n$2\r\n11\r\n*0\r\n",
            _ => return None,
        };
        Some(raw.to_vec())
    });
    let mut r = server.open();
    for (name, value) in [
        ("verbatim", Value::Text("hello".into())),
        ("boolean", Value::Text("false".into())),
        ("double", Value::Real(9.5)),
        ("int", Value::Integer(35)),
        ("big", Value::Decimal("999999999999999999999999".into())),
        ("nil", Value::Null),
        ("attrs", Value::Text("answer".into())),
    ] {
        let result = exec::run(&mut r, &format!("GET {name}")).unwrap();
        assert_eq!(result.columns, ["value"]);
        assert_eq!(result.rows, [vec![value]]);
    }
    let nested = exec::run(&mut r, "GET nested").unwrap();
    assert_eq!(nested.columns, ["index", "value"]);
    assert_eq!(
        nested.rows,
        [
            vec![Value::Integer(0), Value::Text(r#"{"k":[true,null,2.5]}"#.into())],
            vec![Value::Integer(1), Value::Blob(2)]
        ]
    );
    let mixed_map = exec::run(&mut r, "GET mixed_map").unwrap();
    assert_eq!(
        mixed_map.rows[0][1],
        Value::Text(r#"[["k",1],[12,999999999999999999999999]]"#.into())
    );
    let old = exec::run(&mut r, "HGETALL old").unwrap();
    assert_eq!(old.columns, ["field", "value"]);
    assert_eq!(old.rows.len(), 2);
    let scan = exec::run(&mut r, "HSCAN h 0").unwrap();
    assert_eq!(scan.columns, ["field", "value", "next_cursor"]);
    assert_eq!(
        scan.rows[0],
        [
            Value::Text("a".into()),
            Value::Text("b".into()),
            Value::Text("4".into())
        ]
    );
    let empty = exec::run(&mut r, "SSCAN s 0").unwrap();
    assert_eq!(empty.rows[0], [Value::Null, Value::Text("11".into())]);
}

#[test]
fn row_and_byte_caps_do_not_drain_an_unbounded_response() {
    const MIB: usize = 1024 * 1024;
    let server = FakeRedis::with(|_, a| match a.get(1)?.as_slice() {
        b"oversize" => Some(format!("${}\r\n", 16 * MIB + 1).into_bytes()), // body never follows
        b"exactbytes" => Some(bulk(&vec![b'a'; 16 * MIB])),
        b"exactnested" => Some(array(&[bulk(&vec![b'x'; 16 * MIB - 19]), b"*1\r\n:1\r\n".to_vec()])),
        b"bigrows" => Some(array(&[bulk(&vec![b'x'; 9 * MIB]), bulk(&vec![b'y'; 8 * MIB])])),
        b"partial" => Some(b"*300000\r\n:1\r\n:2\r\n:3\r\n".to_vec()),
        _ => None,
    });
    let mut r = server.open();
    for (cmd, cap, wanted, truncated) in [
        ("GET oversize", 5, 0, true),
        ("GET exactbytes", 1, 1, false),
        ("GET exactnested", 2, 2, false),
        ("GET bigrows", 5, 1, true),
        ("GET partial", 2, 2, true),
        ("PING", 0, 0, true),
        ("LRANGE five 0 -1", 5, 5, false),
    ] {
        let reply = exec::run_within(&mut r, cmd, &limits(cap)).unwrap();
        assert_eq!((reply.rows.len(), reply.truncated), (wanted, truncated), "{cmd}");
        assert_eq!(exec::run(&mut r, "PING").unwrap().rows[0], [Value::Text("PONG".into())]);
    }
}

#[test]
fn malformed_replies_and_nested_errors_never_desynchronise_the_next_query() {
    let server = FakeRedis::with(|_, a| {
        let raw = match a.get(1)?.as_slice() {
            b"deep" => [b"*1\r\n".repeat(100), b":0\r\n".to_vec()].concat(),
            b"negative" => b"*\x2d2\r\n".to_vec(),
            b"huge" => b"$18446744073709551615\r\n".to_vec(),
            b"badend" => b"$2\r\nxyZZ".to_vec(),
            b"badbool" => b"#yes\r\n".to_vec(),
            b"nestederror" => b"*2\r\n-WRONGTYPE bad\r\n+unread\r\n".to_vec(),
            b"bloberr" => b"!16\r\nWRONGTYPE secret\r\n".to_vec(),
            _ => return None,
        };
        Some(raw)
    });
    let mut r = server.open();
    for k in [
        "deep",
        "negative",
        "huge",
        "badend",
        "badbool",
        "nestederror",
        "bloberr",
    ] {
        let err = exec::run(&mut r, &format!("GET {k}")).unwrap_err();
        if matches!(k, "nestederror" | "bloberr") {
            assert!(err.starts_with("[Redis WRONGTYPE]"), "{err}");
        }
        assert_eq!(
            exec::run(&mut r, "PING").unwrap().rows[0],
            [Value::Text("PONG".into())],
            "{k}"
        );
    }
}

fn mcp_query(server: &FakeRedis, label: &str, settings: &str, vars: &[(&str, &str)]) -> String {
    mcp_query_at(server.port, label, settings, vars)
}

/// `mcp_query` against whatever listens on `port`, such as a TLS front.
fn mcp_query_at(port: u16, label: &str, settings: &str, vars: &[(&str, &str)]) -> String {
    mcp_query_on("127.0.0.1", port, label, settings, vars, false)
}

/// `mcp_query_at` with the connection's `host` named, and with `content`
/// the agent is shown error details. The child's home, config folders and
/// PATH are the test's own empty folder, so no real credential or program
/// on this machine can be reached.
fn mcp_query_on(host: &str, port: u16, label: &str, settings: &str, vars: &[(&str, &str)], content: bool) -> String {
    let dir = dir::Dir::new(label);
    let cfg_dir = dir.0.join("gridpnt");
    let bin = dir.0.join("bin");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&bin).unwrap();
    fs::write(
        cfg_dir.join("connections.ini"),
        format!(
            "[cache]\nhost={host}\nport={port}\nallow={}\n{settings}\n",
            if content { "queries,content" } else { "queries" }
        ),
    )
    .unwrap();
    let isolated = isolated::Isolated::new("redis");
    let mut cmd = isolated.gridpnt();
    for var in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
    ] {
        cmd.env(var, &dir.0);
    }
    for var in [
        "REDIS_PASSWORD",
        "VALKEY_PASSWORD",
        "REDISCLI_AUTH",
        "GOOGLE_OAUTH_ACCESS_TOKEN",
        "GOOGLE_APPLICATION_CREDENTIALS",
    ] {
        cmd.env_remove(var);
    }
    for (k, v) in vars {
        cmd.env(k, v);
    }
    // The test folder stands in for the person's own, which only a test
    // build lets a test choose, so the agent may be granted queries.
    let mut child = cmd
        .env("GRIDPNT_TEST_OWN_FOLDER", &cfg_dir)
        .args(["mcp", "cache", "--allow-queries"])
        .args(content.then_some("--allow-content"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{}", serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"PING"}}})).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn hello_auth_fallback_select_and_optional_client_commands() {
    for (label, ty, user, pwvar, legacy) in [
        ("modern", "redis", "reader", "REDIS_PASSWORD", false),
        ("modern-default", "valkey", "", "VALKEY_PASSWORD", false),
        ("old-with-user", "redis", "reader", "REDISCLI_AUTH", true),
        ("old-password-only", "valkey", "", "REDISCLI_AUTH", true),
    ] {
        let server = FakeRedis::with(move |_, args| match args[0].as_slice() {
            b"HELLO" if legacy => Some(b"-ERR unknown command 'HELLO', with args beginning with: '3'\r\n".to_vec()),
            b"CLIENT" => Some(b"-ERR unsupported subcommand\r\n".to_vec()),
            _ => None,
        });
        let cfg = format!("type={ty}\ndatabase=2\nuser={user}");
        let out = mcp_query(
            &server,
            label,
            &cfg,
            &[("REDISCLI_AUTH", "fallback"), (pwvar, "fixture")],
        );
        assert!(out.contains("row_count"), "{out}");
        let trace: Vec<_> = server
            .commands()
            .iter()
            .map(|a| {
                a.iter()
                    .map(|b| std::str::from_utf8(b).unwrap())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        let mut wanted = vec![format!(
            "HELLO 3 AUTH {} fixture",
            if user.is_empty() { "default" } else { user }
        )];
        if legacy {
            wanted.push(
                if user.is_empty() {
                    "AUTH fixture"
                } else {
                    "AUTH reader fixture"
                }
                .into(),
            );
        }
        wanted.extend(["SELECT 2", "CLIENT SETNAME gridpnt", "CLIENT NO-TOUCH ON", "PING"].map(String::from));
        assert_eq!(trace, wanted);
    }
    let server = FakeRedis::start();
    let out = mcp_query(&server, "named-nopass", "type=redis\nuser=reader", &[]);
    assert!(out.contains("row_count"), "{out}");
    assert_eq!(
        server.commands()[0],
        [
            b"HELLO".to_vec(),
            b"3".to_vec(),
            b"AUTH".to_vec(),
            b"reader".to_vec(),
            Vec::new()
        ]
    );
    let server = FakeRedis::with(|_, args| (args[0] == b"HELLO").then(|| b"-WRONGPASS bad credentials\r\n".to_vec()));
    assert!(
        mcp_query(&server, "no-downgrade", "type=redis", &[("REDIS_PASSWORD", "demo")])
            .contains("authentication failed")
    );
    assert_eq!(server.commands().len(), 1);
}

#[test]
fn tls_finishes_before_auth_and_trust_is_explicit() {
    let server = FakeRedis::tls();
    let vars = [("REDIS_PASSWORD", "only-over-tls")];
    let out = mcp_query(&server, "tls-untrusted", "type=redis\nsslmode=require", &vars);
    assert!(!out.contains("row_count") && server.commands().is_empty(), "{out}");
    let out = mcp_query(
        &server,
        "tls-trusted",
        "type=redis\nsslmode=require\ntrust_server_certificate=on",
        &vars,
    );
    assert!(out.contains("row_count"), "{out}");
    assert_eq!(server.commands()[0].last().unwrap(), b"only-over-tls");
}

#[test]
fn cancel_interrupts_login_and_the_next_query_reconnects() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let first = AtomicBool::new(true);
    let server = FakeRedis::with(move |_, a| (a[0] == b"HELLO" && first.swap(false, Ordering::SeqCst)).then(Vec::new));
    let mut r = server.open();
    let cancel = r.canceller();
    std::thread::scope(|scope| {
        let slow = scope.spawn(|| exec::run_within(&mut r, "PING", &limits(1)).unwrap_err());
        let start = Instant::now();
        while server.commands().is_empty() {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(2));
        }
        cancel();
        assert_eq!(slow.join().unwrap(), "cancelled");
    });
    exec::run(&mut r, "PING").unwrap();
    assert_eq!(server.connections(), 2);
}

#[test]
fn trickled_bytes_cannot_extend_the_query_deadline() {
    let server = FakeRedis::start();
    let mut r = server.open();
    exec::run(&mut r, "PING").unwrap();
    let short = Limits {
        row_cap: 1,
        timeout: Duration::from_millis(160),
    };
    let err = exec::run_within(&mut r, "GET drip", &short).unwrap_err();
    assert!(err.starts_with("timed out"), "{err}");
    exec::run(&mut r, "PING").unwrap();
    assert_eq!(server.connections(), 2);
}

/// The commands a catalog listing sends to browse keys.
fn listing_commands(server: &FakeRedis) -> usize {
    server
        .commands()
        .iter()
        .filter(|a| matches!(a[0].as_slice(), b"SCAN" | b"TYPE" | b"TTL"))
        .count()
}

/// One listing sends a fixed number of commands in all, SCAN, TYPE and TTL
/// together, however many keys there are and however many primaries a
/// cluster has: on a service that bills each command nobody confirmed
/// them. Keys past the ones typed are listed without a type, and the list
/// says it is incomplete. A refresh soon after reuses the listing rather
/// than sending them all again. (SAFE-008)
#[test]
fn a_listing_sends_a_fixed_number_of_commands_across_a_cluster() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
    let port = Arc::new(AtomicU16::new(0));
    let next_key = Arc::new(AtomicUsize::new(0));
    let (p, n) = (Arc::clone(&port), Arc::clone(&next_key));
    let server = FakeRedis::with(move |_, args| match args[0].as_slice() {
        b"CLUSTER" => {
            let port = p.load(Ordering::SeqCst);
            Some(bulk(
                format!(
                    "a 127.0.0.1:{port}@1 myself,master - 0 0 1 connected 0-5460\n\
                     b 127.0.0.1:{port}@1 master - 0 0 2 connected 5461-10922\n\
                     c 127.0.0.1:{port}@1 master - 0 0 3 connected 10923-16383\n"
                )
                .as_bytes(),
            ))
        }
        b"SCAN" => {
            let keys: Vec<_> = (0..1000)
                .map(|_| bulk(format!("k{}", n.fetch_add(1, Ordering::SeqCst)).as_bytes()))
                .collect();
            Some(array(&[bulk(b"7"), array(&keys)]))
        }
        _ => None,
    });
    port.store(server.port, Ordering::SeqCst);
    let mut redis = server.open();
    let keys = redis.children(&["0".into()]).unwrap();
    let sent = listing_commands(&server);
    assert!(sent <= 1_100, "{sent} commands for one listing");
    let notice = keys.last().unwrap();
    assert!(notice.name.contains("incomplete") && !notice.has_children);
    let listed: Vec<_> = keys.iter().filter(|k| k.kind == NodeKind::Table).collect();
    assert!(listed.len() > 1_000, "keys past the typed ones are listed too");
    assert!(listed.iter().any(|k| k.detail.contains("type not asked")));
    assert!(listed.iter().any(|k| k.detail == "string"));

    // A refresh straight after reuses it.
    redis.children(&["0".into()]).unwrap();
    assert_eq!(listing_commands(&server), sent);
}

/// The commands a server saw, as text.
fn trace(server: &FakeRedis) -> Vec<String> {
    server
        .commands()
        .iter()
        .map(|a| {
            a.iter()
                .map(|b| String::from_utf8_lossy(b))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

// DB-042: a key read that a cluster node answers with MOVED is re-sent to
// the named node, and one answered with ASK is re-sent there after ASKING.
#[test]
fn moved_and_ask_redirects_are_followed_to_the_owning_node() {
    for ask in [false, true] {
        let owner = FakeRedis::with(|_, a| (a[0] == b"GET").then(|| bulk(b"from-the-owner")));
        let owner_port = owner.port;
        let word = if ask { "ASK" } else { "MOVED" };
        let first = FakeRedis::with(move |_, a| {
            (a[0] == b"GET").then(|| format!("-{word} 3999 127.0.0.1:{owner_port}\r\n").into_bytes())
        });
        let mut r = first.open();
        let rs = exec::run(&mut r, "GET user:1").unwrap();
        assert_eq!(rs.rows, [[Value::Text("from-the-owner".into())]], "{word}");
        assert!(trace(&first).contains(&"GET user:1".to_string()), "{word}");
        let seen = trace(&owner);
        let get = seen
            .iter()
            .position(|c| c == "GET user:1")
            .expect("the owner got the read");
        let asking = seen.iter().position(|c| c == "ASKING");
        if ask {
            assert!(asking.is_some_and(|i| i < get), "ASK must send ASKING first: {seen:?}");
        } else {
            assert_eq!(asking, None, "MOVED needs no ASKING: {seen:?}");
        }
    }
}

/// A server that answers `PING` with a `MOVED` to `target`.
fn redirecting_to(target: String) -> FakeRedis {
    FakeRedis::with(move |_, a| (a[0] == b"PING").then(|| format!("-MOVED 0 {target}\r\n").into_bytes()))
}

// DB-042: a redirect to the configured host on another port is followed,
// password and all.
#[test]
fn a_redirect_to_the_configured_host_on_another_port_is_followed_with_the_password() {
    let owner = FakeRedis::start();
    let first = redirecting_to(format!("127.0.0.1:{}", owner.port));
    let out = mcp_query(
        &first,
        "redirect-same-host",
        "type=redis",
        &[("REDIS_PASSWORD", "pw-fixture")],
    );
    assert!(out.contains("row_count"), "{out}");
    assert_eq!(trace(&owner)[0], "HELLO 3 AUTH default pw-fixture");
}

// DB-042: a redirect to a host that is neither the configured one nor
// listed in `nodes` is refused in one sentence, and the named host is never
// connected to, so the password cannot reach it.
#[test]
fn a_redirect_to_an_unlisted_host_is_refused_and_nothing_reaches_it() {
    let stranger = FakeRedis::start();
    let first = redirecting_to(format!("localhost:{}", stranger.port));
    let vars = [("REDIS_PASSWORD", "pw-fixture")];
    let out = mcp_query_on("127.0.0.1", first.port, "redirect-unlisted", "type=redis", &vars, true);
    assert!(!out.contains("row_count"), "{out}");
    assert!(
        out.contains("refusing to follow the Redis redirect to ") && out.contains("`nodes`"),
        "{out}"
    );
    // The agent's copy of the message has the address scrubbed; the unit
    // tests in src/backend/redis/redirect.rs assert the host it names.
    assert_eq!(stranger.connections(), 0, "the unlisted host was contacted");
    assert!(!out.contains("pw-fixture"), "{out}");
}

// DB-042: a host listed in the connection's own `nodes` is followed.
#[test]
fn a_redirect_to_a_host_listed_in_nodes_is_followed() {
    let owner = FakeRedis::start();
    let first = redirecting_to(format!("localhost:{}", owner.port));
    let settings = format!(
        "type=redis\nnodes=cache-a.internal, localhost:{} [::1]:7000",
        owner.port
    );
    let out = mcp_query(
        &first,
        "redirect-listed",
        &settings,
        &[("REDIS_PASSWORD", "pw-fixture")],
    );
    assert!(out.contains("row_count"), "{out}");
    assert_eq!(trace(&owner)[0], "HELLO 3 AUTH default pw-fixture");
}

// DB-042: under TLS, a host the configuration does not name is followed
// only when its certificate verifies for the configured server name; one
// that does not is refused after the handshake, before any command.
#[test]
fn under_tls_a_redirect_is_followed_only_to_a_certificate_for_the_server_name() {
    let settings = format!(
        "type=redis\nsslmode=require\nssl_ca={}\ntls_server_name={}",
        tls_front::ca_file().display(),
        tls_front::SERVER_NAME
    );
    let vars = [("REDIS_PASSWORD", "pw-fixture")];
    // The connection names `localhost`; the redirect names 127.0.0.1, which
    // is neither the configured host nor listed.
    let owner = FakeRedis::start();
    let owner_front = tls_front::TlsFront::start(owner.port, tls_front::Preamble::None);
    let first = redirecting_to(format!("127.0.0.1:{}", owner_front.port));
    let front = tls_front::TlsFront::start(first.port, tls_front::Preamble::None);
    let out = mcp_query_on("localhost", front.port, "redirect-tls-ok", &settings, &vars, true);
    assert!(out.contains("row_count"), "{out}");
    assert_eq!(trace(&owner)[0], "HELLO 3 AUTH default pw-fixture");

    // A self-signed certificate proves nothing.
    let stranger = FakeRedis::tls();
    let first = redirecting_to(format!("127.0.0.1:{}", stranger.port));
    let front = tls_front::TlsFront::start(first.port, tls_front::Preamble::None);
    let out = mcp_query_on("localhost", front.port, "redirect-tls-bad", &settings, &vars, true);
    assert!(!out.contains("row_count"), "{out}");
    assert!(
        out.contains("refusing to follow the Redis redirect to ") && out.contains("`nodes`"),
        "{out}"
    );
    assert!(stranger.commands().is_empty(), "a command reached the stranger");
}

// DB-042: a chain of redirects stops after five hops with a clear error; the
// sixth node named is never contacted.
#[test]
fn redirects_stop_after_five_hops() {
    let last = FakeRedis::start();
    let mut chain = vec![redirecting_to(format!("127.0.0.1:{}", last.port))];
    for _ in 0..5 {
        let next = chain.last().unwrap().port;
        chain.push(redirecting_to(format!("127.0.0.1:{next}")));
    }
    // chain[5] is asked first, then five hops reach chain[0], whose redirect
    // to `last` is not followed.
    let first = chain.last().unwrap().port;
    let out = mcp_query_on("127.0.0.1", first, "redirect-bound", "type=redis", &[], true);
    assert!(out.contains("after five redirects"), "{out}");
    assert!(chain.iter().all(|s| s.connections() == 1));
    assert_eq!(last.connections(), 0);
}

// DB-042: Memorystore's IAM login. The Google token is minted (a refresh
// token exchanged at the credentials' token_uri) and sent as the AUTH
// password, over TLS proved by the connection's own CA file.
#[test]
fn memorystore_mints_a_google_token_and_logs_in_with_it_over_tls() {
    let tokens = http_mock::Server::start(|req| {
        if req.method == "POST" && req.path == "/token" {
            http_mock::Response::json(
                200,
                &serde_json::json!({"access_token": "ya29.minted-for-memorystore", "expires_in": 3600, "token_type": "Bearer"}),
            )
        } else {
            http_mock::Response::json(404, &serde_json::json!({}))
        }
    });
    let dir = dir::Dir::new("memorystore-creds");
    fs::create_dir_all(&dir.0).unwrap();
    let creds = dir.0.join("adc.json");
    fs::write(
        &creds,
        serde_json::json!({
            "type": "authorized_user",
            "client_id": "client-id",
            "client_secret": "client-secret",
            "refresh_token": "refresh-me",
            "token_uri": format!("{}/token", tokens.url),
        })
        .to_string(),
    )
    .unwrap();
    let server = FakeRedis::start();
    let front = tls_front::TlsFront::start(server.port, tls_front::Preamble::None);
    let settings = format!(
        "type=redis\nauth=memorystore\nsslmode=require\nssl_ca={}\ntls_server_name={}",
        tls_front::ca_file().display(),
        tls_front::SERVER_NAME
    );
    let out = mcp_query_at(
        front.port,
        "memorystore",
        &settings,
        &[("GOOGLE_APPLICATION_CREDENTIALS", creds.to_str().unwrap())],
    );
    assert!(out.contains("row_count"), "{out}");
    let minted = tokens.requests();
    assert_eq!(minted.len(), 1, "one token minted");
    let form = String::from_utf8_lossy(&minted[0].body).into_owned();
    assert!(
        form.contains("grant_type=refresh_token") && form.contains("refresh-me"),
        "{form}"
    );
    assert_eq!(
        trace(&server)[0],
        "HELLO 3 AUTH default ya29.minted-for-memorystore",
        "the minted token is the login password"
    );
}

/// A RESP3 `HELLO` reply naming `version`, as Redis-compatible servers send.
fn hello(version: &str) -> Vec<u8> {
    format!("%3\r\n+server\r\n+redis\r\n+version\r\n+{version}\r\n+proto\r\n:3\r\n").into_bytes()
}

// DB-040: Dragonfly, Garnet and Kvrocks through the Redis backend, against
// replies shaped like each: their HELLO versions, Garnet's and Dragonfly's
// refusal of CLIENT NO-TOUCH, Kvrocks's legacy-free HELLO and the extra
// scan lines it puts in INFO's keyspace section. Each browses and reads.
#[test]
fn dragonfly_garnet_and_kvrocks_browse_and_read_over_resp() {
    type Handler = fn(u32, &[Vec<u8>]) -> Option<Vec<u8>>;
    let engines: [(&str, Handler); 3] = [
        ("dragonfly", |_, a| match a[0].as_slice() {
            b"HELLO" => Some(hello("7.4.0")),
            b"CLIENT" if a[1] == b"NO-TOUCH" => {
                Some(b"-ERR Unknown subcommand or wrong number of arguments for 'NO-TOUCH'\r\n".to_vec())
            }
            b"INFO" => Some(bulk(b"# Keyspace\r\ndb0:keys=5,expires=0,avg_ttl=0\r\n")),
            _ => None,
        }),
        ("garnet", |_, a| match a[0].as_slice() {
            b"HELLO" => Some(hello("7.2.5")),
            b"CLIENT" if a[1] == b"NO-TOUCH" => Some(b"-ERR unknown subcommand 'NO-TOUCH'.\r\n".to_vec()),
            b"INFO" => Some(bulk(b"# Keyspace\r\ndb0:keys=5,expires=0,avg_ttl=0\r\n")),
            _ => None,
        }),
        ("kvrocks", |_, a| {
            match a[0].as_slice() {
            b"HELLO" => Some(hello("6.2.0")),
            b"INFO" => Some(bulk(
                b"# Keyspace\r\n# Last scan db time: Thu Jan  1 00:00:00 1970\r\ndb0:keys=5,expires=0,avg_ttl=0,expired=0\r\nsequence:42\r\nused_db_size:1024\r\n",
            )),
            _ => None,
        }
        }),
    ];
    for (ty, handler) in engines {
        let server = FakeRedis::with(handler);
        let parsed = config::connections(&config::parse_ini(&format!(
            "[r]\ntype = {ty}\nhost = 127.0.0.1\nport = {}\n",
            server.port
        )))
        .unwrap();
        let Kind::Redis(cfg) = &parsed[0].kind else {
            panic!("{ty} is not a RESP connection")
        };
        let mut r = Redis::from_config(ty.into(), cfg);
        let databases: Vec<String> = r.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
        assert_eq!(databases, ["0"], "{ty}");
        let keys = r.children(&["0".into()]).unwrap();
        assert!(keys.iter().any(|k| k.name == "people"), "{ty}: {keys:?}");
        let rs = exec::run(&mut r, "GET greeting").unwrap();
        assert_eq!(rs.rows, [[Value::Text("greeting".into())]], "{ty}");
        assert!(
            exec::run(&mut r, "SET greeting hi").unwrap_err().starts_with("refused"),
            "{ty}"
        );
    }
}
