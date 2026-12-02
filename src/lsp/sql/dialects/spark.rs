//! Spark SQL, as Databricks, Apache Spark's Thrift server, Hive and Impala
//! speak it.
//!
//! Names are quoted with backticks and may be three deep
//! (`catalog.schema.table`, Unity Catalog's); `'...'` and `"..."` are both
//! strings, with backslash escapes, and `r'...'` is raw; numbers may carry
//! a type (`10L`, `1.5BD`). Its grammar adds `LATERAL VIEW [OUTER]`,
//! `TABLESAMPLE`, `DISTRIBUTE BY`, `SORT BY` and `CLUSTER BY`, `PIVOT` and
//! `UNPIVOT`, lambdas (`x -> x + 1`), `ARRAY<...>`, `MAP<...>` and
//! `STRUCT<...>` types, Delta's `VERSION AS OF` and `TIMESTAMP AS OF`,
//! `PARTITION (...)` after a table, a `FROM` before the `SELECT`, every form
//! of `SHOW` and `DESCRIBE`, and Databricks's `QUALIFY`, `:path` JSON
//! access, `::` casts, `:param` and `{{ param }}` markers and pipe syntax
//! (`FROM t |> WHERE ...`). Hive's `${var}` substitutions read as
//! parameters, Impala's join hints (`JOIN [SHUFFLE]`) as part of the join.

use super::analytic::{self, Fold, ShowForm, show_in, show_of};
use crate::lsp::service::{CodeAction, Query};
use crate::lsp::sql::grammar::expr::power;
use crate::lsp::sql::grammar::query::values;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};

pub static SPARK: Profile = Profile {
    id: "spark",
    // Spark SQL, Databricks, Hive and Impala match a name in any case, in
    // backticks or not.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: true,
        backtick_names: true,
        bracket_names: false,
        double_quote_strings: true,
        backslash_escapes: true,
        dollar_quotes: false,
        string_prefixes: &["X"],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: true,
            // Delta's `t@v12` and `t@20240101000000000`.
            at_name: true,
            colon_quoted: false,
            percent: false,
        },
        operators: &[
            ">>>", "|>", "<=>", "->", "=>", "::", "||", "<=", ">=", "<>", "!=", "==", "<<", ">>",
        ],
        free_operators: false,
        // Hive tables may start with digits (`2024_sales`).
        digit_words: true,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: false,
        pipes_are_or: false,
        qualify: true,
        // Hive's `FROM t SELECT a`, and pipe syntax's `FROM t |> ...`.
        from_first: true,
        trailing_comma: false,
        struct_literals: false,
        list_literals: false,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: CLAUSE_WORDS,
    types: TYPES,
    bare_functions: &["CURRENT_DATE", "CURRENT_TIMESTAMP", "CURRENT_USER", "SESSION_USER"],
    pseudo_columns: &[
        "_change_type",
        "_commit_timestamp",
        "_commit_version",
        "_metadata",
        "block__offset__inside__file",
        "input__file__name",
        "row__id",
    ],
    system_names: &["global_temp", "information_schema", "system"],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('`', '`'),
    },
    grammar: &SparkGrammar,
};

/// Words that are never bare names in Spark SQL: Databricks's reserved
/// words and the structure of a query. Spark lets most other keywords
/// name things (`date`, `user`, `comment`).
const RESERVED: &[&str] = &[
    "ALL",
    "AND",
    "ANTI",
    "ANY",
    "AS",
    "BETWEEN",
    "BY",
    "CASE",
    "CAST",
    "CROSS",
    "DISTINCT",
    "ELSE",
    "END",
    "EXCEPT",
    "EXISTS",
    "FALSE",
    "FROM",
    "FULL",
    "GROUP",
    "HAVING",
    "IN",
    "INNER",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "LATERAL",
    "LEFT",
    "LIKE",
    "MINUS",
    "NATURAL",
    "NOT",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "RIGHT",
    "SELECT",
    "SEMI",
    "SOME",
    "TABLE",
    "THEN",
    "TRUE",
    "UNION",
    "USING",
    "WHEN",
    "WHERE",
    "WITH",
];

