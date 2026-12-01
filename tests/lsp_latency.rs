//! The language server's speed (EDIT-009): completion over a 100,000-table
//! catalog, and diagnostics after editing a file of 5,000 lines.
//!
//! The targets are 20 ms (p95) and 50 ms. The bounds asserted here are far
//! looser, so a slow CI machine running a debug build does not fail; the
//! numbers measured are printed for the record. To see them:
//!
//! ```text
//! cargo test --release --test lsp_latency -- --nocapture
//! ```

#[path = "common/dir.rs"]
mod dir;
#[path = "common/lsp_session.rs"]
mod session;

use std::time::{Duration, Instant};

use dir::Dir;
use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::LspServer;
use serde_json::json;
use session::Session;

const TABLES: usize = 100_000;
const STATEMENTS: usize = 1_000;
const LINES_PER_STATEMENT: usize = 5;
const EDITS: usize = 40;

fn node(name: &str, kind: NodeKind) -> CatalogNode {
    CatalogNode {
        name: name.into(),
        kind,
        detail: String::new(),
        has_children: kind != NodeKind::Column,
    }
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

fn percentile(sorted: &[Duration], percent: usize) -> Duration {
    sorted[(sorted.len() * percent / 100).min(sorted.len() - 1)]
}

fn report(what: &str, times: &mut [Duration]) -> Duration {
    times.sort();
    let p95 = percentile(times, 95);
    eprintln!(
        "{what}: n={} p50={:.2?} p95={p95:.2?} max={:.2?}",
        times.len(),
        percentile(times, 50),
        times[times.len() - 1]
    );
    p95
}

#[test]
fn completion_over_100000_tables_and_diagnostics_over_5000_lines() {
    let dir = Dir::new("latency");
    let mut cache = CatalogCache::at(dir.0.join("catalog-big.json"));
    cache.put(&[], &[node("main", NodeKind::Catalog)]);
    cache.put(&path(&["main"]), &[node("big", NodeKind::Schema)]);
    let tables: Vec<CatalogNode> = (0..TABLES)
        .map(|i| node(&format!("t_{i:06}"), NodeKind::Table))
        .collect();
    cache.put(&path(&["main", "big"]), &tables);
    cache.put(
        &path(&["main", "big", "t_000042"]),
        &[node("id", NodeKind::Column), node("amount", NodeKind::Column)],
    );
    let mut s = Session::start(LspServer::new(None, cache));
    s.initialize(json!({}));

    // One line per case: prefixes inside the sorted run, substrings and
    // subsequences that need a scan, no match at all, a schema of 100,000
    // to list, and columns of an aliased table.
    let cases = [
        "SELECT * FROM t_0420",
        "SELECT * FROM t_9",
        "SELECT * FROM _4242",
        "SELECT * FROM t9x",
        "SELECT * FROM zzz",
        "SELECT * FROM main.big.",
        "SELECT * FROM main.big.t_07",
        "SELECT * FROM main.big._555",
        "SELECT x.am FROM main.big.t_000042 x",
    ];
    let mut text = String::new();
    let mut positions = Vec::new();
    for (line, case) in cases.iter().enumerate() {
        let character = if case.contains(" x") {
            "SELECT x.am".len()
        } else {
            case.len()
        };
        positions.push(json!({ "line": line, "character": character }));
        text.push_str(case);
        text.push_str(";\n");
    }
    let uri = "file:///big.sql";
    s.open(uri, "sql", &text);
    // The first request waits for the index to be built in the background.
    let started = Instant::now();
    s.result(
        "textDocument/completion",
        json!({ "textDocument": { "uri": uri }, "position": positions[0] }),
    );
    eprintln!("first completion, index built meanwhile: {:.2?}", started.elapsed());

    let mut times = Vec::new();
    let mut by_case: Vec<Vec<Duration>> = vec![Vec::new(); cases.len()];
    // Fewer rounds in a debug build, which is many times slower.
    let rounds = if cfg!(debug_assertions) { 5 } else { 20 };
    for _ in 0..rounds {
        for (case, position) in positions.iter().enumerate() {
            let started = Instant::now();
            let answer = s.result(
                "textDocument/completion",
                json!({ "textDocument": { "uri": uri }, "position": position }),
            );
            let took = started.elapsed();
            times.push(took);
            by_case[case].push(took);
            assert!(answer["items"].as_array().unwrap().len() <= 200);
        }
    }
    // Which kind of lookup costs what, for whoever tunes the index.
    for (case, durations) in cases.iter().zip(&mut by_case) {
        durations.sort();
        eprintln!(
            "  {case:<40} p50={:.2?} max={:.2?}",
            percentile(durations, 50),
            durations[durations.len() - 1]
        );
    }
    let answer = s.result(
        "textDocument/completion",
        json!({ "textDocument": { "uri": uri }, "position": positions[5] }),
    );
    assert_eq!(answer["isIncomplete"], true);
    assert_eq!(answer["items"][0]["label"], "t_000000");
    let answer = s.result(
        "textDocument/completion",
        json!({ "textDocument": { "uri": uri }, "position": positions[8] }),
    );
    assert_eq!(answer["items"][0]["label"], "amount");
    let p95 = report("completion with 100,000 tables", &mut times);
    assert!(p95 < Duration::from_secs(10), "completion p95 {p95:?}");

    // Diagnostics: 1,000 five-line statements. Each edit turns one into a
    // DELETE (a warning in read-only mode), or back. They name the columns
    // the catalog lists for `t_000042`, so none is reported unknown.
    let mut big = String::new();
    for i in 0..STATEMENTS {
        big.push_str(&format!(
            "SELECT id,\n       amount\nFROM t_{i:06}\nWHERE id = {i}\n  AND amount > 0;\n"
        ));
    }
    assert_eq!(big.lines().count(), STATEMENTS * LINES_PER_STATEMENT);
    let doc = "file:///five-thousand-lines.sql";
    s.open(doc, "sql", &big);
    assert!(s.diagnostics(doc).is_empty());
    let mut deletes = std::collections::BTreeSet::new();
    let mut times = Vec::new();
    for edit in 0..EDITS {
        let statement = (edit / 2 * 97) % STATEMENTS;
        let line = statement * LINES_PER_STATEMENT;
        let (old, new) = if deletes.insert(statement) {
            ("SELECT", "DELETE")
        } else {
            deletes.remove(&statement);
            ("DELETE", "SELECT")
        };
        let version = 2 + edit as i64;
        let started = Instant::now();
        s.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": doc, "version": version },
                "contentChanges": [{
                    "range": { "start": { "line": line, "character": 0 }, "end": { "line": line, "character": old.len() } },
                    "text": new
                }]
            }),
        );
        let published = s.wait(|m| {
            m["method"] == "textDocument/publishDiagnostics"
                && m["params"]["uri"] == doc
                && m["params"]["version"] == version
        });
        times.push(started.elapsed());
        let warnings = published["params"]["diagnostics"].as_array().unwrap().len();
        assert_eq!(warnings, deletes.len(), "after edit {edit}");
    }
    let p95 = report("diagnostics after an edit in 5,000 lines", &mut times);
    assert!(p95 < Duration::from_secs(15), "diagnostics p95 {p95:?}");
    s.finish();
}
