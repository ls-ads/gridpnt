//! The language server end to end, as an editor drives it: positions and
//! incremental sync, how a document picks its context, guard diagnostics,
//! commands and the Run lens, the generic features, workspace symbols,
//! function lists and cancellation. (EDIT-005..EDIT-010, D-052)

mod common;

#[path = "common/dir.rs"]
mod dir;
#[path = "common/lsp_session.rs"]
mod session;

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::TempDb;
use dir::Dir;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::backend::{Backend, Cancel, CatalogNode, Limits, NodeKind, ResultSet};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::{Configured, LspServer, dialect};
use serde_json::{Value as Json, json};
use session::{Session, after, position};

fn node(name: &str, kind: NodeKind, detail: &str) -> CatalogNode {
    CatalogNode {
        name: name.into(),
        kind,
        detail: detail.into(),
        has_children: kind != NodeKind::Column,
    }
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

/// `main.sales.orders` (with columns) and `main.sales.customers`.
fn sales_cache(file: std::path::PathBuf) -> CatalogCache {
    let mut cache = CatalogCache::at(file);
    cache.put(&[], &[node("main", NodeKind::Catalog, "")]);
    cache.put(&path(&["main"]), &[node("sales", NodeKind::Schema, "")]);
    cache.put(
        &path(&["main", "sales"]),
        &[
            node("customers", NodeKind::Table, ""),
            node("orders", NodeKind::Table, ""),
        ],
    );
    cache.put(
        &path(&["main", "sales", "orders"]),
        &[
            node("order_id", NodeKind::Column, "bigint"),
            node("total", NodeKind::Column, "decimal(10,2)"),
            node("created_at", NodeKind::Column, "timestamp"),
        ],
    );
    cache
}

fn configured(name: &str, dialect_id: &str, write: bool, cache: Option<std::path::PathBuf>) -> Configured {
    Configured {
        name: name.into(),
        dialect: dialect::by_name(dialect_id).unwrap(),
        write,
        local: false,
        cache,
        pinned: false,
        store: None,
    }
}

fn labels(result: &Json) -> Vec<String> {
    result["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap().to_string())
        .collect()
}

fn doc(uri: &str) -> Json {
    json!({ "textDocument": { "uri": uri } })
}

fn at(uri: &str, position: Json) -> Json {
    json!({ "textDocument": { "uri": uri }, "position": position })
}

fn messages(diagnostics: &[Json]) -> Vec<(u64, String)> {
    diagnostics
        .iter()
        .map(|d| {
            (
                d["severity"].as_u64().unwrap(),
                d["message"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn positions_follow_the_negotiated_encoding_through_incremental_edits() {
    for utf8 in [false, true] {
        let dir = Dir::new(if utf8 { "encoding-8" } else { "encoding-16" });
        let mut s = Session::start(LspServer::new(None, sales_cache(dir.0.join("catalog-work.json"))));
        let offered = if utf8 {
            json!({ "general": { "positionEncodings": ["utf-16", "utf-8"] } })
        } else {
            json!({})
        };
        let capabilities = s.initialize(offered);
        assert_eq!(
            capabilities["positionEncoding"],
            if utf8 { json!("utf-8") } else { Json::Null }
        );
        assert_eq!(capabilities["textDocumentSync"]["change"], 2);

        // A Windows path with an encoded drive colon, a space and `é`, and
        // text with an astral character, CRLF line ends and non-ASCII.
        let uri = "file:///c%3A/Users/Me/My%20Queries/caf%C3%A9.sql";
        let text = "SELECT '😀é' AS x,\r\n  o. FROM main.sales.orders o";
        s.open(uri, "sql", text);
        let completed = s.result("textDocument/completion", at(uri, after(text, "  o.", utf8)));
        assert_eq!(labels(&completed), ["created_at", "order_id", "total"], "utf8 = {utf8}");

        // Replace `x`, which sits after the emoji, by its range.
        let x = text.find("x,").unwrap();
        let range = json!({ "start": position(text, x, utf8), "end": position(text, x + 1, utf8) });
        s.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": 2 },
                "contentChanges": [{ "range": range, "text": "amount" }]
            }),
        );
        let edited = text.replacen("x,", "amount,", 1);
        let symbols = s.result("textDocument/documentSymbol", doc(uri));
        assert_eq!(symbols[0]["name"], "SELECT '😀é' AS amount,", "utf8 = {utf8}");
        // Positions the server sends back use the same encoding.
        assert_eq!(symbols[0]["range"]["end"], position(&edited, edited.len(), utf8));
        // A second edit inserts on the second line, after the first.
        let o = edited.find("  o.").unwrap() + 4;
        s.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": 3 },
                "contentChanges": [{ "range": { "start": position(&edited, o, utf8), "end": position(&edited, o, utf8) }, "text": "to" }]
            }),
        );
        let again = edited.replacen("  o.", "  o.to", 1);
        let completed = s.result("textDocument/completion", at(uri, after(&again, "  o.to", utf8)));
        assert_eq!(labels(&completed), ["total"], "utf8 = {utf8}");
        assert_eq!(s.finish(), 0);
    }
}

#[test]
fn a_file_extension_names_its_language_even_on_windows_paths() {
    let mut s = Session::start(LspServer::without_target());
    s.initialize(json!({}));
    let cypher = "file:///C:/Users/Me/graph%20queries/People.CYPHER";
    s.open(cypher, "", "MATCH (n) RETURN n;\nCREATE (n:Person)");
    let found = s.diagnostics(cypher);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["range"]["start"]["line"], 1);
    assert!(
        found[0]["message"].as_str().unwrap().starts_with("refused"),
        "{found:?}"
    );
    let kql = "file:///c%3A/logs/errors.kql";
    s.open(kql, "", "StormEvents\n| where State == 'TEXAS'\n| take 5");
    assert!(s.diagnostics(kql).is_empty());
}

