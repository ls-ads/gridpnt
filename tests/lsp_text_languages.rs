//! The text languages with engines of their own, end to end as an editor
//! drives them: SPL, ES|QL, SPARQL, AQL, SurrealQL, Redis commands and A1
//! ranges. Each language's own tests cover its features case by case;
//! these check they reach the editor, and that a large document in each
//! stays within EDIT-009's budget. (EDIT-005, EDIT-009, D-052)
//!
//! To see the timings:
//!
//! ```text
//! cargo test --test lsp_text_languages -- --nocapture
//! ```

#[path = "common/lsp_session.rs"]
mod session;
#[path = "common/timing.rs"]
mod timing;

use std::time::{Duration, Instant};

use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::analysis::analyze_as;
use gridpnt::lsp::{LspServer, dialect};
use serde_json::{Value as Json, json};
use session::{Session, after, position};

/// One cached listing: its path and `(name, kind, detail)` nodes.
type Listing<'a> = (&'a [&'a str], &'a [(&'a str, NodeKind, &'a str)]);

/// A server launched for a connection called `work` in `dialect`, whose
/// cached catalog holds `listings`.
fn server(dialect_id: &str, listings: &[Listing<'_>]) -> Session {
    padded_server(dialect_id, listings, 0)
}

/// `server`, with `pad` more names in each listing, of the kind of its
/// first: a catalog the size of a real one, around the names a test uses.
fn padded_server(dialect_id: &str, listings: &[Listing<'_>], pad: usize) -> Session {
    let mut cache = CatalogCache::default();
    for (path, nodes) in listings {
        let path: Vec<String> = path.iter().map(|p| p.to_string()).collect();
        let node = |name: String, kind: NodeKind, detail: &str| CatalogNode {
            name,
            kind,
            detail: detail.to_string(),
            has_children: kind != NodeKind::Column,
        };
        let mut nodes: Vec<CatalogNode> = nodes
            .iter()
            .map(|(name, kind, detail)| node(name.to_string(), *kind, detail))
            .collect();
        let kind = nodes.first().map_or(NodeKind::Table, |n| n.kind);
        nodes.extend((0..pad).map(|i| node(format!("other_{i:05}"), kind, "")));
        cache.put(&path, &nodes);
    }
    let dialect = dialect::by_name(dialect_id).expect("a dialect");
    let mut s = Session::start(LspServer::launched("work", dialect, false, None, cache, false));
    s.initialize(json!({}));
    s
}

fn at(uri: &str, text: &str, needle: &str) -> Json {
    json!({ "textDocument": { "uri": uri }, "position": after(text, needle, false) })
}

fn doc(uri: &str) -> Json {
    json!({ "textDocument": { "uri": uri } })
}

fn labels(result: &Json) -> Vec<String> {
    result["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap().to_string())
        .collect()
}

fn hover_text(result: &Json) -> String {
    result["contents"]["value"].as_str().unwrap_or_default().to_string()
}

fn messages(diagnostics: &[Json]) -> Vec<String> {
    diagnostics
        .iter()
        .map(|d| d["message"].as_str().unwrap().to_string())
        .collect()
}

/// `text` with LSP text edits applied (single-line positions in UTF-16,
/// which for these ASCII texts are bytes).
fn apply(text: &str, edits: &Json) -> String {
    let offset = |p: &Json| {
        let line = p["line"].as_u64().unwrap() as usize;
        let character = p["character"].as_u64().unwrap() as usize;
        let start: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
        start + character
    };
    let mut edits: Vec<(usize, usize, String)> = edits
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                offset(&e["range"]["start"]),
                offset(&e["range"]["end"]),
                e["newText"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut out = text.to_string();
    for (start, end, new_text) in edits {
        out.replace_range(start..end, &new_text);
    }
    out
}

#[test]
fn every_feature_the_text_languages_answer_is_advertised() {
    let mut s = Session::start(LspServer::without_target());
    let capabilities = s.initialize(json!({}));
    for key in [
        "completionProvider",
        "hoverProvider",
        "signatureHelpProvider",
        "definitionProvider",
        "referencesProvider",
        "documentHighlightProvider",
        "documentFormattingProvider",
        "documentRangeFormattingProvider",
        "inlayHintProvider",
    ] {
        assert!(capabilities.get(key).is_some(), "{key}: {capabilities}");
    }
    assert_eq!(capabilities["renameProvider"]["prepareProvider"], true);
    s.finish();
}

/// An editor that takes snippets gets a function with its parameters to
/// fill in, unless the call's bracket is written already.
#[test]
fn functions_complete_as_snippets_where_the_editor_takes_them() {
    let mut s = Session::start(LspServer::without_target());
    s.initialize(json!({
        "textDocument": { "completion": { "completionItem": { "snippetSupport": true } } }
    }));
    let uri = "file:///q.aql";
    let text = "FOR u IN users RETURN LENG\n\nFOR u IN users RETURN LENG(u)";
    s.open(uri, "", text);
    let item = |result: &Json| {
        result["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["label"] == "LENGTH")
            .cloned()
            .unwrap_or_default()
    };
    let first = s.result("textDocument/completion", at(uri, text, "RETURN LENG"));
    assert_eq!(item(&first)["insertText"], "LENGTH(${1:value})", "{first}");
    assert_eq!(item(&first)["insertTextFormat"], 2);
    let second = s.result(
        "textDocument/completion",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 2, "character": 26 } }),
    );
    assert_eq!(item(&second)["label"], "LENGTH", "{second}");
    assert!(item(&second).get("insertText").is_none(), "{second}");
    s.finish();
}

/// A completed name replaces all of what was typed of it, `$`, `:` and
/// quotes included, which an editor's own idea of a word would split.
#[test]
fn completions_replace_the_whole_name_typed() {
    let cases: &[(&str, &[Listing<'_>], &str, &str, &str)] = &[
        (
            "surrealql",
            &[],
            "LET $min = 18;\nSELECT * FROM person WHERE age > $mi",
            "$mi",
            "$min",
        ),
        (
            "sparql",
            &[(&[], &[("http://xmlns.com/foaf/0.1/Person", NodeKind::Table, "class")])],
            "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\nSELECT * WHERE { ?s a foaf:Pe }",
            "foaf:Pe",
            "foaf:Person",
        ),
        (
            "redis",
            &[
                (&[], &[("0", NodeKind::Schema, "")]),
                (&["0"], &[("user:1", NodeKind::Table, "hash")]),
            ],
            "HGETALL user:",
            "user:",
            "user:1",
        ),
        (
            "redis",
            &[
                (&[], &[("0", NodeKind::Schema, "")]),
                (&["0"], &[("my key", NodeKind::Table, "string")]),
            ],
            "GET \"my k",
            "\"my k",
            "\"my key\"",
        ),
        (
            "a1",
            &[(&[], &[("My Sheet", NodeKind::Table, "")])],
            "'My Sh",
            "'My Sh",
            "'My Sheet'",
        ),
    ];
    for (dialect_id, listings, text, typed, label) in cases {
        let mut s = server(dialect_id, listings);
        let uri = "file:///typed.txt";
        s.open(uri, "", text);
        // The last time the text has what was typed: where the cursor is.
        let start = text.rfind(typed).unwrap();
        let cursor = position(text, start + typed.len(), false);
        let result = s.result(
            "textDocument/completion",
            json!({ "textDocument": { "uri": uri }, "position": cursor }),
        );
        let item = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["label"] == *label)
            .unwrap_or_else(|| panic!("{dialect_id}: no {label} in {result}"))
            .clone();
        assert_eq!(
            item["textEdit"]["range"],
            json!({ "start": position(text, start, false), "end": cursor }),
            "{dialect_id}: {item}"
        );
        assert_eq!(item["textEdit"]["newText"], *label);
        s.finish();
    }
}

/// FalkorDB's `GRAPH.RO_QUERY` takes a Cypher query in a string: inside
/// it the Cypher engine completes, hovers, checks and colours, at the
/// string's place in the line.
#[test]
fn redis_graph_queries_are_read_by_the_cypher_engine() {
    let mut s = server("redis", &[]);
    let uri = "file:///graph.redis";
    let text =
        "GRAPH.RO_QUERY social \"MATCH (person:Person) RETURN count(pe)\"\nGRAPH.RO_QUERY social \"MATCH (p) RETURN\"";
    s.open(uri, "", text);
    // The Cypher engine checks each query: the first uses a variable it
    // never binds, the second is cut short.
    let found = s.diagnostics(uri);
    assert_eq!(
        messages(&found),
        ["`pe` is not defined here", "expected an expression"],
        "{found:?}"
    );
    let pe = text.find("(pe)").unwrap() + 1;
    assert_eq!(found[0]["range"]["start"], position(text, pe, false));
    assert_eq!(found[1]["range"]["start"]["line"], 1);
    let completed = s.result("textDocument/completion", at(uri, text, "count(pe"));
    assert_eq!(labels(&completed)[0], "person", "{completed}");
    let hover = s.result("textDocument/hover", at(uri, text, "RETURN cou"));
    assert!(hover_text(&hover).starts_with("```cypher\ncount("), "{hover}");
    let tokens = s.result("textDocument/semanticTokens/full", doc(uri));
    let decoded = decode_tokens(text, tokens["data"].as_array().unwrap(), &legend());
    for wanted in [("MATCH", "keyword"), ("Person", "class"), ("count", "function")] {
        assert!(
            decoded.contains(&(wanted.0.to_string(), wanted.1.to_string())),
            "{wanted:?} in {decoded:?}"
        );
    }
    s.finish();
}

#[test]
fn spl_completes_hovers_formats_and_renames() {
    let mut s = server(
        "spl",
        &[
            (&[], &[("web", NodeKind::Schema, "1,000 events")]),
            (&["web"], &[("access_combined", NodeKind::Table, "900 events")]),
        ],
    );
    let uri = "file:///errors.spl";
    let text = "index=web status>=500 | eval kb=bytes/1024 | stats avg(kb) as avg_kb by host | sort -avg_kb";
    s.open(uri, "", text);
    assert!(s.diagnostics(uri).is_empty());
    let completed = s.result("textDocument/completion", at(uri, text, "index="));
    assert_eq!(labels(&completed), ["web"]);
    let hover = s.result("textDocument/hover", at(uri, text, "| sta"));
    assert!(hover_text(&hover).contains("stats <function>"), "{hover}");
    let help = s.result("textDocument/signatureHelp", at(uri, text, "avg("));
    assert_eq!(help["signatures"][0]["label"], "avg(field)");
    // One command a line.
    let edits = s.result("textDocument/formatting", doc(uri));
    assert_eq!(
        apply(text, &edits),
        "index=web status>=500\n| eval kb=bytes/1024\n| stats avg(kb) as avg_kb by host\n| sort -avg_kb"
    );
    // A field the query makes is renamed wherever it is used.
    let renamed = s.result(
        "textDocument/rename",
        json!({ "textDocument": { "uri": uri }, "position": after(text, "| eval k", false), "newName": "kilobytes" }),
    );
    assert_eq!(renamed["changes"][uri].as_array().unwrap().len(), 2);
    // A misspelt index is pointed at; the guard's verdict comes beside it.
    let broken = "file:///broken.spl";
    s.open(broken, "", "index=wbe | stats count(");
    let found = messages(&s.diagnostics(broken));
    assert!(
        found.contains(&"no index called `wbe` in the cached catalog".to_string()),
        "{found:?}"
    );
    assert!(found.contains(&"expected `)`".to_string()), "{found:?}");
    s.finish();
}

#[test]
fn esql_follows_columns_and_signs_functions() {
    let mut s = server(
        "esql",
        &[
            (&[], &[("logs", NodeKind::Table, "index")]),
            (
                &["logs"],
                &[
                    ("status", NodeKind::Column, "long"),
                    ("host.name", NodeKind::Column, "keyword"),
                ],
            ),
        ],
    );
    let uri = "file:///errors.esql";
    let text = "FROM logs | EVAL code = status + 1 | STATS n = COUNT(*) BY host.name | SORT n";
    s.open(uri, "", text);
    assert!(s.diagnostics(uri).is_empty());
    let completed = s.result("textDocument/completion", at(uri, text, "| SORT n"));
    assert_eq!(labels(&completed)[0], "n");
    let hover = s.result("textDocument/hover", at(uri, text, "EVAL code = st"));
    assert_eq!(hover_text(&hover), "**column** `status` — long (`logs`)");
    let definition = s.result("textDocument/definition", at(uri, text, "| SORT "));
    assert_eq!(
        definition[0]["range"]["start"],
        position(text, text.find("n =").unwrap(), false)
    );
    let hints = s.result(
        "textDocument/inlayHint",
        json!({ "textDocument": { "uri": uri }, "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 80 } } }),
    );
    assert!(hints.as_array().unwrap().is_empty());
    let edits = s.result("textDocument/formatting", doc(uri));
    assert_eq!(
        apply(text, &edits),
        "FROM logs\n| EVAL code = status + 1\n| STATS n = COUNT(*) BY host.name\n| SORT n"
    );
    s.finish();
}

#[test]
fn sparql_binds_variables_and_prefixes() {
    let foaf = "http://xmlns.com/foaf/0.1/";
    let mut s = server(
        "sparql",
        &[
            (&[], &[("http://xmlns.com/foaf/0.1/Person", NodeKind::Table, "class")]),
            (
                &["http://xmlns.com/foaf/0.1/Person"],
                &[("http://xmlns.com/foaf/0.1/name", NodeKind::Column, "predicate")],
            ),
        ],
    );
    let uri = "file:///people.rq";
    let text = format!("PREFIX foaf: <{foaf}>\nSELECT ?name WHERE {{ ?p a foaf:Person ; foaf:name ?name }}");
    s.open(uri, "", &text);
    assert!(s.diagnostics(uri).is_empty());
    let completed = s.result("textDocument/completion", at(uri, &text, "?p a "));
    assert!(labels(&completed).contains(&"foaf:Person".to_string()), "{completed}");
    let highlights = s.result("textDocument/documentHighlight", at(uri, &text, "SELECT ?na"));
    assert_eq!(highlights.as_array().unwrap().len(), 2);
    let renamed = s.result(
        "textDocument/rename",
        json!({ "textDocument": { "uri": uri }, "position": after(&text, "foaf:name ?n", false), "newName": "label" }),
    );
    assert_eq!(renamed["changes"][uri].as_array().unwrap().len(), 2);
    // A prefix the query does not declare: a warning, and an action that
    // declares it.
    let other = "file:///undeclared.rq";
    let text = "SELECT * WHERE { ?s a foaf:Person }";
    s.open(other, "", text);
    let found = s.diagnostics(other);
    assert!(
        messages(&found)[0].starts_with("prefix `foaf:` is not declared here"),
        "{found:?}"
    );
    let actions = s.result(
        "textDocument/codeAction",
        json!({ "textDocument": { "uri": other }, "range": { "start": after(text, "a foaf", false), "end": after(text, "a foaf", false) }, "context": { "diagnostics": [] } }),
    );
    assert_eq!(actions[0]["title"], format!("Declare `PREFIX foaf: <{foaf}>`"));
    s.finish();
}

#[test]
fn aql_resolves_variables_and_attributes() {
    let mut s = server(
        "aql",
        &[
            (&[], &[("orders", NodeKind::Table, "document")]),
            (&["orders"], &[("total", NodeKind::Column, "number")]),
        ],
    );
    let uri = "file:///shop.aql";
    let text = "FOR o IN orders FILTER o.total > 100 RETURN o";
    s.open(uri, "", text);
    assert!(s.diagnostics(uri).is_empty());
    let completed = s.result("textDocument/completion", at(uri, text, "FILTER o."));
    assert_eq!(labels(&completed), ["total"]);
    let references = s.result(
        "textDocument/references",
        json!({ "textDocument": { "uri": uri }, "position": after(text, "RETURN ", false), "context": { "includeDeclaration": true } }),
    );
    assert_eq!(references.as_array().unwrap().len(), 3);
    let edits = s.result("textDocument/formatting", doc(uri));
    assert_eq!(
        apply(text, &edits),
        "FOR o IN orders\n  FILTER o.total > 100\n  RETURN o"
    );
    let symbols = s.result("textDocument/documentSymbol", doc(uri));
    assert_eq!(symbols[0]["children"][0]["name"], "o");
    s.finish();
}

#[test]
fn surrealql_binds_parameters_across_statements() {
    let mut s = server(
        "surrealql",
        &[
            (&[], &[("person", NodeKind::Table, "schemafull")]),
            (&["person"], &[("age", NodeKind::Column, "int")]),
        ],
    );
    let uri = "file:///people.surql";
    let text = "LET $min = 18;\nSELECT * FROM person WHERE age > $min";
    s.open(uri, "", text);
    // LET changes the session, so the guard refuses the statement; the
    // service itself finds nothing wrong.
    let found = s.diagnostics(uri);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]["message"].as_str().unwrap().starts_with("refused"),
        "{found:?}"
    );
    let definition = s.result("textDocument/definition", at(uri, text, "age > $m"));
    assert_eq!(definition[0]["range"]["start"], json!({ "line": 0, "character": 4 }));
    let completed = s.result("textDocument/completion", at(uri, text, "WHERE a"));
    assert_eq!(labels(&completed)[0], "age");
    s.finish();
}

#[test]
fn an_opening_brace_typed_mid_document_keeps_its_diagnostics_local() {
    let mut s = server("sparql", &[]);
    let uri = "file:///three.rq";
    let first = "SELECT ?s WHERE { ?s ?p ?o }";
    let last = "ASK { ?s ?p ?o }";
    let text = format!("{first}\n\nSELECT ?t WHERE {{ ?t ?p ?o }}\n\n{last}");
    s.open(uri, "", &text);
    assert!(s.diagnostics(uri).is_empty());
    // The middle query loses its closing brace, as while it is typed.
    let typed = format!("{first}\n\nSELECT ?t WHERE {{\n\n{last}");
    s.replace(uri, 2, &typed);
    let found = s.diagnostics(uri);
    assert!(!found.is_empty());
    for diagnostic in &found {
        assert_eq!(diagnostic["range"]["start"]["line"], 2, "{found:?}");
    }
    s.finish();
}

#[test]
fn redis_commands_complete_keys_and_explain_arity() {
    let mut s = server(
        "redis",
        &[
            (&[], &[("0", NodeKind::Schema, "")]),
            (
                &["0"],
                &[
                    ("user:1", NodeKind::Table, "hash"),
                    ("visits", NodeKind::Table, "string"),
                ],
            ),
        ],
    );
    let uri = "file:///cache.redis";
    let text = "HGETALL user:1\nGET visits extra";
    s.open(uri, "", text);
    let found = s.diagnostics(uri);
    let found = messages(&found);
    assert!(
        found.contains(&"GET does not take `extra`: GET key".to_string()),
        "{found:?}"
    );
    let completed = s.result("textDocument/completion", at(uri, text, "HGETALL "));
    assert_eq!(labels(&completed), ["user:1", "visits"]);
    let help = s.result("textDocument/signatureHelp", at(uri, text, "HGETALL "));
    assert_eq!(help["signatures"][0]["label"], "HGETALL key");
    let hover = s.result("textDocument/hover", at(uri, text, "HGETALL us"));
    assert_eq!(hover_text(&hover), "**key** `user:1` — hash (database 0)");
    s.finish();
}

#[test]
fn a1_ranges_complete_sheets_and_resolve_rectangles() {
    let mut s = server(
        "a1",
        &[
            (&[], &[("My Sheet", NodeKind::Table, "100 rows × 3 columns")]),
            (
                &["My Sheet"],
                &[("name", NodeKind::Column, "A"), ("email", NodeKind::Column, "B")],
            ),
        ],
    );
    let uri = "file:///ranges.txt";
    let text = "'My Sheet'!A1:B10\nMy";
    s.open(uri, "a1", text);
    let completed = s.result("textDocument/completion", at(uri, text, "\nMy"));
    assert_eq!(labels(&completed), ["'My Sheet'"]);
    let hover = s.result("textDocument/hover", at(uri, text, "!A1:B"));
    assert_eq!(
        hover_text(&hover),
        "**sheet** `My Sheet`, columns A to B, rows 1 to 10: 2 × 10 cells\n\n- `A` name\n- `B` email"
    );
    s.finish();
}

/// The semantic token types the server's legend lists, by index.
fn legend() -> Vec<Json> {
    let mut s = Session::start(LspServer::without_target());
    let capabilities = s.initialize(json!({}));
    s.finish();
    capabilities["semanticTokensProvider"]["legend"]["tokenTypes"]
        .as_array()
        .unwrap()
        .clone()
}

/// Decode LSP's relative semantic tokens into `(text, type)` pairs.
fn decode_tokens(text: &str, data: &[Json], legend: &[Json]) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut line, mut start) = (0usize, 0usize);
    data.chunks(5)
        .map(|chunk| {
            let n = |i: usize| chunk[i].as_u64().unwrap() as usize;
            if n(0) > 0 {
                line += n(0);
                start = n(1);
            } else {
                start += n(1);
            }
            let piece: String = lines[line].chars().skip(start).take(n(2)).collect();
            (piece, legend[n(3)].as_str().unwrap().to_string())
        })
        .collect()
}

/// A document to colour: its URI, its language id, its text, and pieces
/// of it with the token type each must be coloured as.
type Colouring<'a> = (&'a str, &'a str, &'a str, &'a [(&'a str, &'a str)]);

#[test]
fn each_language_colours_folds_and_outlines_its_own_tokens() {
    let mut s = Session::start(LspServer::without_target());
    let capabilities = s.initialize(json!({}));
    let legend = capabilities["semanticTokensProvider"]["legend"]["tokenTypes"]
        .as_array()
        .unwrap()
        .clone();
    let cases: &[Colouring<'_>] = &[
        (
            "file:///q.spl",
            "",
            "index=web | stats count by host",
            &[("stats", "keyword"), ("count", "function"), ("host", "property")],
        ),
        (
            "file:///q.esql",
            "",
            "FROM logs | WHERE x > 1 | KEEP x",
            &[
                ("FROM", "keyword"),
                ("logs", "class"),
                ("x", "property"),
                ("1", "number"),
            ],
        ),
        (
            "file:///q.rq",
            "",
            "SELECT ?s WHERE {\n  ?s a <http://ex/C>\n}",
            &[
                ("SELECT", "keyword"),
                ("?s", "variable"),
                ("<http://ex/C>", "namespace"),
            ],
        ),
        (
            "file:///q.aql",
            "",
            "FOR u IN users\n  RETURN LENGTH(u)",
            &[
                ("FOR", "keyword"),
                ("u", "variable"),
                ("users", "class"),
                ("LENGTH", "function"),
            ],
        ),
        (
            "file:///q.surql",
            "",
            "SELECT name FROM person WHERE age > $min",
            &[("SELECT", "keyword"), ("person", "class"), ("$min", "parameter")],
        ),
        (
            "file:///q.redis",
            "",
            "ZRANGE board 0 -1 WITHSCORES",
            &[("ZRANGE", "function"), ("board", "variable"), ("WITHSCORES", "keyword")],
        ),
        (
            "file:///q.txt",
            "a1",
            "People!A1:B2",
            &[("People", "class"), ("A1", "variable")],
        ),
    ];
    for (uri, language, text, wanted) in cases {
        s.open(uri, language, text);
        let tokens = s.result("textDocument/semanticTokens/full", doc(uri));
        let decoded = decode_tokens(text, tokens["data"].as_array().unwrap(), &legend);
        for (piece, kind) in *wanted {
            assert!(
                decoded.contains(&(piece.to_string(), kind.to_string())),
                "{uri}: {piece} as {kind} in {decoded:?}"
            );
        }
        let symbols = s.result("textDocument/documentSymbol", doc(uri));
        assert_eq!(symbols.as_array().unwrap().len(), 1, "{uri}: {symbols}");
    }
    // A multi-line pattern folds; the query's commands are its children.
    let folds = s.result("textDocument/foldingRange", doc("file:///q.rq"));
    assert!(
        folds
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["startLine"] == 0 && f["endLine"] == 2),
        "{folds}"
    );
    let symbols = s.result("textDocument/documentSymbol", doc("file:///q.spl"));
    let children: Vec<&str> = symbols[0]["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(children, ["index=web", "stats count by host"]);
    s.finish();
}

/// A large document in one language, read against a cached catalog that
/// holds every name it uses among thousands of others (`CATALOG_PAD`), so
/// each statement is checked in full: a statement repeated with `{i}`
/// replaced by its number, each followed by a blank line, and an edit that
/// breaks one statement (the start of one of its lines, `line`, written as
/// `broken`) for the diagnostics to find.
struct Large {
    dialect: &'static str,
    uri: &'static str,
    statement: &'static str,
    line: &'static str,
    broken: &'static str,
    catalog: &'static [Listing<'static>],
}

