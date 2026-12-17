//! The SQL engine's features, fixture by fixture: a document with a cursor
//! (`‸`) in a dialect, over a small catalog, and what each request answers.
//! Then the same through the protocol, and every feature timed over a
//! 5,000-line document. (EDIT-003, EDIT-005, EDIT-008, EDIT-009, D-052)

#[path = "common/lsp_session.rs"]
mod session;
#[path = "common/timing.rs"]
mod timing;

use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::LspServer;
use gridpnt::lsp::analysis::{self, Analysis};
use gridpnt::lsp::catalog::{Source, View};
use gridpnt::lsp::context::{ConnectionInfo, Context};
use gridpnt::lsp::dialect;
use gridpnt::lsp::document::Document;
use gridpnt::lsp::features::TokenType;
use gridpnt::lsp::service::{self, Cancel, CompletionKind, Diagnostic, Edit, LanguageService, Query, Severity};
use gridpnt::lsp::sql::dialects;
use gridpnt::lsp::sql::profile::Case;
use serde_json::json;
use session::Session;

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

/// A server's catalog: schema `public` with `orders`, `customers` and the
/// view `big_orders`, every listing cached.
fn shop() -> CatalogCache {
    let mut cache = CatalogCache::default();
    cache.put(&[], &[node("public", NodeKind::Schema, "")]);
    cache.put(
        &path(&["public"]),
        &[
            node("orders", NodeKind::Table, "every order"),
            node("customers", NodeKind::Table, ""),
            node("big_orders", NodeKind::View, ""),
        ],
    );
    cache.put(
        &path(&["public", "orders"]),
        &[
            node("id", NodeKind::Column, "bigint"),
            node("customer_id", NodeKind::Column, "bigint"),
            node("total", NodeKind::Column, "numeric(10,2)"),
            node("created_at", NodeKind::Column, "timestamptz"),
        ],
    );
    cache.put(
        &path(&["public", "customers"]),
        &[
            node("id", NodeKind::Column, "bigint"),
            node("name", NodeKind::Column, "text"),
            node("email", NodeKind::Column, "text"),
        ],
    );
    cache.put(
        &path(&["public", "big_orders"]),
        &[
            node("id", NodeKind::Column, "bigint"),
            node("total", NodeKind::Column, "numeric(10,2)"),
        ],
    );
    cache
}

