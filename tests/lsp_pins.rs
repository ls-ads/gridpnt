//! A connection with `pin` lists only the parts of its catalog the pins
//! name, so no engine may call a name unknown for missing from such a
//! listing; a table's columns, which pins never cut, are still checked.
//! (EDIT-005, EDIT-007)

#[path = "common/lsp_session.rs"]
mod session;

use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::dialect::Engine;
use gridpnt::lsp::{Configured, LspServer, dialect};
use serde_json::{Value as Json, json};
use session::{Session, position};

use NodeKind::{Column, Schema, Table, View};

/// One cached listing: its path and `(name, kind, detail)` nodes.
type Listing<'a> = (&'a [&'a str], &'a [(&'a str, NodeKind, &'a str)]);

/// A server launched for `work` in `dialect`, its cached catalog holding
/// `listings`, and `work` pinned or not in `connections.ini`.
fn server(dialect_id: &str, listings: &[Listing<'_>], pinned: bool) -> Session {
    let mut cache = CatalogCache::default();
    for (path, nodes) in listings {
        let path: Vec<String> = path.iter().map(|p| p.to_string()).collect();
        let nodes: Vec<CatalogNode> = nodes
            .iter()
            .map(|(name, kind, detail)| CatalogNode {
                name: name.to_string(),
                kind: *kind,
                detail: detail.to_string(),
                has_children: *kind != Column,
            })
            .collect();
        cache.put(&path, &nodes);
    }
    let dialect = dialect::by_name(dialect_id).expect("a dialect");
    let configured = Configured {
        name: "work".into(),
        dialect,
        write: false,
        local: false,
        cache: None,
        pinned,
        store: None,
    };
    let server =
        LspServer::launched("work", dialect, false, None, cache, false).with_connections(vec![configured], None);
    let mut s = Session::start(server);
    s.initialize(json!({}));
    s
}

/// The codes of the diagnostics `text` gets in `dialect`.
fn codes(dialect_id: &str, listings: &[Listing<'_>], text: &str, pinned: bool) -> Vec<String> {
    let mut s = server(dialect_id, listings, pinned);
    let uri = "file:///doc";
    s.open(uri, "", text);
    let found: Vec<Json> = s.diagnostics(uri);
    s.finish();
    found
        .iter()
        .filter_map(|d| d["code"].as_str().map(str::to_string))
        .collect()
}

/// One case: a document naming something its catalog does not hold, the
/// code that says so, and the name as written.
struct Case {
    dialect: &'static str,
    listings: Vec<Listing<'static>>,
    text: &'static str,
    code: &'static str,
    name: &'static str,
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            dialect: "postgres",
            listings: vec![
                (&[], &[("public", Schema, "")]),
                (&["public"], &[("orders", Table, "")]),
                (&["public", "orders"], &[("id", Column, "int")]),
            ],
            text: "SELECT * FROM missing",
            code: "unknown-table",
            name: "missing",
        },
        Case {
            dialect: "mql",
            listings: vec![(&[], &[("shop", Schema, "")]), (&["shop"], &[("orders", Table, "")])],
            text: r#"{"find": "missing", "$db": "shop"}"#,
            code: "catalog",
            name: "missing",
        },
        Case {
            dialect: "cypher",
            listings: vec![
                (&[], &[("Node labels", Schema, ""), ("Relationship types", Schema, "")]),
                (&["Node labels"], &[("Person", Table, "label")]),
                (&["Relationship types"], &[("KNOWS", View, "relationship type")]),
            ],
            text: "MATCH (p:Persn) RETURN p",
            code: "unknown-name",
            name: "Persn",
        },
        Case {
            dialect: "kql",
            listings: vec![
                (&[], &[("Samples", Schema, "")]),
                (&["Samples"], &[("StormEvents", Table, "")]),
            ],
            text: "StormEvent | take 1",
            code: "unknown-name",
            name: "StormEvent",
        },
        Case {
            dialect: "promql",
            listings: vec![(&[], &[("up", Table, "gauge")]), (&["up"], &[("job", Column, "label")])],
            text: "upp",
            code: "unknown-name",
            name: "upp",
        },
        Case {
            dialect: "logql",
            listings: vec![(&[], &[("app", Schema, "label")])],
            text: r#"{aps="api"}"#,
            code: "unknown-name",
            name: "aps",
        },
        Case {
            dialect: "logsql",
            listings: vec![(&[], &[("app", Schema, "stream field")])],
            text: r#"_stream:{aps="api"}"#,
            code: "unknown-name",
            name: "aps",
        },
        Case {
            dialect: "logs-insights",
            listings: vec![(&[], &[("/aws/lambda/api", Table, "log group")])],
            text: "-- log groups: /aws/lambda/apo\nfields @message",
            code: "unknown-name",
            name: "apo",
        },
        Case {
            dialect: "spl",
            listings: vec![(&[], &[("web", Table, "index")])],
            text: "index=wbe | head 1",
            code: "unknown-name",
            name: "wbe",
        },
        Case {
            dialect: "esql",
            listings: vec![
                (&[], &[("logs", Table, "index")]),
                (&["logs"], &[("status", Column, "long")]),
            ],
            text: "FROM lgs | LIMIT 1",
            code: "unknown-name",
            name: "lgs",
        },
        Case {
            dialect: "sparql",
            listings: vec![(&[], &[("http://ex/Person", Table, "class")])],
            text: "SELECT ?s WHERE { ?s a <http://ex/Persn> }",
            code: "unknown-name",
            name: "Persn",
        },
        Case {
            dialect: "aql",
            listings: vec![(&[], &[("orders", Table, "collection")])],
            text: "FOR o IN ordrs RETURN o",
            code: "unknown-name",
            name: "ordrs",
        },
        Case {
            dialect: "surrealql",
            listings: vec![(&[], &[("person", Table, "table")])],
            text: "SELECT * FROM persn",
            code: "unknown-name",
            name: "persn",
        },
        Case {
            dialect: "a1",
            listings: vec![(&[], &[("Budget", Table, "sheet")])],
            text: "Budgt!A1:B2",
            code: "unknown-name",
            name: "Budgt",
        },
    ]
}

