//! The language server's speed in every language (EDIT-009): for each
//! dialect of every query language, completion with 100,000 tables in the
//! connection's catalog, and diagnostics after an edit in a document of
//! 5,000 lines.
//!
//! In a release build the targets themselves are held: completion under
//! 20 ms and diagnostics under 50 ms, each at the 95th percentile. A debug
//! build is many times slower, so there the bounds are loose and only a
//! few rounds run; CI runs this file in a release build. To see the
//! numbers:
//!
//! ```text
//! cargo test --release --test lsp_language_latency -- --nocapture
//! ```

#[path = "common/samples.rs"]
mod samples;
#[path = "common/lsp_session.rs"]
mod session;

use std::time::{Duration, Instant};

use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::guard::{self, QueryLanguage};
use gridpnt::lsp::{LspServer, dialect};
use serde_json::json;
use session::Session;

// Debug runs exercise each dialect with a small catalog and document.
// Release runs alone measure the complete EDIT-009 workload.
const TABLES: usize = if cfg!(debug_assertions) { 1_000 } else { 100_000 };
const STATEMENTS: usize = if cfg!(debug_assertions) { 100 } else { 1_000 };
const LINES: usize = STATEMENTS * 5;
const EDITS: usize = if cfg!(debug_assertions) { 4 } else { 20 };

/// The targets, held in a release build.
const COMPLETION_TARGET: Duration = Duration::from_millis(20);
const DIAGNOSTICS_TARGET: Duration = Duration::from_millis(50);

fn node(name: &str, kind: NodeKind) -> CatalogNode {
    CatalogNode {
        name: name.into(),
        kind,
        detail: String::new(),
        has_children: kind != NodeKind::Column,
    }
}

/// A catalog of tables at the top of the catalog, as most engines list them,
/// `t_000042` with two columns.
fn big_catalog() -> CatalogCache {
    let mut cache = CatalogCache::default();
    let tables: Vec<CatalogNode> = (0..TABLES)
        .map(|i| node(&format!("t_{i:06}"), NodeKind::Table))
        .collect();
    cache.put(&[], &tables);
    cache.put(
        &["t_000042".to_string()],
        &[node("id", NodeKind::Column), node("amount", NodeKind::Column)],
    );
    cache
}

fn percentile(times: &mut [Duration], percent: usize) -> Duration {
    times.sort();
    // Nearest rank. With 20 edits p95 is the 19th observation, not the maximum.
    times[(times.len() * percent).div_ceil(100) - 1]
}

#[test]
fn every_language_completes_and_rechecks_within_its_targets() {
    let release = !cfg!(debug_assertions);
    let rounds = if release { 20 } else { 2 };
    let (completion_bound, diagnostics_bound) = if release {
        (COMPLETION_TARGET, DIAGNOSTICS_TARGET)
    } else {
        (Duration::from_secs(10), Duration::from_secs(15))
    };
    let mut problems = Vec::new();
    for d in dialect::DIALECTS {
        let statement = samples::read(d.language);
        assert!(
            guard::classify_in(d.language, statement).allowed_read_only(),
            "{}: the guard refuses the sample {statement:?}",
            d.id
        );
        let mut s = Session::start(LspServer::launched("big", d, false, None, big_catalog(), false));
        s.initialize(json!({}));

        // Blank lines alone do not separate SQL, Cypher or CQL statements.
        // Keep each edit local to one real statement in a five-line block.
        let terminator = match d.language {
            QueryLanguage::Sql | QueryLanguage::Solr | QueryLanguage::Cypher | QueryLanguage::Cql => ";",
            _ => "",
        };
        let mut text = String::new();
        for _ in 0..STATEMENTS {
            text.push_str(statement);
            text.push_str(terminator);
            text.push_str("\n\n\n\n\n");
        }
        assert!(text.lines().count() >= LINES);
        let uri = "file:///big";
        s.open(uri, "", &text);
        s.diagnostics(uri);

        // Completion at the start of the last statement, then at its end.
        // The first request may wait for the catalog's index.
        let last_line = (STATEMENTS - 1) * 5;
        let places = [
            json!({ "line": last_line, "character": 0 }),
            json!({ "line": last_line, "character": statement.len() }),
        ];
        let first = Instant::now();
        s.result(
            "textDocument/completion",
            json!({ "textDocument": { "uri": uri }, "position": places[0] }),
        );
        let warm_up = first.elapsed();
        let mut completions = Vec::new();
        for _ in 0..rounds {
            for place in &places {
                let started = Instant::now();
                s.result(
                    "textDocument/completion",
                    json!({ "textDocument": { "uri": uri }, "position": place }),
                );
                completions.push(started.elapsed());
            }
        }

        // An edit on one statement's line, then put back, each followed by
        // its diagnostics for that version.
        let mut rechecks = Vec::new();
        for edit in 0..EDITS {
            let line = ((edit / 2 * 97) % STATEMENTS) * 5;
            let (range, new_text) = if edit % 2 == 0 {
                (
                    json!({ "start": { "line": line, "character": 0 }, "end": { "line": line, "character": 0 } }),
                    "x",
                )
            } else {
                (
                    json!({ "start": { "line": line, "character": 0 }, "end": { "line": line, "character": 1 } }),
                    "",
                )
            };
            let version = 2 + edit as i64;
            let started = Instant::now();
            s.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": version },
                    "contentChanges": [{ "range": range, "text": new_text }]
                }),
            );
            s.wait(|m| {
                m["method"] == "textDocument/publishDiagnostics"
                    && m["params"]["uri"] == uri
                    && m["params"]["version"] == version
            });
            rechecks.push(started.elapsed());
        }
        s.finish();

        let completion = percentile(&mut completions, 95);
        let diagnostics = percentile(&mut rechecks, 95);
        eprintln!(
            "{:<16} completion p95 {completion:>10.2?} (first {warm_up:.2?})  diagnostics p95 {diagnostics:>10.2?}",
            d.id
        );
        if completion >= completion_bound {
            problems.push(format!("{}: completion p95 {completion:.2?}", d.id));
        }
        if diagnostics >= diagnostics_bound {
            problems.push(format!("{}: diagnostics p95 {diagnostics:.2?}", d.id));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