/// Names added to each listing of a large document's catalog: indexes,
/// tables or sheets beside the one used, and fields beside its few.
const CATALOG_PAD: usize = 2_000;

const LARGE: &[Large] = &[
    Large {
        dialect: "spl",
        uri: "file:///large.spl",
        statement: "index=web status>={i}\n| eval kb=bytes/1024\n| stats avg(kb) as avg_kb by host\n| sort -avg_kb\n| head 10",
        line: "| head 10",
        broken: "| head (",
        catalog: &[
            (&[], &[("web", NodeKind::Schema, "")]),
            (&["web"], &[("access_combined", NodeKind::Table, "")]),
        ],
    },
    Large {
        dialect: "esql",
        uri: "file:///large.esql",
        statement: "FROM logs\n| WHERE status >= {i}\n| EVAL kb = bytes / 1024\n| STATS avg_kb = AVG(kb) BY host\n| LIMIT 10",
        line: "| LIMIT 10",
        broken: "| LIMIT (",
        catalog: &[
            (&[], &[("logs", NodeKind::Table, "index")]),
            (
                &["logs"],
                &[
                    ("status", NodeKind::Column, "long"),
                    ("bytes", NodeKind::Column, "long"),
                    ("host", NodeKind::Column, "keyword"),
                ],
            ),
        ],
    },
    Large {
        dialect: "sparql",
        uri: "file:///large.rq",
        statement: "PREFIX ex: <http://ex.org/>\nSELECT ?s ?n{i} WHERE {\n  ?s a ex:Person ;\n    ex:name ?n{i} .\n} LIMIT 10",
        line: "} LIMIT 10",
        // No open bracket: a SPARQL document's statements are split at
        // blank lines outside brackets, so one left open would join the
        // rest of the document into a single statement.
        broken: "} LIMIT x",
        catalog: &[
            (&[], &[("http://ex.org/Person", NodeKind::Table, "class")]),
            (
                &["http://ex.org/Person"],
                &[("http://ex.org/name", NodeKind::Column, "predicate")],
            ),
        ],
    },
    Large {
        dialect: "aql",
        uri: "file:///large.aql",
        statement: "FOR u IN users\n  FILTER u.age > {i}\n  SORT u.name\n  LIMIT 10\n  RETURN u.name",
        line: "  RETURN u.name",
        broken: "  RETURN (",
        catalog: &[
            (&[], &[("users", NodeKind::Table, "document")]),
            (
                &["users"],
                &[
                    ("age", NodeKind::Column, "number"),
                    ("name", NodeKind::Column, "string"),
                ],
            ),
        ],
    },
    Large {
        dialect: "surrealql",
        uri: "file:///large.surql",
        statement: "SELECT name, age\nFROM person\nWHERE age > {i}\nORDER BY age DESC\nLIMIT 10",
        line: "LIMIT 10",
        broken: "LIMIT (",
        catalog: &[
            (&[], &[("person", NodeKind::Table, "schemafull")]),
            (
                &["person"],
                &[("name", NodeKind::Column, "string"), ("age", NodeKind::Column, "int")],
            ),
        ],
    },
    Large {
        dialect: "redis",
        uri: "file:///large.redis",
        statement: "HGETALL user:{i}",
        line: "HGETALL",
        broken: "HGETAL",
        catalog: &[
            (&[], &[("0", NodeKind::Schema, "")]),
            (&["0"], &[("user:1", NodeKind::Table, "hash")]),
        ],
    },
    Large {
        dialect: "a1",
        uri: "file:///large-ranges.txt",
        statement: "People!A{i}:D{i}",
        line: "People",
        broken: "Peple",
        catalog: &[(&[], &[("People", NodeKind::Table, "6000 rows × 4 columns")])],
    },
];

