//! The SQL dialects with grammars of their own beyond L2 (T-SQL, Oracle,
//! Db2, SAP HANA, Teradata and Firebird), fixture by fixture: a document
//! with a cursor (`‸`) over a small catalog, and what each request
//! answers. Then every feature timed over a 5,000-line document in each.
//! (EDIT-003, EDIT-005, EDIT-008, EDIT-009, D-052)

use std::time::{Duration, Instant};

use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::analysis::{self, Analysis};
use gridpnt::lsp::catalog::{Source, View};
use gridpnt::lsp::context::{ConnectionInfo, Context};
use gridpnt::lsp::dialect;
use gridpnt::lsp::document::Document;
use gridpnt::lsp::features::{SymbolKind, TokenType};
use gridpnt::lsp::service::{self, Cancel, Completion, Diagnostic, Edit, LanguageService, Query};

const CURSOR: char = '‸';

fn node(name: &str, kind: NodeKind, detail: &str) -> CatalogNode {
    CatalogNode {
        name: name.into(),
        kind,
        detail: detail.into(),
        has_children: kind != NodeKind::Column,
    }
}

/// A catalog with `schema` (none for Firebird, whose tables are at the top)
/// holding `orders`, `customers`, `audit$log`, `Order Details`, the view
/// `MixedCase` and the table `archive` (both created quoted, so stored as
/// written). With `upper`, the plain names are in upper case, as a
/// database that folds unquoted names to it keeps them.
fn catalog(schema: Option<&str>, upper: bool) -> CatalogCache {
    let name = |s: &str| if upper { s.to_uppercase() } else { s.to_string() };
    let mut cache = CatalogCache::default();
    let at: Vec<String> = schema.iter().map(|s| s.to_string()).collect();
    if let Some(schema) = schema {
        cache.put(&[], &[node(schema, NodeKind::Schema, "")]);
    }
    cache.put(
        &at,
        &[
            node(&name("orders"), NodeKind::Table, "every order"),
            node(&name("customers"), NodeKind::Table, ""),
            node(&name("audit$log"), NodeKind::Table, ""),
            node("Order Details", NodeKind::Table, ""),
            node("MixedCase", NodeKind::View, ""),
            node("archive", NodeKind::Table, ""),
        ],
    );
    let mut columns = |table: &str, list: &[(String, &str)]| {
        let mut path = at.clone();
        path.push(table.to_string());
        let nodes: Vec<CatalogNode> = list
            .iter()
            .map(|(column, detail)| node(column, NodeKind::Column, detail))
            .collect();
        cache.put(&path, &nodes);
    };
    columns(
        &name("orders"),
        &[
            (name("order_id"), "integer"),
            (name("customer_id"), "integer"),
            (name("total"), "decimal(10,2)"),
            ("Created At".into(), "timestamp"),
        ],
    );
    columns(
        &name("customers"),
        &[(name("customer_id"), "integer"), (name("name"), "varchar(100)")],
    );
    columns(
        "Order Details",
        &[(name("order_id"), "integer"), ("Unit Price".into(), "decimal(10,2)")],
    );
    columns("MixedCase", &[("Id".into(), "integer")]);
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

    fn items(&self) -> Vec<Completion> {
        self.service().completion(&self.q(), self.at).items
    }

    fn labels(&self) -> Vec<String> {
        self.items().into_iter().map(|item| item.label).collect()
    }

    fn hover(&self) -> Option<String> {
        self.service().hover(&self.q(), self.at).map(|h| h.markdown)
    }

    fn diagnostics(&self) -> Vec<Diagnostic> {
        self.service().diagnostics(&self.q())
    }

    fn messages(&self) -> Vec<String> {
        self.diagnostics().into_iter().map(|d| d.message).collect()
    }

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

    fn rename(&self, new_name: &str) -> String {
        self.apply(&self.service().rename(&self.q(), self.at, new_name).unwrap())
    }

    fn action_titles(&self) -> Vec<String> {
        self.service()
            .code_actions(&self.q(), self.at..self.at)
            .into_iter()
            .map(|a| a.title)
            .collect()
    }

    fn take_action(&self, title: &str) -> String {
        let action = self
            .service()
            .code_actions(&self.q(), self.at..self.at)
            .into_iter()
            .find(|a| a.title.starts_with(title))
            .unwrap_or_else(|| panic!("no {title:?} in {:?}", self.action_titles()));
        self.apply(&action.edits)
    }

    /// The semantic token type of each token, by its text.
    fn token_types(&self) -> Vec<(String, TokenType)> {
        self.service()
            .semantic_tokens(&self.q(), None)
            .iter()
            .map(|t| (self.text()[t.range.clone()].to_string(), t.token_type))
            .collect()
    }
}

fn sorted(mut labels: Vec<String>) -> Vec<String> {
    labels.sort();
    labels
}

/// The quoted label and the bare text an editor filters it by.
fn written(d: &Doc, bare: &str) -> Option<(String, String)> {
    d.items()
        .into_iter()
        .find(|item| item.filter_text.as_deref().unwrap_or(&item.label) == bare)
        .map(|item| (item.label.clone(), item.filter_text.unwrap_or(item.label)))
}

// ---------------------------------------------------------------------------
// T-SQL
// ---------------------------------------------------------------------------

