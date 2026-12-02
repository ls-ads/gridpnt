//! ClickHouse.
//!
//! Names are quoted with backticks or double quotes and are case-sensitive,
//! as are most function names (`toDate`, not `todate`) and types
//! (`UInt64`); strings take backslash escapes; `#` and `--` start comments;
//! `{name:Type}` is a query parameter. Its grammar adds `FINAL`, `SAMPLE`,
//! `PREWHERE`, `ARRAY JOIN`, joins with `GLOBAL`, `ANY`, `ASOF`, `SEMI`
//! and `ANTI` and `USING` without brackets, `LIMIT n BY`, `WITH TOTALS`,
//! `WITH FILL`, `SETTINGS` and `FORMAT` clauses, `WITH expr AS name`,
//! lambdas (`x -> x * 2`), parametric aggregates (`quantile(0.9)(x)`),
//! `CAST(x, 'Type')`, tuple elements (`t.1`), `cond ? a : b`, `::` casts,
//! `GLOBAL IN`, `* APPLY(f)`, and the forms of `SHOW` and `EXPLAIN`.

use super::analytic::{self, Fold, ShowForm, show_in, show_of};
use crate::lsp::service::{CodeAction, Edit, Query};
use crate::lsp::sql::grammar::expr::{self, power};
use crate::lsp::sql::grammar::query::alias;
use crate::lsp::sql::grammar::types;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};

pub static CLICKHOUSE: Profile = Profile {
    id: "clickhouse",
    // ClickHouse never folds a name and matches it case for case, quoted
    // or not.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: true,
        nested_comments: true,
        backtick_names: true,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: true,
        // Heredocs: `$tag$...$tag$`.
        dollar_quotes: true,
        string_prefixes: &["B", "X"],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: false,
            colon_name: false,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["->", "::", "||", "<=", ">=", "<>", "!=", "=="],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: true,
        fetch_first: true,
        pipes_are_or: false,
        qualify: true,
        from_first: true,
        trailing_comma: true,
        struct_literals: false,
        list_literals: true,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: &["APPLY", "FETCH", "INTERPOLATE", "SET"],
    types: TYPES,
    bare_functions: &[],
    pseudo_columns: &[
        "_block_number",
        "_file",
        "_part",
        "_part_index",
        "_part_offset",
        "_partition_id",
        "_partition_value",
        "_path",
        "_row_exists",
        "_sample_factor",
        "_shard_num",
        "_table",
    ],
    system_names: &["information_schema", "system"],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit, RowLimit::Fetch],
        quote: ('`', '`'),
    },
    grammar: &ClickHouseGrammar,
};

/// Words that are never bare names: ClickHouse lets most keywords name
/// things, but these shape a query.
const RESERVED: &[&str] = &[
    "ALL",
    "AND",
    "ANTI",
    "ANY",
    "ARRAY",
    "AS",
    "ASOF",
    "BETWEEN",
    "BY",
    "CASE",
    "CROSS",
    "DISTINCT",
    "ELSE",
    "END",
    "EXCEPT",
    "FINAL",
    "FOR",
    "FORMAT",
    "FROM",
    "FULL",
    "GLOBAL",
    "GROUP",
    "HAVING",
    "ILIKE",
    "IN",
    "INNER",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NOT",
    "NULL",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "PASTE",
    "PREWHERE",
    "QUALIFY",
    "RIGHT",
    "SAMPLE",
    "SELECT",
    "SEMI",
    "SETTINGS",
    "THEN",
    "UNION",
    "USING",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
];

/// ClickHouse's types, written as it writes them.
const TYPES: &[&str] = &[
    "AggregateFunction",
    "Array",
    "BFloat16",
    "Bool",
    "Date",
    "Date32",
    "DateTime",
    "DateTime64",
    "Decimal",
    "Decimal128",
    "Decimal256",
    "Decimal32",
    "Decimal64",
    "Dynamic",
    "Enum16",
    "Enum8",
    "FixedString",
    "Float32",
    "Float64",
    "IPv4",
    "IPv6",
    "Int128",
    "Int16",
    "Int256",
    "Int32",
    "Int64",
    "Int8",
    "JSON",
    "LowCardinality",
    "Map",
    "Nested",
    "Nullable",
    "Point",
    "SimpleAggregateFunction",
    "String",
    "Tuple",
    "UInt128",
    "UInt16",
    "UInt256",
    "UInt32",
    "UInt64",
    "UInt8",
    "UUID",
    "Variant",
];