/// The middle and the worst of `times` (p50 and p95), sorted in place.
fn spread(times: &mut [Duration]) -> (Duration, Duration) {
    times.sort();
    let p95 = times[(times.len() * 95 / 100).min(times.len() - 1)];
    (times[times.len() / 2], p95)
}

/// `statements` statements of `large`, each with `{i}` replaced by its
/// number and a blank line after it.
fn large_text(large: &Large, statements: usize) -> String {
    (0..statements)
        .map(|i| large.statement.replace("{i}", &(i + 1).to_string()) + "\n\n")
        .collect()
}

/// How many times longer than reading the document directly a median
/// answer through the server may take. Through the server an answer also
/// checks names against the catalog, waits for messages to pass between
/// threads and, for diagnostics, the short interval the server lets an editor's
/// changes settle; up to a few times the direct read is usual.
const THROUGH_THE_SERVER: u32 = 10;

/// A large document in each language, through the server as an editor
/// drives it: diagnostics after edits, and completion in the middle.
/// EDIT-009's budget is for a release build on a quiet machine, so here
/// each is bounded by how long reading the same document directly takes,
/// timed beside it, which a busy machine slows alike; and reading grows
/// linearly with the document: a tenth of it, ten times over, takes about
/// as long (`timing::assert_linear`).
#[test]
fn large_documents_in_every_text_language_answer_within_budget() {
    const EDITS: usize = 10;
    for large in LARGE {
        let dialect_id = large.dialect;
        let lines = large.statement.lines().count();
        // About 5,000 lines of statements, a blank line after each.
        let statements = 5_000 / lines;
        let text = large_text(large, statements);
        let language = dialect::by_name(dialect_id).expect("a dialect").language;
        let read = |text: &str| {
            analyze_as(language, text);
        };
        let small = large_text(large, statements / 10);
        let what = format!("{dialect_id}: reading {statements} statements");
        timing::assert_linear(&what, 10, || read(&small), || read(&text));
        let before = timing::time(|| read(&text));
        let mut s = padded_server(dialect_id, large.catalog, CATALOG_PAD);
        let uri = large.uri;
        s.open(uri, "", &text);
        let found = s.diagnostics(uri);
        assert!(found.is_empty(), "{dialect_id}: {found:?}");
        // Break a statement and mend it again, timing the diagnostics.
        let within = large.statement.lines().position(|l| l.starts_with(large.line)).unwrap();
        let mut times = Vec::new();
        for edit in 0..EDITS {
            let k = (edit / 2 * 97) % statements;
            let line = k * (lines + 1) + within;
            let (old, new) = if edit % 2 == 0 {
                (large.line, large.broken)
            } else {
                (large.broken, large.line)
            };
            let version = 2 + edit as i64;
            let started = Instant::now();
            s.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": version },
                    "contentChanges": [{
                        "range": { "start": { "line": line, "character": 0 }, "end": { "line": line, "character": old.len() } },
                        "text": new
                    }]
                }),
            );
            let published = s.wait(|m| {
                m["method"] == "textDocument/publishDiagnostics"
                    && m["params"]["uri"] == uri
                    && m["params"]["version"] == version
            });
            times.push(started.elapsed());
            let count = published["params"]["diagnostics"].as_array().unwrap().len();
            assert_eq!(count > 0, edit % 2 == 0, "{dialect_id}: edit {edit}: {published}");
        }
        let (diagnostics, p95) = spread(&mut times);
        eprintln!("{dialect_id}: diagnostics after an edit in 5,000+ lines: p50={diagnostics:.2?} p95={p95:.2?}");
        // Completion in the middle of the document, two characters into
        // a statement's second line (its only line, for one-line ones).
        let middle = statements / 2 * (lines + 1) + usize::from(lines > 1);
        let mut times = Vec::new();
        for _ in 0..10 {
            let started = Instant::now();
            s.result(
                "textDocument/completion",
                json!({ "textDocument": { "uri": uri }, "position": { "line": middle, "character": 2 } }),
            );
            times.push(started.elapsed());
        }
        let (completion, p95) = spread(&mut times);
        eprintln!("{dialect_id}: completion in 5,000+ lines: p50={completion:.2?} p95={p95:.2?}");
        s.finish();
        // The slower of a direct read before and after, so that a quiet
        // moment for one of them does not make the bound tighter than it
        // should be; and the medians, so that a single answer a burst of
        // load held up does not decide.
        let direct = before.max(timing::time(|| read(&text)));
        let bound = direct * THROUGH_THE_SERVER;
        eprintln!("{dialect_id}: read directly in {direct:.2?}");
        assert!(
            diagnostics < bound,
            "{dialect_id}: diagnostics p50 {diagnostics:?}, bound {bound:?}"
        );
        assert!(
            completion < bound,
            "{dialect_id}: completion p50 {completion:?}, bound {bound:?}"
        );
    }
}