#[test]
fn guard_diagnostics_follow_the_connection_and_its_write_setting() {
    let dir = Dir::new("guard-diagnostics");
    let server = LspServer::without_target().with_connections(
        vec![
            configured("work", "postgres", false, Some(dir.0.join("catalog-work.json"))),
            configured("admin", "postgres", true, Some(dir.0.join("catalog-admin.json"))),
        ],
        None,
    );
    let mut s = Session::start(server);
    s.initialize(json!({}));

    let read_only = "file:///work.sql";
    s.open(
        read_only,
        "sql",
        "-- gridpnt: connection=work\nSELECT 1;\nDELETE FROM t WHERE id = 1;\nGRANT ALL ON t TO bob",
    );
    let found = s.diagnostics(read_only);
    assert_eq!(
        messages(&found),
        [
            (2, "refused in read-only mode: DELETE changes data".to_string()),
            (
                2,
                "refused in read-only mode: GRANT changes structure or permissions".to_string()
            ),
        ]
    );
    assert_eq!(found[0]["range"]["start"]["line"], 2);
    assert_eq!(found[0]["source"], "gridpnt");
    assert_eq!(found[0]["code"], "write");
    // Hovering the directive shows what the document resolved to.
    let card = s.result(
        "textDocument/hover",
        at(read_only, json!({ "line": 0, "character": 5 })),
    );
    let card = card["contents"]["value"].as_str().unwrap();
    assert!(card.contains("connection `work` (PostgreSQL, read-only)"), "{card}");
    assert!(card.contains("chosen by directive"), "{card}");

    let writable = "file:///admin.sql";
    s.open(
        writable,
        "sql",
        "-- gridpnt: connection=admin\nUPDATE t SET a = 1;\nSET search_path = x",
    );
    let found = s.diagnostics(writable);
    assert_eq!(found[0]["severity"], 3, "{found:?}");
    assert!(found[0]["message"].as_str().unwrap().contains("asks you to confirm"));
    assert!(found[0]["message"].as_str().unwrap().contains("no WHERE"));
    assert_eq!(found[1]["severity"], 2);

    // A directive naming nothing that exists is pointed out where it is written.
    let unknown = "file:///unknown.sql";
    s.open(unknown, "sql", "-- gridpnt: connection=nope\nSELECT 1");
    let found = s.diagnostics(unknown);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["range"]["start"], json!({ "line": 0, "character": 23 }));

    // Editing re-checks; closing clears.
    s.replace(read_only, 2, "-- gridpnt: connection=work\nSELECT 1");
    assert!(s.diagnostics(read_only).is_empty());
    s.notify("textDocument/didClose", doc(read_only));
    assert!(s.diagnostics(read_only).is_empty());
    s.finish();
}

