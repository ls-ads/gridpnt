//! LSP server tests: Content-Length framing, lifecycle, SQLite completion &
//! hover, Databricks 3-part cached completion/hover, CTEs, cache auto-reload,
//! and large-schema capping. (EDIT-003, D-009)

mod common;

#[path = "common/dir.rs"]
mod dir;

use std::io::Cursor;

use common::TempDb;
use dir::Dir;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::{self, LspServer};
use serde_json::{Value as Json, json};

fn frame(messages: &[Json]) -> Vec<u8> {
    let mut buf = Vec::new();
    for msg in messages {
        lsp::write_message(&mut buf, msg).unwrap();
    }
    buf
}

fn exchange(server: &mut LspServer, messages: &[Json]) -> (Vec<Json>, u8) {
    let raw_in = frame(messages);
    let mut raw_out = Vec::new();
    let code = server.serve(Cursor::new(raw_in), &mut raw_out).unwrap();
    let mut reader = Cursor::new(raw_out);
    let mut replies = Vec::new();
    while let Some(msg) = lsp::read_message(&mut reader).unwrap() {
        replies.push(msg);
    }
    (replies, code)
}

fn labels(completion_result: &Json) -> Vec<&str> {
    completion_result["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect()
}

#[test]
fn lifecycle_capabilities_and_exit_codes() {
    let mut server = LspServer::new(None, CatalogCache::default());
    let (replies, code) = exchange(
        &mut server,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            json!({"jsonrpc":"2.0","id":2,"method":"textDocument/formatting","params":{}}),
            json!({"jsonrpc":"2.0","id":3,"method":"textDocument/linkedEditingRange","params":{}}),
            json!({"jsonrpc":"2.0","id":4,"method":"shutdown"}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ],
    );
    assert_eq!(code, 0);
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[0]["result"]["capabilities"]["hoverProvider"], true);
    // Incremental sync (D-052); diagnostics are pushed, not pulled.
    assert_eq!(replies[0]["result"]["capabilities"]["textDocumentSync"]["change"], 2);
    assert!(replies[0]["result"]["capabilities"].get("diagnosticProvider").is_none());
    // A method no language answers yet gives an empty result, not an error...
    assert_eq!(replies[1]["result"], json!([]));
    // ...while a method gridpnt does not know at all is still an error.
    assert_eq!(replies[2]["error"]["code"], -32601);
    assert_eq!(replies[3]["result"], Json::Null);

    // Exit without shutdown returns exit code 1 per the LSP specification.
    let mut abrupt = LspServer::new(None, CatalogCache::default());
    let (_, code) = exchange(&mut abrupt, &[json!({"jsonrpc":"2.0","method":"exit"})]);
    assert_eq!(code, 1);
}

#[test]
fn sqlite_completion_did_change_and_hover() {
    let db = TempDb::new(0);
    let sqlite = Sqlite::open(&db.path).unwrap();
    let mut server = LspServer::new(Some(Box::new(sqlite)), CatalogCache::default());
    let uri = "file:///query.sql";

    let (replies, _) = exchange(
        &mut server,
        &[
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"languageId":"sql","version":1,"text":"SELECT p. FROM people p"}
            }}),
            // Complete after `p.` (col 9)
            json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":9}
            }}),
            // Complete table after `FROM `
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":uri,"version":2},
                "contentChanges":[{"text":"SELECT p.score, age FROM people p"}]
            }}),
            // Hover on alias `p` (col 7)
            json!({"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":7}
            }}),
            // Hover on qualified column `p.score` (col 11)
            json!({"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":11}
            }}),
            // Hover on bare column `age` (col 17)
            json!({"jsonrpc":"2.0","id":4,"method":"textDocument/hover","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":17}
            }}),
            // Hover on keyword `SELECT` -> null
            json!({"jsonrpc":"2.0","id":5,"method":"textDocument/hover","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":2}
            }}),
            // Table completion after `FROM `
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":uri,"version":3},
                "contentChanges":[{"text":"SELECT * FROM "}]
            }}),
            json!({"jsonrpc":"2.0","id":6,"method":"textDocument/completion","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":14}
            }}),
        ],
    );

    assert_eq!(labels(&replies[0]["result"]), ["age", "id", "name", "photo", "score"]);

    let alias_hover = replies[1]["result"]["contents"]["value"].as_str().unwrap();
    assert!(alias_hover.contains("`people`"), "{alias_hover}");
    assert!(alias_hover.contains("`name`: `text not null`"), "{alias_hover}");

    let score_hover = replies[2]["result"]["contents"]["value"].as_str().unwrap();
    assert!(score_hover.contains("`score` (`real`)"), "{score_hover}");

    let age_hover = replies[3]["result"]["contents"]["value"].as_str().unwrap();
    assert!(age_hover.contains("`age` (`integer`)"), "{age_hover}");

    assert_eq!(replies[4]["result"], Json::Null);
    assert_eq!(labels(&replies[5]["result"]), ["adults", "numbers", "people"]);
}