#[test]
fn tsql_reads_batches_variables_and_its_own_clauses() {
    let script = "SET NOCOUNT ON;\n\
        DECLARE @n int = 5, @since datetime2 = DATEADD(day, -7, SYSDATETIME());\n\
        SELECT TOP (@n) WITH TIES o.order_id, d.[Unit Price], c.name\n\
        FROM dbo.orders AS o WITH (NOLOCK)\n\
        JOIN dbo.[Order Details] d ON d.order_id = o.order_id\n\
        CROSS APPLY (SELECT TOP 1 c.name FROM dbo.customers c WHERE c.customer_id = o.customer_id) AS c\n\
        WHERE o.[Created At] >= @since AND @@ROWCOUNT >= 0\n\
        ORDER BY o.total DESC\n\
        OPTION (RECOMPILE);\n\
        IF @n > 1\n\
        BEGIN\n\
            PRINT N'many';\n\
            SELECT * INTO #recent FROM dbo.orders WHERE total > 100;\n\
        END\n\
        ELSE\n\
            THROW 50000, 'none', 1;\n\
        GO\n\
        SELECT r.order_id FROM #recent r ORDER BY r.order_id OFFSET 10 ROWS FETCH NEXT 5 ROWS ONLY;\n";
    let d = doc("tsql", script, Some(catalog(Some("dbo"), false)));
    assert_eq!(d.messages(), Vec::<String>::new());
    // A misspelt column is still found, and a missing expression.
    let d = doc(
        "tsql",
        "SELECT o.totl FROM dbo.orders o",
        Some(catalog(Some("dbo"), false)),
    );
    assert_eq!(d.messages(), ["no column `totl` in `o`"]);
    let d = doc("tsql", "SELECT TOP (5) a FROM t WHERE", None);
    assert_eq!(d.messages(), ["expected an expression"]);
}

#[test]
fn tsql_variables_have_definitions_references_renames_and_cards() {
    let text = "DECLARE @total money = 0, @n int;\n\
        SET @total = @total + 1;\n\
        SELECT @to‸tal AS t, @n;\n\
        GO\n\
        SELECT @total;";
    let d = doc("tsql", text, None);
    let definition = d.service().definition(&d.q(), d.at);
    assert_eq!(d.texts(&definition), ["@total"]);
    assert_eq!(definition[0].start, 8);
    // Four in the first batch; the one after `GO` is another batch's.
    let references = d.service().references(&d.q(), d.at, true);
    assert_eq!(references.len(), 4, "{references:?}");
    assert_eq!(
        d.rename("sum"),
        "DECLARE @sum money = 0, @n int;\nSET @sum = @sum + 1;\nSELECT @sum AS t, @n;\nGO\nSELECT @total;"
    );
    assert_eq!(d.rename("@sum"), d.rename("sum"));
    assert_eq!(
        d.hover().unwrap(),
        "**variable** `@total` (`money`) — declared on line 1"
    );
    // Completion after `@` offers the batch's variables, after `@@` the
    // globals.
    let d = doc("tsql", "DECLARE @total money, @n int;\nSELECT @‸", None);
    assert_eq!(sorted(d.labels()), ["n", "total"]);
    let d = doc("tsql", "SELECT @@ROW‸", None);
    assert!(d.labels().contains(&"ROWCOUNT".to_string()), "{:?}", d.labels());
    let d = doc("tsql", "SELECT @@ROW‸COUNT", None);
    assert!(d.hover().unwrap().starts_with("**global** `@@ROWCOUNT`"));
    // Where a value goes, the variables come with their `@`.
    let d = doc("tsql", "DECLARE @total money;\nSELECT a FROM t WHERE a > ‸", None);
    assert!(d.labels().contains(&"@total".to_string()), "{:?}", d.labels());
    // The outline lists them.
    let d = doc("tsql", "DECLARE @total money, @n int;\nSELECT @n;", None);
    let symbols = d.service().symbols(&d.q());
    let variables: Vec<&str> = symbols
        .iter()
        .flat_map(|s| s.children.iter().chain(std::iter::once(s)))
        .filter(|s| s.kind == SymbolKind::Variable)
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(variables, ["@total", "@n"]);
}

#[test]
fn tsql_quotes_names_with_brackets() {
    let shop = || Some(catalog(Some("dbo"), false));
    // Completion.
    let d = doc("tsql", "SELECT * FROM dbo.‸", shop());
    assert_eq!(
        written(&d, "Order Details"),
        Some(("[Order Details]".into(), "Order Details".into()))
    );
    assert_eq!(written(&d, "orders"), Some(("orders".into(), "orders".into())));
    // Names compare in any case, so case alone never calls for brackets.
    assert_eq!(written(&d, "MixedCase"), Some(("MixedCase".into(), "MixedCase".into())));
    assert_eq!(written(&d, "archive"), Some(("archive".into(), "archive".into())));
    // Typed inside a bracket, the item replaces it from the bracket on.
    let inside = doc("tsql", "SELECT * FROM dbo.[Ord‸", shop());
    assert!(
        inside.labels().contains(&"[Order Details]".to_string()),
        "{:?}",
        inside.labels()
    );
    let range = inside.service().completion_range(&inside.q(), inside.at).unwrap();
    assert_eq!(&inside.text()[range], "[Ord");
    // `$` and `#` may follow a name's first letter unquoted.
    assert_eq!(written(&d, "audit$log"), Some(("audit$log".into(), "audit$log".into())));
    let d = doc("tsql", "SELECT ‸ FROM dbo.orders", shop());
    assert_eq!(
        written(&d, "Created At"),
        Some(("[Created At]".into(), "Created At".into()))
    );
    // `*` expanded.
    let d = doc("tsql", "SELECT *‸ FROM dbo.orders", shop());
    assert_eq!(
        d.take_action("Expand `*`"),
        "SELECT order_id, customer_id, total, [Created At] FROM dbo.orders"
    );
    // Rename.
    let d = doc("tsql", "SELECT o.order_id FROM dbo.orders o‸", None);
    assert_eq!(
        d.rename("order list"),
        "SELECT [order list].order_id FROM dbo.orders [order list]"
    );
    assert_eq!(d.rename("select"), "SELECT [select].order_id FROM dbo.orders [select]");
    assert_eq!(d.rename("o$1"), "SELECT o$1.order_id FROM dbo.orders o$1");
    // The quote action.
    let d = doc("tsql", "SELECT na‸me FROM t", None);
    assert_eq!(d.take_action("Quote"), "SELECT [name] FROM t");
}

