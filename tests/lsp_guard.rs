//! The guard's verdict reaches the editor in every language (EDIT-007): a
//! statement the document's connection would refuse is published as a
//! diagnostic, from the classifier that gates execution, in every dialect
//! of every query language; and on a connection with writes on, a write is
//! flagged as one an agent would be refused, since `gridpnt mcp` never
//! writes (AGENT-002).

#[path = "common/samples.rs"]
mod samples;
#[path = "common/lsp_session.rs"]
mod session;

use gridpnt::cache::CatalogCache;
use gridpnt::guard::{self, Kind};
use gridpnt::lsp::{LspServer, dialect};
use serde_json::{Value as Json, json};
use session::Session;

/// The guard's own codes for a statement it would not run.
const REFUSAL_CODES: [&str; 5] = ["write", "ddl", "session", "multiple", "unknown"];

/// The diagnostics a document holding only `text` gets, launched for the
/// connection `work` in `dialect_id`, with writes on or off.
fn published(dialect_id: &str, text: &str, write: bool) -> Vec<Json> {
    let dialect = dialect::by_name(dialect_id).unwrap();
    let server = LspServer::launched("work", dialect, write, None, CatalogCache::default(), false);
    let mut s = Session::start(server);
    s.initialize(json!({}));
    let uri = "file:///doc";
    s.open(uri, "", text);
    let found = s.diagnostics(uri);
    s.finish();
    found
}

/// The guard diagnostic among `found`, if there is one.
fn guard_diagnostic(found: &[Json]) -> Option<&Json> {
    found
        .iter()
        .find(|d| d["code"].as_str().is_some_and(|code| REFUSAL_CODES.contains(&code)))
}

#[test]
fn a_refused_statement_is_flagged_in_every_dialect_of_every_language() {
    let mut problems = Vec::new();
    for d in dialect::DIALECTS {
        let text = samples::refused(d.language);
        let verdict = guard::classify_in(d.language, text);
        assert!(
            !verdict.allowed_read_only(),
            "{}: the guard allows the sample {text:?}",
            d.id
        );
        let found = published(d.id, text, false);
        match guard_diagnostic(&found) {
            None => problems.push(format!("{}: no guard diagnostic for {text:?}: {found:?}", d.id)),
            Some(diagnostic) => {
                let message = diagnostic["message"].as_str().unwrap_or_default();
                if diagnostic["severity"] != 2 || !message.starts_with("refused") || !message.contains(&verdict.reason)
                {
                    problems.push(format!("{}: {diagnostic}", d.id));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn a_write_on_a_write_enabled_connection_says_an_agent_is_refused_it() {
    let mut checked = 0;
    let mut problems = Vec::new();
    for d in dialect::DIALECTS {
        let text = samples::refused(d.language);
        if !matches!(guard::classify_in(d.language, text).kind, Kind::Write | Kind::Ddl) {
            continue;
        }
        checked += 1;
        let found = published(d.id, text, true);
        match guard_diagnostic(&found) {
            None => problems.push(format!("{}: no guard diagnostic for {text:?}: {found:?}", d.id)),
            Some(diagnostic) => {
                let message = diagnostic["message"].as_str().unwrap_or_default();
                // Information: the person may run it, after confirming.
                if diagnostic["severity"] != 3
                    || !message.contains("asks you to confirm")
                    || !message.contains("MCP agents cannot execute writes")
                {
                    problems.push(format!("{}: {diagnostic}", d.id));
                }
            }
        }
    }
    assert!(checked > 10, "only {checked} dialects have a write sample");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