#[test]
fn a_pinned_connection_calls_no_name_unknown_in_any_engine() {
    for case in cases() {
        let unpinned = codes(case.dialect, &case.listings, case.text, false);
        assert!(
            unpinned.iter().any(|c| c == case.code),
            "{}: unpinned, {:?} should be marked `{}`: {unpinned:?}",
            case.dialect,
            case.text,
            case.code
        );
        let pinned = codes(case.dialect, &case.listings, case.text, true);
        assert!(
            !pinned.iter().any(|c| c == case.code),
            "{}: pinned, {:?} should not be marked `{}`: {pinned:?}",
            case.dialect,
            case.text,
            case.code
        );
    }
}

#[test]
fn a_pinned_connection_still_checks_a_tables_columns() {
    let listings: Vec<Listing<'_>> = vec![
        (&[], &[("public", Schema, "")]),
        (&["public"], &[("orders", Table, "")]),
        (&["public", "orders"], &[("id", Column, "int")]),
    ];
    let found = codes("postgres", &listings, "SELECT nope FROM public.orders", true);
    assert!(found.iter().any(|c| c == "unknown-column"), "{found:?}");
    let listings: Vec<Listing<'_>> = vec![(&[], &[("up", Table, "gauge")]), (&["up"], &[("job", Column, "label")])];
    let found = codes("promql", &listings, r#"up{jobb="x"}"#, true);
    assert!(found.iter().any(|c| c == "unknown-name"), "{found:?}");
}

/// The titles of the code actions at the first `name` in `text`.
fn fixes(dialect_id: &str, listings: &[Listing<'_>], text: &str, name: &str, pinned: bool) -> Vec<String> {
    let mut s = server(dialect_id, listings, pinned);
    let uri = "file:///doc";
    s.open(uri, "", text);
    let at = position(text, text.find(name).expect("the name") + 1, false);
    let actions = s.result(
        "textDocument/codeAction",
        json!({ "textDocument": { "uri": uri }, "range": { "start": at, "end": at }, "context": { "diagnostics": [] } }),
    );
    s.finish();
    actions
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["title"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn a_pinned_connection_offers_no_spelling_fix_from_a_partial_listing() {
    let change = |titles: &[String]| titles.iter().any(|t| t.starts_with("Change to"));
    let mut fixed = 0;
    for case in cases() {
        if change(&fixes(case.dialect, &case.listings, case.text, case.name, false)) {
            fixed += 1;
        }
        let pinned = fixes(case.dialect, &case.listings, case.text, case.name, true);
        assert!(!change(&pinned), "{}: {pinned:?}", case.dialect);
    }
    // Most engines offer the fix when the listing is complete.
    assert!(fixed >= 8, "{fixed}");
}

/// A catalog of every level a SQL engine has: a catalog, a schema, a
/// table and its column.
fn warehouse() -> Vec<Listing<'static>> {
    vec![
        (&[], &[("db", NodeKind::Catalog, "")]),
        (&["db"], &[("sch", Schema, "")]),
        (&["db", "sch"], &[("orders", Table, "")]),
        (&["db", "sch", "orders"], &[("id", Column, "bigint")]),
    ]
}

/// A query in `dialect` that reads `table` and names `column`.
fn query(dialect_id: &str, column: &str, table: &str) -> String {
    match dialect_id {
        // DynamoDB's PartiQL quotes its tables.
        "partiql" => format!("SELECT {column} FROM \"{table}\""),
        _ => format!("SELECT {column} FROM {table}"),
    }
}

/// Every SQL dialect, each engine's own grammar included, keeps the rule:
/// no table is called unknown on a pinned connection, and a table's
/// columns still are, wherever the dialect checks them. Cosmos DB never
/// calls a table unknown (`FROM c` names none), and the stores whose
/// fields are only sampled never call a column unknown.
#[test]
fn every_sql_dialect_keeps_the_rule() {
    let mut tables = 0;
    let mut columns = 0;
    for d in dialect::DIALECTS.iter().filter(|d| d.engine == Engine::Sql) {
        let unknown_table = query(d.id, "id", "nowhere");
        let unpinned = codes(d.id, &warehouse(), &unknown_table, false);
        if d.id != "cosmos" {
            assert!(unpinned.iter().any(|c| c == "unknown-table"), "{}: {unpinned:?}", d.id);
            tables += 1;
        }
        let pinned = codes(d.id, &warehouse(), &unknown_table, true);
        assert!(!pinned.iter().any(|c| c == "unknown-table"), "{}: {pinned:?}", d.id);
        let unknown_column = query(d.id, "nope", "orders");
        if codes(d.id, &warehouse(), &unknown_column, false)
            .iter()
            .any(|c| c == "unknown-column")
        {
            let pinned = codes(d.id, &warehouse(), &unknown_column, true);
            assert!(pinned.iter().any(|c| c == "unknown-column"), "{}: {pinned:?}", d.id);
            columns += 1;
        }
    }
    assert!(tables >= 30 && columns >= 20, "{tables} {columns}");
}