#[test]
fn tsql_writes_a_limit_as_top_or_offset_fetch() {
    let d = doc("tsql", "SELECT * FROM t‸ ORDER BY a", None);
    assert_eq!(d.take_action("Limit to 100 rows"), "SELECT TOP 100 * FROM t ORDER BY a");
    let d = doc("tsql", "SELECT TOP 5 * FROM t‸ ORDER BY a", None);
    assert!(!d.action_titles().iter().any(|t| t.starts_with("Limit to")));
    assert_eq!(
        d.take_action("Write the limit as `OFFSET"),
        "SELECT * FROM t ORDER BY a OFFSET 0 ROWS FETCH NEXT 5 ROWS ONLY"
    );
    let d = doc(
        "tsql",
        "SELECT * FROM t‸ ORDER BY a OFFSET 0 ROWS FETCH NEXT 5 ROWS ONLY",
        None,
    );
    assert_eq!(
        d.take_action("Write the limit as `TOP`"),
        "SELECT TOP 5 * FROM t ORDER BY a"
    );
    // Without an ORDER BY there is no OFFSET form to write.
    let d = doc("tsql", "SELECT TOP 5 * FROM t‸", None);
    assert!(!d.action_titles().iter().any(|t| t.starts_with("Write the limit")));
}

#[test]
fn tsql_formats_batches_and_blocks() {
    let d = doc(
        "tsql",
        "declare @n int = 5\nif @n > 1 begin select a, b from t where x = @n end else print 'none'\ngo\nselect top 5 a from t",
        None,
    );
    assert_eq!(
        d.format(),
        "DECLARE @n int = 5\n\
         IF @n > 1\n\
         BEGIN\n    \
             SELECT a, b\n    \
             FROM t\n    \
             WHERE x = @n\n\
         END\n\
         ELSE\n    \
             PRINT 'none'\n\
         GO\n\
         SELECT TOP 5 a\n\
         FROM t"
    );
}

#[test]
fn tsql_tokens_functions_and_signatures() {
    let d = doc(
        "tsql",
        "DECLARE @n int;\nSELECT TRY_CONVERT(int, o.total), @@ROWCOUNT, @n FROM [dbo].[orders] o",
        None,
    );
    let found = d.token_types();
    for expected in [
        ("DECLARE", TokenType::Keyword),
        ("@n", TokenType::Parameter),
        ("@@ROWCOUNT", TokenType::Parameter),
        ("TRY_CONVERT", TokenType::Function),
        ("[dbo]", TokenType::Namespace),
        ("[orders]", TokenType::Class),
        ("total", TokenType::Property),
    ] {
        assert!(
            found.contains(&(expected.0.to_string(), expected.1)),
            "{expected:?} in {found:?}"
        );
    }
    let d = doc("tsql", "SELECT DATEADD(day, ‸", None);
    let help = d.service().signature_help(&d.q(), d.at).unwrap();
    assert!(help.signatures[0].label.to_uppercase().starts_with("DATEADD("));
    assert_eq!(help.active_parameter, 1);
    // SQL Server has no `length`: its own `LEN` is offered instead.
    let d = doc("tsql", "SELECT le‸", None);
    let labels: Vec<String> = d.labels().iter().map(|l| l.to_lowercase()).collect();
    assert!(labels.contains(&"len".to_string()), "{labels:?}");
    assert!(!labels.contains(&"length".to_string()), "{labels:?}");
}

// ---------------------------------------------------------------------------
// Oracle
// ---------------------------------------------------------------------------

#[test]
fn oracle_reads_hierarchies_outer_joins_quotes_and_plsql() {
    let script = "SELECT LEVEL, e.employee_id, PRIOR e.last_name AS manager, SYS_CONNECT_BY_PATH(e.last_name, '/') AS path\n\
        FROM employees e\n\
        START WITH e.manager_id IS NULL\n\
        CONNECT BY NOCYCLE PRIOR e.employee_id = e.manager_id\n\
        ORDER SIBLINGS BY e.last_name;\n\
        SELECT o.order_id, c.name FROM orders o, customers c WHERE c.customer_id(+) = o.customer_id AND ROWNUM <= 10;\n\
        SELECT q'[It's; here]' AS s, NVL(NULL, 1), DECODE(1, 1, 'a', 'b'), SYSDATE FROM dual;\n\
        SELECT * FROM orders@remote_db;\n\
        DECLARE\n\
          v_total NUMBER := 0;\n\
        BEGIN\n\
          SELECT SUM(total) INTO v_total FROM orders;\n\
          IF v_total > 0 THEN\n\
            DBMS_OUTPUT.PUT_LINE('total ' || v_total);\n\
          END IF;\n\
        EXCEPTION\n\
          WHEN NO_DATA_FOUND THEN NULL;\n\
        END;\n\
        /\n";
    let d = doc("oracle", script, None);
    assert_eq!(d.messages(), Vec::<String>::new());
    let d = doc("oracle", "SELECT * FROM dual CONNECT BY", None);
    assert_eq!(d.messages(), ["expected an expression"]);
}

#[test]
fn oracle_variables_are_found_through_a_block() {
    let text = "DECLARE\n  v_total NUMBER := 0;\nBEGIN\n  SELECT SUM(total) INTO v_total FROM orders;\n  v_total := v_total + 1;\n  DBMS_OUTPUT.PUT_LINE(v_to‸tal);\nEND;\n/";
    let d = doc("oracle", text, Some(catalog(Some("SALES"), true)));
    assert_eq!(d.messages(), Vec::<String>::new());
    let definition = d.service().definition(&d.q(), d.at);
    assert_eq!(d.texts(&definition), ["v_total"]);
    assert_eq!(d.service().references(&d.q(), d.at, true).len(), 5);
    assert_eq!(d.rename("v_sum"), text.replace('‸', "").replace("v_total", "v_sum"));
    assert_eq!(
        d.hover().unwrap(),
        "**variable** `v_total` (`NUMBER`) — declared on line 2"
    );
}