#[test]
fn commands_choose_a_documents_connection_and_dialect_for_the_session() {
    let dir = Dir::new("commands");
    let cache_file = dir.0.join("catalog-work.json");
    drop(sales_cache(cache_file.clone()));
    let server = LspServer::without_target()
        .with_connections(vec![configured("work", "postgres", false, Some(cache_file))], None);
    let mut s = Session::start(server);
    s.initialize(json!({}));
    let uri = "file:///q.sql";
    let text = "SELECT o. FROM main.sales.orders o";
    s.open(uri, "sql", text);
    assert!(s.diagnostics(uri).is_empty());
    // No connection yet, so no columns.
    assert!(labels(&s.result("textDocument/completion", at(uri, after(text, "o.", false)))).is_empty());

    let listed = s.result(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.useConnection", "arguments": [uri] }),
    );
    assert_eq!(listed["connections"], json!(["work"]));
    assert_eq!(listed["current"], Json::Null);
    let refused = s.call(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.useConnection", "arguments": [uri, "nope"] }),
    );
    assert_eq!(refused["error"]["code"], -32602);
    // Choosing answers the edit that would write the choice on the first
    // line, for an editor that offers to keep it.
    let chosen = s.result(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.useConnection", "arguments": [uri, "work"] }),
    );
    let start = json!({ "line": 0, "character": 0 });
    assert_eq!(
        chosen["directive"],
        json!({ "range": { "start": start, "end": start }, "newText": "-- gridpnt: connection=work\n" })
    );
    assert!(s.diagnostics(uri).is_empty());
    let completed = s.result("textDocument/completion", at(uri, after(text, "o.", false)));
    assert_eq!(labels(&completed), ["created_at", "order_id", "total"]);
    let listed = s.result(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.useConnection", "arguments": [uri] }),
    );
    assert_eq!(listed["current"], "work");

    // A dialect of another language keeps the connection, says so, and the
    // connection's guard still decides.
    let dialects = s.result(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.useDialect", "arguments": [uri] }),
    );
    assert!(
        dialects["dialects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == "cypher")
    );
    assert_eq!(dialects["current"], "postgres");
    let chosen = s.result(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.useDialect", "arguments": [uri, "cypher"] }),
    );
    assert_eq!(
        chosen["directive"]["newText"],
        "// gridpnt: connection=work dialect=cypher\n"
    );
    // Besides the note, only the Cypher parser speaks (it reads the SQL as
    // Cypher): no guard warning, since the read is still a read.
    let found = s.diagnostics(uri);
    let note = found
        .iter()
        .find(|d| d["code"] == "context")
        .unwrap_or_else(|| panic!("{found:?}"));
    assert_eq!(note["severity"], 3);
    assert!(
        note["message"]
            .as_str()
            .unwrap()
            .contains("connection `work` runs PostgreSQL")
    );
    assert!(
        found.iter().all(|d| d["code"] == "context" || d["code"] == "syntax"),
        "{found:?}"
    );
    s.finish();
}

#[test]
fn run_hands_the_statement_to_a_running_gridpnt_without_the_directive() {
    let dir = Dir::new("run");
    let running = dir.0.join("running");
    let (delivered, inbox) = mpsc::channel();
    let _listener = gridpnt::remote::listen_in(&running, "work", move |sql| delivered.send(sql).unwrap()).unwrap();
    let server = LspServer::without_target()
        .with_connections(
            vec![configured(
                "work",
                "postgres",
                false,
                Some(dir.0.join("catalog-work.json")),
            )],
            None,
        )
        .with_run_dir(running.clone());
    let mut s = Session::start(server);
    s.initialize(json!({}));
    let uri = "file:///run.sql";
    let text = "-- gridpnt: connection=work\nSELECT 1;\n\nSELECT 2\nFROM t;\nDROP TABLE t";
    s.open(uri, "sql", text);

    // One lens per statement, each running the statement it sits on.
    let lenses = s.result("textDocument/codeLens", doc(uri));
    let lenses = lenses.as_array().unwrap();
    assert_eq!(lenses.len(), 3);
    assert_eq!(lenses[1]["command"]["command"], "gridpnt.send");
    assert_eq!(lenses[1]["command"]["title"], "▶ Run on work");
    let arguments = lenses[1]["command"]["arguments"].clone();
    assert_eq!(arguments[1], json!({ "line": 3, "character": 0 }));
    let resolved = s.result(
        "codeLens/resolve",
        json!({ "range": lenses[1]["range"], "data": lenses[1]["data"] }),
    );
    assert_eq!(resolved["command"]["arguments"], arguments);

    let sent = s.result(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.send", "arguments": arguments }),
    );
    assert_eq!(sent, json!({ "sent": true, "connection": "work" }));
    assert_eq!(inbox.recv_timeout(Duration::from_secs(5)).unwrap(), "SELECT 2\nFROM t");

    // A range runs the text it covers, as a selection does, but never the
    // directive line.
    let selection = json!({ "start": { "line": 0, "character": 0 }, "end": after(text, "SELECT 1", false) });
    let sent = s.result(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.send", "arguments": [uri, selection] }),
    );
    assert_eq!(sent["sent"], true);
    assert_eq!(inbox.recv_timeout(Duration::from_secs(5)).unwrap(), "SELECT 1");
    // `run` is kept for executing (IFACE-008): the old name sends nothing
    // and says what replaced it.
    let old = s.call(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.run", "arguments": [uri, selection] }),
    );
    assert_eq!(old["error"]["message"], "`gridpnt.run` is now `gridpnt.send`");
    assert!(
        inbox.recv_timeout(Duration::from_millis(300)).is_err(),
        "the old name sent something"
    );
    let empty = json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 1, "character": 0 } });
    let nothing = s.call(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.send", "arguments": [uri, empty] }),
    );
    assert_eq!(nothing["error"]["message"], "there is nothing to run in the selection");

    // The receiving gridpnt's guard still decides.
    let refused = s.call(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.send", "arguments": [uri, after(text, "DROP", false)] }),
    );
    let reason = refused["error"]["message"].as_str().unwrap();
    assert!(reason.starts_with("refused (read-only)"), "{reason}");
    assert_eq!(
        refused["error"]["data"],
        json!({ "running": true, "connection": "work" })
    );
    assert!(inbox.recv_timeout(Duration::from_millis(200)).is_err());
    s.finish();

    // With nothing listening, the editor is told plainly, and a plugin
    // learns that no gridpnt is running, so it can offer to open one.
    let nobody = Dir::new("run-nobody");
    let mut s = Session::start(LspServer::without_target().with_run_dir(nobody.0.clone()));
    s.initialize(json!({}));
    s.open("file:///x.sql", "sql", "SELECT 1");
    let failed = s.call(
        "workspace/executeCommand",
        json!({ "command": "gridpnt.send", "arguments": ["file:///x.sql", { "line": 0, "character": 3 }] }),
    );
    let reason = failed["error"]["message"].as_str().unwrap();
    assert!(reason.contains("no running gridpnt"), "{reason}");
    assert!(reason.contains("does not run statements itself"), "{reason}");
    assert_eq!(failed["error"]["data"], json!({ "running": false, "connection": null }));
    s.finish();
}

