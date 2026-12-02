//! Wave L4's SQL dialects, feature by feature: a document with a cursor
//! (`‸`) in Snowflake, GoogleSQL, Spark SQL, Trino, Redshift or ClickHouse,
//! over a small catalog, and what each request answers. Then every feature
//! timed over a 5,000-line Databricks document. (EDIT-003, EDIT-005,
//! EDIT-008, EDIT-009, D-052)

#[path = "common/dir.rs"]
mod dir;
#[path = "common/timing.rs"]
mod timing;

use std::time::Duration;

use dir::Dir;

use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::analysis::{self, Analysis};
use gridpnt::lsp::catalog::{Source, View};
use gridpnt::lsp::context::{ConnectionInfo, Context};
use gridpnt::lsp::dialect;
use gridpnt::lsp::document::Document;
use gridpnt::lsp::features::TokenType;
use gridpnt::lsp::service::{self, Cancel, Diagnostic, Edit, LanguageService, Query, Severity};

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

/// A Unity Catalog: catalog `main`, schema `sales`, tables `orders` and
/// `customers`, every listing cached.
fn unity() -> CatalogCache {
    let mut cache = CatalogCache::default();
    cache.put(&[], &[node("main", NodeKind::Catalog, "")]);
    cache.put(&path(&["main"]), &[node("sales", NodeKind::Schema, "")]);
    cache.put(
        &path(&["main", "sales"]),
        &[
            node("orders", NodeKind::Table, "every order"),
            node("customers", NodeKind::Table, ""),
        ],
    );
    cache.put(
        &path(&["main", "sales", "orders"]),
        &[
            node("id", NodeKind::Column, "bigint"),
            node("customer_id", NodeKind::Column, "bigint"),
            node("total", NodeKind::Column, "decimal(10,2)"),
            node("tags", NodeKind::Column, "array<string>"),
            node("raw", NodeKind::Column, "string"),
            node("select", NodeKind::Column, "string"),
        ],
    );
    cache.put(
        &path(&["main", "sales", "customers"]),
        &[
            node("id", NodeKind::Column, "bigint"),
            node("name", NodeKind::Column, "string"),
        ],
    );
    cache
}

/// A Snowflake account: database `SHOP`, schema `PUBLIC`, table `ORDERS`
/// with upper-case columns as Snowflake stores unquoted names, and one
/// created quoted in lower case.
fn account() -> CatalogCache {
    let mut cache = CatalogCache::default();
    cache.put(&[], &[node("SHOP", NodeKind::Catalog, "")]);
    cache.put(&path(&["SHOP"]), &[node("PUBLIC", NodeKind::Schema, "")]);
    cache.put(&path(&["SHOP", "PUBLIC"]), &[node("ORDERS", NodeKind::Table, "")]);
    cache.put(
        &path(&["SHOP", "PUBLIC", "ORDERS"]),
        &[
            node("ID", NodeKind::Column, "NUMBER(38,0)"),
            node("TOTAL", NodeKind::Column, "NUMBER(10,2)"),
            node("PAYLOAD", NodeKind::Column, "VARIANT"),
            node("note", NodeKind::Column, "VARCHAR"),
        ],
    );
    cache
}

/// A BigQuery project: dataset `analytics` with sharded tables and
/// `people`.
fn project() -> CatalogCache {
    let mut cache = CatalogCache::default();
    cache.put(&[], &[node("analytics", NodeKind::Schema, "")]);
    cache.put(
        &path(&["analytics"]),
        &[
            node("events_20240101", NodeKind::Table, ""),
            node("events_20240102", NodeKind::Table, ""),
            node("people", NodeKind::Table, ""),
        ],
    );
    for table in ["events_20240101", "events_20240102"] {
        cache.put(
            &path(&["analytics", table]),
            &[
                node("user_id", NodeKind::Column, "INT64"),
                node("event", NodeKind::Column, "STRING"),
                node("items", NodeKind::Column, "ARRAY<STRUCT<sku STRING>>"),
            ],
        );
    }
    cache.put(
        &path(&["analytics", "people"]),
        &[
            node("id", NodeKind::Column, "INT64"),
            node("name", NodeKind::Column, "STRING"),
        ],
    );
    cache
}