/// A file's catalog, tables at the top: `people` and `pets`.
fn file() -> CatalogCache {
    let mut cache = CatalogCache::default();
    cache.put(
        &[],
        &[node("people", NodeKind::Table, ""), node("pets", NodeKind::Table, "")],
    );
    cache.put(
        &path(&["people"]),
        &[
            node("id", NodeKind::Column, "INTEGER"),
            node("name", NodeKind::Column, "TEXT"),
            node("age", NodeKind::Column, "INTEGER"),
        ],
    );
    cache.put(
        &path(&["pets"]),
        &[
            node("id", NodeKind::Column, "INTEGER"),
            node("owner_id", NodeKind::Column, "INTEGER"),
            node("name", NodeKind::Column, "TEXT"),
        ],
    );
    cache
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

    fn hover(&self) -> Option<String> {
        self.service().hover(&self.q(), self.at).map(|h| h.markdown)
    }

    fn diagnostics(&self) -> Vec<Diagnostic> {
        self.service().diagnostics(&self.q())
    }

    /// The text each range covers.
    fn texts(&self, ranges: &[std::ops::Range<usize>]) -> Vec<String> {
        ranges.iter().map(|r| self.text()[r.clone()].to_string()).collect()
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
}

fn sorted(mut labels: Vec<String>) -> Vec<String> {
    labels.sort();
    labels
}

// ---------------------------------------------------------------------------
// Completion
// ---------------------------------------------------------------------------

#[test]
fn completion_offers_the_columns_of_the_tables_in_scope() {
    let d = doc("postgres", "SELECT ‸ FROM orders o", Some(shop()));
    assert_eq!(
        sorted(d.labels()),
        ["created_at", "customer_id", "id", "o", "total"],
        "columns and the alias, and no keywords before a letter is typed"
    );
    let d = doc("postgres", "SELECT o.‸ FROM orders o", Some(shop()));
    assert_eq!(sorted(d.labels()), ["created_at", "customer_id", "id", "total"]);
    // The prefix match first, then `customer_id`, which holds `to`.
    let d = doc("postgres", "SELECT o.to‸ FROM public.orders AS o", Some(shop()));
    assert_eq!(d.labels(), ["total", "customer_id"]);
    // A column two tables share is offered qualified.
    let d = doc(
        "postgres",
        "SELECT i‸ FROM orders o JOIN customers c ON c.id = o.customer_id",
        Some(shop()),
    );
    let labels = d.labels();
    assert!(
        labels.contains(&"o.id".to_string()) && labels.contains(&"c.id".to_string()),
        "{labels:?}"
    );
}

#[test]
fn completion_knows_the_clause() {
    let d = doc("postgres", "SELECT * FROM ‸", Some(shop()));
    assert_eq!(
        sorted(d.labels()),
        ["public", "public.big_orders", "public.customers", "public.orders"]
    );
    let d = doc("postgres", "SELECT * FROM orders GROUP ‸", Some(shop()));
    assert_eq!(d.labels(), ["BY"]);
    let d = doc("postgres", "SELECT * FROM orders ‸", Some(shop()));
    let labels = d.labels();
    for keyword in [
        "WHERE",
        "JOIN",
        "LEFT JOIN",
        "GROUP BY",
        "ORDER BY",
        "LIMIT",
        "UNION",
        "AS",
    ] {
        assert!(labels.contains(&keyword.to_string()), "{keyword} in {labels:?}");
    }
    assert!(!labels.contains(&"SELECT".to_string()), "{labels:?}");
    // Keywords come in the case being typed.
    let d = doc("postgres", "select * from orders wh‸", Some(shop()));
    assert_eq!(d.labels(), ["where"]);
    // The start of a statement offers statements, the dialect's own too.
    let d = doc("sqlite", "PRA‸", None);
    assert_eq!(d.labels(), ["PRAGMA"]);
    let d = doc("duckdb", "SUMM‸", None);
    assert_eq!(d.labels(), ["SUMMARIZE"]);
    let d = doc("postgres", "PRA‸", None);
    assert!(d.labels().is_empty());
    let d = doc(
        "postgres",
        "SELECT * FROM orders o WHERE o.total > 1 AND ‸",
        Some(shop()),
    );
    let labels = d.labels();
    assert!(
        labels.contains(&"o".to_string()) && labels.contains(&"total".to_string()),
        "{labels:?}"
    );
}

#[test]
fn completion_reads_ctes_subqueries_and_outer_queries() {
    let d = doc(
        "postgres",
        "WITH r AS (SELECT id, total AS amount FROM orders) SELECT r.‸ FROM r",
        Some(shop()),
    );
    assert_eq!(sorted(d.labels()), ["amount", "id"]);
    let d = doc(
        "postgres",
        "SELECT d.‸ FROM (SELECT id AS x, total FROM orders) AS d",
        Some(shop()),
    );
    assert_eq!(sorted(d.labels()), ["total", "x"]);
    let d = doc(
        "postgres",
        "WITH r AS (SELECT * FROM customers) SELECT r.‸ FROM r",
        Some(shop()),
    );
    assert_eq!(sorted(d.labels()), ["email", "id", "name"]);
    // A correlated subquery sees the query around it.
    let d = doc(
        "postgres",
        "SELECT * FROM orders o WHERE EXISTS (SELECT 1 FROM customers c WHERE c.id = o.‸)",
        Some(shop()),
    );
    assert_eq!(sorted(d.labels()), ["created_at", "customer_id", "id", "total"]);
    // `FROM` after the cursor still says what is in scope.
    let d = doc("sqlite", "SELECT p.‸ FROM people p", Some(file()));
    assert_eq!(sorted(d.labels()), ["age", "id", "name"]);
    // A CTE is a table to `FROM`.
    let d = doc("postgres", "WITH recent AS (SELECT 1) SELECT * FROM rec‸", Some(shop()));
    assert!(d.labels().contains(&"recent".to_string()), "{:?}", d.labels());
}

#[test]
fn completion_offers_target_columns_types_settings_and_windows() {
    let d = doc("postgres", "INSERT INTO orders (‸", Some(shop()));
    assert_eq!(sorted(d.labels()), ["created_at", "customer_id", "id", "total"]);
    let d = doc("postgres", "UPDATE customers SET ‸", Some(shop()));
    assert_eq!(sorted(d.labels()), ["email", "id", "name"]);
    let d = doc("postgres", "SELECT x::json‸", None);
    assert_eq!(sorted(d.labels()), ["json", "jsonb", "jsonpath"]);
    let d = doc("sqlite", "PRAGMA table_i‸", None);
    assert_eq!(d.labels(), ["table_info"]);
    let d = doc(
        "postgres",
        "SELECT sum(total) OVER ‸ FROM orders WINDOW recent AS (ORDER BY created_at)",
        Some(shop()),
    );
    assert_eq!(d.labels(), ["recent"]);
}

#[test]
fn functions_complete_with_snippets_after_the_columns() {
    let d = doc("postgres", "SELECT coa‸ FROM orders", Some(shop()));
    let list = d.service().completion(&d.q(), d.at);
    let coalesce = list
        .items
        .iter()
        .find(|item| item.label == "coalesce")
        .expect("coalesce is offered");
    assert_eq!(coalesce.kind, CompletionKind::Function);
    assert_eq!(coalesce.snippet.as_deref(), Some("coalesce($1)"));
    let d = doc("postgres", "SELECT powe‸ FROM orders", Some(shop()));
    let list = d.service().completion(&d.q(), d.at);
    let power = list.items.iter().find(|item| item.label == "power").unwrap();
    assert_eq!(power.snippet.as_deref(), Some("power(${1:base}, ${2:exponent})"));
    // A bracket already there gets no second one.
    let d = doc("postgres", "SELECT powe‸(2, 3)", None);
    let list = d.service().completion(&d.q(), d.at);
    let power = list.items.iter().find(|item| item.label == "power").unwrap();
    assert_eq!(power.snippet, None);
    // Columns rank before functions.
    let d = doc("postgres", "SELECT c‸ FROM orders", Some(shop()));
    let labels = d.labels();
    let column = labels.iter().position(|l| l == "customer_id").unwrap();
    let function = labels.iter().position(|l| l == "coalesce").unwrap();
    assert!(column < function, "{labels:?}");
}

#[test]
fn nothing_completes_inside_a_string_or_a_comment() {
    let d = doc("postgres", "SELECT 'ord‸' FROM orders", Some(shop()));
    assert!(d.labels().is_empty());
    let d = doc("postgres", "SELECT 1 -- ord‸", Some(shop()));
    assert!(d.labels().is_empty());
}

// ---------------------------------------------------------------------------
// Hover and signature help
// ---------------------------------------------------------------------------

#[test]
fn hover_shows_columns_tables_aliases_ctes_and_functions() {
    let column = doc("postgres", "SELECT o.tot‸al FROM orders o", Some(shop()))
        .hover()
        .unwrap();
    assert_eq!(column, "**column** `total` (`numeric(10,2)`) — in `public.orders`");
    let bare = doc("postgres", "SELECT created‸_at FROM orders", Some(shop()))
        .hover()
        .unwrap();
    assert!(bare.contains("`created_at` (`timestamptz`)"), "{bare}");
    let alias = doc("postgres", "SELECT o‸.total FROM orders o", Some(shop()))
        .hover()
        .unwrap();
    assert!(alias.contains("**table** `public.orders` *(alias `o`)*"), "{alias}");
    assert!(alias.contains("every order"), "{alias}");
    assert!(alias.contains("- `total`: `numeric(10,2)`"), "{alias}");
    let table = doc("postgres", "SELECT * FROM big_ord‸ers", Some(shop()))
        .hover()
        .unwrap();
    assert!(table.starts_with("**view** `public.big_orders`"), "{table}");
    let cte = doc(
        "postgres",
        "WITH r AS (SELECT id, total AS amount FROM orders) SELECT * FROM r‸",
        Some(shop()),
    )
    .hover()
    .unwrap();
    assert!(
        cte.contains("**CTE** `r`") && cte.contains("- `amount`: `numeric(10,2)`"),
        "{cte}"
    );
    let cte_column = doc(
        "postgres",
        "WITH r AS (SELECT total AS amount FROM orders) SELECT r.amo‸unt FROM r",
        Some(shop()),
    )
    .hover()
    .unwrap();
    assert_eq!(cte_column, "**CTE column** `amount` — in `r`");
    let function = doc("postgres", "SELECT coal‸esce(a, 1) FROM t", None).hover().unwrap();
    assert!(function.contains("coalesce(value, ...)"), "{function}");
    assert!(doc("postgres", "SEL‸ECT 1", Some(shop())).hover().is_none());
}

#[test]
fn signature_help_follows_the_argument_typed() {
    let d = doc("postgres", "SELECT substring(name, ‸", None);
    let help = d.service().signature_help(&d.q(), d.at).unwrap();
    assert_eq!(help.active_parameter, 1);
    assert_eq!(help.signatures[0].parameters, ["text", "start", "length"]);
    let d = doc("postgres", "SELECT round(power(2, 3), ‸)", None);
    let help = d.service().signature_help(&d.q(), d.at).unwrap();
    assert!(help.signatures[0].label.starts_with("round("));
    assert_eq!(help.active_parameter, 1);
    let d = doc("postgres", "SELECT 1 + (2, ‸", None);
    assert!(d.service().signature_help(&d.q(), d.at).is_none());
}

// ---------------------------------------------------------------------------
// Definition, references, highlights and rename
// ---------------------------------------------------------------------------

#[test]
fn ctes_and_aliases_have_definitions_references_and_renames() {
    let text = "WITH r AS (SELECT 1 AS x) SELECT r.x FROM r JOIN r AS r2 ON r2.x = r.x";
    let d = doc("postgres", &text.replacen("FROM r", "FROM ‸r", 1), None);
    let definition = d.service().definition(&d.q(), d.at);
    assert_eq!((definition.len(), &definition[0]), (1, &(5..6)));
    let references = d.service().references(&d.q(), d.at, true);
    // The definition, `r.x` twice, and the two tables named `r` (the
    // second is also called `r2`, which is its own name).
    assert_eq!(d.texts(&references).len(), 5, "{:?}", references);
    let renamed = d.apply(&d.service().rename(&d.q(), d.at, "recent").unwrap());
    assert_eq!(
        renamed,
        "WITH recent AS (SELECT 1 AS x) SELECT recent.x FROM recent JOIN recent AS r2 ON r2.x = recent.x"
    );

    let d = doc("postgres", "SELECT o.id FROM orders o‸ WHERE o.total > 1", Some(shop()));
    let highlights = d.service().highlights(&d.q(), d.at);
    assert_eq!(highlights.len(), 3);
    assert_eq!(highlights.iter().filter(|h| h.write).count(), 1);
    let renamed = d.apply(&d.service().rename(&d.q(), d.at, "ord").unwrap());
    assert_eq!(renamed, "SELECT ord.id FROM orders ord WHERE ord.total > 1");
    // A new name that must be quoted is quoted the dialect's way.
    let renamed = d.apply(&d.service().rename(&d.q(), d.at, "select").unwrap());
    assert_eq!(
        renamed,
        "SELECT \"select\".id FROM orders \"select\" WHERE \"select\".total > 1"
    );
    let d = doc("mysql", "SELECT o.id FROM orders o‸", None);
    let renamed = d.apply(&d.service().rename(&d.q(), d.at, "my alias").unwrap());
    assert_eq!(renamed, "SELECT `my alias`.id FROM orders `my alias`");
}

#[test]
fn the_columns_of_ctes_and_subqueries_rename_where_they_are_defined() {
    let d = doc(
        "postgres",
        "WITH r AS (SELECT id, total AS amount FROM orders) SELECT amount‸, r.id FROM r ORDER BY amount",
        Some(shop()),
    );
    let renamed = d.apply(&d.service().rename(&d.q(), d.at, "sum").unwrap());
    assert_eq!(
        renamed,
        "WITH r AS (SELECT id, total AS sum FROM orders) SELECT sum, r.id FROM r ORDER BY sum"
    );
    // A column read as it is gets an alias, so what it reads is kept.
    let d = doc(
        "postgres",
        "WITH r AS (SELECT id, total AS amount FROM orders) SELECT amount, r.id‸ FROM r",
        Some(shop()),
    );
    let renamed = d.apply(&d.service().rename(&d.q(), d.at, "order_id").unwrap());
    assert_eq!(
        renamed,
        "WITH r AS (SELECT id AS order_id, total AS amount FROM orders) SELECT amount, r.order_id FROM r"
    );
    let d = doc("postgres", "SELECT d.x‸ FROM (SELECT 1 AS x) d WHERE d.x > 0", None);
    let references = d.service().references(&d.q(), d.at, true);
    assert_eq!(d.texts(&references), ["x", "x", "x"]);
    // A catalog column is not the statement's to rename.
    let d = doc("postgres", "SELECT tot‸al FROM orders", Some(shop()));
    assert!(d.service().prepare_rename(&d.q(), d.at).is_none());
    assert!(d.service().rename(&d.q(), d.at, "x").is_err());
}

#[test]
fn select_aliases_and_windows_are_found_where_they_are_named_again() {
    let d = doc("postgres", "SELECT total AS t‸ FROM orders ORDER BY t", Some(shop()));
    let highlights = d.service().highlights(&d.q(), d.at);
    assert_eq!(highlights.len(), 2);
    let d = doc(
        "postgres",
        "SELECT sum(x) OVER w‸, avg(x) OVER (w ROWS 1 PRECEDING) FROM t WINDOW w AS (ORDER BY y)",
        None,
    );
    let references = d.service().references(&d.q(), d.at, true);
    assert_eq!(d.texts(&references), ["w", "w", "w"]);
    let definition = d.service().definition(&d.q(), d.at);
    assert_eq!(d.texts(&definition), ["w"]);
    assert_eq!(definition[0].start, d.text().rfind("w AS").unwrap());
}

#[test]
fn a_table_the_document_creates_is_its_definition() {
    let d = doc("sqlite", "CREATE TABLE tmp (a INTEGER);\nSELECT a FROM tm‸p", None);
    let definition = d.service().definition(&d.q(), d.at);
    assert_eq!((definition.len(), &definition[0]), (1, &(13..16)));
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

fn messages(found: &[Diagnostic]) -> Vec<(Severity, String)> {
    found.iter().map(|d| (d.severity, d.message.clone())).collect()
}

#[test]
fn syntax_errors_are_reported_once_per_statement() {
    let d = doc(
        "postgres",
        "SELECT a b c FROM t;\nSELECT a, FROM t WHERE;\nSELECT 1",
        None,
    );
    let found = d.diagnostics();
    assert_eq!(
        messages(&found),
        [
            (Severity::Error, "unexpected `c`".to_string()),
            (
                Severity::Error,
                "expected a column or expression, found `FROM`".to_string()
            ),
        ]
    );
    assert_eq!(&d.text()[found[1].range.clone()], "FROM");
    // DuckDB takes a comma before `FROM`; PostgreSQL does not.
    assert!(doc("duckdb", "SELECT a, FROM t", None).diagnostics().is_empty());
    // PostgreSQL takes an empty select list; MySQL does not.
    assert!(doc("postgres", "SELECT FROM t;\nSELECT", None).diagnostics().is_empty());
    assert_eq!(doc("mysql", "SELECT FROM t", None).diagnostics().len(), 1);
    // A name cut short after a dot is what completion is for.
    assert!(
        doc("postgres", "SELECT o. FROM orders o", None)
            .diagnostics()
            .is_empty()
    );
    // A statement the grammar does not know is the guard's to report.
    assert!(doc("generic", "MATCH (n) RETURN n", None).diagnostics().is_empty());
    // A dialect's own syntax is not marked wrong.
    assert!(
        doc("tsql", "SELECT TOP 5 [name] FROM [dbo].[t]", None)
            .diagnostics()
            .is_empty()
    );
}

#[test]
fn unknown_tables_and_columns_are_warned_of_when_the_catalog_is_complete() {
    let d = doc(
        "postgres",
        "SELECT o.nope, missing, total FROM orders o;\nSELECT * FROM nowhere;\nSELECT * FROM public.gone",
        Some(shop()),
    );
    assert_eq!(
        messages(&d.diagnostics()),
        [
            (Severity::Warning, "no column `nope` in `o`".to_string()),
            (Severity::Warning, "unknown column `missing`".to_string()),
            (Severity::Warning, "unknown table or view `nowhere`".to_string()),
            (Severity::Warning, "no table or view `gone` in `public`".to_string()),
        ]
    );
    // What the engine and the document provide is never unknown.
    let fine = "SELECT ctid, xmin FROM orders;\nSELECT * FROM pg_class;\nSELECT * FROM information_schema.tables;\n\
                CREATE TABLE scratch (a int);\nSELECT a FROM scratch;\n\
                SELECT * INTO copied FROM orders;\nSELECT * FROM copied;\n\
                SELECT extract(year FROM created_at), date_part('day', created_at) FROM orders;\n\
                SELECT total AS t FROM orders ORDER BY t;\n\
                WITH r AS (SELECT id AS x FROM orders) SELECT x FROM r;\n\
                SELECT o FROM orders o;\n\
                SELECT * FROM orders o WHERE EXISTS (SELECT 1 FROM customers c WHERE c.id = o.customer_id)";
    let found = doc("postgres", fine, Some(shop())).diagnostics();
    assert!(found.is_empty(), "{:?}", messages(&found));
    // Without a connection, or with a schema not listed, nothing is unknown.
    assert!(doc("postgres", "SELECT * FROM nowhere", None).diagnostics().is_empty());
    let mut partial = CatalogCache::default();
    partial.put(
        &[],
        &[
            node("public", NodeKind::Schema, ""),
            node("other", NodeKind::Schema, ""),
        ],
    );
    partial.put(&path(&["public"]), &[node("orders", NodeKind::Table, "")]);
    assert!(
        doc("postgres", "SELECT * FROM nowhere", Some(partial))
            .diagnostics()
            .is_empty()
    );
    // SQLite: tables at the top, its own columns, lambda-free.
    let found = doc("sqlite", "SELECT rowid, nmae FROM people", Some(file())).diagnostics();
    assert_eq!(
        messages(&found),
        [(Severity::Warning, "unknown column `nmae`".to_string())]
    );
    // DuckDB's lambda parameters are not columns.
    let found = doc(
        "duckdb",
        "SELECT list_transform([1, 2], x -> x * 2), [y FOR y IN [1]] FROM people",
        Some(file()),
    )
    .diagnostics();
    assert!(found.is_empty(), "{:?}", messages(&found));
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

#[test]
fn formatting_puts_each_clause_on_a_line_in_the_dialects_keyword_case() {
    let d = doc(
        "postgres",
        "select a,b from t where x=1 and y=2 order by a desc limit 5",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT a, b\nFROM t\nWHERE x = 1 AND y = 2\nORDER BY a DESC\nLIMIT 5"
    );
    let d = doc(
        "postgres",
        "with recent as (select id, total from orders where total > 10) select r.id from recent r join customers c on c.id = r.id left join x using (id)",
        None,
    );
    assert_eq!(
        d.format(),
        "WITH recent AS (\n    SELECT id, total\n    FROM orders\n    WHERE total > 10\n)\nSELECT r.id\nFROM recent r\nJOIN customers c ON c.id = r.id\nLEFT JOIN x USING (id)"
    );
    // A long list goes one item a line; a long WHERE keeps its first
    // condition on its line and puts each AND on a line of its own.
    let long = format!(
        "SELECT {} FROM t WHERE {}",
        (1..=12)
            .map(|i| format!("column_number_{i}"))
            .collect::<Vec<_>>()
            .join(", "),
        (1..=6)
            .map(|i| format!("condition_{i} = {i}"))
            .collect::<Vec<_>>()
            .join(" AND ")
    );
    let formatted = doc("postgres", &long, None).format();
    assert!(
        formatted.starts_with("SELECT\n    column_number_1,\n    column_number_2,"),
        "{formatted}"
    );
    assert!(
        formatted.ends_with(
            "FROM t\nWHERE condition_1 = 1\n    AND condition_2 = 2\n    AND condition_3 = 3\n    \
             AND condition_4 = 4\n    AND condition_5 = 5\n    AND condition_6 = 6"
        ),
        "{formatted}"
    );
    assert_eq!(doc("postgres", &formatted, None).format(), formatted);
    // Names, strings and types are left as written; comments stay.
    let d = doc(
        "mysql",
        "select `Weird Name`, 'Text' , cast(x as char) -- note\nfrom T",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT `Weird Name`, 'Text', CAST(x AS char) -- note\nFROM T"
    );
    let d = doc("duckdb", "insert into t (a, b) values (1, 2), (3, 4) returning *", None);
    assert_eq!(d.format(), "INSERT INTO t (a, b)\nVALUES (1, 2), (3, 4)\nRETURNING *");
    let d = doc(
        "sqlite",
        "create table t (id integer primary key, name text not null)",
        None,
    );
    assert_eq!(
        d.format(),
        "CREATE TABLE t (\n    id integer PRIMARY KEY,\n    name text NOT NULL\n)"
    );
}

#[test]
fn formatting_leaves_what_it_does_not_know_alone() {
    // A statement with a syntax error, and ones read only as words.
    let d = doc(
        "postgres",
        "select a b c from t;\ngrant select on t to bob;\nvacuum  t",
        None,
    );
    assert!(d.service().format(&d.q(), None).is_empty());
    // Range formatting touches only the statements in the range.
    let d = doc("postgres", "select 1;\nselect  2;\nselect 3", None);
    let second = d.text().find("select  2").unwrap();
    let edits = d.service().format(&d.q(), Some(second..second + 3));
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].new_text, "SELECT 2");
    // Formatted text formats to itself.
    let once = doc(
        "postgres",
        "select a , b from t where x in (select y from u) -- c\n",
        None,
    )
    .format();
    assert_eq!(doc("postgres", &once, None).format(), once);
}

// ---------------------------------------------------------------------------
// Code actions and inlay hints
// ---------------------------------------------------------------------------

fn action_titles(d: &Doc) -> Vec<String> {
    d.service()
        .code_actions(&d.q(), d.at..d.at)
        .into_iter()
        .map(|a| a.title)
        .collect()
}

fn take_action(d: &Doc, title: &str) -> String {
    let action = d
        .service()
        .code_actions(&d.q(), d.at..d.at)
        .into_iter()
        .find(|a| a.title.starts_with(title))
        .unwrap_or_else(|| panic!("no {title:?} in {:?}", action_titles(d)));
    d.apply(&action.edits)
}

#[test]
fn star_expands_into_its_columns() {
    let d = doc("postgres", "SELECT *‸ FROM orders", Some(shop()));
    assert_eq!(
        take_action(&d, "Expand `*`"),
        "SELECT id, customer_id, total, created_at FROM orders"
    );
    let d = doc(
        "postgres",
        "SELECT *‸ FROM orders o JOIN customers c ON c.id = o.customer_id",
        Some(shop()),
    );
    assert_eq!(
        take_action(&d, "Expand `*`"),
        "SELECT o.id, o.customer_id, o.total, o.created_at, c.id, c.name, c.email FROM orders o JOIN customers c ON c.id = o.customer_id"
    );
    let d = doc(
        "postgres",
        "SELECT c.*‸ FROM orders o JOIN customers c ON c.id = o.customer_id",
        Some(shop()),
    );
    assert!(take_action(&d, "Expand `*`").starts_with("SELECT c.id, c.name, c.email FROM"));
    // Titles count in words.
    let mut one = shop();
    one.put(&path(&["public"]), &[node("tiny", NodeKind::Table, "")]);
    one.put(&path(&["public", "tiny"]), &[node("id", NodeKind::Column, "bigint")]);
    let d = doc("postgres", "SELECT *‸ FROM tiny", Some(one));
    assert!(
        action_titles(&d).contains(&"Expand `*` into 1 column".to_string()),
        "{:?}",
        action_titles(&d)
    );
    let d = doc(
        "postgres",
        "SELECT name‸ FROM orders o JOIN customers c ON c.id = o.customer_id",
        Some(shop()),
    );
    assert!(
        action_titles(&d).contains(&"Qualify 1 column name".to_string()),
        "{:?}",
        action_titles(&d)
    );
}

#[test]
fn columns_are_qualified_and_names_quoted_the_dialects_way() {
    let d = doc(
        "postgres",
        "SELECT total, name‸ FROM orders o JOIN customers c ON c.id = o.customer_id",
        Some(shop()),
    );
    assert_eq!(
        take_action(&d, "Qualify"),
        "SELECT o.total, c.name FROM orders o JOIN customers c ON c.id = o.customer_id"
    );
    assert_eq!(
        take_action(&doc("mysql", "SELECT na‸me FROM t", None), "Quote"),
        "SELECT `name` FROM t"
    );
    assert_eq!(
        take_action(&doc("sqlite", "SELECT na‸me FROM t", None), "Quote"),
        "SELECT \"name\" FROM t"
    );
}

#[test]
fn placeholders_and_positions_written_as_one_stay_whole() {
    // psycopg's and psql's forms and a `?` against its comparison in
    // PostgreSQL, PyMySQL's in MySQL, DuckDB's columns by place: read
    // without an error, and formatted without a space inside, so they mean
    // what they meant.
    for (id, text, kept) in [
        (
            "postgres",
            "select * from t where a=%(a)s and b in (%s, %s) and c = :'c' and d = :\"d\" and e=?",
            &["%(a)s", "(%s, %s)", ":'c'", ":\"d\"", "e = ?"][..],
        ),
        (
            "mysql",
            "select * from t where a = %s and b = %(b)s",
            &["= %s", "= %(b)s"],
        ),
        (
            "duckdb",
            "select a, count(*) from t group by #1 order by #2",
            &["#1", "#2"],
        ),
    ] {
        let d = doc(id, text, None);
        assert!(d.diagnostics().is_empty(), "{id}: {:?}", messages(&d.diagnostics()));
        let formatted = d.format();
        for piece in kept {
            assert!(formatted.contains(piece), "{id}: {piece} in {formatted}");
        }
        assert_eq!(doc(id, &formatted, None).format(), formatted, "{id}");
    }
    // After a value `%` is the remainder: `a %s` is `a` modulo `s`.
    let d = doc("postgres", "SELECT a %s FROM t", None);
    assert!(d.diagnostics().is_empty());
    assert_eq!(d.format(), "SELECT a % s\nFROM t");
    // The placeholder is a parameter to highlight, whole.
    let d = doc("postgres", "SELECT * FROM t WHERE a = %(a)s", None);
    let tokens = d.service().semantic_tokens(&d.q(), None);
    let at = d.text().find("%(a)s").unwrap();
    let pieces: Vec<TokenType> = tokens
        .iter()
        .filter(|t| t.range.start >= at && t.range.end <= at + 5)
        .map(|t| t.token_type)
        .collect();
    assert!(
        !pieces.is_empty() && pieces.iter().all(|k| *k == TokenType::Parameter),
        "{pieces:?}"
    );
}

/// Tables `t1` (`a`, `b`), `t2` (`a`, `x`) and `t3` (`b`, `y`).
fn three_tables() -> CatalogCache {
    let mut cache = CatalogCache::default();
    cache.put(
        &[],
        &[
            node("t1", NodeKind::Table, ""),
            node("t2", NodeKind::Table, ""),
            node("t3", NodeKind::Table, ""),
        ],
    );
    for (table, columns) in [("t1", ["a", "b"]), ("t2", ["a", "x"]), ("t3", ["b", "y"])] {
        let nodes: Vec<CatalogNode> = columns.iter().map(|c| node(c, NodeKind::Column, "int")).collect();
        cache.put(&path(&[table]), &nodes);
    }
    cache
}

#[test]
fn a_bracketed_list_of_tables_joins_each_of_them() {
    let text = "SELECT t2.x, t3.y FROM t1 LEFT JOIN (t2, t3) ON t2.a = t1.a AND t3.b = t1.b";
    for id in ["mysql", "generic"] {
        let d = doc(id, text, Some(three_tables()));
        assert!(d.diagnostics().is_empty(), "{id}: {:?}", messages(&d.diagnostics()));
    }
    let d = doc(
        "mysql",
        "SELECT t3.‸ FROM t1 LEFT JOIN (t2, t3) ON t2.a = t1.a",
        Some(three_tables()),
    );
    assert_eq!(d.labels(), ["b", "y"]);
    let d = doc(
        "mysql",
        "SELECT t3.z FROM t1 JOIN (t2, t3) ON t2.a = t1.a",
        Some(three_tables()),
    );
    assert_eq!(
        messages(&d.diagnostics()),
        [(Severity::Warning, "no column `z` in `t3`".to_string())]
    );
}

#[test]
fn an_xml_elements_name_is_not_a_column() {
    let d = doc(
        "postgres",
        "SELECT xmlelement(name item, xmlattributes(id AS code), total) FROM orders",
        Some(shop()),
    );
    assert!(d.diagnostics().is_empty(), "{:?}", messages(&d.diagnostics()));
    // What the element holds is still checked.
    let d = doc(
        "postgres",
        "SELECT xmlelement(name item, totl) FROM orders",
        Some(shop()),
    );
    assert_eq!(
        messages(&d.diagnostics()),
        [(Severity::Warning, "unknown column `totl`".to_string())]
    );
}

/// How each SQL dialect's database reads a name written without quotes:
/// in upper case, in lower case, or as written (`Preserve`: quotes never
/// change what a name names). Every SQL dialect is listed, so a new one
/// must say; the reasons are beside each profile's `unquoted_case`.
const FOLDS: &[(&str, Case)] = &[
    ("generic", Case::Preserve),
    ("postgres", Case::Lower),
    ("mysql", Case::Preserve),
    ("sqlite", Case::Preserve),
    ("access", Case::Preserve),
    ("duckdb", Case::Preserve),
    ("tsql", Case::Preserve),
    ("oracle", Case::Upper),
    ("db2", Case::Upper),
    ("hana", Case::Upper),
    ("teradata", Case::Preserve),
    ("firebird", Case::Upper),
    ("snowflake", Case::Upper),
    ("googlesql", Case::Preserve),
    ("spark", Case::Preserve),
    ("trino", Case::Lower),
    ("redshift", Case::Lower),
    ("clickhouse", Case::Preserve),
    ("druid", Case::Preserve),
    ("pinot", Case::Preserve),
    ("dremio", Case::Preserve),
    ("solr", Case::Preserve),
    ("opensearch", Case::Preserve),
    ("datafusion", Case::Lower),
    ("questdb", Case::Preserve),
    ("tdengine", Case::Lower),
    ("sqlpp", Case::Preserve),
    ("cosmos", Case::Preserve),
    ("cql", Case::Lower),
    ("partiql", Case::Preserve),
    ("influxql", Case::Preserve),
    ("soql", Case::Preserve),
];

/// A table `t` whose columns are written in `kept` letters and in others.
fn columns(kept: &str, other: &str) -> CatalogCache {
    let mut cache = CatalogCache::default();
    cache.put(&[], &[node("t", NodeKind::Table, "")]);
    cache.put(
        &path(&["t"]),
        &[
            node(kept, NodeKind::Column, "int"),
            node(other, NodeKind::Column, "int"),
        ],
    );
    cache
}

#[test]
fn every_dialect_quotes_and_completes_names_in_the_letters_its_database_reads() {
    for sql in dialect::DIALECTS.iter().filter(|d| d.engine == dialect::Engine::Sql) {
        assert!(FOLDS.iter().any(|(id, _)| *id == sql.id), "{} is not in FOLDS", sql.id);
    }
    for (id, fold) in FOLDS {
        let profile = dialects::for_dialect(dialect::by_name(id).unwrap());
        assert_eq!(profile.unquoted_case, *fold, "{id}");
        // Cosmos DB and Salesforce have no quoted names.
        if matches!(*id, "cosmos" | "soql") {
            continue;
        }
        let (open, close) = profile.style.quote;
        let quoted = |name: &str| format!("{open}{name}{close}");
        // "Quote" writes a bare name in the letters the database reads it
        // in, so it still names the same table.
        let read = match fold {
            Case::Upper => "ORDERS",
            Case::Lower => "orders",
            Case::Preserve => "Orders",
        };
        let d = doc(id, "SELECT * FROM Ord‸ers", None);
        assert_eq!(
            take_action(&d, "Quote"),
            format!("SELECT * FROM {}", quoted(read)),
            "{id}"
        );
        // A catalog name in the letters a bare name is read in completes
        // bare; one in other letters, quoted, or it would name another.
        let (kept, other) = match fold {
            Case::Upper => ("AMOUNT", "paid_at"),
            Case::Lower => ("amount", "Paid_At"),
            Case::Preserve => ("amount", "Paid_At"),
        };
        let d = doc(id, "SELECT ‸ FROM t", Some(columns(kept, other)));
        let labels = d.labels();
        assert!(labels.iter().any(|l| l == kept), "{id}: {labels:?}");
        let other = match fold {
            Case::Preserve => other.to_string(),
            _ => quoted(other),
        };
        assert!(labels.contains(&other), "{id}: {other} in {labels:?}");
    }
}

#[test]
fn a_row_limit_is_added_and_converted_in_the_dialects_own_syntax() {
    let d = doc("postgres", "SELECT * FROM t‸ ORDER BY a", None);
    assert_eq!(
        take_action(&d, "Limit to 100 rows"),
        "SELECT * FROM t ORDER BY a LIMIT 100"
    );
    let d = doc("postgres", "SELECT * FROM t‸ LIMIT 5", None);
    assert!(!action_titles(&d).iter().any(|t| t.starts_with("Limit to")));
    assert_eq!(
        take_action(&d, "Write the limit as `FETCH"),
        "SELECT * FROM t FETCH FIRST 5 ROWS ONLY"
    );
    let d = doc("postgres", "SELECT * FROM t‸ FETCH FIRST 5 ROWS ONLY", None);
    assert_eq!(take_action(&d, "Write the limit as `LIMIT`"), "SELECT * FROM t LIMIT 5");
    // MySQL has only LIMIT, so there is nothing to convert to.
    let d = doc("mysql", "SELECT * FROM t‸ LIMIT 5", None);
    assert!(!action_titles(&d).iter().any(|t| t.starts_with("Write the limit")));
}

#[test]
fn inlay_hints_name_parameters_and_star_columns() {
    let d = doc(
        "postgres",
        "SELECT power(2, 10), round(total, 2), upper(name) FROM orders",
        None,
    );
    let hints = d.service().inlay_hints(&d.q(), 0..d.text().len());
    let labels: Vec<(String, String)> = hints
        .iter()
        .map(|h| (h.label.clone(), d.text()[h.offset..].chars().take(2).collect()))
        .collect();
    assert_eq!(
        labels,
        [
            ("base: ".to_string(), "2,".to_string()),
            ("exponent: ".to_string(), "10".to_string()),
            ("number: ".to_string(), "to".to_string()),
            ("digits: ".to_string(), "2)".to_string()),
        ]
    );
    let d = doc("postgres", "SELECT * FROM customers", Some(shop()));
    let hints = d.service().inlay_hints(&d.q(), 0..d.text().len());
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].label, " id, name, email");
    assert_eq!(hints[0].offset, "SELECT *".len());
}

