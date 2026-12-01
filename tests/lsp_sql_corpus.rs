//! The SQL engine over its corpus: every profile reads its valid queries
//! without an error, every procedural script reads piece by piece as the
//! server cuts it at each `;`, every prefix of every query reads quickly
//! and without a panic, nesting and size cannot exhaust a stack, and
//! formatting keeps every token, settles in one pass, and reads back
//! without an error. (EDIT-005, EDIT-009, D-052)

#[path = "common/sql_corpus.rs"]
mod corpus;

use std::time::{Duration, Instant};

use gridpnt::lsp::sql::{dialects, format, grammar, model};
use gridpnt::lsp::syntax::{Node, SyntaxKind};

const PROFILES: [&str; 11] = [
    "generic", "postgres", "mysql", "sqlite", "duckdb", "tsql", "oracle", "db2", "hana", "teradata", "firebird",
];

fn problems_in(id: &str, text: &str) -> Option<String> {
    let (tree, errors) = grammar::parse(text, dialects::profile(id));
    assert_eq!(tree.text(), text, "{id}: the tree lost text");
    let error_nodes = tree
        .nodes(0)
        .iter()
        .filter(|at| at.item.kind == SyntaxKind::ERROR)
        .count();
    if errors.is_empty() && error_nodes == 0 {
        return None;
    }
    let messages: Vec<String> = errors
        .iter()
        .map(|e| {
            format!(
                "{} at {:?} ({:?})",
                e.message,
                e.range,
                text.get(e.range.clone()).unwrap_or("")
            )
        })
        .collect();
    Some(format!("{id}: {text}\n    {}", messages.join("\n    ")))
}

#[test]
fn every_profile_reads_its_corpus_without_an_error() {
    let mut problems = Vec::new();
    let mut read = 0;
    for id in PROFILES {
        for text in corpus::for_profile(id) {
            read += 1;
            problems.extend(problems_in(id, text));
        }
    }
    assert!(
        problems.is_empty(),
        "{} of {read}:\n{}",
        problems.len(),
        problems.join("\n")
    );
    eprintln!("{read} corpus queries read without an error");
}

/// The statements of `text` as the server finds them in a document of the
/// dialect `id`: cut at every `;` the guard reads, so procedural code
/// arrives in pieces.
fn pieces(id: &str, text: &str) -> Vec<String> {
    let dialect = gridpnt::lsp::dialect::by_name(id).expect("a dialect");
    let context = gridpnt::lsp::context::Context {
        connection: None,
        dialect,
        directive: None,
        body_start: 0,
        chosen_by: "test",
        notes: Vec::new(),
    };
    gridpnt::lsp::analysis::analyze(text, &context, None)
        .statements
        .iter()
        .map(|s| s.text.to_string())
        .collect()
}

