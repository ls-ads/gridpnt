//! Each dialect exercises a real completion site, hover target, outline,
//! folding, formatting and highlighting through the editor protocol (EDIT-005).
//! The guard's refusal and severity are tested separately in lsp_guard.
//! A cell range and a Redis command each occupy one line. SQL statements
//! need terminators to separate them. JSON outlines describe properties,
//! which need not have a one-to-one correspondence with statements.

#[path = "common/samples.rs"]
mod samples;
#[path = "common/lsp_session.rs"]
mod session;

use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::guard::QueryLanguage;
use gridpnt::lsp::{LspServer, dialect};
use serde_json::{Value as Json, json};
use session::Session;

fn catalog() -> CatalogCache {
    let mut cache = CatalogCache::default();
    let tables: Vec<_> = [
        "t_000042",
        "Sheet1",
        "Account",
        "cpu",
        "people",
        "person",
        "StormEvents",
    ]
    .into_iter()
    .map(|name| CatalogNode {
        name: name.to_string(),
        kind: NodeKind::Table,
        detail: "fixture".into(),
        has_children: true,
    })
    .collect();
    cache.put(&[], &tables);
    cache
}

/// The read, completion offset and hover target on its first line.
fn fixture(language: QueryLanguage) -> (String, usize, usize) {
    use QueryLanguage::*;
    let read = samples::read(language);
    let (text, completion, hover) = match language {
        Sql | Cql | PartiQl | Solr => ("SELECT id FROM t_000042\nWHERE id = 1", 0, "t_000042"),
        Soql => ("SELECT Id FROM Account\nWHERE Id != null", 0, "Account"),
        InfluxQl => ("SELECT mean(value)\nFROM cpu", 0, "mean"),
        Mql => ("db.people.find({\n})", 3, "db"),
        Kql => ("StormEvents | take\n10", 0, "take"),
        Spl => ("search index=main | stats count\nby host", 0, "count"),
        PromQl => ("rate(\nhttp_requests_total[5m])", 0, "rate"),
        LogsQl => ("error | limit\n10", 0, "limit"),
        A1 | Redis => (read, 0, ""),
        _ => {
            let (left, right) = read.rsplit_once(' ').unwrap();
            let property = usize::from(read.starts_with('{') && language != LogQl) * 2;
            return (format!("{left}\n  {right}"), property, 1);
        }
    };
    (text.into(), completion, text.find(hover).unwrap() + 1)
}

#[test]
fn every_dialect_answers_the_features_every_language_has() {
    let mut problems = Vec::new();
    for d in dialect::DIALECTS {
        let (text, completion_at, hover_at) = fixture(d.language);
        let mut s = Session::start(LspServer::launched("work", d, false, None, catalog(), false));
        let capabilities = s.initialize(json!({}));
        let uri = "file:///doc";
        s.open(uri, "", &text);
        let mut fail = |feature: &str, answer: &Json| problems.push(format!("{}: {feature}: {answer}", d.id));
        let document = json!({ "uri": uri });
        let at =
            |character: usize| json!({ "textDocument": document, "position": { "line": 0, "character": character } });
        for diagnostic in s.diagnostics(uri) {
            if diagnostic["severity"] == 1 || diagnostic["message"].as_str().is_some_and(|m| m.starts_with("refused")) {
                fail("diagnostics", &diagnostic);
            }
        }
        let completion = s.result("textDocument/completion", at(completion_at));
        let items = completion.get("items").unwrap_or(&completion);
        if items.as_array().is_none_or(Vec::is_empty) {
            fail("completion", &completion);
        }
        let hover = s.result("textDocument/hover", at(hover_at));
        if hover["contents"].is_null() {
            fail("hover", &hover);
        }
        let formatting = s.result(
            "textDocument/formatting",
            json!({ "textDocument": document, "options": { "tabSize": 2, "insertSpaces": true } }),
        );
        if !formatting.is_array() {
            fail("formatting", &formatting);
        }
        let symbols = s.result("textDocument/documentSymbol", json!({ "textDocument": document }));
        if symbols.as_array().is_none_or(Vec::is_empty) {
            fail("document symbols", &symbols);
        }
        let folds = s.result("textDocument/foldingRange", json!({ "textDocument": document }));
        if folds.as_array().is_none_or(|found| {
            if text.contains('\n') {
                !found.iter().any(|f| f["startLine"] == 0 && f["endLine"] == 1)
            } else {
                !found.is_empty()
            }
        }) {
            fail("folding", &folds);
        }
        let tokens = s.result("textDocument/semanticTokens/full", json!({ "textDocument": document }));
        if tokens["data"].as_array().is_none_or(Vec::is_empty) {
            fail("semantic tokens", &tokens);
        }
        for provider in [
            "completionProvider",
            "hoverProvider",
            "documentFormattingProvider",
            "documentSymbolProvider",
            "foldingRangeProvider",
            "semanticTokensProvider",
        ] {
            if capabilities[provider].is_null() || capabilities[provider] == false {
                fail(provider, &capabilities[provider]);
            }
        }
        s.finish();
    }
    assert!(problems.is_empty(), "{} gaps:\n{}", problems.len(), problems.join("\n"));
}
