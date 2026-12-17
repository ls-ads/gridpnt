//! Every dialect of every query language answers the language features
//! whose construct every language has (EDIT-005), through the protocol:
//! a document of two statements, one read and one the guard refuses, the
//! read split over two lines, gets
//!
//! - completion: items at the start of a statement;
//! - hover: something on the first word of the read;
//! - diagnostics: the refused statement flagged;
//! - formatting: an answer (a list of edits, empty when nothing changes);
//! - document symbols: one for each statement;
//! - folding: a range over the two-line read;
//! - semantic highlighting: tokens over the text.
//!
//! Signature help, definition, references, rename, code actions and code
//! lenses need constructs a language may not have (a function call, a
//! name bound and used again), so they are not checked here; the engines'
//! own tests and tests/lsp_features.rs cover them where they exist.

#[path = "common/samples.rs"]
mod samples;
#[path = "common/lsp_session.rs"]
mod session;

use gridpnt::cache::CatalogCache;
use gridpnt::lsp::{LspServer, dialect};
use serde_json::{Value as Json, json};
use session::Session;

/// The read, its last word moved to a second line so that it can fold.
fn two_lines(read: &str) -> String {
    match read.rfind(' ') {
        Some(at) => format!("{}\n  {}", &read[..at], &read[at + 1..]),
        None => format!("{read}\n"),
    }
}

#[test]
fn every_dialect_answers_the_features_every_language_has() {
    let mut problems = Vec::new();
    for d in dialect::DIALECTS {
        let read = two_lines(samples::read(d.language));
        let refused = samples::refused(d.language);
        let text = format!("{read}\n\n{refused}\n");
        let mut s = Session::start(LspServer::launched("work", d, false, None, CatalogCache::default(), false));
        let capabilities = s.initialize(json!({}));
        let uri = "file:///doc";
        s.open(uri, "", &text);
        let mut fail = |feature: &str, answer: &Json| problems.push(format!("{}: {feature}: {answer}", d.id));
        let document = json!({ "uri": uri });
        let at = |line: usize, character: usize| json!({ "textDocument": document, "position": { "line": line, "character": character } });

        let refused_line = text[..text.rfind(refused).unwrap()].matches('\n').count() as u64;
        let diagnostics = Json::Array(s.diagnostics(uri));
        let flagged = diagnostics
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["range"]["start"]["line"].as_u64() == Some(refused_line));
        if !flagged {
            fail("diagnostics", &diagnostics);
        }
        let completion = s.result("textDocument/completion", at(0, 0));
        let items = completion.get("items").unwrap_or(&completion);
        if items.as_array().is_none_or(Vec::is_empty) {
            fail("completion", &completion);
        }
        let hover = s.result("textDocument/hover", at(0, 1));
        if hover.is_null() {
            fail("hover", &hover);
        }
        let formatting = s.result("textDocument/formatting", json!({ "textDocument": document, "options": { "tabSize": 2, "insertSpaces": true } }));
        if !formatting.is_array() {
            fail("formatting", &formatting);
        }
        let symbols = s.result("textDocument/documentSymbol", json!({ "textDocument": document }));
        if symbols.as_array().is_none_or(|found| found.len() < 2) {
            fail("document symbols", &symbols);
        }
        let folds = s.result("textDocument/foldingRange", json!({ "textDocument": document }));
        let folds_read = folds
            .as_array()
            .is_some_and(|found| found.iter().any(|f| f["startLine"] == 0 && f["endLine"].as_u64() >= Some(1)));
        if !folds_read {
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