/// Decode LSP's relative semantic tokens into `(line, start, text, type)`.
fn decode_tokens(text: &str, data: &[Json], legend: &[Json]) -> Vec<(usize, String, String)> {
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
            (line, piece, legend[n(3)].as_str().unwrap().to_string())
        })
        .collect()
}

#[test]
fn every_document_gets_folding_selection_tokens_and_an_outline() {
    let mut s = Session::start(LspServer::without_target());
    let capabilities = s.initialize(json!({}));
    let legend = capabilities["semanticTokensProvider"]["legend"]["tokenTypes"]
        .as_array()
        .unwrap()
        .clone();
    let uri = "file:///outline.sql";
    let text = "WITH recent AS (\n  SELECT id FROM t\n)\nSELECT *\nFROM recent;\n\n-- note one\n-- note two\nSELECT count(*) FROM t";
    s.open(uri, "sql", text);

    let symbols = s.result("textDocument/documentSymbol", doc(uri));
    let names: Vec<&str> = symbols
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["WITH recent AS (", "SELECT count(*) FROM t"]);
    assert_eq!(symbols[0]["children"][0]["name"], "recent");

    let folds = s.result("textDocument/foldingRange", doc(uri));
    let folds: Vec<(u64, u64, Option<&str>)> = folds
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["startLine"].as_u64().unwrap(),
                f["endLine"].as_u64().unwrap(),
                f["kind"].as_str(),
            )
        })
        .collect();
    assert!(folds.contains(&(0, 4, None)), "{folds:?}");
    assert!(folds.contains(&(0, 2, None)), "{folds:?}");
    assert!(folds.contains(&(6, 7, Some("comment"))), "{folds:?}");

    let tokens = s.result("textDocument/semanticTokens/full", doc(uri));
    let decoded = decode_tokens(text, tokens["data"].as_array().unwrap(), &legend);
    assert!(decoded.contains(&(0, "WITH".into(), "keyword".into())), "{decoded:?}");
    assert!(
        decoded.contains(&(6, "-- note one".into(), "comment".into())),
        "{decoded:?}"
    );
    assert!(decoded.contains(&(8, "count".into(), "function".into())), "{decoded:?}");
    let ranged = s.result(
        "textDocument/semanticTokens/range",
        json!({ "textDocument": { "uri": uri }, "range": { "start": { "line": 8, "character": 0 }, "end": { "line": 8, "character": 30 } } }),
    );
    let decoded = decode_tokens(text, ranged["data"].as_array().unwrap(), &legend);
    assert!(decoded.iter().all(|(line, _, _)| *line == 8), "{decoded:?}");

    let selection = s.result(
        "textDocument/selectionRange",
        json!({ "textDocument": { "uri": uri }, "positions": [after(text, "SELECT i", false)] }),
    );
    // The name, then the parsed clauses around it (`SELECT id`, the whole
    // `SELECT`), then the CTE's bracketed query, and on out.
    let first = &selection[0];
    assert_eq!(first["range"]["start"], json!({ "line": 1, "character": 9 }));
    assert_eq!(first["parent"]["range"]["start"], json!({ "line": 1, "character": 2 }));
    let mut starts = Vec::new();
    let mut at = first;
    while let Some(parent) = at.get("parent") {
        starts.push(parent["range"]["start"].clone());
        at = parent;
    }
    assert!(starts.contains(&json!({ "line": 0, "character": 15 })), "{starts:?}");

    // A language with no engine of its own yet still folds, outlines and
    // colours its comments and strings.
    let promql = "file:///metrics.promql";
    let text = "# range 1h\nrate(\n  http_requests_total{job=\"api\"}[5m]\n)\n\nup";
    s.open(promql, "", text);
    let symbols = s.result("textDocument/documentSymbol", doc(promql));
    let names: Vec<&str> = symbols
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["rate(", "up"]);
    let tokens = s.result("textDocument/semanticTokens/full", doc(promql));
    let decoded = decode_tokens(text, tokens["data"].as_array().unwrap(), &legend);
    assert!(
        decoded.contains(&(0, "# range 1h".into(), "comment".into())),
        "{decoded:?}"
    );
    assert!(decoded.contains(&(2, "\"api\"".into(), "string".into())), "{decoded:?}");
    // The query folds from its first line of code to its last.
    let folds = s.result("textDocument/foldingRange", doc(promql));
    assert_eq!(
        (folds[0]["startLine"].as_u64(), folds[0]["endLine"].as_u64()),
        (Some(1), Some(3))
    );
    s.finish();
}