fn seed_databricks_cache(file: std::path::PathBuf) -> CatalogCache {
    let mut cache = CatalogCache::at(file);
    cache.put(
        &[],
        &[CatalogNode {
            name: "main".into(),
            kind: NodeKind::Catalog,
            detail: "enterprise catalog".into(),
            has_children: true,
        }],
    );
    cache.put(
        &["main".into()],
        &[
            CatalogNode {
                name: "finance".into(),
                kind: NodeKind::Schema,
                detail: String::new(),
                has_children: true,
            },
            CatalogNode {
                name: "sales".into(),
                kind: NodeKind::Schema,
                detail: "sales reporting".into(),
                has_children: true,
            },
        ],
    );
    cache.put(
        &["main".into(), "sales".into()],
        &[
            CatalogNode {
                name: "customers".into(),
                kind: NodeKind::Table,
                detail: String::new(),
                has_children: true,
            },
            CatalogNode {
                name: "orders".into(),
                kind: NodeKind::Table,
                detail: String::new(),
                has_children: true,
            },
        ],
    );
    cache.put(
        &["main".into(), "sales".into(), "orders".into()],
        &[
            CatalogNode {
                name: "order_id".into(),
                kind: NodeKind::Column,
                detail: "bigint not null".into(),
                has_children: false,
            },
            CatalogNode {
                name: "total".into(),
                kind: NodeKind::Column,
                detail: "decimal(10,2)".into(),
                has_children: false,
            },
            CatalogNode {
                name: "created_at".into(),
                kind: NodeKind::Column,
                detail: "timestamp".into(),
                has_children: false,
            },
        ],
    );
    cache
}

#[test]
fn databricks_three_part_completion_ctes_hover_and_cache_reload() {
    let dir = Dir::new("lsp-dbx");
    let cache_file = dir.0.join("catalog-work.json");
    let cache = seed_databricks_cache(cache_file.clone());
    // Offline: no backend handle at all, served purely from CatalogCache.
    let mut server = LspServer::new(None, cache);
    let uri = "file:///work.sql";

    let doc = "\
SELECT o. FROM MAIN.SALES.ORDERS o;
WITH recent AS (SELECT o.order_id, o.total AS amt FROM main.sales.orders o)
SELECT r. FROM recent r;
SELECT * FROM main.sales.ord;
SELECT * FROM ord";

    let (replies, _) = exchange(
        &mut server,
        &[
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"languageId":"sql","version":1,"text":doc}
            }}),
            // Line 0: `SELECT o.` with uppercase table name in FROM
            json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":9}
            }}),
            // Line 2: `SELECT r.` from CTE `recent`
            json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{
                "textDocument":{"uri":uri},"position":{"line":2,"character":9}
            }}),
            // Line 3: `FROM main.sales.ord` -> `orders`
            json!({"jsonrpc":"2.0","id":3,"method":"textDocument/completion","params":{
                "textDocument":{"uri":uri},"position":{"line":3,"character":28}
            }}),
            // Line 4: `FROM ord` -> `main.sales.orders` directly from cache
            json!({"jsonrpc":"2.0","id":4,"method":"textDocument/completion","params":{
                "textDocument":{"uri":uri},"position":{"line":4,"character":17}
            }}),
            // Hover on `sales` in `main.sales.orders` (line 1)
            json!({"jsonrpc":"2.0","id":5,"method":"textDocument/hover","params":{
                "textDocument":{"uri":uri},"position":{"line":1,"character":62}
            }}),
            // Hover on `orders` in `main.sales.orders` (line 1)
            json!({"jsonrpc":"2.0","id":6,"method":"textDocument/hover","params":{
                "textDocument":{"uri":uri},"position":{"line":1,"character":68}
            }}),
            // Hover on CTE `recent` (line 2)
            json!({"jsonrpc":"2.0","id":7,"method":"textDocument/hover","params":{
                "textDocument":{"uri":uri},"position":{"line":2,"character":18}
            }}),
        ],
    );

    assert_eq!(labels(&replies[0]["result"]), ["created_at", "order_id", "total"]);
    assert_eq!(labels(&replies[1]["result"]), ["amt", "order_id"]);
    assert_eq!(labels(&replies[2]["result"]), ["orders"]);
    assert_eq!(labels(&replies[3]["result"]), ["main.sales.orders"]);

    let schema_hover = replies[4]["result"]["contents"]["value"].as_str().unwrap();
    assert!(schema_hover.contains("`main.sales`"), "{schema_hover}");
    assert!(schema_hover.contains("sales reporting"), "{schema_hover}");
    assert!(schema_hover.contains("2 cached entries"), "{schema_hover}");

    let table_hover = replies[5]["result"]["contents"]["value"].as_str().unwrap();
    assert!(table_hover.contains("`main.sales.orders`"), "{table_hover}");
    assert!(table_hover.contains("`total`: `decimal(10,2)`"), "{table_hover}");

    let cte_hover = replies[6]["result"]["contents"]["value"].as_str().unwrap();
    assert!(cte_hover.contains("**CTE** `recent`"), "{cte_hover}");
    assert!(cte_hover.contains("`amt`"), "{cte_hover}");

    // Simulate another process (e.g. TUI pressing `R`) refreshing the cache on disk.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let mut external = CatalogCache::at(cache_file);
    external.put(
        &["main".into(), "sales".into()],
        &[
            CatalogNode {
                name: "customers".into(),
                kind: NodeKind::Table,
                detail: String::new(),
                has_children: true,
            },
            CatalogNode {
                name: "invoices".into(),
                kind: NodeKind::Table,
                detail: String::new(),
                has_children: true,
            },
            CatalogNode {
                name: "orders".into(),
                kind: NodeKind::Table,
                detail: String::new(),
                has_children: true,
            },
        ],
    );

    let (reloaded, _) = exchange(
        &mut server,
        &[
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":uri,"version":2},
                "contentChanges":[{"text":"SELECT * FROM main.sales.inv"}]
            }}),
            json!({"jsonrpc":"2.0","id":8,"method":"textDocument/completion","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":28}
            }}),
        ],
    );
    assert_eq!(labels(&reloaded[0]["result"]), ["invoices"]);
}