/// Words that may name things but not be an alias written without `AS`,
/// because a clause starts with them.
const CLAUSE_WORDS: &[&str] = &[
    "CLUSTER",
    "DISTRIBUTE",
    "FOR",
    "ILIKE",
    "LIMIT",
    "OFFSET",
    "PIVOT",
    "QUALIFY",
    "REGEXP",
    "RLIKE",
    "SET",
    "SORT",
    "TABLESAMPLE",
    "UNPIVOT",
    "WINDOW",
];

const TYPES: &[&str] = &[
    "ARRAY",
    "BIGINT",
    "BINARY",
    "BOOLEAN",
    "BYTE",
    "CHAR",
    "DATE",
    "DECIMAL",
    "DOUBLE",
    "FLOAT",
    "INT",
    "INTEGER",
    "INTERVAL",
    "LONG",
    "MAP",
    "NUMERIC",
    "REAL",
    "SHORT",
    "SMALLINT",
    "STRING",
    "STRUCT",
    "TIMESTAMP",
    "TIMESTAMP_LTZ",
    "TIMESTAMP_NTZ",
    "TINYINT",
    "VARCHAR",
    "VARIANT",
    "VOID",
];

/// Settings `SET` takes: Spark's own, Databricks SQL's, Hive's and
/// Impala's query options.
const SETTINGS: &[&str] = &[
    "ANSI_MODE",
    "LEGACY_TIME_PARSER_POLICY",
    "MAX_FILE_PARTITION_BYTES",
    "MEM_LIMIT",
    "QUERY_TAGS",
    "READ_ONLY_EXTERNAL_METASTORE",
    "REQUEST_POOL",
    "STATEMENT_TIMEOUT",
    "TIMEZONE",
    "USE_CACHED_RESULT",
    "hive.exec.dynamic.partition",
    "hive.exec.dynamic.partition.mode",
    "hive.execution.engine",
    "hive.vectorized.execution.enabled",
    "mapreduce.job.queuename",
    "spark.databricks.delta.optimizeWrite.enabled",
    "spark.databricks.delta.retentionDurationCheck.enabled",
    "spark.sql.adaptive.enabled",
    "spark.sql.ansi.enabled",
    "spark.sql.autoBroadcastJoinThreshold",
    "spark.sql.files.maxPartitionBytes",
    "spark.sql.legacy.timeParserPolicy",
    "spark.sql.parquet.compression.codec",
    "spark.sql.session.timeZone",
    "spark.sql.shuffle.partitions",
    "spark.sql.sources.partitionOverwriteMode",
];

/// The forms of `SHOW` in Databricks, Spark, Hive and Impala.
const SHOW_FORMS: &[ShowForm] = &[
    show_in(&["TABLES"], Role::Schema),
    show_in(&["TABLES", "DROPPED"], Role::Schema),
    show_in(&["TABLE", "EXTENDED"], Role::Schema),
    show_in(&["VIEWS"], Role::Schema),
    show_in(&["SCHEMAS"], Role::Schema),
    show_in(&["DATABASES"], Role::Schema),
    show_in(&["CATALOGS"], Role::Schema),
    show_in(&["FUNCTIONS"], Role::Schema),
    show_in(&["VOLUMES"], Role::Schema),
    show_in(&["COLUMNS"], Role::Table),
    show_of(&["CREATE", "TABLE"], Role::Table),
    show_of(&["CREATE", "VIEW"], Role::Table),
    show_of(&["TBLPROPERTIES"], Role::Table),
    show_of(&["PARTITIONS"], Role::Table),
    show_of(&["TABLE", "STATS"], Role::Table),
    show_of(&["COLUMN", "STATS"], Role::Table),
    show_of(&["FILES", "IN"], Role::Table),
    show_in(&["GRANTS"], Role::Table),
    show_in(&["SHARES"], Role::NewName),
    show_in(&["PROVIDERS"], Role::NewName),
    show_in(&["RECIPIENTS"], Role::NewName),
    show_in(&["CONNECTIONS"], Role::NewName),
    show_in(&["CREDENTIALS"], Role::NewName),
    show_in(&["EXTERNAL", "LOCATIONS"], Role::NewName),
    show_in(&["STORAGE", "CREDENTIALS"], Role::NewName),
    show_in(&["GROUPS"], Role::NewName),
    show_in(&["USERS"], Role::NewName),
    show_in(&["ROLES"], Role::NewName),
    show_in(&["CURRENT", "ROLES"], Role::NewName),
    show_in(&["LOCKS"], Role::Table),
    show_in(&["TRANSACTIONS"], Role::NewName),
    show_in(&["COMPACTIONS"], Role::NewName),
];