/// The text of a signature's parameter, from the offsets sent for it in
/// UTF-16 units, the session's default.
fn parameter_text(signature: &Json, parameter: &Json) -> Option<String> {
    let label: Vec<u16> = signature["label"].as_str()?.encode_utf16().collect();
    let span = parameter["label"].as_array()?;
    let (start, end) = (span.first()?.as_u64()? as usize, span.get(1)?.as_u64()? as usize);
    (start < end && end <= label.len()).then(|| String::from_utf16_lossy(&label[start..end]))
}

#[test]
fn signature_parameters_are_sent_as_where_they_stand_in_the_label() {
    let mut s = Session::start(LspServer::without_target());
    s.initialize(json!({ "textDocument": { "signatureHelp": { "signatureInformation": {
        "parameterInformation": { "labelOffsetSupport": true }
    } } } }));
    // T-SQL's DATEADD: its third parameter, `date`, is also the start of
    // the first, `datepart`.
    let uri = "file:///dates.sql";
    let text = "-- gridpnt: dialect=tsql\nSELECT DATEADD(day, 1, ";
    s.open(uri, "", text);
    let help = s.result("textDocument/signatureHelp", at(uri, after(text, "1, ", false)));
    assert_eq!(help["activeParameter"], 2, "{help}");
    let signature = &help["signatures"][0];
    let named: Vec<Option<String>> = signature["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| parameter_text(signature, p))
        .collect();
    assert_eq!(
        named,
        [Some("datepart".into()), Some("number".into()), Some("date".into())],
        "{help}"
    );
    // Every engine that answers signature help sends its parameters so, in
    // the order they stand.
    for (uri, text, cursor) in [
        ("file:///a.sql", "SELECT replace(name, 'a', ", "'a', "),
        (
            "file:///b.kql",
            "StormEvents | extend d = datetime_diff('day', StartTime, ",
            "StartTime, ",
        ),
        ("file:///c.promql", "histogram_quantile(0.9, ", "0.9, "),
        ("file:///d.cypher", "RETURN substring('abc', 1", "'abc', "),
        ("file:///e.spl", "index=web | stats avg(kb) by host", "avg("),
        ("file:///f.redis", "HGETALL user:1", "HGETALL "),
        ("file:///g.esql", "FROM logs | EVAL x = ROUND(bytes, ", "bytes, "),
        ("file:///h.aql", "RETURN SUBSTRING('abc', 1, ", "1, "),
        ("file:///i.surql", "SELECT string::slice(name, 1, ", "1, "),
        (
            "file:///j.rq",
            "SELECT * WHERE { ?s ?p ?o FILTER(REGEX(?o, \"a\", ",
            "\"a\", ",
        ),
        ("file:///k.logql", "quantile_over_time(0.99, ", "0.99, "),
        ("file:///l.logsql", "error | stats quantile(0.9, ", "0.9, "),
        ("file:///m.mql", "db.orders.find({a: 1}, )", "{a: 1}, "),
    ] {
        s.open(uri, "", text);
        let help = s.result("textDocument/signatureHelp", at(uri, after(text, cursor, false)));
        let active = help["activeSignature"].as_u64().unwrap_or(0) as usize;
        let signature = &help["signatures"][active];
        let parameters = signature["parameters"]
            .as_array()
            .unwrap_or_else(|| panic!("{uri}: {help}"));
        assert!(!parameters.is_empty(), "{uri}: {help}");
        let mut end = 0;
        for parameter in parameters {
            let text = parameter_text(signature, parameter).unwrap_or_else(|| panic!("{uri}: {parameter}"));
            assert!(!text.trim().is_empty(), "{uri}: {help}");
            let span = parameter["label"].as_array().unwrap();
            let start = span[0].as_u64().unwrap() as usize;
            assert!(start >= end, "{uri}: parameters out of order in {help}");
            end = span[1].as_u64().unwrap() as usize;
        }
    }
    s.finish();
    // An editor that takes no offsets is sent each parameter's text.
    let mut s = Session::start(LspServer::without_target());
    s.initialize(json!({}));
    let uri = "file:///dates.sql";
    let text = "-- gridpnt: dialect=tsql\nSELECT DATEADD(day, 1, ";
    s.open(uri, "", text);
    let help = s.result("textDocument/signatureHelp", at(uri, after(text, "1, ", false)));
    assert_eq!(help["signatures"][0]["parameters"][2]["label"], "date", "{help}");
    s.finish();
}

#[test]
fn methods_with_nothing_to_answer_return_empty_results() {
    let mut s = Session::start(LspServer::without_target());
    s.initialize(json!({}));
    // Every language answers these somewhere, but not at a number in a
    // statement already laid out as its formatter would lay it out.
    let uri = "file:///q.cypher";
    s.open(uri, "", "RETURN 1");
    let here = at(uri, json!({ "line": 0, "character": 7 }));
    let range = json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 5 } });
    for (method, params, empty) in [
        ("textDocument/hover", here.clone(), Json::Null),
        ("textDocument/signatureHelp", here.clone(), Json::Null),
        ("textDocument/definition", here.clone(), json!([])),
        ("textDocument/references", here.clone(), json!([])),
        ("textDocument/documentHighlight", here.clone(), json!([])),
        ("textDocument/prepareRename", here.clone(), Json::Null),
        ("textDocument/formatting", doc(uri), json!([])),
        (
            "textDocument/inlayHint",
            json!({ "textDocument": { "uri": uri }, "range": range }),
            json!([]),
        ),
    ] {
        let answer = s.call(method, params);
        assert_eq!(answer["result"], empty, "{method}: {answer}");
    }
    let renamed = s.call(
        "textDocument/rename",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 0, "character": 7 }, "newName": "m" }),
    );
    assert_eq!(renamed["result"], Json::Null);
    // A document that is not open answers empty too.
    let completion = s.result(
        "textDocument/completion",
        at("file:///closed.sql", json!({ "line": 0, "character": 0 })),
    );
    assert_eq!(completion["items"], json!([]));
    s.finish();
}