// ---------------------------------------------------------------------------
// The outline and semantic tokens
// ---------------------------------------------------------------------------

#[test]
fn the_outline_lists_ctes_and_created_tables_with_their_columns() {
    let d = doc(
        "postgres",
        "WITH r AS (SELECT id, total AS amount FROM orders) SELECT * FROM r;\nCREATE TABLE t (a int, b text)",
        None,
    );
    let symbols = d.service().symbols(&d.q());
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[0].children[0].name, "r");
    let columns: Vec<&str> = symbols[0].children[0]
        .children
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(columns, ["id", "amount"]);
    assert_eq!(symbols[1].children[0].name, "t");
    assert_eq!(symbols[1].children[0].children.len(), 2);
}

#[test]
fn semantic_tokens_tell_tables_columns_and_functions_apart() {
    let d = doc(
        "postgres",
        "SELECT o.total, count(*) FROM public.orders o WHERE x::int > $1",
        None,
    );
    let tokens = d.service().semantic_tokens(&d.q(), None);
    let found: Vec<(String, TokenType)> = tokens
        .iter()
        .map(|t| (d.text()[t.range.clone()].to_string(), t.token_type))
        .collect();
    for expected in [
        ("SELECT", TokenType::Keyword),
        ("o", TokenType::Variable),
        ("total", TokenType::Property),
        ("count", TokenType::Function),
        ("public", TokenType::Namespace),
        ("orders", TokenType::Class),
        ("int", TokenType::Type),
        ("$1", TokenType::Parameter),
        ("::", TokenType::Operator),
    ] {
        assert!(
            found.contains(&(expected.0.to_string(), expected.1)),
            "{expected:?} in {found:?}"
        );
    }
}