/// `SHOW USER FUNCTIONS`, `SHOW SYSTEM FUNCTIONS`, `SHOW ALL FUNCTIONS`.
const SHOW_MODIFIERS: &[&str] = &["ALL", "SYSTEM", "USER"];

const DESCRIBE_KINDS: &[(&str, Role)] = &[
    ("CATALOG", Role::Schema),
    ("DATABASE", Role::Schema),
    ("FUNCTION", Role::Function),
    ("SCHEMA", Role::Schema),
    ("TABLE", Role::Table),
    ("VOLUME", Role::Table),
];

/// `DESCRIBE EXTENDED t`, Delta's `DESCRIBE DETAIL t` and `DESCRIBE
/// HISTORY t`, Hive's `DESCRIBE FORMATTED t`.
const DESCRIBE_MODIFIERS: &[&str] = &["DETAIL", "EXTENDED", "FORMATTED", "HISTORY"];

const USE_KINDS: &[(&str, Role)] = &[
    ("CATALOG", Role::Schema),
    ("DATABASE", Role::Schema),
    ("SCHEMA", Role::Schema),
];

/// Statements offered where one starts, beyond the shared ones.
const STATEMENTS: &[&str] = &[
    "ANALYZE",
    "CACHE",
    "COMPUTE",
    "DESCRIBE",
    "INVALIDATE",
    "MSCK",
    "OPTIMIZE",
    "REFRESH",
    "SHOW",
    "UNCACHE",
    "USE",
];

/// Calls whose arguments at these places are date parts written as words
/// (`dateadd(DAY, 1, d)`, `timestampdiff(HOUR, a, b)`).
const UNIT_CALLS: &[(&str, &[usize])] = &[
    ("DATEADD", &[0]),
    ("DATEDIFF", &[0]),
    ("DATE_DIFF", &[0]),
    ("TIMESTAMPADD", &[0]),
    ("TIMESTAMPDIFF", &[0]),
    ("TIMESTAMP_DIFF", &[0]),
];

/// Databricks's system tables and the information schema, offered where a
/// table goes.
const SYSTEM_RELATIONS: &[(&str, &str)] = &[
    ("information_schema.columns", "Columns of the tables in this catalog."),
    (
        "information_schema.routines",
        "Functions in this catalog, with their signatures.",
    ),
    ("information_schema.schemata", "Schemas in this catalog."),
    ("information_schema.tables", "Tables and views in this catalog."),
    (
        "information_schema.views",
        "Views in this catalog, with their definitions.",
    ),
    ("system.access.audit", "Audit events of the workspace and account."),
    (
        "system.access.column_lineage",
        "Which columns were read to write which.",
    ),
    ("system.access.table_lineage", "Which tables were read to write which."),
    ("system.billing.list_prices", "The list price of each billable product."),
    (
        "system.billing.usage",
        "Billable usage, by product, workspace and hour.",
    ),
    (
        "system.compute.clusters",
        "Clusters and how they were configured over time.",
    ),
    ("system.compute.node_types", "The node types clusters can use."),
    (
        "system.compute.warehouse_events",
        "SQL warehouses starting, scaling and stopping.",
    ),
    ("system.compute.warehouses", "SQL warehouses and their settings."),
    (
        "system.information_schema.columns",
        "Columns of every table in the metastore.",
    ),
    ("system.information_schema.routines", "Functions in every catalog."),
    ("system.information_schema.tables", "Tables and views in every catalog."),
    ("system.lakeflow.job_run_timeline", "Runs of jobs, start to end."),
    ("system.lakeflow.jobs", "Jobs and their settings."),
    (
        "system.query.history",
        "Queries run on SQL warehouses and serverless compute.",
    ),
    (
        "system.storage.predictive_optimization_operations_history",
        "Optimizations Databricks ran on managed tables.",
    ),
];