#[test]
fn a_statement_in_another_language_is_offered_its_dialect_never_switched() {
    let mut s = Session::start(LspServer::without_target());
    s.initialize(json!({}));
    let uri = "file:///graph.sql";
    s.open(uri, "sql", "MATCH (n:Person) RETURN n.name");
    // Read as SQL, the guard does not know it.
    let found = s.diagnostics(uri);
    assert_eq!(found.len(), 1);
    let actions = s.result(
        "textDocument/codeAction",
        json!({ "textDocument": { "uri": uri }, "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } }, "context": { "diagnostics": [] } }),
    );
    let titles: Vec<&str> = actions
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Use Cypher for this document",
            "Write `// gridpnt: dialect=cypher` on the first line"
        ]
    );
    assert_eq!(
        actions[1]["edit"]["changes"][uri][0]["newText"],
        "// gridpnt: dialect=cypher\n"
    );
    // Taking the action re-checks the document as Cypher.
    let command = actions[0]["command"].clone();
    s.result(
        "workspace/executeCommand",
        json!({ "command": command["command"], "arguments": command["arguments"] }),
    );
    assert!(s.diagnostics(uri).is_empty());
    s.finish();
}

#[test]
fn workspace_symbols_search_the_catalogs_of_every_connection() {
    let dir = Dir::new("workspace-symbols");
    let work = dir.0.join("catalog-work.json");
    drop(sales_cache(work.clone()));
    let archive = dir.0.join("catalog-archive.json");
    let mut cache = CatalogCache::at(archive.clone());
    cache.put(&path(&["old"]), &[node("orders_2019", NodeKind::Table, "")]);
    drop(cache);
    let server = LspServer::without_target().with_connections(
        vec![
            configured("work", "postgres", false, Some(work)),
            configured("archive", "duckdb", false, Some(archive)),
        ],
        None,
    );
    let mut s = Session::start(server);
    s.initialize(json!({}));
    let found = s.result("workspace/symbol", json!({ "query": "ord" }));
    let found: Vec<(String, String, u64)> = found
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["name"].as_str().unwrap().to_string(),
                s["containerName"].as_str().unwrap().to_string(),
                s["kind"].as_u64().unwrap(),
            )
        })
        .collect();
    assert!(
        found.contains(&("orders".into(), "work: main.sales".into(), 5)),
        "{found:?}"
    );
    assert!(
        found.contains(&("order_id".into(), "work: main.sales.orders".into(), 8)),
        "{found:?}"
    );
    assert!(
        found.contains(&("orders_2019".into(), "archive: old".into(), 5)),
        "{found:?}"
    );
    let first = s.result("workspace/symbol", json!({ "query": "orders_2019" }));
    assert_eq!(first[0]["location"]["uri"], "gridpnt://catalog/archive/old/orders_2019");
    s.finish();
}