/// One schema `public` with `sales` and `events`: a Redshift database, a
/// Trino schema, a ClickHouse database.
fn warehouse() -> CatalogCache {
    let mut cache = CatalogCache::default();
    cache.put(&[], &[node("public", NodeKind::Schema, "")]);
    cache.put(
        &path(&["public"]),
        &[
            node("sales", NodeKind::Table, "every sale"),
            node("events", NodeKind::Table, ""),
        ],
    );
    cache.put(
        &path(&["public", "sales"]),
        &[
            node("id", NodeKind::Column, "bigint"),
            node("qty", NodeKind::Column, "integer"),
            node("price", NodeKind::Column, "numeric(8,2)"),
            node("sold_at", NodeKind::Column, "timestamp"),
        ],
    );
    cache.put(
        &path(&["public", "events"]),
        &[
            node("id", NodeKind::Column, "UInt64"),
            node("tags", NodeKind::Column, "Array(String)"),
            node("ts", NodeKind::Column, "DateTime"),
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

    fn hover(&self) -> Option<String> {
        self.service().hover(&self.q(), self.at).map(|h| h.markdown)
    }

    fn diagnostics(&self) -> Vec<Diagnostic> {
        self.service().diagnostics(&self.q())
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

    fn rename(&self, to: &str) -> String {
        self.apply(&self.service().rename(&self.q(), self.at, to).expect("a rename"))
    }

    fn tokens(&self) -> Vec<(String, TokenType)> {
        self.service()
            .semantic_tokens(&self.q(), None)
            .into_iter()
            .map(|t| (self.text()[t.range.clone()].to_string(), t.token_type))
            .collect()
    }
}

fn messages(found: &[Diagnostic]) -> Vec<(Severity, String)> {
    found.iter().map(|d| (d.severity, d.message.clone())).collect()
}

fn sorted(mut labels: Vec<String>) -> Vec<String> {
    labels.sort();
    labels
}

// ---------------------------------------------------------------------------
// Spark SQL and Databricks
// ---------------------------------------------------------------------------

#[test]
fn databricks_completes_unity_catalog_names_and_columns_through_its_own_syntax() {
    // Three-level names, a step at a time.
    let d = doc("databricks", "SELECT * FROM main.sales.‸", Some(unity()));
    assert_eq!(sorted(d.labels()), ["customers", "orders"]);
    let d = doc("databricks", "SELECT o.‸ FROM main.sales.orders o", Some(unity()));
    assert_eq!(
        sorted(d.labels()),
        ["`select`", "customer_id", "id", "raw", "tags", "total"],
        "a column named like a keyword is offered in backticks"
    );
    // The columns a LATERAL VIEW names are columns of the query.
    let d = doc(
        "databricks",
        "SELECT ‸ FROM main.sales.orders o LATERAL VIEW explode(o.tags) t AS tag",
        Some(unity()),
    );
    let labels = d.labels();
    assert!(
        labels.contains(&"tag".to_string()) && labels.contains(&"t".to_string()),
        "{labels:?}"
    );
    // Pipe syntax: the table's columns after `|>`, and the step words.
    let d = doc("databricks", "FROM main.sales.orders |> WHERE ‸", Some(unity()));
    assert!(d.has("total"), "{:?}", d.labels());
    let d = doc("databricks", "FROM main.sales.orders |> AGG‸", Some(unity()));
    assert_eq!(d.labels(), ["AGGREGATE"]);
    // Clauses only Spark has.
    let d = doc("databricks", "SELECT a FROM t DIST‸", None);
    assert_eq!(d.labels(), ["DISTRIBUTE BY"]);
    let d = doc("databricks", "SELECT * FROM t LATERAL ‸", None);
    assert_eq!(d.labels(), ["VIEW"]);
    let d = doc("databricks", "SHOW T‸", None);
    let labels = d.labels();
    for form in ["TABLES", "TBLPROPERTIES", "TABLE EXTENDED", "TABLES DROPPED"] {
        assert!(labels.contains(&form.to_string()), "{form} in {labels:?}");
    }
    let d = doc("databricks", "DESCRIBE ‸", Some(unity()));
    let labels = d.labels();
    assert!(labels.contains(&"main".to_string()), "{labels:?}");
    let d = doc("databricks", "DESCRIBE H‸", None);
    assert_eq!(d.labels()[0], "HISTORY");
    let d = doc("databricks", "USE ‸", Some(unity()));
    assert!(d.has("main") && !d.has("CATALOG"), "{:?}", d.labels());
    let d = doc("databricks", "USE C‸", None);
    assert_eq!(d.labels()[0], "CATALOG");
    // Types after `::` and in angle brackets.
    let d = doc("databricks", "SELECT CAST(x AS ARRAY<STR‸", None);
    assert!(d.has("STRING") && d.has("STRUCT"), "{:?}", d.labels());
}

#[test]
fn databricks_reads_its_own_syntax_without_false_errors_or_warnings() {
    let fine = "SELECT o.id, t.tag, raw:store.bicycle.price::double, transform(o.tags, x -> upper(x)) \
                FROM main.sales.orders o LATERAL VIEW explode(o.tags) t AS tag \
                WHERE o.total > :min_total QUALIFY row_number() OVER (PARTITION BY o.id ORDER BY o.total) = 1;\n\
                SELECT * FROM main.sales.orders VERSION AS OF 3;\n\
                SELECT * FROM main.sales.orders PIVOT (sum(total) FOR customer_id IN (1 AS one, 2 AS two)) p WHERE p.one > 0;\n\
                FROM main.sales.orders |> AGGREGATE sum(total) AS spent GROUP BY customer_id |> WHERE spent > 10;\n\
                SELECT id, x FROM main.sales.orders LATERAL VIEW OUTER explode(tags) AS x";
    let d = doc("databricks", fine, Some(unity()));
    let found = d.diagnostics();
    assert!(found.is_empty(), "{:?}", messages(&found));
    // Real mistakes are still found.
    let d = doc(
        "databricks",
        "SELECT o.nope FROM main.sales.orders o;\nSELECT * FROM main.sales.gone;\nSELECT a b c FROM t",
        Some(unity()),
    );
    assert_eq!(
        messages(&d.diagnostics()),
        [
            (Severity::Error, "unexpected `c`".to_string()),
            (Severity::Warning, "no column `nope` in `o`".to_string()),
            (Severity::Warning, "no table or view `gone` in `main.sales`".to_string()),
        ]
    );
}

#[test]
fn databricks_formats_its_clauses_types_and_paths() {
    let d = doc(
        "databricks",
        "select a, b from t lateral view explode(c) x as y where a > 1 distribute by a sort by b limit 5",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT a, b\nFROM t\nLATERAL VIEW explode(c) x AS y\nWHERE a > 1\nDISTRIBUTE BY a\nSORT BY b\nLIMIT 5"
    );
    let d = doc(
        "databricks",
        "select cast(x as array< struct< a : int , b : string >>), raw:a.b[0]::string, transform(xs, x->x+1) from t",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT CAST(x AS array<struct<a:int, b:string>>), raw:a.b[0]::string, transform(xs, x -> x + 1)\nFROM t"
    );
    let d = doc("databricks", "from t |> where a > 1 |> select a, b |> limit 10", None);
    assert_eq!(d.format(), "FROM t\n|> WHERE a > 1\n|> SELECT a, b\n|> LIMIT 10");
    let formatted = d.format();
    assert_eq!(doc("databricks", &formatted, None).format(), formatted);
}

#[test]
fn databricks_code_actions_speak_its_idiom() {
    let d = doc("databricks", "SELECT * FROM t‸", None);
    assert_eq!(d.take("Limit to 100 rows"), "SELECT * FROM t LIMIT 100");
    let d = doc("databricks", "FROM t |> WHERE a > 1‸", None);
    assert_eq!(d.take("Limit to 100 rows"), "FROM t |> WHERE a > 1 |> LIMIT 100");
    let d = doc("databricks", "FROM t |> WHERE a > 1 |> LIMIT 5‸", None);
    assert!(
        !d.actions().iter().any(|t| t.starts_with("Limit to")),
        "{:?}",
        d.actions()
    );
    // Names are quoted with backticks, never double quotes (a string).
    assert_eq!(
        doc("databricks", "SELECT na‸me FROM t", None).take("Quote"),
        "SELECT `name` FROM t"
    );
    let d = doc("databricks", "SELECT *‸ FROM main.sales.orders", Some(unity()));
    assert_eq!(
        d.take("Expand `*`"),
        "SELECT id, customer_id, total, tags, raw, `select` FROM main.sales.orders"
    );
    let d = doc("databricks", "SELECT o.id FROM t o‸", None);
    assert_eq!(d.rename("my alias"), "SELECT `my alias`.id FROM t `my alias`");
    // `::` and CAST, both ways.
    let d = doc("databricks", "SELECT a::‸int FROM t", None);
    assert_eq!(d.take("Write the cast as `CAST"), "SELECT CAST(a AS int) FROM t");
    let d = doc("databricks", "SELECT CA‸ST(a + 1 AS int) FROM t", None);
    assert_eq!(d.take("Write the cast as `::`"), "SELECT (a + 1)::int FROM t");
}

#[test]
fn lateral_view_aliases_and_ctes_have_definitions_and_rename() {
    let d = doc(
        "databricks",
        "SELECT t.tag‸ FROM orders LATERAL VIEW explode(tags) t AS tag WHERE t.tag <> ''",
        None,
    );
    let definition = d.service().definition(&d.q(), d.at - 4);
    assert_eq!(definition.len(), 1, "{definition:?}");
    assert_eq!(&d.text()[definition[0].clone()], "t");
    let d = doc(
        "databricks",
        "SELECT t‸.tag FROM orders LATERAL VIEW explode(tags) t AS tag WHERE t.tag <> ''",
        None,
    );
    assert_eq!(
        d.rename("e"),
        "SELECT e.tag FROM orders LATERAL VIEW explode(tags) e AS tag WHERE e.tag <> ''"
    );
}

#[test]
fn spark_semantic_tokens_show_paths_parameters_and_lambdas() {
    let d = doc(
        "databricks",
        "SELECT raw:a::int, x -> x + 1, ${env:DT}, {{ day }} FROM t WHERE id = :id",
        None,
    );
    let tokens = d.tokens();
    for expected in [
        ("SELECT", TokenType::Keyword),
        ("::", TokenType::Operator),
        ("int", TokenType::Type),
        ("${env:DT}", TokenType::Parameter),
        ("{{ day }}", TokenType::Parameter),
        (":id", TokenType::Parameter),
        ("->", TokenType::Operator),
    ] {
        assert!(
            tokens.contains(&(expected.0.to_string(), expected.1)),
            "{expected:?} in {tokens:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Snowflake
// ---------------------------------------------------------------------------

#[test]
fn snowflake_completes_and_quotes_names_the_way_it_reads_them() {
    let d = doc("snowflake", "SELECT o.‸ FROM SHOP.PUBLIC.ORDERS o", Some(account()));
    assert_eq!(
        sorted(d.labels()),
        ["\"note\"", "ID", "PAYLOAD", "TOTAL"],
        "a name stored in lower case is quoted, as Snowflake would read it in upper case"
    );
    let d = doc("snowflake", "SELECT * FROM t SAM‸", None);
    assert_eq!(d.labels()[0], "SAMPLE");
    let d = doc("snowflake", "SELECT * FROM t START WITH a = 1 CONN‸", None);
    assert_eq!(d.labels(), ["CONNECT BY"]);
    let d = doc("snowflake", "USE W‸", None);
    assert_eq!(d.labels(), ["WAREHOUSE"]);
    let d = doc("snowflake", "SHOW USER F‸", None);
    assert_eq!(d.labels(), ["FUNCTIONS"]);
    let d = doc(
        "snowflake",
        "SELECT * FROM SNOWFLAKE.ACCOUNT_USAGE.QUERY‸",
        Some(account()),
    );
    assert_eq!(d.labels(), ["QUERY_HISTORY"]);
    let d = doc(
        "snowflake",
        "SELECT * FROM SNOWFLAKE.ACCOUNT_USAGE.QUERY_HIS‸TORY",
        Some(account()),
    );
    assert!(d.hover().unwrap().contains("Queries run in the last year"));
    // Expanding `*` quotes the lower-case column too.
    let d = doc("snowflake", "SELECT *‸ FROM SHOP.PUBLIC.ORDERS", Some(account()));
    assert_eq!(
        d.take("Expand `*`"),
        "SELECT ID, TOTAL, PAYLOAD, \"note\" FROM SHOP.PUBLIC.ORDERS"
    );
}

#[test]
fn snowflake_reads_its_own_syntax_without_false_errors_or_warnings() {
    let fine = "SELECT o.ID, f.value:sku::string, o.PAYLOAD:customer.name, $1 \
                FROM SHOP.PUBLIC.ORDERS o, LATERAL FLATTEN(input => o.PAYLOAD:items) f \
                QUALIFY ROW_NUMBER() OVER (PARTITION BY o.ID ORDER BY o.TOTAL) = 1;\n\
                SELECT * FROM SHOP.PUBLIC.ORDERS AT(OFFSET => -60) SAMPLE (10) // a comment\n;\n\
                SELECT * FROM SHOP.PUBLIC.ORDERS PIVOT (SUM(TOTAL) FOR ID IN (1, 2)) AS p ORDER BY p.\"1\";\n\
                SELECT * EXCLUDE (PAYLOAD) RENAME (ID AS ORDER_ID) FROM SHOP.PUBLIC.ORDERS;\n\
                SELECT $$a 'quoted' string$$, IFF(TOTAL > 0, 'y', 'n') FROM SHOP.PUBLIC.ORDERS;\n\
                SELECT * FROM @my_stage/data.csv (FILE_FORMAT => 'csv')";
    let d = doc("snowflake", fine, Some(account()));
    let found = d.diagnostics();
    assert!(found.is_empty(), "{:?}", messages(&found));
}

#[test]
fn snowflake_limits_rows_with_limit_and_converts_to_top_and_fetch() {
    let d = doc("snowflake", "SELECT * FROM t‸", None);
    assert_eq!(d.take("Limit to 100 rows"), "SELECT * FROM t LIMIT 100");
    let d = doc("snowflake", "SELECT * FROM t‸ LIMIT 5", None);
    assert_eq!(d.take("Write the limit as `TOP`"), "SELECT TOP 5 * FROM t");
    assert_eq!(
        d.take("Write the limit as `FETCH"),
        "SELECT * FROM t FETCH FIRST 5 ROWS ONLY"
    );
    let d = doc("snowflake", "SELECT TOP 5 *‸ FROM t", None);
    assert_eq!(d.take("Write the limit as `LIMIT`"), "SELECT * FROM t LIMIT 5");
    assert!(!d.actions().iter().any(|t| t.starts_with("Limit to")));
    // Quoted in the letters Snowflake reads the bare name in, so it still
    // names the same column.
    assert_eq!(
        doc("snowflake", "SELECT na‸me FROM t", None).take("Quote"),
        "SELECT \"NAME\" FROM t"
    );
}

#[test]
fn snowflake_formats_its_clauses() {
    let d = doc(
        "snowflake",
        "select employee_id from employees start with title = 'President' connect by manager_id = prior employee_id",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT employee_id\nFROM employees\nSTART WITH title = 'President' CONNECT BY manager_id = PRIOR employee_id"
    );
    let d = doc("snowflake", "select src:a.b::string, $1 from @stage t", None);
    assert_eq!(d.format(), "SELECT src:a.b::string, $1\nFROM @stage t");
}

// ---------------------------------------------------------------------------
// GoogleSQL: BigQuery and Spanner
// ---------------------------------------------------------------------------

#[test]
fn bigquery_reads_quoted_paths_and_wildcard_tables_against_the_catalog() {
    // A quoted path is three names: the project, dataset and table.
    let d = doc(
        "bigquery",
        "SELECT p.‸ FROM `my-project.analytics.people` p",
        Some(project()),
    );
    assert_eq!(sorted(d.labels()), ["id", "name"]);
    let d = doc(
        "bigquery",
        "SELECT ‸ FROM `my-project.analytics.events_*` WHERE _TABLE_SUFFIX > '2024'",
        Some(project()),
    );
    assert!(d.has("event") && d.has("user_id"), "{:?}", d.labels());
    let fine = "SELECT user_id, _TABLE_SUFFIX FROM `analytics.events_*` WHERE _TABLE_SUFFIX BETWEEN '20240101' AND '20240102';\n\
                SELECT name FROM `my-project.analytics.people`;\n\
                SELECT e.event, item.sku, off FROM analytics.events_20240101 e, UNNEST(e.items) AS item WITH OFFSET AS off;\n\
                SELECT AS STRUCT 1 AS a;\n\
                SELECT * FROM analytics.people PIVOT (COUNT(*) FOR name IN ('a' AS a)) WHERE a > 0";
    let d = doc("bigquery", fine, Some(project()));
    let found = d.diagnostics();
    assert!(found.is_empty(), "{:?}", messages(&found));
    let d = doc("bigquery", "SELECT nmae FROM analytics.people", Some(project()));
    assert_eq!(
        messages(&d.diagnostics()),
        [(Severity::Warning, "unknown column `nmae`".to_string())]
    );
    // Hover over a part of a quoted path shows what that part names.
    let d = doc(
        "bigquery",
        "SELECT 1 FROM `my-project.analytics.peo‸ple`",
        Some(project()),
    );
    assert!(
        d.hover().unwrap().starts_with("**table** `analytics.people`"),
        "{:?}",
        d.hover()
    );
}

#[test]
fn bigquery_completes_pipe_steps_structs_and_unnested_names() {
    let d = doc("bigquery", "FROM analytics.people |> ‸", Some(project()));
    let labels = d.labels();
    for step in [
        "WHERE",
        "AGGREGATE",
        "EXTEND",
        "SELECT",
        "ORDER BY",
        "LIMIT",
        "JOIN",
        "PIVOT",
    ] {
        assert!(labels.contains(&step.to_string()), "{step} in {labels:?}");
    }
    let d = doc("bigquery", "FROM analytics.people |> AGGREGATE ‸", Some(project()));
    assert!(d.has("name") && d.has("id"), "{:?}", d.labels());
    let d = doc(
        "bigquery",
        "FROM analytics.people |> AGGREGATE COUNT(*) G‸",
        Some(project()),
    );
    assert!(d.has("GROUP BY"), "{:?}", d.labels());
    let d = doc(
        "bigquery",
        "SELECT ‸ FROM UNNEST([1, 2]) AS n WITH OFFSET AS pos",
        Some(project()),
    );
    assert!(d.has("n") && d.has("pos"), "{:?}", d.labels());
    let d = doc("bigquery", "SELECT AS ‸", None);
    assert!(d.has("STRUCT") || d.labels().is_empty(), "{:?}", d.labels());
    let d = doc("bigquery", "SELECT AS S‸", None);
    assert_eq!(d.labels(), ["STRUCT"]);
    // Quoted with backticks.
    assert_eq!(
        doc("bigquery", "SELECT na‸me FROM t", None).take("Quote"),
        "SELECT `name` FROM t"
    );
    let d = doc("bigquery", "FROM t |> WHERE x‸", None);
    assert_eq!(d.take("Limit to 100 rows"), "FROM t |> WHERE x |> LIMIT 100");
}

#[test]
fn bigquery_formats_struct_types_and_pipes() {
    let d = doc(
        "bigquery",
        "select struct<a int64, b array<string>>(1, ['x']) as s, r'\\d', '''x''' from `p.d.t` |> where true",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT struct<a int64, b array<string>>(1, ['x']) AS s, r'\\d', '''x'''\nFROM `p.d.t`\n|> WHERE TRUE"
    );
}

#[test]
fn spanner_hints_and_then_return_read_cleanly() {
    let d = doc(
        "spanner",
        "@{USE_ADDITIONAL_PARALLELISM=TRUE} SELECT * FROM Singers@{FORCE_INDEX=SingersByName} WHERE id = @id;\n\
         INSERT OR UPDATE INTO Singers (id) VALUES (1) THEN RETURN id",
        None,
    );
    let found = d.diagnostics();
    assert!(found.is_empty(), "{:?}", messages(&found));
}

// ---------------------------------------------------------------------------
// Trino, Presto and Athena
// ---------------------------------------------------------------------------

#[test]
fn trino_completes_its_statements_and_unnested_columns() {
    let d = doc("trino", "EXPLAIN (TYPE ‸", None);
    assert_eq!(sorted(d.labels()), ["DISTRIBUTED", "IO", "LOGICAL", "VALIDATE"]);
    let d = doc("trino", "SHOW CREATE ‸", None);
    let labels = d.labels();
    for kind in ["TABLE", "VIEW", "MATERIALIZED VIEW", "SCHEMA", "FUNCTION"] {
        assert!(labels.contains(&kind.to_string()), "{kind} in {labels:?}");
    }
    let d = doc(
        "trino",
        "SELECT ‸ FROM public.sales CROSS JOIN UNNEST(ARRAY[1, 2]) WITH ORDINALITY AS u(v, n)",
        Some(warehouse()),
    );
    let labels = d.labels();
    for column in ["v", "n", "qty", "u"] {
        assert!(labels.contains(&column.to_string()), "{column} in {labels:?}");
    }
    let fine = "SELECT s.id, v, n FROM public.sales s CROSS JOIN UNNEST(ARRAY[1, 2]) WITH ORDINALITY AS u(v, n);\n\
                SELECT * FROM public.sales MATCH_RECOGNIZE (ORDER BY sold_at MEASURES A.price AS p PATTERN (A B+) DEFINE B AS price > PREV(price));\n\
                SELECT transform(ARRAY[qty], x -> x * 2) FROM public.sales";
    let d = doc("trino", fine, Some(warehouse()));
    assert!(d.diagnostics().is_empty(), "{:?}", messages(&d.diagnostics()));
}

#[test]
fn trino_converts_between_limit_and_fetch_first() {
    let d = doc("trino", "SELECT * FROM t‸ LIMIT 5", None);
    assert_eq!(
        d.take("Write the limit as `FETCH"),
        "SELECT * FROM t FETCH FIRST 5 ROWS ONLY"
    );
    assert!(!d.actions().iter().any(|t| t.contains("TOP")));
    assert_eq!(
        doc("trino", "SELECT na‸me FROM t", None).take("Quote"),
        "SELECT \"name\" FROM t"
    );
    // Trino has no `::`.
    assert!(
        !doc("trino", "SELECT CA‸ST(a AS int)", None)
            .actions()
            .iter()
            .any(|t| t.contains("::"))
    );
}

// ---------------------------------------------------------------------------
// Redshift
// ---------------------------------------------------------------------------

#[test]
fn redshift_offers_its_system_views_and_reads_its_syntax() {
    let d = doc("redshift", "SELECT * FROM svv_t‸", Some(warehouse()));
    assert!(d.has("svv_table_info") && d.has("svv_tables"), "{:?}", d.labels());
    let d = doc("redshift", "SELECT * FROM stl_que‸ry", Some(warehouse()));
    assert!(d.hover().unwrap().starts_with("**system view** `stl_query`"));
    let fine = "SELECT TOP 10 * FROM public.sales ORDER BY qty DESC;\n\
                SELECT APPROXIMATE COUNT(DISTINCT id) FROM public.sales;\n\
                SELECT * FROM svv_table_info;\n\
                SELECT dateadd(day, -7, current_date), datediff(week, sold_at, getdate()) FROM public.sales;\n\
                SELECT * FROM public.sales PIVOT (sum(qty) FOR id IN (1, 2))";
    let d = doc("redshift", fine, Some(warehouse()));
    assert!(d.diagnostics().is_empty(), "{:?}", messages(&d.diagnostics()));
    let d = doc("redshift", "SHOW ‸", None);
    assert!(d.has("search_path"), "{:?}", d.labels());
    let d = doc("redshift", "SHOW T‸", None);
    assert!(d.has("TABLES") && d.has("DATABASES"), "{:?}", d.labels());
}

#[test]
fn redshift_writes_limits_as_limit_or_top() {
    let d = doc("redshift", "SELECT * FROM t‸ LIMIT 5", None);
    assert_eq!(d.take("Write the limit as `TOP`"), "SELECT TOP 5 * FROM t");
    assert!(!d.actions().iter().any(|t| t.contains("FETCH")));
    let d = doc("redshift", "SELECT DISTINCT a‸ FROM t LIMIT 5", None);
    assert_eq!(d.take("Write the limit as `TOP`"), "SELECT DISTINCT TOP 5 a FROM t");
    let d = doc("redshift", "SELECT a::‸varchar FROM t", None);
    assert_eq!(d.take("Write the cast as `CAST"), "SELECT CAST(a AS varchar) FROM t");
}

// ---------------------------------------------------------------------------
// ClickHouse
// ---------------------------------------------------------------------------

#[test]
fn clickhouse_completes_its_clauses_settings_and_types() {
    let d = doc("clickhouse", "SELECT * FROM t PRE‸", None);
    assert_eq!(d.labels(), ["PREWHERE"]);
    let d = doc("clickhouse", "SELECT * FROM t SETTINGS max_th‸", None);
    assert_eq!(d.labels(), ["max_threads"]);
    let d = doc("clickhouse", "SELECT a::UIn‸", None);
    assert!(
        d.has("UInt64") && d.has("UInt8"),
        "types keep their case: {:?}",
        d.labels()
    );
    let d = doc("clickhouse", "SELECT a::uin‸", None);
    assert!(d.has("UInt64"), "{:?}", d.labels());
    let d = doc("clickhouse", "SELECT * FROM t ARRAY ‸", None);
    assert_eq!(d.labels(), ["JOIN"]);
    let d = doc(
        "clickhouse",
        "SELECT ‸ FROM public.events ARRAY JOIN tags AS tag",
        Some(warehouse()),
    );
    assert!(d.has("tag") && d.has("ts"), "{:?}", d.labels());
    let d = doc("clickhouse", "SELECT * FROM system.que‸", Some(warehouse()));
    assert_eq!(d.labels(), ["query_log"]);
}

#[test]
fn clickhouse_reads_its_own_syntax_without_false_errors_or_warnings() {
    let fine = "WITH 10 AS cap SELECT id, tag, quantile(0.9)(id), t.1 \
                FROM public.events FINAL ARRAY JOIN tags AS tag PREWHERE id > {min:UInt64} \
                WHERE id < cap ORDER BY id LIMIT 2 BY tag SETTINGS max_threads = 4 FORMAT JSONEachRow;\n\
                SELECT * FROM public.events SAMPLE 0.1 GLOBAL ANY LEFT JOIN public.sales USING id;\n\
                SELECT id > 1 ? 'a' : 'b', arrayMap(x -> x * 2, [1, 2]) FROM public.events";
    let d = doc("clickhouse", fine, Some(warehouse()));
    let found = d.diagnostics();
    assert!(found.is_empty(), "{:?}", messages(&found));
    let d = doc("clickhouse", "SELECT nope FROM public.events", Some(warehouse()));
    assert_eq!(
        messages(&d.diagnostics()),
        [(Severity::Warning, "unknown column `nope`".to_string())]
    );
}

#[test]
fn clickhouse_formats_its_clauses() {
    let d = doc(
        "clickhouse",
        "select a, count() from t final prewhere b = 1 where c = 2 group by a with totals order by a limit 1 by a settings max_threads = 1 format JSON",
        None,
    );
    assert_eq!(
        d.format(),
        "SELECT a, count()\nFROM t FINAL\nPREWHERE b = 1\nWHERE c = 2\nGROUP BY a WITH TOTALS\nORDER BY a\nLIMIT 1 BY a\nSETTINGS max_threads = 1\nFORMAT JSON"
    );
    assert_eq!(
        doc("clickhouse", "SELECT na‸me FROM t", None).take("Quote"),
        "SELECT `name` FROM t"
    );
}

#[test]
fn snowflake_and_redshift_functions_have_hover_signatures_and_hints() {
    let d = doc("snowflake", "SELECT IF‸F(a > 0, 'y', 'n') FROM t", None);
    let card = d.hover().unwrap();
    assert!(card.contains("iff(condition, expr1, expr2)"), "{card}");
    let d = doc("snowflake", "SELECT DATEADD(day, ‸", None);
    let help = d.service().signature_help(&d.q(), d.at).unwrap();
    assert_eq!(help.active_parameter, 1);
    assert_eq!(
        help.signatures[0].parameters,
        ["date_or_time_part", "value", "date_or_time_expr"]
    );
    let d = doc("redshift", "SELECT dateadd(day, -7, sold_at) FROM t", None);
    assert_eq!(hints(&d), ["datepart: ", "interval: ", "date: "]);
    let d = doc("redshift", "SELECT json_extract_path_t‸", None);
    assert_eq!(
        snippet(&d, "json_extract_path_text").as_deref(),
        Some("json_extract_path_text($1)")
    );
}

fn hints(d: &Doc) -> Vec<String> {
    d.service()
        .inlay_hints(&d.q(), 0..d.text().len())
        .into_iter()
        .map(|h| h.label)
        .collect()
}

fn snippet(d: &Doc, label: &str) -> Option<String> {
    let list = d.service().completion(&d.q(), d.at);
    let item = list.items.iter().find(|i| i.label == label);
    item.unwrap_or_else(|| panic!("no {label} in {:?}", d.labels()))
        .snippet
        .clone()
}

#[test]
fn spark_bigquery_trino_and_clickhouse_functions_have_hover_signatures_and_hints() {
    let d = doc("databricks", "SELECT * FROM t LATERAL VIEW expl‸ode(xs) e AS x", None);
    let card = d.hover().unwrap();
    assert!(card.contains("explode(expr)"), "{card}");
    let d = doc("databricks", "SELECT transform(xs, ‸", None);
    let help = d.service().signature_help(&d.q(), d.at).unwrap();
    assert_eq!(help.active_parameter, 1);
    assert_eq!(help.signatures[0].parameters, ["expr", "func"]);
    // Of `date_add`'s two forms, the one with as many arguments.
    let d = doc("databricks", "SELECT date_add(d, 7) FROM t", None);
    assert_eq!(hints(&d), ["start_date: ", "num_days: "]);

    // An `INTERVAL` argument says what it is; the snippet shows its shape.
    let d = doc(
        "bigquery",
        "SELECT DATE_ADD(d, INTERVAL 1 DAY), SAFE_DIVIDE(a, b) FROM t",
        None,
    );
    assert_eq!(hints(&d), ["date_expression: ", "X: ", "Y: "]);
    let d = doc("bigquery", "SELECT date_ad‸", None);
    assert_eq!(
        snippet(&d, "date_add").as_deref(),
        Some("date_add(${1:date_expression}, ${2:INTERVAL step_size step_unit})")
    );

    // Trino and Redshift write `current_date` without brackets.
    let d = doc("trino", "SELECT current_da‸", None);
    assert_eq!(snippet(&d, "current_date"), None);
    let d = doc("trino", "SELECT filter(xs, ‸", None);
    let help = d.service().signature_help(&d.q(), d.at).unwrap();
    assert_eq!(help.signatures[0].parameters, ["array", "function"]);
    let d = doc("redshift", "SELECT sysda‸", None);
    assert_eq!(snippet(&d, "sysdate"), None);
    let d = doc("redshift", "SELECT getda‸", None);
    assert_eq!(snippet(&d, "getdate").as_deref(), Some("getdate()"));

    let d = doc("clickhouse", "SELECT dateD‸iff('day', a, b, 'UTC') FROM t", None);
    let card = d.hover().unwrap();
    assert!(card.contains("dateDiff(unit, startdate, enddate, timezone)"), "{card}");
    let d = doc("clickhouse", "SELECT dateDiff('day', a, b, 'UTC') FROM t", None);
    assert_eq!(hints(&d), ["unit: ", "startdate: ", "enddate: ", "timezone: "]);
}

#[test]
fn clickhouse_offers_a_function_name_in_its_own_case() {
    let d = doc("clickhouse", "SELECT todate‸('2024-01-01')", None);
    assert_eq!(d.take("Write `todate` as `toDate`"), "SELECT toDate('2024-01-01')");
    let d = doc("clickhouse", "SELECT toDate‸('2024-01-01')", None);
    assert!(
        !d.actions().iter().any(|t| t.starts_with("Write `")),
        "{:?}",
        d.actions()
    );
}

#[test]
fn date_parts_written_as_words_are_keywords_not_columns() {
    let cache = || {
        let mut cache = CatalogCache::default();
        cache.put(&[], &[node("t", NodeKind::Table, "")]);
        cache.put(&path(&["t"]), &[node("d", NodeKind::Column, "DATE")]);
        cache
    };
    for (id, text) in [
        (
            "snowflake",
            "SELECT DATEADD(day, 1, d), DATEDIFF(month, d, d), DATE_PART(dow, d) FROM t",
        ),
        (
            "redshift",
            "SELECT dateadd(day, -7, d), datediff(week, d, d), date_part(dow, d) FROM t",
        ),
        (
            "databricks",
            "SELECT dateadd(DAY, 1, d), timestampdiff(HOUR, d, d) FROM t",
        ),
        (
            "bigquery",
            "SELECT DATE_TRUNC(d, WEEK(MONDAY)), DATE_DIFF(d, d, DAY), EXTRACT(ISOWEEK FROM d) FROM t",
        ),
    ] {
        let d = doc(id, text, Some(cache()));
        let found = d.diagnostics();
        assert!(found.is_empty(), "{id}: {:?}", messages(&found));
        let tokens = d.tokens();
        let part = if id == "bigquery" {
            "WEEK"
        } else if id == "databricks" {
            "DAY"
        } else {
            "day"
        };
        assert!(
            tokens.contains(&(part.to_string(), TokenType::Keyword)),
            "{id}: {part} in {tokens:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Every wave dialect
// ---------------------------------------------------------------------------

/// Each dialect's quotes, for names that need them: in rename, in a
/// code action, and in what completion inserts.
#[test]
fn every_dialect_quotes_names_its_own_way() {
    for (id, quoted) in [
        ("snowflake", "\"my col\""),
        ("bigquery", "`my col`"),
        ("databricks", "`my col`"),
        ("trino", "\"my col\""),
        ("redshift", "\"my col\""),
        ("clickhouse", "`my col`"),
    ] {
        let d = doc(id, "SELECT o.id FROM t o‸", None);
        assert_eq!(
            d.rename("my col"),
            format!("SELECT {quoted}.id FROM t {quoted}"),
            "{id}"
        );
        let mut cache = CatalogCache::default();
        cache.put(&[], &[node("t", NodeKind::Table, "")]);
        cache.put(&path(&["t"]), &[node("my col", NodeKind::Column, "")]);
        let d = doc(id, "SELECT ‸ FROM t", Some(cache));
        assert!(d.has(quoted), "{id}: {:?}", d.labels());
        let item = d
            .service()
            .completion(&d.q(), d.at)
            .items
            .into_iter()
            .find(|i| i.label == quoted)
            .unwrap();
        assert_eq!(item.filter_text.as_deref(), Some("my col"), "{id}");
        // Typed after an opening quote, the quoted name replaces the quotes
        // too: an editor's closing one, or none yet.
        let quote = &quoted[..1];
        for (text, replaced) in [
            (format!("SELECT {quote}m‸{quote} FROM t"), format!("{quote}m{quote}")),
            (format!("SELECT * FROM t WHERE {quote}m‸"), format!("{quote}m")),
        ] {
            let d = doc(id, &text, Some(columns_of_t(&["my col"])));
            assert!(d.has(quoted), "{id}: {text}: {:?}", d.labels());
            let range = d.service().completion_range(&d.q(), d.at).unwrap();
            assert_eq!(d.text()[range].to_string(), replaced, "{id}");
        }
    }
}

/// A table `t` whose columns are `names`.
fn columns_of_t(names: &[&str]) -> CatalogCache {
    let mut cache = CatalogCache::default();
    cache.put(&[], &[node("t", NodeKind::Table, "")]);
    let columns: Vec<CatalogNode> = names.iter().map(|n| node(n, NodeKind::Column, "")).collect();
    cache.put(&path(&["t"]), &columns);
    cache
}

#[test]
fn every_dialect_writes_a_name_bare_only_where_it_reads_it_so() {
    // Each dialect, a table's columns as its catalog holds them, and how
    // completion writes each.
    let cases: &[(&str, &[(&str, &str)])] = &[
        // Upper case is how Snowflake reads a bare name; `$` may follow.
        (
            "snowflake",
            &[
                ("ID", "ID"),
                ("note", "\"note\""),
                ("MixedCase", "\"MixedCase\""),
                ("AMOUNT$USD", "AMOUNT$USD"),
                ("my col", "\"my col\""),
            ],
        ),
        // Lower case is how Redshift reads one, as PostgreSQL does.
        (
            "redshift",
            &[
                ("id", "id"),
                ("OrderTotal", "\"OrderTotal\""),
                ("amount$usd", "amount$usd"),
                ("my col", "\"my col\""),
            ],
        ),
        // Trino reads every name in lower case, in quotes or not: a name
        // in other letters is written in quotes, as it is in the other
        // dialects that fold bare names to lower case.
        (
            "trino",
            &[
                ("order_total", "order_total"),
                ("Total", "\"Total\""),
                ("my col", "\"my col\""),
            ],
        ),
        // The others keep a bare name's case or match it in any case.
        (
            "bigquery",
            &[("Id", "Id"), ("order-total", "`order-total`"), ("select", "`select`")],
        ),
        (
            "databricks",
            &[
                ("OrderTotal", "OrderTotal"),
                ("2024_sales", "2024_sales"),
                ("my col", "`my col`"),
            ],
        ),
        (
            "hive",
            &[
                ("OrderTotal", "OrderTotal"),
                ("2024_sales", "2024_sales"),
                ("123", "`123`"),
            ],
        ),
        ("clickhouse", &[("OrderTotal", "OrderTotal"), ("my-col", "`my-col`")]),
    ];
    for (id, columns) in cases {
        let names: Vec<&str> = columns.iter().map(|(name, _)| *name).collect();
        let d = doc(id, "SELECT ‸ FROM t", Some(columns_of_t(&names)));
        let labels = d.labels();
        for (name, written) in *columns {
            assert!(
                labels.iter().any(|l| l == written),
                "{id}: {name} as {written} in {labels:?}"
            );
        }
    }
    // A name the statement gives is written as the statement writes it,
    // whatever case the dialect reads bare names in.
    for id in ["snowflake", "redshift"] {
        let d = doc(id, "WITH Recent AS (SELECT 1 AS total) SELECT ‸ FROM Recent", None);
        assert!(d.has("total"), "{id}: {:?}", d.labels());
        let d = doc(id, "WITH Recent AS (SELECT 1 AS total) SELECT * FROM R‸", None);
        assert!(d.has("Recent"), "{id}: {:?}", d.labels());
        let d = doc(id, "SELECT o.id FROM t o‸", None);
        assert_eq!(d.rename("ord"), "SELECT ord.id FROM t ord", "{id}");
    }
}

#[test]
fn every_dialect_has_an_outline_folding_and_selection() {
    for id in ["snowflake", "bigquery", "databricks", "trino", "redshift", "clickhouse"] {
        let d = doc(
            id,
            "WITH r AS (\n  SELECT 1 AS x\n)\nSELECT x FROM r;\nCREATE TABLE t (a INT, b INT)",
            None,
        );
        let symbols = d.service().symbols(&d.q());
        assert_eq!(symbols.len(), 2, "{id}");
        assert_eq!(symbols[0].children[0].name, "r", "{id}");
        assert_eq!(symbols[1].children[0].children.len(), 2, "{id}");
        assert!(!d.service().folding(&d.q()).is_empty(), "{id}");
        assert!(d.service().selection(&d.q(), 30).len() > 2, "{id}");
    }
}

// ---------------------------------------------------------------------------
// A large Databricks document (EDIT-009)
// ---------------------------------------------------------------------------

/// Every feature over `statements` five-line Databricks statements with a
/// Unity Catalog, each answer checked; how long each took.
fn every_feature(statements: usize) -> timing::Steps {
    let mut text = String::new();
    for i in 0..statements {
        text.push_str(&format!(
            "WITH r{i} AS (SELECT id, total, tags FROM main.sales.orders WHERE total > {i})\n\
             SELECT r{i}.id, c.name, round(r{i}.total, 2) AS amount, tag\n\
             FROM r{i} LATERAL VIEW explode(r{i}.tags) x AS tag\n\
             JOIN main.sales.customers c ON c.id = r{i}.id\n\
             QUALIFY row_number() OVER (PARTITION BY c.id ORDER BY r{i}.total) = 1;\n"
        ));
    }
    assert_eq!(text.lines().count(), statements * 5);
    let half = statements / 2;
    let middle = text.find(&format!("SELECT r{half}.id")).unwrap() + format!("SELECT r{half}.").len();
    let marked = format!("{}‸{}", &text[..middle], &text[middle..]);
    let mut steps = timing::Steps::default();
    let d = steps.time("open (parse every statement)", || {
        doc("databricks", &marked, Some(unity()))
    });
    let s = d.service();
    let q = d.q();
    let diagnostics = steps.time("diagnostics, names checked", || s.diagnostics(&q));
    assert!(diagnostics.is_empty(), "{:?}", messages(&diagnostics));
    let completion = steps.time("completion of a CTE's columns", || s.completion(&q, d.at));
    let labels: Vec<&str> = completion.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["id", "tags", "total"]);
    let hover = steps.time("hover over a column", || s.hover(&q, d.at + 1));
    assert!(hover.is_some());
    let formatted = steps.time("formatting the whole document", || s.format(&q, None));
    assert!(!formatted.is_empty());
    let tokens = steps.time("semantic tokens", || s.semantic_tokens(&q, None));
    assert!(tokens.len() > statements * 20);
    let symbols = steps.time("symbols", || s.symbols(&q));
    assert_eq!(symbols.len(), statements);
    steps.time("inlay hints", || s.inlay_hints(&q, 0..d.text().len()));
    let actions = steps.time("code actions", || s.code_actions(&q, d.at..d.at));
    assert!(!actions.is_empty());
    steps
}

/// Every feature over 1,000 five-line Databricks statements with a Unity
/// Catalog, as a long notebook export would be, and the work growing
/// linearly with the document: a tenth of it, read ten times, takes about
/// as long (`timing::assert_linear`). The times are printed.
#[test]
fn every_feature_answers_quickly_in_a_five_thousand_line_databricks_document() {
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
    eprintln!("{} lines of Databricks SQL:\n{steps}", STATEMENTS * 5);
}

// ---------------------------------------------------------------------------
// Databricks functions known by name alone, and a warehouse that stops
// ---------------------------------------------------------------------------

/// What a stand-in warehouse was sent and what it did, shared with the
/// test.
#[derive(Default)]
struct Log {
    asked: Vec<String>,
    /// Whether the warehouse is running.
    running: bool,
    /// Whether the connection has warned that the next statement starts
    /// the stopped warehouse.
    announced: bool,
    /// How many statements started the warehouse.
    started: usize,
}

type SharedLog = std::sync::Arc<std::sync::Mutex<Log>>;

fn log(running: bool) -> SharedLog {
    std::sync::Arc::new(std::sync::Mutex::new(Log {
        running,
        ..Log::default()
    }))
}

/// A Databricks warehouse behind gridpnt's connection to it. While it
/// runs, statements are answered as recorded from one: `SHOW FUNCTIONS`
/// names two Unity Catalog functions and `DESCRIBE FUNCTION` describes
/// them. Once it has stopped, the connection does what the real one does
/// (D-017, SAFE-008): it refuses the first statement with its warning, and
/// runs the next one, which starts the warehouse.
struct Warehouse {
    log: SharedLog,
}

impl gridpnt::backend::Backend for Warehouse {
    fn label(&self) -> String {
        "warehouse".into()
    }
    fn children(&mut self, _: &[String]) -> gridpnt::backend::Result<Vec<CatalogNode>> {
        Ok(Vec::new())
    }
    fn relation_sql(&self, _: &[String]) -> Option<String> {
        None
    }
    fn query(
        &mut self,
        sql: &str,
        _: &gridpnt::backend::Limits,
    ) -> gridpnt::backend::Result<gridpnt::backend::ResultSet> {
        use gridpnt::backend::{ResultSet, Value};
        let mut log = self.log.lock().unwrap();
        log.asked.push(sql.to_string());
        if !log.running {
            if !log.announced {
                log.announced = true;
                return Err(
                    "warehouse \"w\" is stopped. Running a query will start it, which costs money. Run again to go ahead."
                        .into(),
                );
            }
            log.started += 1;
            log.running = true;
        }
        let lines: &[&str] = match sql {
            "SELECT version()" => &["3.5.0 0a1b2c3"],
            "SHOW FUNCTIONS" => &["abs", "main.default.tax", "main.default.vat"],
            "DESCRIBE FUNCTION `main`.`default`.`tax`" => &[
                "Function:    main.default.tax",
                "Type:        SCALAR",
                "Input:       amount DOUBLE",
                "             rate   DOUBLE",
                "Returns:     DOUBLE",
                "Comment:     Adds VAT",
            ],
            "DESCRIBE FUNCTION `main`.`default`.`vat`" => &[
                "Function:    main.default.vat",
                "Type:        SCALAR",
                "Input:       amount DOUBLE",
                "Returns:     DOUBLE",
                "Comment:     The VAT on an amount",
            ],
            _ => return Err("[SCHEMA_NOT_FOUND] The schema `_impala_builtins` cannot be found.".into()),
        };
        Ok(ResultSet {
            columns: vec!["function".into()],
            rows: lines.iter().map(|l| vec![Value::Text(l.to_string())]).collect(),
            ..ResultSet::default()
        })
    }
    fn start_announced(&self) -> bool {
        self.log.lock().unwrap().announced
    }
    fn canceller(&self) -> gridpnt::backend::Cancel {
        Box::new(|| {})
    }
}

/// A Databricks document over `source`, which is the connection `name`,
/// with the cursor at `at`.
fn databricks_doc(source: &std::sync::Arc<Source>, name: &str, text: &str, at: usize) -> Doc {
    let dialect = dialect::by_name("databricks").unwrap();
    let context = Context {
        connection: Some(ConnectionInfo {
            name: name.into(),
            dialect,
            write: false,
            store: None,
        }),
        dialect,
        directive: None,
        body_start: 0,
        chosen_by: "test",
        notes: Vec::new(),
    };
    Doc {
        document: Document::new("file:///t.sql", "sql", 1, text.to_string()),
        analysis: analysis::analyze(text, &context, None),
        context,
        view: source.view(),
        cancel: Cancel::default(),
        at,
    }
}

#[test]
fn a_unity_catalog_function_listed_by_name_is_described_when_first_needed() {
    let log = log(true);
    let dialect = dialect::by_name("databricks").unwrap();
    let text = "SELECT tax(total, 0.2) FROM main.sales.orders";
    let backend = Warehouse {
        log: std::sync::Arc::clone(&log),
    };
    let source = Source::new("warehouse", dialect, unity(), Some(Box::new(backend)), false);
    let d = databricks_doc(&source, "warehouse", text, text.find("tax").unwrap() + 1);
    // The list is read in the background; the description arrives with it
    // or with a later request.
    let mut card = None;
    for _ in 0..100 {
        card = d.hover().filter(|c| c.contains("Adds VAT"));
        if card.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let card = card.expect("the function is described");
    assert!(card.contains("tax(amount DOUBLE, rate DOUBLE) → DOUBLE"), "{card}");
    assert!(card.contains("*user-defined, in `main.default`*"), "{card}");
    let help = d
        .service()
        .signature_help(&d.q(), text.find("0.2").unwrap())
        .expect("signature help");
    assert_eq!(help.active_parameter, 1);
    assert_eq!(help.signatures[0].parameters, ["amount DOUBLE", "rate DOUBLE"]);
    let log = log.lock().unwrap();
    let described = log.asked.iter().filter(|sql| sql.starts_with("DESCRIBE")).count();
    assert_eq!(described, 1, "{:?}", log.asked);
    assert!(
        log.asked
            .iter()
            .all(|sql| gridpnt::guard::classify(sql).allowed_read_only()),
        "every statement sent is a read: {:?}",
        log.asked
    );
}

#[test]
fn a_stopped_warehouse_is_asked_for_nothing_after_it_refuses_the_first_statement() {
    let dir = Dir::new("stopped-warehouse");
    std::fs::create_dir_all(&dir.0).unwrap();
    // A list stored by an earlier session, with a function known by name
    // alone: describing it would be a second statement.
    let stored = serde_json::json!({
        "dialect": "spark",
        "server_version": "3.5.0",
        "origin": "Connection",
        "functions": [{
            "name": "tax",
            "schema": "main.default",
            "kind": "Scalar",
            "signatures": [{ "parameters": ["..."], "returns": "" }],
            "description": "",
            "user_defined": true
        }]
    });
    std::fs::write(dir.0.join("functions-stopped.json"), stored.to_string()).unwrap();
    let log = log(false);
    let dialect = dialect::by_name("databricks").unwrap();
    let text = "SELECT tax(total, 0.2) FROM t";
    let backend = Warehouse {
        log: std::sync::Arc::clone(&log),
    };
    let cache = CatalogCache::at(dir.0.join("catalog-stopped.json"));
    let source = Source::new("stopped", dialect, cache, Some(Box::new(backend)), false);
    let d = databricks_doc(&source, "stopped", text, text.find("tax").unwrap() + 1);
    // Hover and signature help a few times while the list is read.
    for _ in 0..10 {
        let _ = d.hover();
        let _ = d.service().signature_help(&d.q(), text.find("0.2").unwrap());
        std::thread::sleep(Duration::from_millis(50));
    }
    let log = log.lock().unwrap();
    assert_eq!(log.started, 0, "the warehouse was started: {:?}", log.asked);
    assert_eq!(log.asked, ["SELECT version()"], "nothing after the refusal");
}

#[test]
fn a_warehouse_that_stops_during_the_session_is_never_started() {
    let log = log(true);
    let dialect = dialect::by_name("databricks").unwrap();
    let text = "SELECT tax(total, 0.2), vat(total) FROM main.sales.orders";
    let backend = Warehouse {
        log: std::sync::Arc::clone(&log),
    };
    let source = Source::new("warehouse", dialect, unity(), Some(Box::new(backend)), false);
    // The list is read while the warehouse runs.
    let mut read = false;
    for _ in 0..100 {
        read = source.functions().origin == gridpnt::lsp::functions::Origin::Connection;
        if read {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(read, "the list was read: {:?}", log.lock().unwrap().asked);
    // Then the warehouse stops. Describing `tax` is refused, which arms the
    // connection: whatever it is sent next starts the warehouse.
    log.lock().unwrap().running = false;
    let tax = databricks_doc(&source, "warehouse", text, text.find("tax").unwrap() + 1);
    let card = tax.hover().unwrap_or_default();
    assert!(!card.contains("Adds VAT"), "{card}");
    // So `vat`, which the list also knows by name alone, is not described,
    // and nothing else is asked this session.
    let vat = databricks_doc(&source, "warehouse", text, text.find("vat").unwrap() + 1);
    for _ in 0..3 {
        let _ = vat.hover();
        let _ = vat.service().signature_help(&vat.q(), text.find("vat(").unwrap() + 4);
        let _ = tax.hover();
    }
    let log = log.lock().unwrap();
    assert_eq!(log.started, 0, "the warehouse was started: {:?}", log.asked);
    assert_eq!(
        log.asked,
        [
            "SELECT version()",
            "SHOW FUNCTIONS",
            "DESCRIBE FUNCTION `main`.`default`.`tax`"
        ]
    );
}
