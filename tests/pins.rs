//! A connection's pins name the parts of its catalog the person cares
//! about; only those are cached and searched, whatever else the server or
//! an older cache holds (CAT-002). Shown on PostgreSQL's loopback mock,
//! whose `public` schema holds `people`, `numbers`, `adults` and `orders`,
//! with the pin `public.people`.
//!
//! The grid's own `/` search looks only through the tree it has loaded,
//! which `worker::children` fills; that function is tested here, the
//! search key itself in `tests/app.rs`.

#[path = "common/dir.rs"]
mod dir;
#[path = "common/pg_mock.rs"]
mod pg_mock;

#[path = "common/isolated.rs"]
mod isolated;

use std::io::{Cursor, Write};
use std::process::Stdio;

use dir::Dir;
use gridpnt::audit::AuditLog;
use gridpnt::backend::postgres::Postgres;
use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::config::{AgentPolicy, Postgres as PgConfig, PostgresAuth, SslMode};
use gridpnt::privacy::AgentSession;
use gridpnt::{mcp, worker};
use pg_mock::{AuthMode, FakePg};
use serde_json::{Value as Json, json};

const PIN: &str = "public.people";

fn pinned(port: u16) -> Postgres {
    let cfg = PgConfig {
        host: "127.0.0.1".into(),
        port,
        database: "app".into(),
        user: Some("alice".into()),
        sslmode: Some(SslMode::Disable),
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls: Default::default(),
        auth: PostgresAuth::Standard,
        spn: None,
        pins: vec![PIN.into()],
    };
    Postgres::connect("shop".into(), &cfg).unwrap()
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

/// Whether `hit` lies within the pin `public.people`: the schema, the
/// table, or one of its columns.
fn within_pin(hit: &[String]) -> bool {
    hit.first().is_some_and(|s| s == "public") && hit.get(1).is_none_or(|t| t == "people")
}

/// Each search hit's path in the MCP replies, and the text of each error.
fn hits_and_errors(replies: &[Json]) -> (Vec<Vec<String>>, Vec<String>) {
    let mut hits = Vec::new();
    let mut errors = Vec::new();
    for reply in replies {
        let result = &reply["result"];
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        if result["isError"] == true {
            errors.push(text.to_string());
            continue;
        }
        let Ok(body) = serde_json::from_str::<Json>(text) else {
            continue;
        };
        if body.get("pattern").is_none() {
            continue;
        }
        for item in body["items"].as_array().unwrap() {
            hits.push(serde_json::from_value(item["path"].clone()).unwrap());
        }
    }
    (hits, errors)
}

fn search(id: usize, pattern: &str, scope: Option<&[&str]>) -> Json {
    let mut arguments = json!({"pattern": pattern, "limit": 200});
    if let Some(scope) = scope {
        arguments["path"] = json!(scope);
    }
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"search_catalog","arguments":arguments}})
}

fn tool(id: usize, name: &str, arguments: Json) -> Json {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
}

/// Searching, browsing first or not, and naming a scope the pins leave out,
/// never finds a name outside the pin, though the server holds others.
#[test]
fn an_agents_search_never_reaches_past_the_pins() {
    let server = FakePg::start(AuthMode::Trust, "");
    let mut session = AgentSession::with_cache(
        Box::new(pinned(server.port)),
        "shop".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );
    let mut requests = vec![
        search(1, "e", None),
        tool(2, "list_catalog", json!({})),
        tool(3, "list_catalog", json!({"path": ["public"]})),
        tool(4, "show_table", json!({"path": ["public", "people"]})),
    ];
    // Scopes the pin leaves out, though the server would list them.
    for (n, scope) in [["public", "orders"], ["public", "numbers"], ["public", "adults"]]
        .iter()
        .enumerate()
    {
        requests.push(search(10 + n, "i", Some(scope)));
    }
    // A table outside the pin asked for by its path, then searched for.
    requests.push(tool(20, "list_catalog", json!({"path": ["public", "orders"]})));
    for (n, pattern) in ["e", "i", "a", "o", "n", "s", "person_id", "orders", "numbers"]
        .iter()
        .enumerate()
    {
        requests.push(search(30 + n, pattern, None));
    }
    let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
    let mut out = Vec::new();
    mcp::serve(&mut session, Cursor::new(input), &mut out).unwrap();
    let replies: Vec<Json> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();

    let (hits, errors) = hits_and_errors(&replies);
    let outside: Vec<_> = hits.iter().filter(|hit| !within_pin(hit)).collect();
    assert!(outside.is_empty(), "search found {outside:?} outside {PIN}");
    assert!(hits.iter().any(|hit| hit == &path(&["public", "people"])), "{hits:?}");
    let refused = errors.iter().filter(|e| e.contains("only what they name")).count();
    assert_eq!(refused, 3, "each scope outside the pin is refused: {errors:?}");
}