/// Settings `SET` and the `SETTINGS` clause take.
const SETTINGS: &[&str] = &[
    "allow_experimental_analyzer",
    "distributed_product_mode",
    "final",
    "join_algorithm",
    "join_use_nulls",
    "max_block_size",
    "max_bytes_to_read",
    "max_execution_time",
    "max_memory_usage",
    "max_result_rows",
    "max_rows_to_read",
    "max_threads",
    "optimize_read_in_order",
    "output_format_json_quote_64bit_integers",
    "prefer_column_name_to_alias",
    "readonly",
    "use_query_cache",
];

const SHOW_FORMS: &[ShowForm] = &[
    show_in(&["DATABASES"], Role::Schema),
    show_in(&["TABLES"], Role::Schema),
    show_in(&["DICTIONARIES"], Role::Schema),
    show_in(&["COLUMNS"], Role::Table),
    show_in(&["INDEX"], Role::Table),
    show_in(&["INDEXES"], Role::Table),
    show_in(&["KEYS"], Role::Table),
    show_of(&["CREATE", "TABLE"], Role::Table),
    show_of(&["CREATE", "VIEW"], Role::Table),
    show_of(&["CREATE", "DICTIONARY"], Role::Table),
    show_of(&["CREATE", "DATABASE"], Role::Schema),
    show_in(&["PROCESSLIST"], Role::NewName),
    show_in(&["GRANTS"], Role::NewName),
    show_in(&["USERS"], Role::NewName),
    show_in(&["ROLES"], Role::NewName),
    show_in(&["SETTINGS"], Role::NewName),
    show_in(&["CHANGED", "SETTINGS"], Role::NewName),
    show_in(&["FUNCTIONS"], Role::NewName),
    show_in(&["ENGINES"], Role::NewName),
    show_in(&["CLUSTERS"], Role::NewName),
    show_in(&["MERGES"], Role::NewName),
];

const SYSTEM_RELATIONS: &[(&str, &str)] = &[
    (
        "INFORMATION_SCHEMA.COLUMNS",
        "Columns of every table, the standard way.",
    ),
    ("INFORMATION_SCHEMA.TABLES", "Tables and views, the standard way."),
    ("system.asynchronous_metrics", "Metrics computed in the background."),
    ("system.clusters", "Clusters and their replicas."),
    ("system.columns", "Columns of every table."),
    ("system.databases", "Databases on the server."),
    ("system.dictionaries", "Dictionaries and their state."),
    ("system.disks", "Disks and their free space."),
    ("system.events", "Counters of events since the server started."),
    ("system.functions", "Functions, with their syntax and descriptions."),
    ("system.merges", "Merges running now."),
    ("system.metrics", "Metrics measured now."),
    ("system.mutations", "Mutations and how far they got."),
    ("system.numbers", "Numbers from 0 up, one a row."),
    ("system.one", "One row with one column, 0."),
    ("system.part_log", "Parts created, merged and removed."),
    ("system.parts", "Data parts of MergeTree tables."),
    ("system.processes", "Queries running now."),
    ("system.query_log", "Queries run, with their times and resources."),
    ("system.replicas", "Replicated tables and their health."),
    ("system.settings", "Settings of this session."),
    ("system.tables", "Tables on the server."),
    ("system.text_log", "The server's log."),
];

pub struct ClickHouseGrammar;