#[test]
fn every_sql_dialect_is_served_and_checked_by_its_own_grammar() {
    for dialect in dialect::DIALECTS {
        if dialect.engine != dialect::Engine::Sql {
            continue;
        }
        let d = doc(dialect.id, "SELECT a FROM t WHERE", None);
        if dialect.language == gridpnt::guard::QueryLanguage::Sql
            || dialect.language == gridpnt::guard::QueryLanguage::Cql
        {
            assert!(!d.diagnostics().is_empty(), "{}", dialect.id);
        }
    }
}

#[test]
fn completion_documentation_describes_functions_and_catalog_objects() {
    let d = doc("postgres", "SELECT 1", Some(shop()));
    let card = |label: &str| d.service().completion_documentation(&d.q(), label);
    let table = card("public.orders").unwrap();
    assert!(
        table.starts_with("**table** `public.orders`") && table.contains("every order"),
        "{table}"
    );
    assert_eq!(card("orders"), Some(table), "a table found by its name alone");
    assert!(card("public").unwrap().starts_with("**schema** `public`"));
    assert!(card("coalesce").unwrap().contains("coalesce(value, ...)"));
    assert_eq!(card("WHERE"), None);
}

#[test]
fn parameters_and_named_arguments_are_read_the_dialects_way() {
    // PostgreSQL: `$1`, psql's `:name`, JDBC's `?` where a value goes, and
    // `?` the operator between two values.
    let d = doc(
        "postgres",
        "SELECT f(a := 1, b => 2) FROM t WHERE a = $1 AND b = :name AND c = ? AND d ? 'key' AND x::int > 0",
        None,
    );
    assert!(d.diagnostics().is_empty(), "{:?}", messages(&d.diagnostics()));
    let tokens = d.service().semantic_tokens(&d.q(), None);
    let typed = |text: &str| {
        tokens
            .iter()
            .filter(|t| &d.text()[t.range.clone()] == text)
            .map(|t| t.token_type)
            .collect::<Vec<_>>()
    };
    assert_eq!(typed("?"), [TokenType::Parameter, TokenType::Operator]);
    assert_eq!(typed(":name"), [TokenType::Parameter]);
    // MySQL: `?`, `:name` and `@variables`.
    let d = doc("mysql", "SELECT @v := 1 FROM t WHERE a = ? AND b = :name", None);
    assert!(d.diagnostics().is_empty(), "{:?}", messages(&d.diagnostics()));
}