pub struct SparkGrammar;

impl Grammar for SparkGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_any_kw(STATEMENTS);
        }
        analytic::show(p, SHOW_FORMS, SHOW_MODIFIERS, false)
            || analytic::describe(p, DESCRIBE_KINDS, DESCRIBE_MODIFIERS)
            || analytic::use_stmt(p, USE_KINDS)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::AfterFrom => analytic::pipe(p) || reshape(p),
            Site::AfterWhere => analytic::pipe(p),
            Site::AfterGroupBy => {
                if p.at_kws(&["WITH", "ROLLUP"]) || p.at_kws(&["WITH", "CUBE"]) {
                    p.bump_kw();
                    p.bump_kw();
                    return true;
                }
                false
            }
            Site::QueryEnd => organize(p) || analytic::pipe(p),
            Site::Into | Site::InSelect => false,
        }
    }

    fn table(&self, p: &mut P<'_>) -> bool {
        // `FROM VALUES (1, 'a'), (2, 'b') AS t(id, name)`
        if p.nth_kw(0, "VALUES") {
            values(p);
            return true;
        }
        // Databricks's `FROM STREAM t` and `FROM STREAM(t)`.
        if p.nth_kw(0, "STREAM") && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME | L_PAREN) {
            p.bump_kw();
            if p.at(L_PAREN) {
                crate::lsp::sql::grammar::expr::paren(p);
            } else {
                crate::lsp::sql::grammar::object_path(p, Role::Table);
            }
            return true;
        }
        false
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        analytic::time_travel(p)
            || delta_version(p)
            || analytic::tablesample(p, &["TABLESAMPLE"])
            || analytic::pivot(p)
            || partition(p)
            || credential(p)
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        lateral_view(p)
            || analytic::join_with(
                p,
                &["INNER", "LEFT", "RIGHT", "FULL", "CROSS", "NATURAL", "SEMI", "ANTI"],
                false,
            )
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        analytic::lambda(p)
            .or_else(|| exists_function(p))
            .or_else(|| analytic::struct_call(p))
            .or_else(|| analytic::unit_call(p, UNIT_CALLS, analytic::is_date_part))
            .or_else(|| analytic::interval(p))
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        match word.to_ascii_uppercase().as_str() {
            "DIV" => Some(power::MUL),
            "RLIKE" | "REGEXP" => Some(power::LIKE),
            _ => None,
        }
    }

    fn lex_token(&self, rest: &str, prev: Option<SyntaxKind>, out: &mut Vec<Lexeme>) -> bool {
        match rest.as_bytes()[0] {
            b':' => analytic::lex_path_colon(rest, prev, out),
            // Hive's and Spark's `${var}` and `${hivevar:var}`.
            b'$' if rest.starts_with("${") => enclosed(rest, "}", PARAMETER, out),
            // Databricks's query parameters: `{{ param }}`.
            b'{' if rest.starts_with("{{") => enclosed(rest, "}}", PARAMETER, out),
            b'r' | b'R' if rest[1..].starts_with(['\'', '"']) => {
                let quote = &rest[1..2];
                match analytic::quoted_len(&rest[1..], quote, true) {
                    Some(len) => out.push(Lexeme {
                        kind: SyntaxKind::STRING,
                        len: len + 1,
                    }),
                    None => out.push(Lexeme {
                        kind: SyntaxKind::UNTERMINATED,
                        len: rest.len(),
                    }),
                }
                true
            }
            b'0'..=b'9' => typed_number(rest, out),
            _ => false,
        }
    }

    fn at_postfix(&self, p: &P<'_>) -> bool {
        analytic::at_path(p)
    }

    fn postfix(&self, p: &mut P<'_>) {
        analytic::path(p);
    }

    fn type_suffix(&self, p: &mut P<'_>, first: &str) -> bool {
        if analytic::is_generic(first) && p.at_op("<") {
            analytic::angle(p);
            return true;
        }
        false
    }

    fn explain_option(&self, p: &mut P<'_>) -> bool {
        // Spark's `EXPLAIN CODEGEN`, Hive's `EXPLAIN DEPENDENCY` and kin.
        const OPTIONS: &[&str] = &[
            "AST",
            "AUTHORIZATION",
            "CBO",
            "CODEGEN",
            "COST",
            "DEPENDENCY",
            "DETAIL",
            "EXPRESSION",
            "FORMATTED",
            "LOCKS",
            "ONLY",
            "OPERATOR",
            "REOPTIMIZATION",
            "SUMMARY",
            "VECTORIZATION",
        ];
        if p.at_any_kw(OPTIONS) {
            p.bump_kw();
            return true;
        }
        false
    }

    /// Names match whatever their case, so only characters and reserved
    /// words call for quotes; Hive's `2024_sales` may start with a digit.
    fn bare_name(&self, name: &str) -> Option<bool> {
        Some(analytic::bare_name(&SPARK, name, Fold::Kept, &[], true))
    }

    fn system_relations(&self) -> &'static [(&'static str, &'static str)] {
        SYSTEM_RELATIONS
    }

    fn code_actions(&self, _q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
        analytic::cast_forms(statement, rel, out);
        analytic::pipe_limit(statement, out);
    }
}