#[test]
fn every_script_reads_piece_by_piece_without_an_error() {
    let mut problems = Vec::new();
    let mut read = 0;
    for id in PROFILES {
        for script in corpus::scripts_for(id) {
            for piece in pieces(id, script) {
                read += 1;
                problems.extend(problems_in(id, &piece));
                // Every prefix of a piece reads too, as it is typed.
                let profile = dialects::profile(id);
                for (end, _) in piece.char_indices() {
                    let (tree, _) = grammar::parse(&piece[..end], profile);
                    assert_eq!(tree.text(), &piece[..end]);
                    grammar::expected_at_end(&piece[..end], profile);
                }
                // A piece the formatter takes keeps its tokens and settles.
                let (tree, errors) = grammar::parse(&piece, profile);
                if errors.is_empty() {
                    let once = format::format_statement(profile, &tree);
                    let (again, again_errors) = grammar::parse(&once, profile);
                    if !again_errors.is_empty() || tokens(&tree) != tokens(&again) {
                        problems.push(format!("{id}: formatting changed {piece:?}\n{once}"));
                    } else if format::format_statement(profile, &again) != once {
                        problems.push(format!("{id}: formatting {piece:?} again changed it"));
                    }
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} of {read}:\n{}",
        problems.len(),
        problems.join("\n")
    );
    eprintln!("{read} script statements read without an error");
}

/// The non-trivia tokens of a tree, keywords in upper case.
fn tokens(tree: &Node) -> Vec<String> {
    tree.tokens(0)
        .iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| t.item.text.to_string())
        .map(|t| if t.is_ascii() { t.to_ascii_uppercase() } else { t })
        .collect()
}

#[test]
fn formatting_keeps_every_token_and_settles_in_one_pass() {
    let mut problems = Vec::new();
    for id in PROFILES {
        let profile = dialects::profile(id);
        for text in corpus::for_profile(id) {
            let (tree, errors) = grammar::parse(text, profile);
            if !errors.is_empty() {
                continue;
            }
            let once = format::format_statement(profile, &tree);
            let (again_tree, again_errors) = grammar::parse(&once, profile);
            if !again_errors.is_empty() {
                problems.push(format!("{id}: formatting broke {text:?}\n{once}\n{again_errors:?}"));
                continue;
            }
            if tokens(&tree) != tokens(&again_tree) {
                problems.push(format!("{id}: formatting changed the tokens of {text:?}\n{once}"));
                continue;
            }
            let twice = format::format_statement(profile, &again_tree);
            if twice != once {
                problems.push(format!(
                    "{id}: formatting {text:?} again changed it\n{once}\n---\n{twice}"
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}

#[test]
fn every_prefix_of_every_query_reads_quickly() {
    let started = Instant::now();
    for id in PROFILES {
        let profile = dialects::profile(id);
        for text in corpus::for_profile(id) {
            for (end, _) in text.char_indices().chain([(text.len(), ' ')]) {
                let prefix = &text[..end];
                let (tree, _) = grammar::parse(prefix, profile);
                assert_eq!(tree.text(), prefix);
                // What completion asks at the end of the prefix.
                grammar::expected_at_end(prefix, profile);
            }
        }
    }
    // Twelve seconds a profile, for a debug build on a busy machine.
    assert!(
        started.elapsed() < Duration::from_secs(12 * PROFILES.len() as u64),
        "reading every prefix took {:?}",
        started.elapsed()
    );
    eprintln!("every prefix read in {:.2?}", started.elapsed());
}

/// Run `work` on a thread with a small stack, as a request might, so a
/// recursion that is not bounded shows as a crash here.
fn on_small_stack(work: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(work)
        .expect("a thread")
        .join()
        .expect("no stack overflow");
}

#[test]
fn nesting_is_capped_so_no_input_exhausts_a_stack() {
    on_small_stack(|| {
        for id in PROFILES {
            let profile = dialects::profile(id);
            // Deep enough that any recursion left uncapped would overflow
            // the small stack many times over.
            const DEEP: usize = 5_000;
            // Long chains that must stay flat rather than nest.
            const LONG: usize = 10_000;
            let cases = [
                format!("SELECT {}1{}", "(".repeat(DEEP), ")".repeat(DEEP)),
                format!("SELECT {}1", "(".repeat(DEEP)),
                format!("SELECT {}", "(SELECT ".repeat(DEEP)),
                format!("SELECT {}1", "- ".repeat(DEEP)),
                format!("SELECT {}1", "NOT ".repeat(DEEP)),
                format!("SELECT 1{}", " + 1".repeat(LONG)),
                format!("SELECT 1{}", " = 1 AND 1".repeat(LONG)),
                format!("SELECT a{}", "::int".repeat(LONG)),
                format!("SELECT a{}", "[1]".repeat(LONG)),
                format!("SELECT {}1{}", "f(".repeat(DEEP), ")".repeat(DEEP)),
                format!("SELECT {} 1 {}", "CASE WHEN 1 THEN".repeat(DEEP), "END ".repeat(DEEP)),
                format!("SELECT 1 {}", "UNION SELECT 1 ".repeat(LONG)),
                format!("SELECT * FROM t {}", "JOIN u ON 1 = 1 ".repeat(LONG)),
                format!("SELECT a IS NULL{}", " IS NULL".repeat(LONG)),
                format!("SELECT * FROM {}t{}", "(".repeat(DEEP), ")".repeat(DEEP)),
                format!("{}SELECT 1", "WITH a AS (".repeat(DEEP)),
                "[".repeat(DEEP),
                "{".repeat(DEEP),
            ];
            for text in &cases {
                let (tree, _) = grammar::parse(text, profile);
                assert_eq!(tree.text().len(), text.len(), "{id}");
                let depth = depth(&tree);
                let shown = &text[..40.min(text.len())];
                assert!(depth < 1_000, "{id}: a tree {depth} deep from {shown:?}");
                grammar::expected_at_end(text, profile);
                // What walks the tree recurses too: the model, the
                // formatter, and dropping it.
                model::build(&tree);
                format::format_statement(profile, &tree);
                drop(tree);
            }
        }
    });
}

fn depth(node: &Node) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(node, 1usize)];
    while let Some((node, at)) = stack.pop() {
        deepest = deepest.max(at);
        for child in node.children() {
            if let gridpnt::lsp::syntax::Element::Node(inner) = child {
                stack.push((inner, at + 1));
            }
        }
    }
    deepest
}

#[test]
fn a_two_mebibyte_statement_reads() {
    // Each read is bounded on its own, loosely, for a debug build on a
    // slow or busy machine.
    let read = |text: &str, id: &str| {
        let started = Instant::now();
        let (tree, errors) = grammar::parse(text, dialects::profile(id));
        let took = started.elapsed();
        assert_eq!(tree.len(), text.len(), "{id}");
        assert!(errors.is_empty(), "{id}: {:?}", errors.first());
        assert!(took < Duration::from_secs(30), "{id}: 2 MiB read in {took:?}");
        eprintln!("2 MiB statement, {id}: {took:.2?}");
    };
    let mut text = String::from("SELECT ");
    let mut i = 0;
    while text.len() < 2 * 1024 * 1024 {
        text.push_str(&format!("coalesce(t.col_{i}, 'x''y') AS c{i}, "));
        i += 1;
    }
    text.push_str("1 FROM t WHERE a = 1");
    for id in PROFILES {
        read(&text, id);
    }
    read(&format!("SELECT '{}'", "x".repeat(2 * 1024 * 1024)), "generic");
}