// ---------------------------------------------------------------------------
// Through the protocol
// ---------------------------------------------------------------------------

/// The `coalesce` item completed after `SELECT coa`, by a server whose
/// editor declared `capabilities`.
fn coalesce_item(capabilities: serde_json::Value) -> serde_json::Value {
    let mut s = Session::start(LspServer::new(None, CatalogCache::default()));
    s.initialize(capabilities);
    let uri = "file:///snippets.sql";
    s.open(uri, "sql", "SELECT coa");
    let answer = s.result(
        "textDocument/completion",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 0, "character": 10 } }),
    );
    let item = answer["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "coalesce")
        .cloned()
        .unwrap_or_else(|| panic!("{answer}"));
    s.finish();
    item
}

#[test]
fn snippets_go_only_to_editors_that_take_them() {
    let with = coalesce_item(json!({
        "textDocument": { "completion": { "completionItem": { "snippetSupport": true } } }
    }));
    assert_eq!(with["insertText"], "coalesce($1)");
    assert_eq!(with["insertTextFormat"], 2);
    let without = coalesce_item(json!({}));
    assert!(without.get("insertText").is_none(), "{without}");
}

#[test]
fn syntax_errors_reach_the_editor() {
    let mut s = Session::start(LspServer::new(None, CatalogCache::default()));
    s.initialize(json!({}));
    let uri = "file:///errors.sql";
    s.open(uri, "sql", "SELECT 1;\nSELECT a b c FROM t");
    let diagnostics = s.diagnostics(uri);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0]["message"], "unexpected `c`");
    assert_eq!(diagnostics[0]["severity"], 1);
    assert_eq!(
        diagnostics[0]["range"],
        json!({ "start": { "line": 1, "character": 11 }, "end": { "line": 1, "character": 12 } })
    );
    s.finish();
}