impl Grammar for ClickHouseGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_any_kw(&["SHOW", "DESCRIBE", "EXISTS", "CHECK", "SYSTEM", "OPTIMIZE", "KILL"]);
        }
        analytic::show(p, SHOW_FORMS, &["FULL", "EXTENDED", "TEMPORARY"], false)
            || analytic::describe(p, &[("TABLE", Role::Table)], &[])
            || exists(p)
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        analytic::top(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::AfterFrom => prewhere(p),
            Site::AfterWhere | Site::Into | Site::InSelect => false,
            Site::AfterGroupBy => {
                if p.at_kws(&["WITH", "TOTALS"]) || p.at_kws(&["WITH", "ROLLUP"]) || p.at_kws(&["WITH", "CUBE"]) {
                    p.bump_kw();
                    p.bump_kw();
                    return true;
                }
                false
            }
            Site::QueryEnd => limit_by(p) || with_fill(p) || settings(p) || format(p) || into_outfile(p),
        }
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        if p.at_kw("FINAL") {
            let m = p.start();
            p.bump_kw();
            p.done(m, OPTIONS);
            return true;
        }
        if p.nth_kw(0, "SAMPLE") {
            // `SAMPLE 0.1`, `SAMPLE 1/10 OFFSET 1/2`, `SAMPLE 10000000`.
            let m = p.start();
            p.bump_kw();
            expr::expr(p);
            if p.eat_kw("OFFSET") {
                expr::expr(p);
            }
            p.done(m, OPTIONS);
            return true;
        }
        false
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        array_join(p)
            || analytic::join_with(
                p,
                &[
                    "GLOBAL", "LOCAL", "ANY", "ALL", "ASOF", "SEMI", "ANTI", "INNER", "LEFT", "RIGHT", "FULL", "CROSS",
                    "PASTE",
                ],
                true,
            )
    }

    fn with_item(&self, p: &mut P<'_>) -> bool {
        // A common table expression is `name AS (`; anything else names a
        // value: `WITH 1 AS x`, `WITH (SELECT max(a) FROM t) AS m`.
        let cte = matches!(p.nth(0), IDENT | SyntaxKind::QUOTED_NAME) && p.nth_kw(1, "AS") && p.nth(2) == L_PAREN;
        if cte || p.at_end() {
            return false;
        }
        let m = p.start();
        if expr::expr(p).is_none() {
            p.abandon(m);
            return false;
        }
        if !p.at_kw("AS") {
            p.error(format!("expected `AS`, found {}", p.describe()));
        }
        alias(p, false);
        p.done(m, WITH_VALUE);
        true
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        analytic::lambda(p).or_else(|| cast(p)).or_else(|| parametric(p))
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        match word.to_ascii_uppercase().as_str() {
            "DIV" | "MOD" => Some(power::MUL),
            "REGEXP" | "GLOBAL" => Some(power::LIKE),
            _ => None,
        }
    }

    fn lex_token(&self, rest: &str, prev: Option<SyntaxKind>, out: &mut Vec<Lexeme>) -> bool {
        let bytes = rest.as_bytes();
        match bytes[0] {
            b'{' => parameter(rest, out),
            // A tuple's element: `t.1`.
            b'.' if bytes.get(1).is_some_and(u8::is_ascii_digit)
                && matches!(
                    prev,
                    Some(IDENT | SyntaxKind::QUOTED_NAME | R_PAREN | R_BRACK | SyntaxKind::NUMBER)
                ) =>
            {
                out.push(Lexeme { kind: DOT, len: 1 });
                true
            }
            _ => false,
        }
    }

    fn at_postfix(&self, p: &P<'_>) -> bool {
        (p.at(DOT) && p.nth(1) == SyntaxKind::NUMBER) || p.at_op("?") || (p.nth_kw(0, "APPLY") && p.nth(1) == L_PAREN)
    }

    fn postfix(&self, p: &mut P<'_>) {
        if p.at(DOT) {
            p.bump();
            p.bump();
        } else if p.at_op("?") {
            // `cond ? then : else`
            p.bump();
            if p.enter() {
                expr::expr(p);
                if p.eat_op(":") {
                    expr::expr(p);
                } else {
                    p.error(format!("expected `:`, found {}", p.describe()));
                }
                p.leave();
            }
        } else {
            // `COLUMNS('a.*') APPLY(sum)`
            p.bump_kw();
            p.bump_balanced();
        }
    }

    fn star_modifier(&self, p: &mut P<'_>) -> bool {
        // `* APPLY(toString)`, `* APPLY toString`.
        if !p.at_kw("APPLY") {
            return false;
        }
        let m = p.start();
        p.bump_kw();
        if p.at(L_PAREN) {
            p.bump_balanced();
        } else if p.at(IDENT) {
            p.bump_as(IDENT);
        }
        p.done(m, OPTIONS);
        true
    }

    fn explain_option(&self, p: &mut P<'_>) -> bool {
        const KINDS: &[&str] = &["AST", "SYNTAX", "PLAN", "PIPELINE", "ESTIMATE"];
        if p.at_any_kw(KINDS) {
            p.bump_kw();
            explain_settings(p);
            return true;
        }
        if p.at_kws(&["QUERY", "TREE"]) || p.at_kws(&["TABLE", "OVERRIDE"]) {
            p.bump_kw();
            p.bump_kw();
            explain_settings(p);
            return true;
        }
        false
    }

    /// A bare name keeps its case, which matters, so only characters and
    /// reserved words call for quotes.
    fn bare_name(&self, name: &str) -> Option<bool> {
        Some(analytic::bare_name(&CLICKHOUSE, name, Fold::Kept, &[], false))
    }

    fn system_relations(&self) -> &'static [(&'static str, &'static str)] {
        SYSTEM_RELATIONS
    }

    fn code_actions(&self, q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
        analytic::cast_forms(statement, rel, out);
        function_case(q, statement, rel, out);
    }
}