#[test]
fn oracle_quotes_names_with_double_quotes_in_upper_case() {
    let shop = || Some(catalog(Some("SALES"), true));
    // Names in upper case need no quotes; any other name keeps its case
    // only in quotes.
    let d = doc("oracle", "SELECT * FROM sales.‸", shop());
    assert_eq!(written(&d, "ORDERS"), Some(("ORDERS".into(), "ORDERS".into())));
    assert_eq!(written(&d, "AUDIT$LOG"), Some(("AUDIT$LOG".into(), "AUDIT$LOG".into())));
    assert_eq!(
        written(&d, "MixedCase"),
        Some(("\"MixedCase\"".into(), "MixedCase".into()))
    );
    // A table created as "archive": bare, the name would read ARCHIVE.
    assert_eq!(written(&d, "archive"), Some(("\"archive\"".into(), "archive".into())));
    // Typed inside quotes, the item replaces them whole.
    let inside = doc("oracle", "SELECT * FROM sales.\"arc‸\"", shop());
    assert!(
        inside.labels().contains(&"\"archive\"".to_string()),
        "{:?}",
        inside.labels()
    );
    let range = inside.service().completion_range(&inside.q(), inside.at).unwrap();
    assert_eq!(&inside.text()[range], "\"arc\"");
    assert_eq!(
        written(&d, "Order Details"),
        Some(("\"Order Details\"".into(), "Order Details".into()))
    );
    let d = doc("oracle", "SELECT *‸ FROM sales.orders", shop());
    assert_eq!(
        d.take_action("Expand `*`"),
        "SELECT ORDER_ID, CUSTOMER_ID, TOTAL, \"Created At\" FROM sales.orders"
    );
    // A name the document writes bare is right as written.
    let d = doc(
        "oracle",
        "WITH r AS (SELECT order_id, total FROM sales.orders) SELECT *‸ FROM r",
        shop(),
    );
    assert_eq!(
        d.take_action("Expand `*`"),
        "WITH r AS (SELECT order_id, total FROM sales.orders) SELECT order_id, total FROM r"
    );
    let d = doc("oracle", "SELECT o.order_id FROM orders o‸", None);
    assert_eq!(
        d.rename("order list"),
        "SELECT \"order list\".order_id FROM orders \"order list\""
    );
    assert_eq!(d.rename("select"), "SELECT \"select\".order_id FROM orders \"select\"");
    assert_eq!(d.rename("ord"), "SELECT ord.order_id FROM orders ord");
    // Quoting a name keeps the name the database reads: upper case.
    let d = doc("oracle", "SELECT order_‸id FROM t", None);
    assert_eq!(d.take_action("Quote"), "SELECT \"ORDER_ID\" FROM t");
}

#[test]
fn oracle_writes_a_limit_as_fetch_first_or_rownum() {
    let d = doc("oracle", "SELECT * FROM t‸", None);
    assert_eq!(
        d.take_action("Limit to 100 rows"),
        "SELECT * FROM t FETCH FIRST 100 ROWS ONLY"
    );
    let d = doc("oracle", "SELECT * FROM t‸ WHERE a = 1 FETCH FIRST 5 ROWS ONLY", None);
    assert_eq!(
        d.take_action("Write the limit with `ROWNUM`"),
        "SELECT * FROM t WHERE a = 1 AND ROWNUM <= 5"
    );
    // ROWNUM counts before ORDER BY sorts, so an ordered query is wrapped.
    let d = doc("oracle", "SELECT * FROM t‸ ORDER BY a FETCH FIRST 5 ROWS ONLY", None);
    assert_eq!(
        d.take_action("Write the limit with `ROWNUM`"),
        "SELECT * FROM (SELECT * FROM t ORDER BY a) WHERE ROWNUM <= 5"
    );
    let d = doc("oracle", "SELECT * FROM t‸ WHERE ROWNUM <= 5", None);
    assert_eq!(
        d.take_action("Write the limit as `FETCH FIRST`"),
        "SELECT * FROM t FETCH FIRST 5 ROWS ONLY"
    );
}

// ---------------------------------------------------------------------------
// Db2
// ---------------------------------------------------------------------------

#[test]
fn db2_reads_registers_isolation_and_sql_pl() {
    let script = "SELECT CURRENT DATE, CURRENT TIMESTAMP - 1 DAY FROM SYSIBM.SYSDUMMY1;\n\
        VALUES CURRENT SCHEMA;\n\
        SELECT o.order_id, o.total FROM sales.orders o ORDER BY o.total DESC FETCH FIRST 10 ROWS ONLY WITH UR;\n\
        SELECT customer_id, SUM(total) OVER (PARTITION BY customer_id) FROM sales.orders;\n";
    let d = doc("db2", script, Some(catalog(Some("SALES"), true)));
    assert_eq!(d.messages(), Vec::<String>::new());
    let procedure = "CREATE PROCEDURE sales.touch (IN p_id INTEGER)\n\
        LANGUAGE SQL\n\
        BEGIN\n\
          DECLARE v_total DECIMAL(10,2) DEFAULT 0;\n\
          SELECT total INTO v_total FROM sales.orders WHERE order_id = p_id;\n\
          IF v_total > 100 THEN\n\
            SET v_total = v_total - 1;\n\
          END IF;\n\
        END@\n";
    let d = doc("db2", procedure, Some(catalog(Some("SALES"), true)));
    assert_eq!(d.messages(), Vec::<String>::new());
    let at = procedure.rfind("v_total - 1").unwrap();
    let d = doc("db2", &format!("{}‸{}", &procedure[..at], &procedure[at..]), None);
    let definition = d.service().definition(&d.q(), d.at);
    assert_eq!(definition[0].start, procedure.find("v_total").unwrap());
    assert_eq!(d.service().references(&d.q(), d.at, true).len(), 5);
}