// ---------------------------------------------------------------------------
// A large document (EDIT-009)
// ---------------------------------------------------------------------------

/// Every feature over `statements` five-line statements with a catalog,
/// each answer checked; how long each took.
fn every_feature(statements: usize) -> timing::Steps {
    let mut text = String::new();
    for i in 0..statements {
        text.push_str(&format!(
            "WITH r{i} AS (SELECT id, total FROM orders WHERE total > {i})\n\
             SELECT r{i}.id, c.name, round(r{i}.total, 2) AS amount\n\
             FROM r{i}\n\
             JOIN customers c ON c.id = r{i}.id\n\
             WHERE c.email LIKE '%x%';\n"
        ));
    }
    assert_eq!(text.lines().count(), statements * 5);
    let half = statements / 2;
    let middle = text.find(&format!("SELECT r{half}.id")).unwrap() + format!("SELECT r{half}.").len();
    let marked = format!("{}‸{}", &text[..middle], &text[middle..]);
    let mut steps = timing::Steps::default();
    let d = steps.time("open (parse every statement)", || {
        doc("postgres", &marked, Some(shop()))
    });
    let s = d.service();
    let q = d.q();
    let everything = 0..d.text().len();

    let diagnostics = steps.time("diagnostics, names checked", || s.diagnostics(&q));
    assert!(diagnostics.is_empty(), "{:?}", messages(&diagnostics));
    let completion = steps.time("completion of a CTE's columns", || s.completion(&q, d.at));
    let labels: Vec<&str> = completion.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["id", "total"]);
    let hover = steps.time("hover over a column", || s.hover(&q, d.at + 1));
    assert!(hover.is_some());
    // `WITH r500`, `r500.id` twice, `r500.total` and `FROM r500`.
    let references = steps.time("references of a CTE", || s.references(&q, d.at - 2, true));
    assert_eq!(references.len(), 5);
    let formatted = steps.time("formatting the whole document", || s.format(&q, None));
    assert!(!formatted.is_empty());
    let tokens = steps.time("semantic tokens", || s.semantic_tokens(&q, None));
    assert!(tokens.len() > statements * 20);
    let symbols = steps.time("symbols", || s.symbols(&q));
    assert_eq!(symbols.len(), statements);
    let hints = steps.time("inlay hints", || s.inlay_hints(&q, everything.clone()));
    assert_eq!(hints.len(), statements * 2);
    let actions = steps.time("code actions", || s.code_actions(&q, d.at..d.at));
    assert!(!actions.is_empty());
    steps
}