/// The grid lists through `worker::children`: under the pin it lists and
/// remembers only what the pin names, and a listing asked for outside it
/// is not remembered.
#[test]
fn the_grids_listings_remember_only_what_the_pins_name() {
    let server = FakePg::start(AuthMode::Trust, "");
    let dir = Dir::new("pins-grid");
    let file = dir.0.join("catalog-shop.json");
    let mut backend = pinned(server.port);
    let mut cache = CatalogCache::at(file.clone());
    let mut list = |parts: &[&str]| worker::children(&mut backend, Some(&mut cache), &path(parts), false).unwrap();
    let names = |nodes: Vec<CatalogNode>| nodes.into_iter().map(|n| n.name).collect::<Vec<_>>();
    assert_eq!(names(list(&[])), ["public"]);
    assert_eq!(names(list(&["public"])), ["people"]);
    list(&["public", "people"]);
    list(&["public", "orders"]);

    let cache = CatalogCache::at(file);
    let remembered: Vec<Vec<String>> = cache.entries().map(|(parent, _)| parent).collect();
    assert_eq!(
        remembered,
        [path(&[]), path(&["public"]), path(&["public", "people"])],
        "only the pinned scopes are remembered"
    );
}

/// A cache made before the pins were narrowed, holding a schema and a
/// table they leave out, is forgotten when `gridpnt mcp` opens the
/// connection: the agent's search never finds what it held, and it is not
/// kept.
#[test]
fn a_cache_from_wider_pins_is_neither_searched_nor_kept() {
    let server = FakePg::start(AuthMode::Trust, "");
    let home = Dir::new("pins-stale-cache");
    let folder = home.0.join("gridpnt");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("connections.ini"),
        format!(
            "[shop]\ntype = postgres\nhost = 127.0.0.1\nport = {}\ndatabase = app\nuser = alice\nsslmode = disable\npin = {PIN}\n",
            server.port
        ),
    )
    .unwrap();

    // What an earlier run with no pin remembered.
    let file = folder.join("cache").join("catalog-shop.json");
    let node = |name: &str, kind: NodeKind| CatalogNode {
        name: name.into(),
        kind,
        detail: String::new(),
        has_children: kind != NodeKind::Column,
    };
    let mut stale = CatalogCache::at(file.clone());
    stale.put(
        &[],
        &[node("public", NodeKind::Schema), node("secret", NodeKind::Schema)],
    );
    stale.put(
        &path(&["public"]),
        &[node("people", NodeKind::Table), node("numbers", NodeKind::Table)],
    );
    stale.put(&path(&["secret"]), &[node("salaries", NodeKind::Table)]);
    stale.put(&path(&["public", "numbers"]), &[node("n_total", NodeKind::Column)]);
    drop(stale);

    let requests = [
        search(1, "e", None),
        search(2, "s", None),
        search(3, "n", None),
        search(4, "a", None),
    ];
    let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
    let isolated = isolated::Isolated::new("pins");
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
        cmd.env(key, &home.0);
    }
    cmd.env("GRIDPNT_HOME", &folder);
    cmd.env("GRIDPNT_TEST_OWN_HOME", &home.0);
    // The own folder stays the isolated one, empty, never the person's.
    let mut child = cmd
        .args(["mcp", "shop"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let replies: Vec<Json> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), requests.len());

    let (hits, errors) = hits_and_errors(&replies);
    assert!(errors.is_empty(), "{errors:?}");
    let outside: Vec<_> = hits.iter().filter(|hit| !within_pin(hit)).collect();
    assert!(outside.is_empty(), "search found {outside:?} from the old cache");

    let kept = std::fs::read_to_string(&file).unwrap_or_default();
    for name in ["secret", "salaries", "numbers", "n_total"] {
        assert!(!kept.contains(name), "the cache still holds {name}: {kept}");
    }
}