#[test]
fn describe_gives_a_catalog_objects_name_for_a_query_and_its_card() {
    let dir = Dir::new("describe");
    let work = dir.0.join("catalog-work.json");
    drop(sales_cache(work.clone()));
    let graph = dir.0.join("catalog-graph.json");
    let mut cache = CatalogCache::at(graph.clone());
    cache.put(&[], &[node("Person", NodeKind::Table, "label")]);
    drop(cache);
    let server = LspServer::without_target().with_connections(
        vec![
            configured("work", "postgres", false, Some(work)),
            configured("graph", "cypher", false, Some(graph)),
        ],
        None,
    );
    let mut s = Session::start(server);
    s.initialize(json!({}));
    let describe = |s: &mut Session, uri: &str| {
        s.call(
            "workspace/executeCommand",
            json!({ "command": "gridpnt.describe", "arguments": [uri] }),
        )
    };

    // What workspace symbols found opens as the name a query writes and
    // what the catalog holds.
    let found = s.result("workspace/symbol", json!({ "query": "orders" }));
    let orders = found
        .as_array()
        .unwrap()
        .iter()
        .find(|symbol| symbol["name"] == "orders")
        .unwrap_or_else(|| panic!("{found}"));
    let table = describe(&mut s, orders["location"]["uri"].as_str().unwrap())["result"].clone();
    assert_eq!(table["connection"], "work");
    assert_eq!(table["name"], "main.sales.orders");
    let card = table["markdown"].as_str().unwrap();
    assert!(card.starts_with("**table** `main.sales.orders`"), "{card}");
    assert!(card.contains("- `order_id`: `bigint`"), "{card}");

    // A column is written by its own name; so is anything outside SQL.
    let column = describe(&mut s, "gridpnt://catalog/work/main/sales/orders/total")["result"].clone();
    assert_eq!(column["name"], "total");
    assert!(column["markdown"].as_str().unwrap().contains("decimal(10,2)"));
    let label = describe(&mut s, "gridpnt://catalog/graph/Person")["result"].clone();
    assert_eq!(label["name"], "Person");

    // An object the cache does not hold is still named, and says so.
    let missing = describe(&mut s, "gridpnt://catalog/work/main/sales/refunds")["result"].clone();
    assert_eq!(missing["name"], "main.sales.refunds");
    assert!(
        missing["markdown"]
            .as_str()
            .unwrap()
            .contains("not in the cached catalog")
    );
    for wrong in ["gridpnt://catalog/nope/t", "gridpnt://catalog/work", "file:///work.sql"] {
        assert_eq!(describe(&mut s, wrong)["error"]["code"], -32602, "{wrong}");
    }
    s.finish();
}