#[test]
fn large_schema_completions_are_bounded_and_marked_incomplete() {
    let dir = Dir::new("lsp-large");
    let mut cache = CatalogCache::at(dir.0.join("catalog-big.json"));
    let tables: Vec<CatalogNode> = (1..=300)
        .map(|i| CatalogNode {
            name: format!("table_{i:04}"),
            kind: NodeKind::Table,
            detail: String::new(),
            has_children: true,
        })
        .collect();
    cache.put(&["main".into(), "sales".into()], &tables);

    let mut server = LspServer::new(None, cache);
    let uri = "file:///big.sql";
    let (replies, _) = exchange(
        &mut server,
        &[
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"languageId":"sql","version":1,"text":"SELECT * FROM main.sales."}
            }}),
            json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":25}
            }}),
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":uri,"version":2},
                "contentChanges":[{"text":"SELECT * FROM main.sales.table_025"}]
            }}),
            json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":34}
            }}),
        ],
    );

    assert_eq!(replies[0]["result"]["isIncomplete"], true);
    assert_eq!(replies[0]["result"]["items"].as_array().unwrap().len(), 200);
    assert_eq!(replies[1]["result"]["isIncomplete"], false);
    assert_eq!(replies[1]["result"]["items"].as_array().unwrap().len(), 10);
}

#[test]
fn hovering_a_table_works_even_when_its_parent_schema_is_not_cached() {
    let dir = Dir::new("lsp-uncached-parent");
    let mut cache = CatalogCache::at(dir.0.join("catalog-partial.json"));
    // Only the table's own columns are cached; its parent schema is not.
    cache.put(
        &["samples".into(), "tpch".into(), "nation".into()],
        &[CatalogNode {
            name: "n_nationkey".into(),
            kind: NodeKind::Column,
            detail: "bigint".into(),
            has_children: false,
        }],
    );

    let mut server = LspServer::new(None, cache);
    let uri = "file:///q.sql";
    let (replies, _) = exchange(
        &mut server,
        &[
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"languageId":"sql","version":1,"text":"SELECT n.n_nationkey FROM samples.tpch.nation n"}
            }}),
            // Hover directly on `nation` (col 41)
            json!({"jsonrpc":"2.0","id":1,"method":"textDocument/hover","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":41}
            }}),
        ],
    );

    let hover = replies[0]["result"]["contents"]["value"].as_str().unwrap();
    assert!(hover.contains("`samples.tpch.nation`"), "{hover}");
    assert!(hover.contains("`n_nationkey`: `bigint`"), "{hover}");
}

#[path = "common/search_mock.rs"]
mod search_mock;

/// ES|QL is read by its own engine, not as SQL: after `KEEP` completion
/// offers the fields of the index `FROM` names, after `FROM` the indexes,
/// both fetched from the connection when the cache lacks them, and hover
/// over an index shows its fields. (D-032, D-052)
#[test]
fn non_sql_backends_complete_names_without_parsing_sql() {
    use gridpnt::backend::search::{Auth, Credentials, Search};
    use gridpnt::config::SearchEngine;

    let server = search_mock::FakeSearch::start();
    let creds = Credentials {
        tls: Default::default(),
        engine: SearchEngine::Elasticsearch,
        base_url: server.url.clone(),
        auth: Auth::None,
        trust_server_certificate: false,
    };
    let backend = Search::new("logs".into(), creds, &[]);
    let mut server = LspServer::new(Some(Box::new(backend)), CatalogCache::default());
    let uri = "file:///q.esql";
    let text = "FROM people | KEEP us";
    let (replies, _) = exchange(
        &mut server,
        &[
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":text}}}),
            json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":0,"character":21}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":0,"character":8}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},"position":{"line":0,"character":7}}}),
        ],
    );
    assert_eq!(labels(&replies[0]["result"]), ["user.first"]);
    assert!(labels(&replies[1]["result"]).contains(&"people"), "{}", replies[1]);
    let hover = replies[2]["result"]["contents"]["value"].as_str().unwrap_or_default();
    assert!(
        hover.contains("`people`") && hover.contains("user.first"),
        "{}",
        replies[2]
    );
}