#[test]
fn db2_quotes_names_and_offers_its_own_actions() {
    let shop = || Some(catalog(Some("SALES"), true));
    let d = doc("db2", "SELECT * FROM sales.‸", shop());
    assert_eq!(
        written(&d, "MixedCase"),
        Some(("\"MixedCase\"".into(), "MixedCase".into()))
    );
    assert_eq!(written(&d, "ORDERS"), Some(("ORDERS".into(), "ORDERS".into())));
    assert_eq!(written(&d, "AUDIT$LOG"), Some(("AUDIT$LOG".into(), "AUDIT$LOG".into())));
    assert_eq!(written(&d, "archive"), Some(("\"archive\"".into(), "archive".into())));
    let d = doc("db2", "SELECT *‸ FROM sales.orders", shop());
    assert_eq!(
        d.take_action("Expand `*`"),
        "SELECT ORDER_ID, CUSTOMER_ID, TOTAL, \"Created At\" FROM sales.orders"
    );
    let d = doc("db2", "SELECT o.order_id FROM orders o‸", None);
    assert_eq!(
        d.rename("order list"),
        "SELECT \"order list\".order_id FROM orders \"order list\""
    );
    assert_eq!(d.rename("select"), "SELECT \"select\".order_id FROM orders \"select\"");
    assert_eq!(d.rename("o#1"), "SELECT o#1.order_id FROM orders o#1");
    let d = doc("db2", "SELECT tot‸al FROM t", None);
    assert_eq!(d.take_action("Quote"), "SELECT \"TOTAL\" FROM t");
    let d = doc("db2", "SELECT * FROM t‸", None);
    assert_eq!(
        d.take_action("Read without waiting for locks"),
        "SELECT * FROM t WITH UR"
    );
    assert_eq!(
        d.take_action("Limit to 100 rows"),
        "SELECT * FROM t FETCH FIRST 100 ROWS ONLY"
    );
    let d = doc("db2", "SELECT * FROM t‸ WITH UR", None);
    assert!(!d.action_titles().iter().any(|t| t.starts_with("Read without")));
    let d = doc("db2", "SELECT * FROM t‸ FETCH FIRST 5 ROWS ONLY", None);
    assert_eq!(d.take_action("Write the limit as `LIMIT`"), "SELECT * FROM t LIMIT 5");
}

// ---------------------------------------------------------------------------
// SAP HANA
// ---------------------------------------------------------------------------

#[test]
fn hana_reads_top_dummy_hints_and_sqlscript() {
    let script = "SELECT TOP 10 \"ORDER_ID\", \"TOTAL\" FROM \"SALES\".\"ORDERS\" ORDER BY \"TOTAL\" DESC;\n\
        SELECT CURRENT_DATE, ADD_DAYS(CURRENT_DATE, 7) FROM DUMMY;\n\
        SELECT * FROM sales.orders LIMIT 10 OFFSET 5;\n\
        SELECT * FROM sales.orders WITH HINT (NO_CS_JOIN);\n\
        DO BEGIN\n\
          DECLARE v_count INT;\n\
          SELECT COUNT(*) INTO v_count FROM sales.orders;\n\
          v_count := :v_count + ::ROWCOUNT;\n\
        END;\n";
    let d = doc("hana", script, Some(catalog(Some("SALES"), true)));
    assert_eq!(d.messages(), Vec::<String>::new());
}

#[test]
fn hana_quotes_names_and_writes_a_limit_as_top_or_limit() {
    let shop = || Some(catalog(Some("SALES"), true));
    let d = doc("hana", "SELECT * FROM sales.‸", shop());
    assert_eq!(
        written(&d, "Order Details"),
        Some(("\"Order Details\"".into(), "Order Details".into()))
    );
    assert_eq!(
        written(&d, "MixedCase"),
        Some(("\"MixedCase\"".into(), "MixedCase".into()))
    );
    assert_eq!(written(&d, "AUDIT$LOG"), Some(("AUDIT$LOG".into(), "AUDIT$LOG".into())));
    assert_eq!(written(&d, "archive"), Some(("\"archive\"".into(), "archive".into())));
    let d = doc("hana", "SELECT *‸ FROM sales.orders", shop());
    assert_eq!(
        d.take_action("Expand `*`"),
        "SELECT ORDER_ID, CUSTOMER_ID, TOTAL, \"Created At\" FROM sales.orders"
    );
    let d = doc("hana", "SELECT nam‸e FROM t", None);
    assert_eq!(d.take_action("Quote"), "SELECT \"NAME\" FROM t");
    let d = doc("hana", "SELECT o.order_id FROM orders o‸", None);
    assert_eq!(
        d.rename("order list"),
        "SELECT \"order list\".order_id FROM orders \"order list\""
    );
    assert_eq!(d.rename("select"), "SELECT \"select\".order_id FROM orders \"select\"");
    let d = doc("hana", "SELECT * FROM t‸", None);
    assert_eq!(d.take_action("Limit to 100 rows"), "SELECT TOP 100 * FROM t");
    let d = doc("hana", "SELECT TOP 5 * FROM t‸", None);
    assert_eq!(d.take_action("Write the limit as `LIMIT`"), "SELECT * FROM t LIMIT 5");
    let d = doc("hana", "SELECT * FROM t‸ LIMIT 5", None);
    assert_eq!(d.take_action("Write the limit as `TOP`"), "SELECT TOP 5 * FROM t");
}

// ---------------------------------------------------------------------------
// Teradata
// ---------------------------------------------------------------------------

#[test]
fn teradata_reads_short_keywords_qualify_sample_and_locking() {
    let script = "SEL * FROM sales.orders SAMPLE 10;\n\
        LOCKING ROW FOR ACCESS SELECT TOP 5 * FROM sales.orders ORDER BY total DESC;\n\
        SELECT customer_id, total FROM sales.orders QUALIFY ROW_NUMBER() OVER (PARTITION BY customer_id ORDER BY total DESC) = 1;\n\
        SELECT CAST(\"Created At\" AS FORMAT 'YYYY-MM-DD') FROM sales.orders;\n\
        SELECT ZEROIFNULL(total) FROM sales.orders WHERE customer_id EQ 1;\n";
    let d = doc("teradata", script, Some(catalog(Some("sales"), false)));
    assert_eq!(d.messages(), Vec::<String>::new());
}