/// Every feature over 1,000 five-line statements with a catalog, and the
/// work growing linearly with the document: a tenth of it, read ten times,
/// takes about as long (`timing::assert_linear`). The times are printed
/// (`cargo test --test lsp_sql -- --nocapture`).
#[test]
fn every_feature_answers_quickly_in_a_five_thousand_line_document() {
    const STATEMENTS: usize = 1_000;
    let mut steps = timing::Steps::default();
    timing::assert_linear(
        "every feature",
        10,
        || {
            every_feature(STATEMENTS / 10);
        },
        || steps = every_feature(STATEMENTS),
    );
    eprintln!("{} lines:\n{steps}", STATEMENTS * 5);
}

/// A catalog with every level: catalog `shop`, schema `sales`, table
/// `orders` with its columns, as a three-level engine lists it.
fn three_levels() -> CatalogCache {
    let mut cache = CatalogCache::default();
    cache.put(&[], &[node("shop", NodeKind::Catalog, "")]);
    cache.put(&path(&["shop"]), &[node("sales", NodeKind::Schema, "")]);
    cache.put(
        &path(&["shop", "sales"]),
        &[
            node("orders", NodeKind::Table, ""),
            node("returns", NodeKind::Table, ""),
        ],
    );
    cache.put(
        &path(&["shop", "sales", "orders"]),
        &[
            node("order_id", NodeKind::Column, "int"),
            node("total", NodeKind::Column, "int"),
        ],
    );
    cache.put(
        &path(&["shop", "sales", "returns"]),
        &[
            node("order_id", NodeKind::Column, "int"),
            node("reason", NodeKind::Column, "text"),
        ],
    );
    cache
}

