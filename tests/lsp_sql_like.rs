//! The SQL engine over the SQL-like languages and the stores with a SQL of
//! their own: Druid, Pinot, Dremio, QuestDB, TDengine, SQL++, Cosmos DB
//! SQL, CQL, PartiQL, InfluxQL, SOQL, Solr, OpenSearch and DataFusion.
//!
//! First each profile over its corpus: read without an error, every prefix
//! quickly and without a panic, nesting and size bounded, formatting that
//! keeps every token and settles in one pass. Then each dialect's own
//! features, fixture by fixture: a document with a cursor (`‸`), over a
//! small catalog, and what each request answers. (EDIT-005, EDIT-008,
//! EDIT-009, D-052)

#[path = "common/sql_like_corpus.rs"]
mod corpus;
#[path = "common/timing.rs"]
mod timing;

use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::analysis::{self, Analysis};
use gridpnt::lsp::catalog::{Source, View};
use gridpnt::lsp::context::{ConnectionInfo, Context};
use gridpnt::lsp::dialect;
use gridpnt::lsp::document::Document;
use gridpnt::lsp::features::TokenType;
use gridpnt::lsp::service::{self, Cancel, Diagnostic, Edit, LanguageService, Query, Severity};
use gridpnt::lsp::sql::{dialects, format, grammar, model};
use gridpnt::lsp::syntax::{Node, SyntaxKind};