#[test]
fn sqlite_lists_its_own_functions_for_completion_signatures_and_hover() {
    let db = TempDb::new(0);
    let sqlite = Sqlite::open(&db.path).unwrap();
    let server = LspServer::launched(
        "people.db",
        dialect::by_name("sqlite").unwrap(),
        false,
        Some(Box::new(sqlite)),
        CatalogCache::default(),
        true,
    );
    let mut s = Session::start(server);
    s.initialize(json!({}));
    let uri = "file:///people.sql";
    // `sqlite_version` is not in the built-in list: it can only come from
    // the engine's own.
    let text = "SELECT sqlite_v, substr(name, 2) FROM people";
    s.open(uri, "sql", text);
    let completed = s.result("textDocument/completion", at(uri, after(text, "sqlite_v", false)));
    let item = completed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "sqlite_version")
        .cloned()
        .unwrap_or_else(|| panic!("{completed}"));
    assert_eq!(item["kind"], 3);
    let resolved = s.result("completionItem/resolve", item);
    assert!(
        resolved["documentation"]["value"]
            .as_str()
            .unwrap()
            .contains("sqlite_version(")
    );

    let help = s.result(
        "textDocument/signatureHelp",
        at(uri, after(text, "substr(name, ", false)),
    );
    assert_eq!(help["activeParameter"], 1);
    let label = help["signatures"][help["activeSignature"].as_u64().unwrap() as usize]["label"]
        .as_str()
        .unwrap();
    assert!(label.starts_with("substr("), "{help}");

    let hover = s.result("textDocument/hover", at(uri, after(text, "subs", false)));
    assert!(
        hover["contents"]["value"].as_str().unwrap().contains("substr("),
        "{hover}"
    );
    s.finish();
}

/// A connection that answers a listing only when the test lets it.
struct Held {
    release: Mutex<mpsc::Receiver<()>>,
}

impl Backend for Held {
    fn label(&self) -> String {
        "held".into()
    }
    fn children(&mut self, _: &[String]) -> gridpnt::backend::Result<Vec<CatalogNode>> {
        let _ = self.release.lock().unwrap().recv_timeout(Duration::from_secs(10));
        Ok(vec![node("name", NodeKind::Column, "text")])
    }
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        Some(path.join("."))
    }
    fn query(&mut self, _: &str, _: &Limits) -> gridpnt::backend::Result<ResultSet> {
        Ok(ResultSet::default())
    }
    fn canceller(&self) -> Cancel {
        Box::new(|| {})
    }
}

#[test]
fn a_cancelled_request_answers_request_cancelled() {
    let (release, held) = mpsc::channel();
    let backend = Held {
        release: Mutex::new(held),
    };
    let release = Arc::new(Mutex::new(release));
    let mut s = Session::start(LspServer::new(Some(Box::new(backend)), CatalogCache::default()));
    let uri = "file:///held.sql";
    let text = "SELECT p. FROM people p";
    s.open(uri, "sql", text);
    // The completion waits for the held listing...
    let id = s.request("textDocument/completion", at(uri, after(text, "p.", false)));
    s.notify("$/cancelRequest", json!({ "id": id }));
    std::thread::sleep(Duration::from_millis(200));
    // ...and once the listing comes, the request is already cancelled.
    release.lock().unwrap().send(()).unwrap();
    let answer = s.answer(id);
    assert_eq!(answer["error"]["code"], -32800, "{answer}");
    // Later requests are answered as usual.
    let completed = s.result("textDocument/completion", at(uri, after(text, "p.", false)));
    assert_eq!(labels(&completed), ["name"]);
    s.finish();
}