/// Spark's `exists(array, x -> ...)`, a function of an array and a lambda,
/// where `EXISTS (...)` would be a subquery.
fn exists_function(p: &mut P<'_>) -> Option<CompletedMarker> {
    if !p.nth_kw(0, "EXISTS") || p.nth(1) != L_PAREN {
        return None;
    }
    let subquery = ["SELECT", "WITH", "FROM"].iter().any(|kw| p.nth_kw(2, kw))
        || p.nth(2) == L_PAREN
        || (p.nth_kw(2, "VALUES") && p.nth(3) == L_PAREN);
    if subquery {
        return None;
    }
    let m = p.start();
    crate::lsp::sql::grammar::expr::callee(p);
    crate::lsp::sql::grammar::expr::args(p, "EXISTS");
    Some(p.done(m, CALL_EXPR))
}

/// `${...}` or `{{...}}` up to `close`, as one token of `kind`.
fn enclosed(rest: &str, close: &str, kind: SyntaxKind, out: &mut Vec<Lexeme>) -> bool {
    let len = match rest[2..].find(close) {
        Some(at) => 2 + at + close.len(),
        None => return false,
    };
    // A substitution never spans lines.
    if rest[..len].contains('\n') {
        return false;
    }
    out.push(Lexeme { kind, len });
    true
}

/// A number with Spark's type suffix: `10L`, `5S`, `1Y`, `1.5D`, `2F`,
/// `3.14BD`.
fn typed_number(rest: &str, out: &mut Vec<Lexeme>) -> bool {
    let bytes = rest.as_bytes();
    let mut i = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        i += bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(i + 1), Some(b'+' | b'-')));
        let digits = bytes[(i + 1 + sign).min(bytes.len())..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits > 0 {
            i += 1 + sign + digits;
        }
    }
    let suffix = analytic::word_len(&rest[i..]);
    let typed = matches!(
        rest[i..i + suffix].to_ascii_uppercase().as_str(),
        "L" | "S" | "Y" | "D" | "F" | "BD"
    );
    if !typed {
        return false;
    }
    out.push(Lexeme {
        kind: SyntaxKind::NUMBER,
        len: i + suffix,
    });
    true
}

/// Delta's `t@v12` and `t@20240101000000000`: a version or time after the
/// table's name.
fn delta_version(p: &mut P<'_>) -> bool {
    if p.at(PARAMETER) && p.text().starts_with('@') {
        let m = p.start();
        p.bump();
        p.done(m, OPTIONS);
        return true;
    }
    false
}