// ---------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------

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
    for id in corpus::PROFILES {
        assert_eq!(dialects::profile(id).id, *id, "{id} has a profile of its own");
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
    let mut formatted = 0;
    for id in corpus::PROFILES {
        let profile = dialects::profile(id);
        for text in corpus::for_profile(id) {
            let (tree, errors) = grammar::parse(text, profile);
            if !errors.is_empty() {
                continue;
            }
            let once = format::format_statement(profile, &tree);
            formatted += usize::from(once != *text);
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
    eprintln!("{formatted} corpus queries reformatted");
}

#[test]
fn every_prefix_of_every_query_reads_quickly() {
    for id in corpus::PROFILES {
        let profile = dialects::profile(id);
        timing::read_every_prefix(id, corpus::for_profile(id), |prefix| {
            let (tree, _) = grammar::parse(prefix, profile);
            assert_eq!(tree.text(), prefix);
            // What completion asks at the end of the prefix.
            grammar::expected_at_end(prefix, profile);
        });
    }
}

/// Run `work` for every profile, each on a thread of its own with a small
/// stack, as a request might: a recursion that is not bounded shows as a
/// crash, and the profiles take turns no longer than the slowest.
fn each_profile_on_a_small_stack(work: fn(&'static str)) {
    let threads: Vec<_> = corpus::PROFILES
        .iter()
        .map(|id| {
            std::thread::Builder::new()
                .stack_size(1024 * 1024)
                .spawn(move || work(id))
                .expect("a thread")
        })
        .collect();
    for thread in threads {
        thread.join().expect("no stack overflow");
    }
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
fn nesting_is_capped_so_no_input_exhausts_a_stack() {
    each_profile_on_a_small_stack(|id| {
        let profile = dialects::profile(id);
        const DEEP: usize = 5_000;
        const LONG: usize = 10_000;
        let cases = [
            format!("SELECT {}1{}", "(".repeat(DEEP), ")".repeat(DEEP)),
            format!("SELECT {}1", "(".repeat(DEEP)),
            format!("SELECT {}", "(SELECT ".repeat(DEEP)),
            format!("SELECT {}1", "- ".repeat(DEEP)),
            format!("SELECT {}1", "NOT ".repeat(DEEP)),
            format!("SELECT 1{}", " + 1".repeat(LONG)),
            format!("SELECT 1{}", " = 1 AND 1".repeat(LONG)),
            format!("SELECT a{}", ".b".repeat(LONG)),
            format!("SELECT a{}", "[1]".repeat(LONG)),
            format!("SELECT {}1{}", "f(".repeat(DEEP), ")".repeat(DEEP)),
            format!("SELECT {} 1 {}", "CASE WHEN 1 THEN".repeat(DEEP), "END ".repeat(DEEP)),
            format!("SELECT 1 {}", "UNION SELECT 1 ".repeat(LONG)),
            format!("SELECT * FROM t {}", "JOIN u ON 1 = 1 ".repeat(LONG)),
            format!("SELECT * FROM t WHERE {}", "a IN (".repeat(DEEP)),
            format!("SELECT * FROM {}t{}", "(".repeat(DEEP), ")".repeat(DEEP)),
            format!("{}SELECT 1", "WITH a AS (".repeat(DEEP)),
            format!("SELECT {}", "ANY x IN y SATISFIES ".repeat(DEEP)),
            format!("SELECT {}", "ARRAY x FOR x IN ".repeat(DEEP)),
            format!("SELECT {}", "TYPEOF a WHEN b THEN ".repeat(DEEP)),
            format!("SELECT {}", "<<".repeat(DEEP)),
            format!("SELECT * FROM t WHERE a =~ {}", "/x/ OR a =~ ".repeat(LONG)),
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
            model::build(&tree);
            format::format_statement(profile, &tree);
            drop(tree);
        }
    });
}

/// A statement of 2 MiB (a quarter of that in a debug build, see
/// `timing::HUGE`) reads without an error in every dialect, and reading
/// grows linearly with its length: a sixteenth of it, read sixteen times,
/// takes about as long. The dialects take turns, so that each is timed
/// beside its own reads rather than thirteen others.
#[test]
fn a_two_mebibyte_statement_reads() {
    let read = |text: &str, id: &str| {
        let (tree, errors) = grammar::parse(text, dialects::profile(id));
        assert_eq!(tree.len(), text.len(), "{id}");
        assert!(errors.is_empty(), "{id}: {:?}", errors.first());
    };
    // Nothing every one of these dialects does not take: no alias with
    // `AS` (SOQL), no qualified column (CQL).
    let statement = |size: usize| {
        let mut text = String::from("SELECT ");
        let mut i = 0;
        while text.len() < size {
            text.push_str(&format!("max(col_{i}), "));
            i += 1;
        }
        text.push_str("min(col) FROM t WHERE a = 1");
        text
    };
    let (small, huge) = (statement(timing::HUGE / 16), statement(timing::HUGE));
    for id in corpus::PROFILES {
        let what = format!("{id}, a statement of {} bytes", huge.len());
        timing::assert_linear(&what, 16, || read(&small, id), || read(&huge, id));
    }
}

// ---------------------------------------------------------------------------
// Fixtures: a document with a cursor, over a small catalog
// ---------------------------------------------------------------------------

const CURSOR: char = '‸';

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

/// One entry of a catalog listing: name, kind and detail.
type Entry<'a> = (&'a str, NodeKind, &'a str);

/// A catalog from `(path, [(name, kind, detail)])` listings.
fn catalog(listings: &[(&[&str], &[Entry<'_>])]) -> CatalogCache {
    let mut cache = CatalogCache::default();
    for (at, nodes) in listings {
        let nodes: Vec<CatalogNode> = nodes.iter().map(|(n, k, d)| node(n, *k, d)).collect();
        cache.put(&path(at), &nodes);
    }
    cache
}

use NodeKind::{Catalog as Cat, Column as Col, Schema as Sch, Table as Tab};

#[test]
fn flat_catalogs_complete_a_late_root_name_once_and_cap_broad_matches() {
    let nodes: Vec<_> = (0..1_000).map(|n| node(&format!("sensor{n:04}"), Tab, "")).collect();
    for dialect in ["influxql", "soql", "solr"] {
        let catalog = || {
            let mut cache = CatalogCache::default();
            cache.put(&[], &nodes);
            cache
        };
        let d = doc(dialect, "SELECT id FROM sensor0999‸", Some(catalog()));
        assert_eq!(
            d.labels().iter().filter(|s| s.as_str() == "sensor0999").count(),
            1,
            "{dialect}"
        );
        let d = doc(dialect, "SELECT id FROM sensor‸", Some(catalog()));
        let list = d.service().completion(&d.q(), d.at);
        assert!(list.incomplete, "{dialect}");
        assert!(list.items.iter().any(|item| item.label == "sensor0000"), "{dialect}");
        assert!(list.items.len() <= 200, "{dialect}");
    }
}

struct Doc {
    document: Document,
    context: Context,
    analysis: Analysis,
    view: View,
    cancel: Cancel,
    at: usize,
}

/// A document in `dialect` from `marked`, its cursor at `‸`, connected to
/// `catalog` when there is one.
fn doc(dialect_id: &str, marked: &str, catalog: Option<CatalogCache>) -> Doc {
    let at = marked.find(CURSOR).unwrap_or(marked.len());
    let text = marked.replacen(CURSOR, "", 1);
    let dialect = dialect::by_name(dialect_id).expect("a dialect");
    let connection = catalog.as_ref().map(|_| ConnectionInfo {
        name: "test".into(),
        dialect,
        write: false,
        store: None,
    });
    let context = Context {
        connection,
        dialect,
        directive: None,
        body_start: 0,
        chosen_by: "test",
        notes: Vec::new(),
    };
    let analysis = analysis::analyze(&text, &context, None);
    let view = match catalog {
        Some(cache) => Source::new("test", dialect, cache, None, true).view(),
        None => View::empty(),
    };
    Doc {
        document: Document::new("file:///t.sql", "sql", 1, text),
        context,
        analysis,
        view,
        cancel: Cancel::default(),
        at,
    }
}

impl Doc {
    fn q(&self) -> Query<'_> {
        Query {
            document: &self.document,
            analysis: &self.analysis,
            context: &self.context,
            catalog: &self.view,
            cancel: &self.cancel,
        }
    }

    fn service(&self) -> &'static dyn LanguageService {
        service::for_dialect(self.context.dialect)
    }

    fn text(&self) -> &str {
        &self.document.text
    }

    fn labels(&self) -> Vec<String> {
        self.service()
            .completion(&self.q(), self.at)
            .items
            .into_iter()
            .map(|item| item.label)
            .collect()
    }

    fn has(&self, label: &str) -> bool {
        self.labels().iter().any(|l| l == label)
    }

    fn hover(&self) -> String {
        self.service()
            .hover(&self.q(), self.at)
            .map(|h| h.markdown)
            .unwrap_or_default()
    }

    fn diagnostics(&self) -> Vec<(Severity, String)> {
        self.service()
            .diagnostics(&self.q())
            .into_iter()
            .map(|d: Diagnostic| (d.severity, d.message))
            .collect()
    }

    fn apply(&self, edits: &[Edit]) -> String {
        let mut text = self.text().to_string();
        let mut sorted: Vec<&Edit> = edits.iter().collect();
        sorted.sort_by_key(|e| std::cmp::Reverse(e.range.start));
        for edit in sorted {
            text.replace_range(edit.range.clone(), &edit.new_text);
        }
        text
    }

    fn format(&self) -> String {
        self.apply(&self.service().format(&self.q(), None))
    }

    fn actions(&self) -> Vec<String> {
        self.service()
            .code_actions(&self.q(), self.at..self.at)
            .into_iter()
            .map(|a| a.title)
            .collect()
    }

    fn take(&self, title: &str) -> String {
        let action = self
            .service()
            .code_actions(&self.q(), self.at..self.at)
            .into_iter()
            .find(|a| a.title.starts_with(title))
            .unwrap_or_else(|| panic!("no {title:?} in {:?}", self.actions()));
        self.apply(&action.edits)
    }

    fn rename(&self, to: &str) -> Result<String, String> {
        self.service()
            .rename(&self.q(), self.at, to)
            .map(|edits| self.apply(&edits))
    }

    /// The semantic token type of the first token whose text is `text`.
    fn token_type(&self, text: &str) -> Option<TokenType> {
        self.service()
            .semantic_tokens(&self.q(), None)
            .into_iter()
            .find(|t| &self.text()[t.range.clone()] == text)
            .map(|t| t.token_type)
    }
}

// -- Druid ---------------------------------------------------------------------

fn druid() -> CatalogCache {
    catalog(&[
        (
            &[],
            &[("druid", Sch, ""), ("sys", Sch, ""), ("INFORMATION_SCHEMA", Sch, "")],
        ),
        (&["druid"], &[("wikipedia", Tab, "")]),
        (
            &["druid", "wikipedia"],
            &[
                ("__time", Col, "TIMESTAMP"),
                ("channel", Col, "VARCHAR"),
                ("user", Col, "VARCHAR"),
                ("added", Col, "BIGINT"),
            ],
        ),
    ])
}

#[test]
fn druid_completes_quotes_and_explains_its_own_way() {
    // `user` is reserved in Calcite, so it completes quoted.
    let d = doc("druid", "SELECT ‸ FROM wikipedia", Some(druid()));
    let labels = d.labels();
    assert!(
        labels.contains(&"__time".to_string()) && labels.contains(&"\"user\"".to_string()),
        "{labels:?}"
    );
    let d = doc("druid", "SELECT TIME_FL‸ FROM wikipedia", Some(druid()));
    let item = d
        .service()
        .completion(&d.q(), d.at)
        .items
        .into_iter()
        .find(|i| i.label == "TIME_FLOOR")
        .expect("TIME_FLOOR");
    assert_eq!(
        item.snippet.as_deref(),
        Some("TIME_FLOOR(${1:timestamp_expr}, ${2:period}, ${3:origin}, ${4:timezone})")
    );
    let d = doc("druid", "SELECT TIME_FLOOR(__time, ‸", None);
    let help = d.service().signature_help(&d.q(), d.at).unwrap();
    assert_eq!(help.active_parameter, 1);
    assert!(
        doc("druid", "SELECT TIME_PA‸RSE('x')", None)
            .hover()
            .contains("TIME_PARSE(string_expr")
    );
    // Calcite explains with `EXPLAIN PLAN FOR` only.
    assert_eq!(
        doc("druid", "EXPLAIN SELECT 1", None).diagnostics(),
        [(Severity::Error, "expected `PLAN FOR`, found `SELECT`".to_string())]
    );
    assert!(doc("druid", "EXPLAIN PLAN FOR SELECT 1", None).diagnostics().is_empty());
    let d = doc("druid", "EXPLAIN ‸", None);
    assert_eq!(d.labels(), ["PLAN"]);
    // A reserved word as a bare column is Calcite's error too.
    assert_eq!(doc("druid", "SELECT value FROM t", None).diagnostics().len(), 1);
}

#[test]
fn druid_filters_on_time_formats_and_renames_with_quotes() {
    let d = doc("druid", "SELECT channel FROM wikipedia‸", Some(druid()));
    assert_eq!(
        d.take("Filter on `__time`"),
        "SELECT channel FROM wikipedia WHERE __time >= CURRENT_TIMESTAMP - INTERVAL '1' DAY"
    );
    let d = doc(
        "druid",
        "SELECT channel FROM wikipedia WHERE a = 1 OR b = 2‸",
        Some(druid()),
    );
    assert_eq!(
        d.take("Filter on `__time`"),
        "SELECT channel FROM wikipedia WHERE (a = 1 OR b = 2) AND __time >= CURRENT_TIMESTAMP - INTERVAL '1' DAY"
    );
    let d = doc("druid", "SELECT * FROM wikipedia WHERE __time > 0‸", Some(druid()));
    assert!(!d.actions().iter().any(|t| t.starts_with("Filter on")));
    let d = doc("druid", "SELECT * FROM sys.segments‸", Some(druid()));
    assert!(!d.actions().iter().any(|t| t.starts_with("Filter on")));
    let d = doc(
        "druid",
        "insert into w2 select floor(__time to hour) as __time, channel from wikipedia partitioned by day clustered by channel",
        None,
    );
    assert_eq!(
        d.format(),
        "INSERT INTO w2\nSELECT floor(__time TO HOUR) AS __time, channel\nFROM wikipedia\nPARTITIONED BY DAY\nCLUSTERED BY channel"
    );
    let d = doc("druid", "SELECT w.channel FROM wikipedia w‸", None);
    assert_eq!(
        d.rename("user").unwrap(),
        "SELECT \"user\".channel FROM wikipedia \"user\""
    );
}

// -- Pinot, Dremio, Solr, OpenSearch, DataFusion ------------------------------

#[test]
fn pinot_takes_options_and_quotes_reserved_columns() {
    let cache = || {
        catalog(&[
            (&[], &[("airlineStats", Tab, "")]),
            (
                &["airlineStats"],
                &[("Carrier", Col, "STRING"), ("timestamp", Col, "TIMESTAMP")],
            ),
        ])
    };
    let d = doc("pinot", "SELECT ‸ FROM airlineStats", Some(cache()));
    assert!(d.has("\"timestamp\"") && d.has("Carrier"), "{:?}", d.labels());
    let d = doc("pinot", "SELECT * FROM airlineStats LIMIT 10 O‸", None);
    assert!(d.has("OPTION"), "{:?}", d.labels());
    let d = doc(
        "pinot",
        "select count(*) from airlineStats limit 10 option(timeoutMs=20000)",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT count(*)\nFROM airlineStats\nLIMIT 10\nOPTION(timeoutMs = 20000)"
    );
    assert!(doc("pinot", "SELECT DISTINCTCOUNTH‸", None).has("DISTINCTCOUNTHLL"));
}

#[test]
fn dremio_quotes_folders_and_reads_at_a_branch() {
    let cache = || {
        catalog(&[
            (&[], &[("marketing", Cat, "space")]),
            (&["marketing"], &[("sales-2026", Sch, "folder")]),
            (&["marketing", "sales-2026"], &[("orders", Tab, "")]),
            (
                &["marketing", "sales-2026", "orders"],
                &[("customer_id", Col, "BIGINT"), ("amount", Col, "DOUBLE")],
            ),
        ])
    };
    let d = doc("dremio", "SELECT * FROM marketing.‸", Some(cache()));
    assert_eq!(d.labels(), ["\"sales-2026\""]);
    let d = doc("dremio", "SELECT * FROM marketing.\"sales-2026\".‸", Some(cache()));
    assert_eq!(d.labels(), ["orders"]);
    let d = doc("dremio", "SELECT * FROM ord‸", Some(cache()));
    assert!(d.has("marketing.\"sales-2026\".orders"), "{:?}", d.labels());
    let d = doc(
        "dremio",
        "SELECT ‸ FROM marketing.\"sales-2026\".orders AT BRANCH main",
        Some(cache()),
    );
    assert!(d.has("amount"), "{:?}", d.labels());
    let d = doc("dremio", "SELECT * FROM nessie.t AT ‸", None);
    assert!(d.has("BRANCH") && d.has("TAG") && d.has("SNAPSHOT"), "{:?}", d.labels());
    assert!(
        doc("dremio", "SELECT * FROM t AT BRANCH main AS OF '2024-01-01'", None)
            .diagnostics()
            .is_empty()
    );
    let d = doc("dremio", "SELECT * FROM t LIMIT 5‸", None);
    assert_eq!(
        d.take("Write the limit as `FETCH"),
        "SELECT * FROM t FETCH FIRST 5 ROWS ONLY"
    );
}

#[test]
fn solr_sql_is_read_by_its_grammar_beside_json_requests() {
    let cache = || {
        catalog(&[
            (&[], &[("techproducts", Tab, "")]),
            (
                &["techproducts"],
                &[("id", Col, "string"), ("first name", Col, "text_general")],
            ),
        ])
    };
    let text = "{\"query\": \"*:*\"}\n\nSELECT ‸ FROM techproducts";
    let d = doc("solr", text, Some(cache()));
    // Names that need it complete in Solr's backticks.
    assert!(d.has("`first name`") && d.has("id"), "{:?}", d.labels());
    // SQL statements get the same name highlighting as other SQL.
    let d = doc("solr", "{\"query\": \"x\"}\n\nSELECT id FROM techproducts", None);
    assert_eq!(d.token_type("techproducts"), Some(TokenType::Class));
    assert_eq!(d.token_type("id"), Some(TokenType::Property));
    assert_eq!(
        doc("solr", "SELECT a b c FROM t", None).diagnostics(),
        [(Severity::Error, "unexpected `c`".to_string())]
    );
}

#[test]
fn opensearch_quotes_with_backticks_and_names_relevance_options() {
    let cache = || {
        catalog(&[
            (&[], &[("logs-2024", Tab, ""), ("accounts", Tab, "")]),
            (
                &["accounts"],
                &[("@timestamp", Col, "timestamp"), ("address", Col, "text")],
            ),
        ])
    };
    let d = doc("opensearch", "SELECT * FROM lo‸", Some(cache()));
    assert!(d.has("`logs-2024`"), "{:?}", d.labels());
    let d = doc("opensearch", "SELECT ‸ FROM accounts", Some(cache()));
    assert!(d.has("`@timestamp`"), "{:?}", d.labels());
    // An option's name is no column.
    let d = doc(
        "opensearch",
        "SELECT * FROM accounts WHERE multi_match(['address'], 'Lane', operator='AND')",
        Some(cache()),
    );
    assert!(d.diagnostics().is_empty(), "{:?}", d.diagnostics());
    assert!(
        doc("opensearch", "DESCRIBE TABLES LIKE 'acc%' COLUMNS LIKE 'a%'", None)
            .diagnostics()
            .is_empty()
    );
}

#[test]
fn datafusion_completes_influxdb_functions_and_formats() {
    assert!(doc("datafusion", "SELECT date_bin_g‸", None).has("date_bin_gapfill"));
    let d = doc(
        "datafusion",
        "select date_bin(interval '5 minutes', time) as bin, avg(temp) from home group by 1",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT date_bin(INTERVAL '5 minutes', time) AS bin, avg(temp)\nFROM home\nGROUP BY 1"
    );
    assert!(doc("datafusion", "SHOW FUNCTIONS", None).diagnostics().is_empty());
}

// -- QuestDB and TDengine ------------------------------------------------------

#[test]
fn questdb_offers_its_clauses_and_reads_durations() {
    let d = doc("questdb", "SELECT * FROM trades ‸", None);
    let labels = d.labels();
    for want in ["SAMPLE BY", "LATEST ON", "ASOF JOIN", "LT JOIN", "SPLICE JOIN", "WHERE"] {
        assert!(labels.contains(&want.to_string()), "{want} in {labels:?}");
    }
    let d = doc("questdb", "SELECT avg(price) FROM trades SAMPLE BY 1h FILL(‸", None);
    assert!(d.has("PREV") && d.has("LINEAR"), "{:?}", d.labels());
    let d = doc(
        "questdb",
        "select symbol, avg(price) from trades where symbol = 'BTC-USD' sample by 1h fill(prev) align to calendar",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT symbol, avg(price)\nFROM trades\nWHERE symbol = 'BTC-USD'\nSAMPLE BY 1h FILL(PREV) ALIGN TO CALENDAR"
    );
    assert_eq!(d.token_type("1h"), Some(TokenType::Number));
    assert_eq!(
        doc("questdb", "SELECT * FROM trades SAMPLE BY 1h ALIGN TO", None).diagnostics(),
        [(
            Severity::Error,
            "expected `CALENDAR` or `FIRST OBSERVATION`, found the end of the statement".to_string()
        )]
    );
}

#[test]
fn tdengine_windows_pseudo_columns_and_backticks() {
    let cache = || {
        catalog(&[
            (&[], &[("power", Sch, "")]),
            (&["power"], &[("meters", Tab, "")]),
            (
                &["power", "meters"],
                &[
                    ("ts", Col, "TIMESTAMP"),
                    ("current", Col, "FLOAT"),
                    ("location", Col, "VARCHAR(64) tag"),
                    ("match", Col, "INT"),
                ],
            ),
        ])
    };
    let d = doc("tdengine", "SELECT * FROM meters ‸", None);
    let labels = d.labels();
    for want in [
        "PARTITION BY",
        "INTERVAL",
        "SESSION",
        "STATE_WINDOW",
        "EVENT_WINDOW",
        "COUNT_WINDOW",
    ] {
        assert!(labels.contains(&want.to_string()), "{want} in {labels:?}");
    }
    // Pseudo-columns are never unknown; a reserved name completes quoted.
    let d = doc(
        "tdengine",
        "SELECT _wstart, tbname, AVG(current) FROM power.meters PARTITION BY tbname INTERVAL(10m)",
        Some(cache()),
    );
    assert!(d.diagnostics().is_empty(), "{:?}", d.diagnostics());
    let d = doc("tdengine", "SELECT ‸ FROM power.meters", Some(cache()));
    assert!(d.has("`match`"), "{:?}", d.labels());
    let d = doc(
        "tdengine",
        "select _wstart, avg(current) from power.meters where ts > now - 1h interval(10m) sliding(5m) fill(prev)",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT _wstart, avg(current)\nFROM power.meters\nWHERE ts > now - 1h\nINTERVAL(10m) SLIDING(5m) FILL(PREV)"
    );
    let d = doc(
        "tdengine",
        "CREATE STABLE meters (ts TIMESTAMP, current FLOAT) TAGS (location VARCHAR(64))",
        None,
    );
    let symbols = d.service().symbols(&d.q());
    let columns: Vec<&str> = symbols[0].children[0]
        .children
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(columns, ["ts", "current", "location"]);
}

// -- SQL++ and Cosmos DB --------------------------------------------------------

fn couchbase() -> CatalogCache {
    catalog(&[
        (&[], &[("travel-sample", Cat, "")]),
        (&["travel-sample"], &[("inventory", Sch, "")]),
        (
            &["travel-sample", "inventory"],
            &[("airline", Tab, ""), ("hotel", Tab, "")],
        ),
        (
            &["travel-sample", "inventory", "airline"],
            &[
                ("name", Col, "string"),
                ("country", Col, "string"),
                ("value", Col, "number"),
            ],
        ),
    ])
}

#[test]
fn sqlpp_completes_keyspaces_in_backticks_and_binds_collection_variables() {
    let d = doc("sqlpp", "SELECT * FROM airl‸", Some(couchbase()));
    assert!(d.has("`travel-sample`.inventory.airline"), "{:?}", d.labels());
    let d = doc(
        "sqlpp",
        "SELECT a.‸ FROM `travel-sample`.inventory.airline a",
        Some(couchbase()),
    );
    assert!(d.has("`value`") && d.has("name"), "{:?}", d.labels());
    // Variables bound by `ANY`, `ARRAY ... FOR` and `LET` are no columns,
    // and a field missing from the sample is never reported.
    let d = doc(
        "sqlpp",
        "SELECT x, ARRAY v FOR v IN a.tags END FROM `travel-sample`.inventory.airline a LET x = 1 \
         WHERE ANY r IN a.reviews SATISFIES r.stars > 3 END AND a.unsampled = 1",
        Some(couchbase()),
    );
    assert!(d.diagnostics().is_empty(), "{:?}", d.diagnostics());
    let d = doc("sqlpp", "SELECT a.name FROM airline a‸", None);
    assert_eq!(d.rename("value").unwrap(), "SELECT `value`.name FROM airline `value`");
    assert!(
        doc("sqlpp", "SELECT ME‸TA(p).id FROM people p", None)
            .hover()
            .contains("META(keyspace_alias)")
    );
    let d = doc("sqlpp", "SELECT * FROM people p ‸", None);
    assert!(d.has("UNNEST") && d.has("NEST") && d.has("LET"), "{:?}", d.labels());
}

fn cosmos() -> CatalogCache {
    catalog(&[
        (&[], &[("shop", Sch, "")]),
        (&["shop"], &[("orders", Tab, "partition key /customerId")]),
        (
            &["shop", "orders"],
            &[
                ("id", Col, "string"),
                ("customerId", Col, "string"),
                ("total", Col, "number"),
                ("first-name", Col, "string"),
            ],
        ),
    ])
}

#[test]
fn cosmos_completes_and_hovers_the_containers_properties() {
    let text = "-- container: shop/orders\nSELECT c.‸ FROM c";
    let d = doc("cosmos", text, Some(cosmos()));
    let mut labels = d.labels();
    labels.sort();
    // One property needs brackets, so every label replaces the dot.
    assert_eq!(labels, [".customerId", ".id", ".total", "[\"first-name\"]"]);
    let range = d.service().completion_range(&d.q(), d.at).unwrap();
    assert_eq!(&d.text()[range], ".");
    let d = doc(
        "cosmos",
        "-- container: shop/orders\nSELECT c.tot‸al FROM c WHERE c.nothing = 1",
        Some(cosmos()),
    );
    assert!(
        d.hover()
            .starts_with("**property** `total` (`number`) — in container `shop/orders`"),
        "{}",
        d.hover()
    );
    // Neither `c` nor an unsampled property is reported.
    assert!(d.diagnostics().is_empty(), "{:?}", d.diagnostics());
    // Without a container line, the SQL service answers.
    assert!(doc("cosmos", "SELECT c.‸ FROM c", Some(cosmos())).labels().is_empty());
}

#[test]
fn cosmos_limits_with_top_and_expands_star_into_properties() {
    let d = doc("cosmos", "SELECT * FROM c‸", None);
    assert_eq!(d.take("Limit to 100 rows"), "SELECT TOP 100 * FROM c");
    assert!(!d.actions().iter().any(|t| t.starts_with("Quote")));
    let d = doc("cosmos", "SELECT TOP 10 c.id FROM c ORDER BY c._ts‸", None);
    assert_eq!(
        d.take("Write the limit as `OFFSET"),
        "SELECT c.id FROM c ORDER BY c._ts OFFSET 0 LIMIT 10"
    );
    let d = doc("cosmos", "SELECT c.id FROM c ORDER BY c._ts OFFSET 0 LIMIT 10‸", None);
    assert_eq!(
        d.take("Write the limit as `TOP`"),
        "SELECT TOP 10 c.id FROM c ORDER BY c._ts"
    );
    let d = doc("cosmos", "-- container: shop/orders\nSELECT *‸ FROM c", Some(cosmos()));
    assert_eq!(
        d.take("Expand `*`"),
        "-- container: shop/orders\nSELECT c.id, c.customerId, c.total, c[\"first-name\"] FROM c"
    );
    // An alias is a plain name: Cosmos DB has no quotes for one.
    let d = doc("cosmos", "SELECT o.id FROM c o‸", None);
    assert!(d.rename("my alias").is_err());
    assert_eq!(d.rename("x").unwrap(), "SELECT x.id FROM c x");
}

// -- CQL ------------------------------------------------------------------------

fn cassandra() -> CatalogCache {
    catalog(&[
        (&[], &[("shop", Sch, "")]),
        (&["shop"], &[("orders", Tab, "every order"), ("MyTable", Tab, "")]),
        (
            &["shop", "orders"],
            &[
                ("customer_id", Col, "int partition key"),
                ("order_id", Col, "timeuuid clustering desc"),
                ("status", Col, "text"),
                ("total", Col, "decimal"),
            ],
        ),
    ])
}

#[test]
fn cql_completes_keyspaces_tables_and_columns_with_their_keys() {
    let d = doc("cql", "SELECT * FROM shop.‸", Some(cassandra()));
    let mut labels = d.labels();
    labels.sort();
    // A name with a capital letter is only itself in double quotes.
    assert_eq!(labels, ["\"MyTable\"", "orders"]);
    let d = doc("cql", "USE ‸", Some(cassandra()));
    assert_eq!(d.labels(), ["shop"]);
    let d = doc("cql", "SELECT ‸ FROM shop.orders", Some(cassandra()));
    let item = d
        .service()
        .completion(&d.q(), d.at)
        .items
        .into_iter()
        .find(|i| i.label == "customer_id")
        .unwrap();
    assert!(item.detail.contains("partition key"), "{}", item.detail);
    let d = doc(
        "cql",
        "SELECT * FROM shop.orders WHERE order_‸id > now()",
        Some(cassandra()),
    );
    assert_eq!(
        d.hover(),
        "**column** `order_id` (`timeuuid clustering desc`) — in `shop.orders`"
    );
    let d = doc("cql", "SELECT * FROM shop.orders ‸", None);
    assert!(
        d.has("ALLOW FILTERING") && d.has("PER PARTITION LIMIT"),
        "{:?}",
        d.labels()
    );
}

#[test]
fn cql_reads_its_literals_and_offers_allow_filtering() {
    let d = doc(
        "cql",
        "SELECT * FROM shop.orders // the id\nWHERE customer_id = 1 AND order_id = 123e4567-e89b-12d3-a456-426614174000",
        Some(cassandra()),
    );
    assert!(d.diagnostics().is_empty(), "{:?}", d.diagnostics());
    assert_eq!(
        d.token_type("123e4567-e89b-12d3-a456-426614174000"),
        Some(TokenType::Number)
    );
    assert_eq!(d.token_type("// the id"), Some(TokenType::Comment));
    let d = doc(
        "cql",
        "SELECT * FROM shop.orders WHERE status = 'open'‸",
        Some(cassandra()),
    );
    assert_eq!(
        d.take("Allow filtering"),
        "SELECT * FROM shop.orders WHERE status = 'open' ALLOW FILTERING"
    );
    let d = doc(
        "cql",
        "SELECT * FROM shop.orders WHERE customer_id = 1‸",
        Some(cassandra()),
    );
    assert!(!d.actions().iter().any(|t| t.starts_with("Allow")), "{:?}", d.actions());
    let d = doc(
        "cql",
        "create table shop.t (k int, c text, m map<text, frozen<list<int>>>, primary key ((k), c)) with comment = 'x'",
        None,
    );
    assert_eq!(
        d.format(),
        "CREATE TABLE shop.t (\n    k int,\n    c text,\n    m map<text, frozen<list<int>>>,\n    PRIMARY KEY ((k), c)\n) WITH comment = 'x'"
    );
    // A selector's alias with a capital letter is quoted; a table has none.
    let d = doc("cql", "SELECT status AS s‸ FROM shop.orders", None);
    assert_eq!(d.rename("Ord").unwrap(), "SELECT status AS \"Ord\" FROM shop.orders");
    assert_eq!(
        doc("cql", "SELECT o.status FROM shop.orders o WHERE k = 1", None).diagnostics(),
        [(Severity::Error, "CQL has no table aliases".to_string())]
    );
    assert!(
        doc("cql", "SELECT * FROM shop.orders ALLOW FILTERING", None)
            .diagnostics()
            .is_empty()
    );
}

// -- PartiQL ---------------------------------------------------------------------

fn dynamodb() -> CatalogCache {
    catalog(&[
        (&[], &[("orders", Tab, ""), ("my-table", Tab, "")]),
        (
            &["orders"],
            &[
                ("order_id", Col, "S · partition key"),
                ("created", Col, "N · sort key"),
                ("status", Col, "S · key of index by_status"),
                ("total", Col, "N"),
            ],
        ),
    ])
}

#[test]
fn partiql_completes_indexes_and_reads_through_them() {
    let d = doc("partiql", "SELECT * FROM \"orders\".‸", Some(dynamodb()));
    assert_eq!(d.labels(), ["by_status"]);
    let d = doc("partiql", "SELECT * FROM my‸", Some(dynamodb()));
    assert!(d.has("\"my-table\""), "{:?}", d.labels());
    let d = doc(
        "partiql",
        "SELECT * FROM \"orders\".\"by_st‸atus\" WHERE status = 'x'",
        Some(dynamodb()),
    );
    assert_eq!(d.hover(), "**index** `by_status` of `orders`\n\nkeyed by `status`");
    let d = doc(
        "partiql",
        "SELECT * FROM \"orders\" WHERE status = 'pending'‸",
        Some(dynamodb()),
    );
    assert_eq!(
        d.take("Read through the index `by_status`"),
        "SELECT * FROM \"orders\".\"by_status\" WHERE status = 'pending'"
    );
    // Attributes are sampled, so a missing one is never reported.
    let sampled = doc("partiql", "SELECT nope FROM \"orders\"", Some(dynamodb()));
    assert!(sampled.diagnostics().is_empty(), "{:?}", sampled.diagnostics());
    // DynamoDB has no LIMIT, so none is offered.
    assert!(!d.actions().iter().any(|t| t.starts_with("Limit")), "{:?}", d.actions());
    assert_eq!(
        doc("partiql", "SELECT * FROM t LIMIT 5", None).diagnostics(),
        [(Severity::Error, "unexpected `LIMIT`".to_string())]
    );
    assert_eq!(
        doc("partiql", "SELECT o.total FROM \"orders\" o WHERE o.k = 1", None).diagnostics(),
        [(Severity::Error, "DynamoDB's PartiQL has no table aliases".to_string())]
    );
    assert!(
        doc(
            "partiql",
            "SELECT * FROM t WHERE a IS NOT MISSING AND b = <<1, 2>>",
            None
        )
        .diagnostics()
        .is_empty()
    );
}

// -- InfluxQL ----------------------------------------------------------------------

fn influx() -> CatalogCache {
    catalog(&[
        (&[], &[("telegraf", Sch, "")]),
        (&["telegraf"], &[("cpu", Tab, ""), ("disk usage", Tab, "")]),
        (
            &["telegraf", "cpu"],
            &[
                ("time", Col, "time"),
                ("host", Col, "tag"),
                ("usage_idle", Col, "float"),
            ],
        ),
    ])
}

#[test]
fn influxql_reads_retention_policies_regexes_and_durations() {
    let d = doc("influxql", "SELECT * FROM telegraf..‸", Some(influx()));
    let mut labels = d.labels();
    labels.sort();
    assert_eq!(labels, ["\"disk usage\"", "cpu"]);
    let d = doc("influxql", "SELECT * FROM \"telegraf\".\"autogen\".‸", Some(influx()));
    assert!(d.has("cpu"), "{:?}", d.labels());
    let d = doc("influxql", "SELECT * FROM cp‸", Some(influx()));
    assert!(d.has("telegraf..cpu"), "{:?}", d.labels());
    // The retention policy is no part of the measurement's name.
    let d = doc(
        "influxql",
        "SELECT mean(\"usage_idle\") FROM \"telegraf\".\"autogen\".\"cpu\" WHERE host =~ /^web/ AND time > now() - 1h GROUP BY time(5m), host fill(null)",
        Some(influx()),
    );
    assert!(d.diagnostics().is_empty(), "{:?}", d.diagnostics());
    assert_eq!(d.token_type("/^web/"), Some(TokenType::Regexp));
    assert_eq!(d.token_type("\"autogen\""), Some(TokenType::Namespace));
    assert_eq!(d.token_type("\"cpu\""), Some(TokenType::Class));
    let d = doc(
        "influxql",
        "SELECT mean(usage_idle) FROM cpu GROUP BY time(5m) fill(‸",
        None,
    );
    assert!(d.has("PREVIOUS") && d.has("LINEAR"), "{:?}", d.labels());
    assert_eq!(
        doc("influxql", "SELECT * FROM cpu WHERE name = 'x'", None).diagnostics(),
        [(
            Severity::Error,
            "`name` is an InfluxQL keyword: write it \"name\"".to_string()
        )]
    );
    let d = doc("influxql", "SHOW ‸", None);
    assert!(d.has("TAG VALUES") && d.has("RETENTION POLICIES"), "{:?}", d.labels());
    let d = doc("influxql", "SHOW TAG KEYS ON ‸", Some(influx()));
    assert_eq!(d.labels(), ["telegraf"]);
    let d = doc(
        "influxql",
        "select mean(usage_idle) from cpu where time > now() - 1h group by time(5m) fill(null) slimit 2 tz('UTC')",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT mean(usage_idle)\nFROM cpu\nWHERE time > now() - 1h\nGROUP BY time(5m) fill(NULL)\nSLIMIT 2\nTZ('UTC')"
    );
}

// -- SOQL -----------------------------------------------------------------------

fn salesforce() -> CatalogCache {
    catalog(&[
        (
            &[],
            &[
                ("Account", Tab, "Account"),
                ("Contact", Tab, "Contact"),
                ("User", Tab, "User"),
            ],
        ),
        (
            &["Account"],
            &[
                ("Id", Col, "id"),
                ("Name", Col, "string(255)"),
                ("OwnerId", Col, "reference(User)"),
                ("Industry", Col, "picklist"),
                ("Rating__c", Col, "double(18,0)"),
            ],
        ),
        (
            &["User"],
            &[("Id", Col, "id"), ("Name", Col, "string(121)"), ("Email", Col, "email")],
        ),
        (
            &["Contact"],
            &[
                ("Id", Col, "id"),
                ("LastName", Col, "string(80)"),
                ("AccountId", Col, "reference(Account)"),
            ],
        ),
    ])
}

#[test]
fn soql_follows_relationships_and_child_relationships() {
    let d = doc("soql", "SELECT Owner.‸ FROM Account", Some(salesforce()));
    let mut labels = d.labels();
    labels.sort();
    assert_eq!(labels, ["Email", "Id", "Name"]);
    let d = doc("soql", "SELECT Ow‸ FROM Account", Some(salesforce()));
    assert!(d.has("Owner") && d.has("OwnerId"), "{:?}", d.labels());
    let d = doc(
        "soql",
        "SELECT Name, (SELECT ‸ FROM Contacts) FROM Account",
        Some(salesforce()),
    );
    assert!(d.has("LastName"), "{:?}", d.labels());
    let d = doc("soql", "SELECT Owner.Em‸ail FROM Account", Some(salesforce()));
    assert_eq!(d.hover(), "**column** `Email` (`email`) — in `User`");
    // A field read through a relationship is no unknown column.
    let d = doc(
        "soql",
        "SELECT Owner.Name, Id FROM Account WHERE Owner.Email = 'x'",
        Some(salesforce()),
    );
    assert!(d.diagnostics().is_empty(), "{:?}", d.diagnostics());
    let d = doc("soql", "SELECT Ow‸ner.Email FROM Account", Some(salesforce()));
    assert_eq!(d.hover(), "**relationship** `Owner` — to `User`");
    // A child relationship is no unknown object; an alias takes no `AS`.
    let d = doc(
        "soql",
        "SELECT Name, (SELECT LastName FROM Contacts) FROM Account;\n\nSELECT Name AS n FROM Account",
        Some(salesforce()),
    );
    let found = doc(
        "soql",
        "SELECT Name, (SELECT LastName FROM Contacts) FROM Account\n\nSELECT Name AS n FROM Account",
        Some(salesforce()),
    )
    .diagnostics();
    assert_eq!(
        found,
        [(Severity::Error, "SOQL writes an alias without `AS`".to_string())]
    );
    drop(d);
}

#[test]
fn soql_dates_fields_and_actions() {
    let d = doc("soql", "SELECT Id FROM Account WHERE CreatedDate = LAST_N_‸", None);
    assert!(d.has("LAST_N_DAYS") && d.has("LAST_N_WEEKS"), "{:?}", d.labels());
    let d = doc(
        "soql",
        "SELECT Id FROM Account WHERE CreatedDate > 2024-01-01T00:00:00Z AND CloseDate = LAST_N_DAYS:7 AND Amount > USD5000",
        None,
    );
    assert!(d.diagnostics().is_empty(), "{:?}", d.diagnostics());
    assert_eq!(d.token_type("2024-01-01T00:00:00Z"), Some(TokenType::Number));
    let d = doc("soql", "SELECT FIELDS(STAND‸ARD) FROM Account", Some(salesforce()));
    assert_eq!(
        d.take("Expand `FIELDS(STANDARD)`"),
        "SELECT Id, Name, OwnerId, Industry FROM Account"
    );
    let d = doc("soql", "SELECT Na‸me FROM Account", None);
    assert!(!d.actions().iter().any(|t| t.starts_with("Quote")), "{:?}", d.actions());
    assert_eq!(d.take("Limit to 100 rows"), "SELECT Name FROM Account LIMIT 100");
    let d = doc(
        "soql",
        "SELECT COUNT(Id) total FROM Account GROUP BY Industry ORDER BY total‸",
        None,
    );
    assert!(d.rename("my total").is_err());
    assert_eq!(
        d.rename("cnt").unwrap(),
        "SELECT COUNT(Id) cnt FROM Account GROUP BY Industry ORDER BY cnt"
    );
    let d = doc(
        "soql",
        "select typeof what when Account then Phone else Name end from Event where Id != null with security_enforced",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT TYPEOF what WHEN Account THEN Phone ELSE Name END\nFROM Event\nWHERE Id != NULL\nWITH SECURITY_ENFORCED"
    );
}

// -- Every dialect ------------------------------------------------------------------

#[test]
fn every_dialect_of_the_wave_has_functions_and_its_own_quotes() {
    // Each dialect's own functions, with signatures and descriptions, and
    // none of standard SQL's in the languages that do not have them.
    for (id, own, foreign) in [
        ("druid", "TIME_FLOOR", None),
        ("pinot", "DISTINCTCOUNTHLL", None),
        ("dremio", "FLATTEN", None),
        ("questdb", "dateadd", None),
        ("tdengine", "TWA", None),
        ("sqlpp", "ARRAY_CONTAINS", Some("coalesce")),
        ("cosmos", "ARRAY_CONTAINS", Some("coalesce")),
        ("cql", "writetime", Some("upper")),
        ("partiql", "begins_with", Some("coalesce")),
        ("influxql", "non_negative_derivative", Some("avg")),
        ("soql", "CALENDAR_YEAR", Some("coalesce")),
        ("solr", "APPROX_COUNT_DISTINCT", None),
        ("opensearch", "match_phrase", None),
        ("datafusion", "date_bin", None),
    ] {
        let list = gridpnt::lsp::functions::built_in(dialect::by_name(id).unwrap());
        let found = list.find(own);
        assert!(!found.is_empty(), "{id}: {own}");
        assert!(!found[0].description.is_empty(), "{id}: {own}");
        if let Some(foreign) = foreign {
            assert!(list.find(foreign).is_empty(), "{id} has no {foreign}");
        }
    }
    // A name that needs it is quoted the dialect's way.
    for (id, quoted) in [
        ("druid", "\"a b\""),
        ("pinot", "\"a b\""),
        ("dremio", "\"a b\""),
        ("questdb", "\"a b\""),
        ("tdengine", "`a b`"),
        ("sqlpp", "`a b`"),
        ("cql", "\"a b\""),
        ("partiql", "\"a b\""),
        ("influxql", "\"a b\""),
        ("solr", "`a b`"),
        ("opensearch", "`a b`"),
        ("datafusion", "\"a b\""),
    ] {
        let profile = dialects::profile(id);
        assert_eq!(
            gridpnt::lsp::sql::navigate::quote_if_needed(profile, "a b"),
            quoted,
            "{id}"
        );
    }
}

// -- Quoting, each dialect its own way --------------------------------------------

/// A table `t` with a plain column and one whose name needs quotes.
fn spaced() -> CatalogCache {
    catalog(&[
        (&[], &[("t", Tab, "")]),
        (&["t"], &[("a", Col, "int"), ("my col", Col, "int")]),
    ])
}

#[test]
fn every_dialect_quotes_names_its_own_way() {
    // The dialect, its quotes, and a statement whose alias `w` is renamed
    // (a column's alias where the dialect has no table aliases). Cosmos DB
    // and SOQL have no quoted names: their own tests show that.
    for (id, (open, close), renamed) in [
        ("druid", ('"', '"'), Some("SELECT w.a FROM t w‸")),
        ("pinot", ('"', '"'), Some("SELECT a AS w‸ FROM t")),
        ("dremio", ('"', '"'), Some("SELECT w.a FROM t w‸")),
        ("solr", ('`', '`'), Some("SELECT a AS w‸ FROM t")),
        ("opensearch", ('`', '`'), Some("SELECT w.a FROM t w‸")),
        ("datafusion", ('"', '"'), Some("SELECT w.a FROM t w‸")),
        ("questdb", ('"', '"'), Some("SELECT w.a FROM t w‸")),
        ("tdengine", ('`', '`'), Some("SELECT a AS w‸ FROM t")),
        ("sqlpp", ('`', '`'), Some("SELECT w.a FROM t w‸")),
        ("cql", ('"', '"'), Some("SELECT a AS w‸ FROM t")),
        // DynamoDB's PartiQL has no aliases.
        ("partiql", ('"', '"'), None),
        ("influxql", ('"', '"'), Some("SELECT mean(a) AS w‸ FROM t")),
    ] {
        let q = |name: &str| format!("{open}{name}{close}");
        // Completion inserts a name quoted when it must be.
        let d = doc(id, "SELECT ‸ FROM t", Some(spaced()));
        assert!(d.has(&q("my col")) && d.has("a"), "{id}: {:?}", d.labels());
        // The action quotes the name under the cursor.
        let d = doc(id, "SELECT ‸a FROM t", None);
        assert_eq!(d.take("Quote `a`"), format!("SELECT {} FROM t", q("a")), "{id}");
        // Rename quotes the new name when it must.
        if let Some(renamed) = renamed {
            let d = doc(id, renamed, None);
            let want = renamed.replace('‸', "").replace('w', &q("my name"));
            assert_eq!(d.rename("my name").as_deref(), Ok(want.as_str()), "{id}");
        }
    }
    // Qualifying columns writes a table's name quoted when it must be.
    let cache = || {
        catalog(&[
            (&[], &[("my-orders", Tab, ""), ("items", Tab, "")]),
            (&["my-orders"], &[("id", Col, "int")]),
            (&["items"], &[("sku", Col, "int")]),
        ])
    };
    let d = doc("opensearch", "SELECT id‸, sku FROM `my-orders`, items", Some(cache()));
    assert_eq!(
        d.take("Qualify 2 column names"),
        "SELECT `my-orders`.id, items.sku FROM `my-orders`, items"
    );
}

// -- A large document (EDIT-009) ---------------------------------------------------

/// Statement `i` of a large document in `id`: five lines, then the
/// separator. Each holds a word cut short (`typed`) where completion is
/// asked, and the function it must offer.
fn large_statement(id: &str, i: usize) -> (String, &'static str, &'static str) {
    match id {
        "druid" => (
            format!(
                "SELECT TIME_FLOOR(__time, 'PT1H') AS hour_start, channel,\n  COUNT(*) AS edits, SUM(added) AS added_{i}\nFROM wikipedia\nWHERE __time >= TIMESTAMP '2024-01-01 00:00:00' AND channel <> '#{i}'\nGROUP BY 1, 2;\n"
            ),
            "TIME_FL",
            "TIME_FLOOR",
        ),
        "pinot" => (
            format!(
                "SELECT Carrier, COUNT(*) AS flights,\n  DISTINCTCOUNTHLL(Origin) AS origins\nFROM airlineStats\nWHERE ArrDelayMinutes > {i} GROUP BY Carrier ORDER BY flights DESC\nLIMIT 10 OPTION(timeoutMs=20000);\n"
            ),
            "DISTINCTCOUNTH",
            "DISTINCTCOUNTHLL",
        ),
        "dremio" => (
            format!(
                "SELECT customer_id, DATE_TRUNC('month', ordered_at) AS m, SUM(amount) AS total\nFROM marketing.\"sales-2026\".orders AT BRANCH main\nWHERE amount > {i}\nGROUP BY 1, 2\nORDER BY total DESC;\n"
            ),
            "DATE_TR",
            "DATE_TRUNC",
        ),
        "solr" => (
            format!(
                "SELECT manu, APPROX_COUNT_DISTINCT(cat) AS cats, AVG(price) AS p\nFROM techproducts\nWHERE price > {i}\nGROUP BY manu\nORDER BY p DESC;\n"
            ),
            "APPROX_COUNT_D",
            "APPROX_COUNT_DISTINCT",
        ),
        "opensearch" => (
            format!(
                "SELECT account_number, firstname, balance\nFROM accounts\nWHERE match(address, 'Lane') AND balance > {i}\nORDER BY balance DESC\nLIMIT 10;\n"
            ),
            "matc",
            "match",
        ),
        "datafusion" => (
            format!(
                "SELECT date_bin(INTERVAL '5 minutes', time) AS bin, avg(temp) AS temp_{i}\nFROM home\nWHERE time >= now() - INTERVAL '1 hour' AND room = 'r{i}'\nGROUP BY 1\nORDER BY 1;\n"
            ),
            "date_bi",
            "date_bin",
        ),
        "questdb" => (
            format!(
                "SELECT symbol, avg(price) AS avg_price, sum(amount) AS volume\nFROM trades\nWHERE symbol = 'BTC-USD' AND amount > {i}\nSAMPLE BY 1h FILL(PREV)\nALIGN TO CALENDAR;\n"
            ),
            "av",
            "avg",
        ),
        "tdengine" => (
            format!(
                "SELECT _wstart, TWA(current) AS twa_current, MAX(voltage) AS v\nFROM power.meters\nWHERE ts > NOW - 1h AND voltage > {i}\nPARTITION BY tbname\nINTERVAL(10m) FILL(PREV);\n"
            ),
            "TW",
            "TWA",
        ),
        "sqlpp" => (
            format!(
                "SELECT a.name, a.country, META(a).id AS id\nFROM `travel-sample`.inventory.airline AS a\nWHERE a.id > {i}\n  AND ANY r IN a.reviews SATISFIES r.stars > 3 END\nLIMIT 10;\n"
            ),
            "MET",
            "META",
        ),
        "cosmos" => (
            format!(
                "SELECT TOP 10 c.id, c.total\nFROM c\nWHERE c.total > {i}\n  AND ARRAY_CONTAINS(c.tags, 'x')\nORDER BY c._ts DESC;\n"
            ),
            "ARRAY_CONT",
            "ARRAY_CONTAINS",
        ),
        "cql" => (
            format!(
                "SELECT customer_id, order_id, total\nFROM shop.orders\nWHERE customer_id = {i}\n  AND order_id > maxTimeuuid('2024-01-01 00:00+0000')\nLIMIT 10;\n"
            ),
            "maxTime",
            "maxTimeuuid",
        ),
        "partiql" => (
            format!(
                "SELECT order_id, total\nFROM \"orders\"\nWHERE order_id = 'o-{i}'\n  AND begins_with(status, 'p')\n  AND total > {i}\n\n"
            ),
            "begins_w",
            "begins_with",
        ),
        "influxql" => (
            format!(
                "SELECT mean(\"usage_idle\") AS idle\nFROM \"telegraf\".\"autogen\".\"cpu\"\nWHERE host =~ /^web/ AND time > now() - 1h\nGROUP BY time(5m), host fill(null)\nLIMIT {i}\n\n"
            ),
            "mea",
            "mean",
        ),
        _ => (
            format!(
                "SELECT Industry, COUNT(Id) total\nFROM Account\nWHERE CreatedDate = LAST_N_DAYS:7 AND NumberOfEmployees > {i}\nGROUP BY Industry\nLIMIT 10\n\n"
            ),
            "COU",
            "COUNT",
        ),
    }
}

/// Every feature over `statements` five-line statements in `id`, each
/// answer checked; how long each took.
fn every_feature_of_a_large_document(id: &str, statements: usize) -> timing::Steps {
    let mut text = String::new();
    let mut middle = 0;
    let (_, typed, function) = large_statement(id, 0);
    for i in 0..statements {
        if i == statements / 2 {
            middle = text.len();
        }
        text.push_str(&large_statement(id, i).0);
    }
    assert!(text.lines().count() >= statements * 5, "{id}");
    let at = middle + text[middle..].find(typed).unwrap() + typed.len();
    let marked = format!("{}‸{}", &text[..at], &text[at..]);
    let mut steps = timing::Steps::default();

    let d = steps.time("open", || doc(id, &marked, None));
    let s = d.service();
    let q = d.q();

    let diagnostics = steps.time("diagnostics", || s.diagnostics(&q));
    let first: Vec<&str> = diagnostics.iter().take(3).map(|d| d.message.as_str()).collect();
    assert!(diagnostics.is_empty(), "{id}: {first:?}");

    let completion = steps.time("completion", || s.completion(&q, d.at));
    assert!(
        completion.items.iter().any(|i| i.label.eq_ignore_ascii_case(function)),
        "{id}: no {function}"
    );

    let hover = steps.time("hover", || s.hover(&q, d.at - 1));
    assert!(hover.is_some(), "{id}: no hover on {typed}");

    let formatted = steps.time("format", || s.format(&q, None));
    // Each statement is written as the formatter would, or nearly.
    assert!(formatted.len() <= statements, "{id}: {} edits", formatted.len());

    let tokens = steps.time("tokens", || s.semantic_tokens(&q, None));
    assert!(tokens.len() > statements * 10, "{id}");

    let symbols = steps.time("symbols", || s.symbols(&q));
    assert_eq!(symbols.len(), statements, "{id}");

    steps.time("hints, actions, folding", || {
        s.inlay_hints(&q, 0..d.text().len());
        s.code_actions(&q, d.at..d.at);
        s.folding(&q);
    });
    steps
}

/// Every feature over 1,000 five-line statements in each dialect, and the
/// work growing linearly with the document: a tenth of it, read ten times,
/// takes about as long (`timing::assert_linear`). The times are printed
/// (`cargo test --test lsp_sql_like large -- --nocapture`).
#[test]
fn a_large_document_in_every_dialect_answers_quickly() {
    const STATEMENTS: usize = 1_000;
    for id in corpus::PROFILES {
        let mut steps = timing::Steps::default();
        timing::assert_linear(
            id,
            10,
            || {
                every_feature_of_a_large_document(id, STATEMENTS / 10);
            },
            || steps = every_feature_of_a_large_document(id, STATEMENTS),
        );
        eprintln!("{id}, {STATEMENTS} statements:\n{steps}");
    }
}

/// While working on a dialect: the tree, errors and formatting of `SQL`
/// read as `DIALECT`, printed. `DIALECT=druid SQL='...' cargo test --test
/// lsp_sql_like show_tree -- --ignored --nocapture`
#[test]
#[ignore]
fn show_tree() {
    fn show(node: &Node, depth: usize, out: &mut String) {
        out.push_str(&format!("{}{:?}\n", "  ".repeat(depth), node.kind));
        for child in node.children() {
            match child {
                gridpnt::lsp::syntax::Element::Node(inner) => show(inner, depth + 1, out),
                gridpnt::lsp::syntax::Element::Token(t) if !t.kind.is_trivia() => {
                    out.push_str(&format!("{}{:?} {:?}\n", "  ".repeat(depth + 1), t.kind, t.text));
                }
                gridpnt::lsp::syntax::Element::Token(_) => {}
            }
        }
    }
    let id = std::env::var("DIALECT").unwrap_or_else(|_| "generic".into());
    let text = std::env::var("SQL").unwrap_or_default();
    let profile = dialects::profile(&id);
    let (tree, errors) = grammar::parse(&text, profile);
    let mut out = String::new();
    show(&tree, 0, &mut out);
    eprintln!("{out}{errors:?}\n{}", format::format_statement(profile, &tree));
}