/// `{name:Type}`, a query parameter.
fn parameter(rest: &str, out: &mut Vec<Lexeme>) -> bool {
    let name = analytic::word_len(&rest[1..]);
    if name == 0 || !rest[1 + name..].starts_with(':') {
        return false;
    }
    let Some(end) = rest.find('}') else { return false };
    if rest[..end].contains('\n') || rest[1..end].contains('{') {
        return false;
    }
    out.push(Lexeme {
        kind: PARAMETER,
        len: end + 1,
    });
    true
}

/// `PREWHERE condition`, read before `WHERE` on the columns it names.
fn prewhere(p: &mut P<'_>) -> bool {
    if !p.at_kw("PREWHERE") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    expr::expr(p);
    p.done(m, WHERE_CLAUSE);
    true
}

/// `[LEFT | INNER] ARRAY JOIN arr [AS a], ...`: a row for each element,
/// the alias naming it like a column.
fn array_join(p: &mut P<'_>) -> bool {
    let words = if p.nth_kw(0, "LEFT") || p.nth_kw(0, "INNER") {
        1
    } else {
        0
    };
    let at = if words == 0 {
        p.at_kws(&["ARRAY", "JOIN"])
    } else {
        p.nth_kw(1, "ARRAY") && p.nth_kw(2, "JOIN")
    };
    if !at {
        return false;
    }
    let m = p.start();
    for _ in 0..words + 2 {
        p.bump_kw();
    }
    loop {
        let table = p.start();
        let item = p.start();
        if expr::expr(p).is_none() {
            p.abandon(item);
            p.abandon(table);
            break;
        }
        p.done(item, DIALECT_CLAUSE);
        let named = p.start();
        let with_as = p.eat_kw("AS");
        if (with_as || (p.nth_is_name(0) && !p.profile.ends_alias(p.text()))) && !p.at_cursor() {
            let columns = p.start();
            p.name(Role::NewName);
            p.done(columns, COLUMN_LIST);
            p.done(named, ALIAS);
        } else {
            p.abandon(named);
        }
        p.done(table, TABLE_REF);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(m, JOIN_CLAUSE);
    true
}

/// `LIMIT n [OFFSET m] BY expr, ...`: at most `n` rows for each value.
fn limit_by(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "LIMIT") {
        return false;
    }
    let by = p.nth_kw(2, "BY") || ((p.nth(2) == COMMA || p.nth_kw(2, "OFFSET")) && p.nth_kw(4, "BY"));
    if !by {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    expr::expr(p);
    if p.eat(COMMA) || p.eat_kw("OFFSET") {
        expr::expr(p);
    }
    p.expect_kw("BY");
    loop {
        if expr::expr(p).is_none() || !p.eat(COMMA) {
            break;
        }
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `WITH FILL [FROM a] [TO b] [STEP c] [STALENESS d]` after an `ORDER BY`
/// item, the items after it, and `INTERPOLATE (...)`.
fn with_fill(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["WITH", "FILL"]) && !p.at_kw("INTERPOLATE") {
        return false;
    }
    let m = p.start();
    loop {
        if p.at_kws(&["WITH", "FILL"]) {
            p.bump_kw();
            p.bump_kw();
            while p.at_any_kw(&["FROM", "TO", "STEP", "STALENESS"]) {
                p.bump_kw();
                expr::expr(p);
            }
        } else if p.at_kw("INTERPOLATE") {
            p.bump_kw();
            if p.at(L_PAREN) {
                p.bump_balanced();
            }
        } else if p.eat(COMMA) {
            expr::expr(p);
            if p.at_any_kw(&["ASC", "DESC"]) {
                p.bump_kw();
            }
        } else {
            break;
        }
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `SETTINGS name = value, ...` at the end of a query.
fn settings(p: &mut P<'_>) -> bool {
    if !p.at_kw("SETTINGS") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    loop {
        let assignment = p.start();
        if !p.name(Role::Setting) {
            p.abandon(assignment);
            break;
        }
        if p.eat_op("=") {
            expr::expr(p);
        } else {
            p.error(format!("expected `=`, found {}", p.describe()));
        }
        p.done(assignment, ASSIGNMENT);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `FORMAT JSONEachRow` at the end of a query.
fn format(p: &mut P<'_>) -> bool {
    if !p.at_kw("FORMAT") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) {
        p.bump_as(IDENT);
    } else if !p.at_cursor() {
        p.error(format!("expected a format, found {}", p.describe()));
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `INTO OUTFILE 'file' [AND STDOUT] [COMPRESSION 'gzip']`, as words.
fn into_outfile(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["INTO", "OUTFILE"]) {
        return false;
    }
    let m = p.start();
    while !p.at_end() && !p.nth_kw(0, "FORMAT") && !p.nth_kw(0, "SETTINGS") {
        p.bump_token();
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `CAST(x AS Type)` and ClickHouse's `CAST(x, 'Type')`.
fn cast(p: &mut P<'_>) -> Option<CompletedMarker> {
    if !p.nth_kw(0, "CAST") || p.nth(1) != L_PAREN {
        return None;
    }
    let m = p.start();
    let callee = p.start();
    p.bump_kw();
    p.done(callee, OBJECT_NAME);
    let args = p.start();
    p.bump();
    if p.enter() {
        expr::expr(p);
        if p.eat_kw("AS") {
            types::expect_type(p);
        } else if p.eat(COMMA) {
            expr::expr(p);
        } else if !p.at_cursor() {
            p.error(format!("expected `AS` or `,`, found {}", p.describe()));
        }
        p.leave();
    }
    p.expect(R_PAREN, "`)`");
    p.done(args, ARG_LIST);
    Some(p.done(m, CAST_EXPR))
}

/// A parametric aggregate: `quantile(0.9)(x)`, `topK(10)(word)`, read as one
/// call with two argument lists.
fn parametric(p: &mut P<'_>) -> Option<CompletedMarker> {
    if !matches!(p.nth(0), IDENT | SyntaxKind::QUOTED_NAME) || p.nth(1) != L_PAREN {
        return None;
    }
    let mut n = 1;
    let mut depth = 0usize;
    loop {
        match p.nth(n) {
            L_PAREN | L_BRACK | L_BRACE => depth += 1,
            R_PAREN | R_BRACK | R_BRACE => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            SyntaxKind::EOF => return None,
            _ => {}
        }
        n += 1;
        if n > 256 {
            return None;
        }
    }
    if p.nth(n + 1) != L_PAREN {
        return None;
    }
    let m = p.start();
    let name = p.text().to_ascii_uppercase();
    expr::callee(p);
    expr::args(p, &name);
    expr::args(p, "");
    expr::call_suffix(p);
    Some(p.done(m, CALL_EXPR))
}

/// `EXISTS [TEMPORARY] [TABLE | DICTIONARY | DATABASE] name`.
fn exists(p: &mut P<'_>) -> bool {
    if !p.at_kw("EXISTS") || p.nth(1) == L_PAREN {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.eat_kw("TEMPORARY");
    let role = if p.eat_kw("DATABASE") {
        Role::Schema
    } else {
        if p.at_any_kw(&["TABLE", "DICTIONARY", "VIEW"]) {
            p.bump_kw();
        }
        Role::Table
    };
    let table = p.start();
    if crate::lsp::sql::grammar::object_path(p, role) {
        p.done(table, TABLE_REF);
    } else {
        p.abandon(table);
    }
    p.done(m, DESCRIBE_STMT);
    true
}

/// `header = 1, actions = 1` after an `EXPLAIN` kind.
fn explain_settings(p: &mut P<'_>) {
    while matches!(p.current(), IDENT) && p.nth_op(1, "=") {
        p.bump_as(IDENT);
        p.bump();
        expr::expr(p);
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// ClickHouse's function names are mostly case-sensitive: one written in
/// another case than any it lists (`todate`) is offered rewritten
/// (`toDate`).
fn function_case(q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let Some(cover) = crate::lsp::sql::info::name_at(statement.tree, rel) else {
        return;
    };
    if cover.token.item.kind != FUNCTION_NAME {
        return;
    }
    let written = &cover.token.item.text;
    let functions = q.functions();
    let found = functions.find(written);
    if found.is_empty() || found.iter().any(|f| f.name == **written) {
        return;
    }
    let name = &found[0].name;
    out.push(CodeAction {
        title: format!("Write `{written}` as `{name}`"),
        kind: "quickfix",
        edits: vec![Edit {
            range: statement.doc(cover.token_range()),
            new_text: name.clone(),
        }],
        command: None,
    });
}