#[test]
fn teradata_quotes_names_and_offers_its_own_actions() {
    let shop = || Some(catalog(Some("sales"), false));
    // Teradata compares names without regard to case and does not fold
    // them: only a name that is not a plain word needs quotes.
    let d = doc("teradata", "SELECT * FROM sales.‸", shop());
    assert_eq!(written(&d, "MixedCase"), Some(("MixedCase".into(), "MixedCase".into())));
    assert_eq!(written(&d, "archive"), Some(("archive".into(), "archive".into())));
    assert_eq!(written(&d, "audit$log"), Some(("audit$log".into(), "audit$log".into())));
    assert_eq!(
        written(&d, "Order Details"),
        Some(("\"Order Details\"".into(), "Order Details".into()))
    );
    let d = doc("teradata", "SELECT *‸ FROM sales.orders", shop());
    assert_eq!(
        d.take_action("Expand `*`"),
        "SELECT order_id, customer_id, total, \"Created At\" FROM sales.orders"
    );
    let d = doc("teradata", "SELECT na‸me FROM t", None);
    assert_eq!(d.take_action("Quote"), "SELECT \"name\" FROM t");
    let d = doc("teradata", "SEL o.order_id FROM orders o‸", None);
    assert_eq!(
        d.rename("order list"),
        "SEL \"order list\".order_id FROM orders \"order list\""
    );
    assert_eq!(d.rename("select"), "SEL \"select\".order_id FROM orders \"select\"");
    assert_eq!(
        d.take_action("Write the short keywords in full"),
        "SELECT o.order_id FROM orders o"
    );
    let d = doc("teradata", "SELECT * FROM t‸", None);
    assert_eq!(d.take_action("Limit to 100 rows"), "SELECT TOP 100 * FROM t");
    let d = doc("teradata", "SELECT TOP 5 * FROM t‸ ORDER BY a", None);
    assert_eq!(
        d.take_action("Write the limit as `QUALIFY`"),
        "SELECT * FROM t QUALIFY ROW_NUMBER() OVER (ORDER BY a) <= 5 ORDER BY a"
    );
    assert_eq!(
        d.take_action("Take 5 rows at random instead"),
        "SELECT * FROM t SAMPLE 5 ORDER BY a"
    );
}

// ---------------------------------------------------------------------------
// Firebird
// ---------------------------------------------------------------------------

#[test]
fn firebird_reads_first_skip_rows_system_tables_and_psql() {
    let script = "SELECT FIRST 10 SKIP 5 * FROM orders ORDER BY total DESC;\n\
        SELECT * FROM orders ROWS 1 TO 10;\n\
        SELECT RDB$RELATION_NAME FROM RDB$RELATIONS WHERE RDB$SYSTEM_FLAG = 0;\n\
        SELECT name FROM customers WHERE name STARTING WITH 'Ac' OR name CONTAINING 'shop';\n\
        SET TERM ^ ;\n\
        EXECUTE BLOCK RETURNS (n INTEGER) AS\n\
          DECLARE VARIABLE v_total NUMERIC(10,2);\n\
        BEGIN\n\
          SELECT SUM(total) FROM orders INTO :v_total;\n\
          n = 1;\n\
          SUSPEND;\n\
        END^\n\
        SET TERM ; ^\n";
    let d = doc("firebird", script, Some(catalog(None, true)));
    assert_eq!(d.messages(), Vec::<String>::new());
    let at = script.find(":v_total").unwrap() + 2;
    let d = doc("firebird", &format!("{}‸{}", &script[..at], &script[at..]), None);
    let definition = d.service().definition(&d.q(), d.at);
    assert_eq!(d.texts(&definition), ["v_total"]);
    assert_eq!(
        d.hover().unwrap(),
        "**variable** `:v_total` (`NUMERIC(10,2)`) — declared on line 7"
    );
}

#[test]
fn firebird_quotes_names_and_writes_a_limit_its_ways() {
    let shop = || Some(catalog(None, true));
    let d = doc("firebird", "SELECT * FROM ‸", shop());
    assert_eq!(
        written(&d, "MixedCase"),
        Some(("\"MixedCase\"".into(), "MixedCase".into()))
    );
    assert_eq!(written(&d, "ORDERS"), Some(("ORDERS".into(), "ORDERS".into())));
    assert_eq!(written(&d, "AUDIT$LOG"), Some(("AUDIT$LOG".into(), "AUDIT$LOG".into())));
    assert_eq!(written(&d, "archive"), Some(("\"archive\"".into(), "archive".into())));
    let d = doc("firebird", "SELECT *‸ FROM orders", shop());
    assert_eq!(
        d.take_action("Expand `*`"),
        "SELECT ORDER_ID, CUSTOMER_ID, TOTAL, \"Created At\" FROM orders"
    );
    let d = doc("firebird", "SELECT o.order_id FROM orders o‸", None);
    assert_eq!(
        d.rename("order list"),
        "SELECT \"order list\".order_id FROM orders \"order list\""
    );
    assert_eq!(d.rename("select"), "SELECT \"select\".order_id FROM orders \"select\"");
    // `#` is not a letter in Firebird's names.
    assert_eq!(d.rename("o#1"), "SELECT \"o#1\".order_id FROM orders \"o#1\"");
    let d = doc("firebird", "SELECT tota‸l FROM t", None);
    assert_eq!(d.take_action("Quote"), "SELECT \"TOTAL\" FROM t");
    let d = doc("firebird", "SELECT * FROM t‸", None);
    assert_eq!(
        d.take_action("Limit to 100 rows"),
        "SELECT * FROM t FETCH FIRST 100 ROWS ONLY"
    );
    let d = doc("firebird", "SELECT FIRST 5 * FROM t‸", None);
    assert_eq!(
        d.take_action("Write the limit as `FETCH FIRST`"),
        "SELECT * FROM t FETCH FIRST 5 ROWS ONLY"
    );
    let d = doc("firebird", "SELECT * FROM t‸ FETCH FIRST 5 ROWS ONLY", None);
    assert_eq!(d.take_action("Write the limit as `FIRST`"), "SELECT FIRST 5 * FROM t");
    let d = doc("firebird", "SELECT * FROM t‸ ROWS 5", None);
    assert_eq!(
        d.take_action("Write the limit as `FETCH FIRST`"),
        "SELECT * FROM t FETCH FIRST 5 ROWS ONLY"
    );
}