/// The labels at the cursor, without quotes and in lower case, so that a
/// dialect that writes names in capitals or quotes them still matches.
fn plain_labels(d: &Doc) -> Vec<String> {
    d.labels()
        .into_iter()
        .map(|label| label.trim_matches(['"', '`', '[', ']']).to_lowercase())
        .collect()
}

/// The SQL engine serves dialects with different catalog shapes. DynamoDB
/// completes a table's secondary indexes and has no table aliases. InfluxQL
/// takes a retention policy between a database and a measurement.
#[test]
fn every_sql_dialect_completes_its_catalog_paths() {
    use gridpnt::guard::QueryLanguage;
    let mut problems = Vec::new();
    for d in dialect::DIALECTS.iter().filter(|d| d.engine == dialect::Engine::Sql) {
        let mut check = |marked: &str, wanted: &str, cache: CatalogCache| {
            let found = plain_labels(&doc(d.id, marked, Some(cache)));
            if !found.iter().any(|label| label == wanted) {
                problems.push(format!("{}: {marked:?} offers no '{wanted}': {found:?}", d.id));
            }
        };
        match d.language {
            QueryLanguage::PartiQl => {
                let catalog = || {
                    let mut cache = CatalogCache::default();
                    cache.put(&[], &[node("orders", NodeKind::Table, "")]);
                    cache.put(
                        &path(&["orders"]),
                        &[node("status", NodeKind::Column, "S · key of index by_status")],
                    );
                    cache
                };
                check("SELECT * FROM ‸", "orders", catalog());
                check("SELECT * FROM \"orders\".‸", "by_status", catalog());
            }
            QueryLanguage::InfluxQl => {
                let catalog = || {
                    let mut cache = CatalogCache::default();
                    cache.put(&[], &[node("shop", NodeKind::Schema, "")]);
                    cache.put(&path(&["shop"]), &[node("orders", NodeKind::Table, "")]);
                    cache
                };
                check("SELECT * FROM shop..‸", "orders", catalog());
                check("SELECT * FROM \"shop\".\"autogen\".‸", "orders", catalog());
            }
            _ => {
                for (marked, wanted) in [
                    ("SELECT * FROM ‸", "shop"),
                    ("SELECT * FROM shop.‸", "sales"),
                    ("SELECT * FROM shop.sales.‸", "orders"),
                    ("SELECT o.‸ FROM shop.sales.orders o", "total"),
                    (
                        "SELECT ‸ FROM shop.sales.orders o JOIN shop.sales.returns r ON r.order_id = o.order_id",
                        "r",
                    ),
                ] {
                    check(marked, wanted, three_levels());
                }
            }
        }
    }
    assert!(problems.is_empty(), "{} gaps:\n{}", problems.len(), problems.join("\n"));
}