/// `PARTITION (dt = '2024-01-01', country)` after a table, as `INSERT`,
/// `SHOW PARTITIONS` and `ANALYZE` write it.
fn partition(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "PARTITION") || p.nth(1) != L_PAREN {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump();
    while !p.at_end() && !p.at(R_PAREN) {
        if !p.any_name(Role::TargetColumn) {
            p.recover(format!("expected a partition column, found {}", p.describe()), |p| {
                p.at(COMMA) || p.at(R_PAREN)
            });
        }
        if p.eat_op("=") {
            crate::lsp::sql::grammar::expr::expr(p);
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, OPTIONS);
    true
}

/// Databricks's `WITH (CREDENTIAL name)` after a path read as a table
/// (``delta.`s3://...` ``).
fn credential(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "WITH") || p.nth(1) != L_PAREN || !p.nth_kw(2, "CREDENTIAL") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_balanced();
    p.done(m, OPTIONS);
    true
}

/// `LATERAL VIEW [OUTER] generator(args) [table] [AS] column, ...`: a
/// table of the rows the generator makes from each row before it, whose
/// columns are those named.
fn lateral_view(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["LATERAL", "VIEW"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    p.eat_kw("OUTER");
    let table = p.start();
    if crate::lsp::sql::grammar::expr::callee_ahead(p) {
        let call = p.start();
        let name = p.text().to_ascii_uppercase();
        crate::lsp::sql::grammar::expr::callee(p);
        crate::lsp::sql::grammar::expr::args(p, &name);
        p.done(call, CALL_EXPR);
    } else if !p.at_cursor() {
        p.error(format!(
            "expected a generator such as explode(...), found {}",
            p.describe()
        ));
    } else {
        p.expecting(crate::lsp::sql::parser::Expected::Name(Role::Function));
    }
    let names = p.start();
    let free = |p: &P<'_>| p.nth_is_name(0) && !p.profile.ends_alias(p.text()) && !p.nth_kw(0, "AS");
    let mut any = false;
    if free(p) {
        p.name(Role::NewName);
        any = true;
    }
    if p.eat_kw("AS") || (any && free(p)) {
        let columns = p.start();
        loop {
            if !p.name(Role::NewName) || !p.eat(COMMA) {
                break;
            }
        }
        p.done(columns, COLUMN_LIST);
        any = true;
    }
    if any {
        p.done(names, ALIAS);
    } else {
        p.abandon(names);
    }
    p.done(table, TABLE_REF);
    p.done(m, JOIN_CLAUSE);
    true
}

/// `PIVOT (...)` or `UNPIVOT (...)` after the whole `FROM` (`FROM a JOIN b
/// ON ... PIVOT (...)`), as Spark places it: a table of its own whose
/// columns are unknown, so the names it makes are not reported missing.
fn reshape(p: &mut P<'_>) -> bool {
    if !(p.nth_kw(0, "PIVOT") || p.nth_kw(0, "UNPIVOT")) {
        return false;
    }
    let m = p.start();
    let table = p.start();
    if !analytic::pivot(p) {
        p.abandon(table);
        p.abandon(m);
        return false;
    }
    p.done(table, TABLE_REF);
    p.done(m, FROM_CLAUSE);
    true
}

/// `CLUSTER BY`, `DISTRIBUTE BY` and `SORT BY` after a query.
fn organize(p: &mut P<'_>) -> bool {
    for words in [["CLUSTER", "BY"], ["DISTRIBUTE", "BY"], ["SORT", "BY"]] {
        if !p.at_kws(&words) {
            continue;
        }
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        loop {
            let item = p.start();
            crate::lsp::sql::grammar::expr::expr(p);
            if p.at_any_kw(&["ASC", "DESC"]) {
                p.bump_kw();
            }
            if p.at_kws(&["NULLS", "FIRST"]) || p.at_kws(&["NULLS", "LAST"]) {
                p.bump_kw();
                p.bump_kw();
            }
            p.done(item, ORDER_ITEM);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.done(m, DIALECT_CLAUSE);
        return true;
    }
    false
}