#[test]
fn firebird_completes_names_with_a_dollar_whole_and_leaves_out_what_the_guard_refuses() {
    let d = doc("firebird", "SELECT rdb$get‸", None);
    let labels: Vec<String> = d.labels().iter().map(|l| l.to_uppercase()).collect();
    assert!(labels.contains(&"RDB$GET_CONTEXT".to_string()), "{labels:?}");
    // The editor replaces the whole name, `$` and all.
    assert_eq!(d.service().completion_range(&d.q(), d.at), Some(7..14));
    let d = doc("firebird", "SELECT rdb$‸", None);
    let labels: Vec<String> = d.labels().iter().map(|l| l.to_uppercase()).collect();
    assert!(!labels.contains(&"RDB$RESET_CONTEXT".to_string()), "{labels:?}");
    // A plain word is the editor's to find.
    let d = doc("firebird", "SELECT tot‸", None);
    assert_eq!(d.service().completion_range(&d.q(), d.at), None);
}

// ---------------------------------------------------------------------------
// Every dialect
// ---------------------------------------------------------------------------

#[test]
fn each_dialect_offers_its_own_functions_with_signatures() {
    for (id, typed, function) in [
        ("tsql", "SELECT isn‸", "ISNULL"),
        ("oracle", "SELECT nv‸", "NVL"),
        ("db2", "SELECT varchar_f‸", "VARCHAR_FORMAT"),
        ("hana", "SELECT add_d‸", "ADD_DAYS"),
        ("teradata", "SELECT zeroifn‸", "ZEROIFNULL"),
        ("firebird", "SELECT dateadd‸", "DATEADD"),
    ] {
        let d = doc(id, typed, None);
        let labels: Vec<String> = d.labels().iter().map(|l| l.to_uppercase()).collect();
        assert!(labels.contains(&function.to_string()), "{id}: {labels:?}");
        let call = format!("SELECT {function}(‸");
        let d = doc(id, &call, None);
        let help = d.service().signature_help(&d.q(), d.at);
        assert!(
            help.is_some_and(|h| h.signatures[0].label.to_uppercase().starts_with(function)),
            "{id}: {function}"
        );
    }
}

/// Each built-in list names a function once per signature, and says what
/// each does.
#[test]
fn each_dialects_built_in_functions_are_listed_once_and_described() {
    for id in ["tsql", "oracle", "db2", "hana", "teradata", "firebird"] {
        let list = gridpnt::lsp::functions::built_in(dialect::by_name(id).unwrap());
        assert!(list.functions.len() > 120, "{id}: {}", list.functions.len());
        let mut seen = std::collections::HashSet::new();
        for function in &list.functions {
            for signature in &function.signatures {
                let label = function.label(signature).to_lowercase();
                assert!(seen.insert(label.clone()), "{id}: {label} twice");
            }
            assert!(!function.description.is_empty(), "{id}: {} undescribed", function.name);
        }
    }
}

// ---------------------------------------------------------------------------
// A large document (EDIT-009)
// ---------------------------------------------------------------------------

/// How long `work` takes, printed for the record.
fn timed<T>(what: &str, work: impl FnOnce() -> T) -> (T, Duration) {
    let started = Instant::now();
    let answer = work();
    let took = started.elapsed();
    eprintln!("  {what:<40} {took:.2?}");
    (answer, took)
}

/// Five lines of each dialect's own syntax, numbered `i`, with a keyword in
/// lower case to give the formatter something to do.
fn five_lines(id: &str, i: usize) -> String {
    match id {
        "tsql" => format!(
            "DECLARE @n{i} int = {i};\n\
             SELECT TOP (@n{i}) o.order_id, c.name, ROUND(o.total, 2) AS amount\n\
             FROM dbo.orders o WITH (NOLOCK)\n\
             JOIN dbo.customers c ON c.customer_id = o.customer_id\n\
             where o.total > @n{i} ORDER BY o.total DESC;\n"
        ),
        "oracle" => format!(
            "SELECT o.order_id, c.name, ROUND(o.total, 2) AS amount\n\
             FROM sales.orders o, sales.customers c\n\
             WHERE c.customer_id(+) = o.customer_id\n\
             and o.total > {i} AND ROWNUM <= 10\n\
             ORDER BY o.total DESC;\n"
        ),
        "db2" | "hana" => format!(
            "SELECT o.order_id, c.name, ROUND(o.total, 2) AS amount\n\
             FROM sales.orders o\n\
             JOIN sales.customers c ON c.customer_id = o.customer_id\n\
             where o.total > {i}\n\
             ORDER BY o.total DESC LIMIT 10;\n"
        ),
        "teradata" => format!(
            "SEL o.order_id, c.name, ROUND(o.total, 2) AS amount\n\
             FROM sales.orders o\n\
             JOIN sales.customers c ON c.customer_id = o.customer_id\n\
             where o.total > {i}\n\
             QUALIFY ROW_NUMBER() OVER (ORDER BY o.total DESC) <= 10;\n"
        ),
        _ => format!(
            "SELECT FIRST 10 o.order_id, c.name, ROUND(o.total, 2) AS amount\n\
             FROM orders o\n\
             JOIN customers c ON c.customer_id = o.customer_id\n\
             where o.total > {i}\n\
             ORDER BY o.total DESC;\n"
        ),
    }
}

/// Every feature over 1,000 five-line statements with a catalog, in each
/// dialect. The bounds are loose, for a debug build on a slow machine; the
/// times are printed (`cargo test --test lsp_sql_dialects -- --nocapture`).
#[test]
fn every_feature_answers_quickly_in_a_five_thousand_line_document_in_each_dialect() {
    const STATEMENTS: usize = 1_000;
    let mut slowest = Duration::ZERO;
    for id in ["tsql", "oracle", "db2", "hana", "teradata", "firebird"] {
        let cache = match id {
            "tsql" => catalog(Some("dbo"), false),
            "teradata" => catalog(Some("sales"), false),
            "firebird" => catalog(None, true),
            _ => catalog(Some("SALES"), true),
        };
        let text: String = (0..STATEMENTS).map(|i| five_lines(id, i)).collect();
        assert_eq!(text.lines().count(), STATEMENTS * 5, "{id}");
        // The cursor after `c.` in the middle statement's select list.
        let (middle, _) = text.match_indices("c.name").nth(STATEMENTS / 2).unwrap();
        let at = middle + 2;
        let marked = format!("{}‸{}", &text[..at], &text[at..]);
        eprintln!("{id}, {} lines:", STATEMENTS * 5);
        let (d, took) = timed("open (parse every statement)", || doc(id, &marked, Some(cache)));
        slowest = slowest.max(took);
        let s = d.service();
        let q = d.q();
        let (diagnostics, took) = timed("diagnostics, names checked", || s.diagnostics(&q));
        assert!(diagnostics.is_empty(), "{id}: {:?}", diagnostics.first());
        slowest = slowest.max(took);
        let (completion, took) = timed("completion of a table's columns", || s.completion(&q, d.at));
        let labels: Vec<String> = completion.items.iter().map(|i| i.label.to_lowercase()).collect();
        assert_eq!(labels, ["customer_id", "name"], "{id}");
        slowest = slowest.max(took);
        let (hover, took) = timed("hover over a column", || s.hover(&q, d.at + 1));
        assert!(hover.is_some(), "{id}");
        slowest = slowest.max(took);
        let (formatted, took) = timed("formatting the whole document", || s.format(&q, None));
        assert!(!formatted.is_empty(), "{id}");
        slowest = slowest.max(took);
        let (tokens, took) = timed("semantic tokens", || s.semantic_tokens(&q, None));
        assert!(tokens.len() > STATEMENTS * 20, "{id}: {}", tokens.len());
        slowest = slowest.max(took);
        let (symbols, took) = timed("symbols", || s.symbols(&q));
        assert!(!symbols.is_empty() || id != "tsql", "{id}");
        slowest = slowest.max(took);
        let (_, took) = timed("inlay hints", || s.inlay_hints(&q, 0..d.text().len()));
        slowest = slowest.max(took);
        let (actions, took) = timed("code actions", || s.code_actions(&q, d.at..d.at));
        assert!(!actions.is_empty(), "{id}");
        slowest = slowest.max(took);
        // Where a value goes, everything in scope: the columns and (T-SQL)
        // the variables the batch has declared so far.
        let round = middle + text[middle..].find("ROUND").unwrap();
        let (everything, took) = timed("completion of everything in scope", || s.completion(&q, round));
        assert!(everything.items.len() > 6, "{id}: {}", everything.items.len());
        slowest = slowest.max(took);
        if id == "tsql" {
            // `DECLARE @n500`, `TOP (@n500)` and `> @n500`.
            let at = text.find(&format!("> @n{}", STATEMENTS / 2)).unwrap() + 3;
            let (references, took) = timed("references of a variable", || s.references(&q, at, true));
            assert_eq!(references.len(), 3);
            slowest = slowest.max(took);
        }
    }
    assert!(slowest < Duration::from_secs(15), "slowest {slowest:?}");
}

// ---------------------------------------------------------------------------
// Formatting procedural code
// ---------------------------------------------------------------------------

/// Procedural code the `;`s cut into pieces is left exactly as written,
/// indentation and all, and the statement after the block is formatted.
#[test]
fn every_dialect_leaves_the_inside_of_a_block_as_written() {
    for (id, block) in [
        (
            "tsql",
            "if @n > 1\nbegin\n    print 'x';\n    select a from t where b = 1;\nend\nelse\n    select 2;\n",
        ),
        (
            "oracle",
            "declare\n  v_total number := 0;\nbegin\n  select sum(total) into v_total from orders;\n  if v_total > 0 then\n    \
             dbms_output.put_line(v_total);\n  end if;\nend;\n/\n",
        ),
        (
            "oracle",
            "create or replace package body pkg as\n  procedure p is\n    v number;\n  begin\n    select a into v from t;\n    \
             for r in (select a from t) loop\n      null;\n    end loop;\n  end p;\nend pkg;\n/\n",
        ),
        (
            "db2",
            "create procedure p ()\nbegin\n  declare v int default 0;\n  while v < 10 do\n    set v = v + 1;\n  end while;\n  \
             if v > 1 then\n    update t set a = v;\n  end if;\nend;\n",
        ),
        (
            "hana",
            "do begin\n  for i in 1..12 do\n    insert into t values (:i);\n  end for;\nend;\n",
        ),
        (
            "teradata",
            "create macro m as (\n  select a from t where b = :x;\n  update t set a = 1;\n);\nreplace procedure p ()\nbegin\n  \
             while 1 = 0 do\n    set x = 1;\n  end while;\nend;\n",
        ),
        (
            "firebird",
            "execute block as\ndeclare variable v int;\nbegin\n  if (v > 1) then v = 2;\n  for select a from t into :v do\n    \
             v = v + 1;\nend;\n",
        ),
    ] {
        let d = doc(id, &format!("{block}select a from t where b = 1"), None);
        assert_eq!(d.format(), format!("{block}SELECT a\nFROM t\nWHERE b = 1"), "{id}");
    }
    // A whole block, with no `;` inside, is formatted (T-SQL).
    let d = doc(
        "tsql",
        "begin try\n  select 1/0\nend try\nbegin catch\n  select error_message()\nend catch",
        None,
    );
    assert_eq!(
        d.format(),
        "BEGIN TRY\n    SELECT 1 / 0\nEND TRY\nBEGIN CATCH\n    SELECT error_message()\nEND CATCH"
    );
    // MERGE keeps `USING` and its source on a line.
    let d = doc(
        "tsql",
        "merge into t as d using s on d.id = s.id when matched then update set d.a = s.a output $action;",
        None,
    );
    assert_eq!(
        d.format(),
        "MERGE INTO t AS d\nUSING s\nON d.id = s.id\nWHEN MATCHED THEN UPDATE SET d.a = s.a\nOUTPUT $action;"
    );
}
