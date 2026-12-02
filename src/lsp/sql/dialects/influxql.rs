//! InfluxQL, InfluxDB's SQL-like language for measurements.
//!
//! A query reads measurements, each named `m`, `rp.m`, `db.rp.m` or
//! `db..m` (the database's default retention policy), or matched by a
//! regular expression (`FROM /cpu.*/`). Names go in double quotes,
//! strings in single quotes. Beyond the shared grammar it has `GROUP BY
//! time(5m), tag` and `fill(...)`, durations (`now() - 1h`), regular
//! expressions after `=~` and `!~` and wherever a field, tag or
//! measurement is named, `::field` and `::tag`, `SLIMIT`, `SOFFSET`,
//! `tz('...')`, `$parameters`, `INTO` and InfluxQL's `SHOW` statements
//! (`SHOW TAG VALUES FROM m WITH KEY = "host"`, `SHOW RETENTION POLICIES
//! ON db`, ...).
//!
//! A retention policy is not in the catalog (databases, then
//! measurements, then their time, tags and fields), so it is kept out of
//! the measurement's name: `"db"."rp"."m"` reads the catalog's `db.m`.

use super::forms;
use super::tailored::{self, Hooks, Tailored};
use crate::backend::NodeKind;
use crate::lsp::catalog::Fetch;
use crate::lsp::complete::{MAX_COMPLETIONS, completion_list, match_rank};
use crate::lsp::features::{SemanticToken, TokenType};
use crate::lsp::service::{Completion, CompletionKind, CompletionList, Query};
use crate::lsp::sql::catalog::Lookup;
use crate::lsp::sql::grammar::{self, expr, query};
use crate::lsp::sql::navigate::quote_if_needed;
use crate::lsp::sql::parser::{Expected, P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::{SqlService, statement_before};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};
use crate::lsp::syntax::{Element, Node, SyntaxKind};

pub static INFLUXQL: Profile = Profile {
    id: "influxql",
    // InfluxQL never folds a name and matches it case for case; quotes only
    // let it hold other characters.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: true,
        dollar_quotes: false,
        string_prefixes: &[],
        params: Params {
            dollar_number: false,
            dollar_name: true,
            question: false,
            colon_name: false,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["=~", "!~", "::", "<>", "!=", "<=", ">="],
        free_operators: false,
        digit_words: true,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: false,
        pipes_are_or: false,
        qualify: false,
        from_first: false,
        trailing_comma: false,
        struct_literals: false,
        list_literals: false,
        multi_table_dml: false,
        file_tables: true,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: &["FILL", "TZ"],
    types: &["BOOLEAN", "FIELD", "FLOAT", "INTEGER", "STRING", "TAG", "UNSIGNED"],
    bare_functions: &[],
    pseudo_columns: &["time"],
    system_names: &["_internal"],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &InfluxGrammar,
};

pub static SERVICE: Tailored = Tailored {
    sql: SqlService { profile: &INFLUXQL },
    hooks: Hooks {
        completion: Some(completion),
        semantic_tokens: Some(semantic_tokens),
        ..Hooks::NONE
    },
};

/// InfluxQL's keywords, which a name must be quoted to be.
const RESERVED: &[&str] = &[
    "ALL",
    "ALTER",
    "ANALYZE",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "BEGIN",
    "BY",
    "CARDINALITY",
    "CONTINUOUS",
    "CREATE",
    "DATABASE",
    "DATABASES",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DESTINATIONS",
    "DIAGNOSTICS",
    "DISTINCT",
    "DROP",
    "DURATION",
    "END",
    "EVERY",
    "EXACT",
    "EXPLAIN",
    "FIELD",
    "FOR",
    "FROM",
    "GRANT",
    "GRANTS",
    "GROUP",
    "GROUPS",
    "IN",
    "INF",
    "INSERT",
    "INTO",
    "KEY",
    "KEYS",
    "KILL",
    "LIMIT",
    "MEASUREMENT",
    "MEASUREMENTS",
    "NAME",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "PASSWORD",
    "POLICIES",
    "POLICY",
    "PRIVILEGES",
    "QUERIES",
    "QUERY",
    "READ",
    "REPLICATION",
    "RESAMPLE",
    "RETENTION",
    "REVOKE",
    "SELECT",
    "SERIES",
    "SET",
    "SHARD",
    "SHARDS",
    "SLIMIT",
    "SOFFSET",
    "STATS",
    "SUBSCRIPTION",
    "SUBSCRIPTIONS",
    "TAG",
    "TO",
    "USER",
    "USERS",
    "VALUES",
    "WHERE",
    "WITH",
    "WRITE",
];

/// The keywords that shape a statement, never read as a name left
/// unquoted: `SELECT FROM cpu` lacks its fields, not a field `FROM`.
const STRUCTURE: &[&str] = &[
    "ALL", "AND", "AS", "ASC", "BY", "DESC", "DISTINCT", "FROM", "GROUP", "IN", "INTO", "LIMIT", "OFFSET", "ON", "OR",
    "ORDER", "SELECT", "SLIMIT", "SOFFSET", "WHERE", "WITH",
];

/// Keywords after which a `/` starts a regular expression rather than
/// dividing, as InfluxDB's parser and gridpnt's guard read it.
const BEFORE_REGEX: &[&str] = &[
    "AND",
    "BY",
    "DISTINCT",
    "FROM",
    "IN",
    "KEY",
    "MEASUREMENT",
    "ON",
    "OR",
    "SELECT",
    "WHERE",
    "WITH",
];

/// The words after `SHOW`, longest first.
const SHOW_FORMS: &[&[&str]] = &[
    &["MEASUREMENT", "EXACT", "CARDINALITY"],
    &["SERIES", "EXACT", "CARDINALITY"],
    &["TAG", "KEY", "EXACT", "CARDINALITY"],
    &["TAG", "VALUES", "EXACT", "CARDINALITY"],
    &["FIELD", "KEY", "EXACT", "CARDINALITY"],
    &["MEASUREMENT", "CARDINALITY"],
    &["SERIES", "CARDINALITY"],
    &["TAG", "KEY", "CARDINALITY"],
    &["TAG", "VALUES", "CARDINALITY"],
    &["FIELD", "KEY", "CARDINALITY"],
    &["RETENTION", "POLICIES"],
    &["CONTINUOUS", "QUERIES"],
    &["SHARD", "GROUPS"],
    &["TAG", "KEYS"],
    &["TAG", "VALUES"],
    &["FIELD", "KEYS"],
    &["DATABASES"],
    &["MEASUREMENTS"],
    &["SERIES"],
    &["USERS"],
    &["GRANTS"],
    &["SHARDS"],
    &["STATS"],
    &["DIAGNOSTICS"],
    &["QUERIES"],
    &["SUBSCRIPTIONS"],
];

pub struct InfluxGrammar;

impl Grammar for InfluxGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_any_kw(&["SELECT", "SHOW", "EXPLAIN"]);
            return true;
        }
        select(p) || show(p) || explain(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        if site != Site::QueryEnd {
            return false;
        }
        if p.at_kw("SLIMIT") || p.at_kw("SOFFSET") {
            let m = p.start();
            p.bump_kw();
            expr::expr(p);
            p.done(m, DIALECT_CLAUSE);
            return true;
        }
        if p.at_kw("TZ") && p.nth(1) == L_PAREN {
            let m = p.start();
            p.bump_kw();
            forms::args(p, &[]);
            p.done(m, DIALECT_CLAUSE);
            return true;
        }
        false
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        // `not` is a field: InfluxQL has no NOT (see `lex`).
        if p.at(SyntaxKind::WORD) {
            let m = p.start();
            p.bump_as(IDENT);
            return Some(p.done(m, COLUMN_REF));
        }
        // A keyword where a value goes is a name left unquoted (`name`,
        // `key`, `duration`), unless it is one that shapes the statement.
        if p.at(IDENT) && p.profile.is_reserved(p.text()) && !STRUCTURE.iter().any(|w| p.nth_kw(0, w)) {
            let word = p.text().to_string();
            p.error(format!("`{word}` is an InfluxQL keyword: write it \"{word}\""));
            let m = p.start();
            p.bump_as(IDENT);
            return Some(p.done(m, COLUMN_REF));
        }
        forms::duration(p)
    }

    fn infix(&self, p: &P<'_>) -> Option<(usize, u8)> {
        (p.at_op("=~") || p.at_op("!~")).then_some((1, expr::power::COMPARE))
    }

    fn lex(&self, text: &str, rules: &Lexing) -> Option<Vec<Lexeme>> {
        Some(forms::lex_with(text, rules, |rest, before| {
            regex(rest, before).or_else(|| not_field(rest))
        }))
    }
}

/// A regular expression at the start of `rest`, when a value may stand
/// after `before`: up to the next `/` that no backslash escapes, on one
/// line.
fn regex(rest: &str, before: Option<&str>) -> Option<(SyntaxKind, usize)> {
    if !rest.starts_with('/') || rest.starts_with("/*") || ends_operand(before) {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'/' => return Some((SyntaxKind::STRING, i + 1)),
            b'\n' => return Some((SyntaxKind::UNTERMINATED, i)),
            _ => i += 1,
        }
    }
    Some((SyntaxKind::UNTERMINATED, rest.len()))
}

/// `not` as a word of its own: InfluxQL has no NOT operator, so it is a
/// field's name, and taking it as one keeps the shared grammar from
/// reading it as `NOT`.
fn not_field(rest: &str) -> Option<(SyntaxKind, usize)> {
    let word = rest.get(..3)?;
    let after = rest[3..].chars().next();
    let whole = after.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
    (word.eq_ignore_ascii_case("not") && whole).then_some((SyntaxKind::WORD, 3))
}

/// Whether `token` ends an operand, after which `/` divides.
fn ends_operand(token: Option<&str>) -> bool {
    let Some(token) = token else { return false };
    if token == ")" || token == "*" || (token.starts_with('/') && token.len() > 1) {
        return true;
    }
    let value = token.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '"' | '\'' | '$'));
    value && !BEFORE_REGEX.iter().any(|w| w.eq_ignore_ascii_case(token))
}

/// `SELECT fields [INTO target] FROM sources [WHERE condition] [GROUP BY
/// dimensions [fill(...)]] [ORDER BY time] [LIMIT n] [OFFSET n] [SLIMIT n]
/// [SOFFSET n] [tz('zone')]`
fn select(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "SELECT") {
        return false;
    }
    let m = p.start();
    select_core(p);
    query::tail(p);
    p.done(m, QUERY);
    true
}

fn select_core(p: &mut P<'_>) {
    let core = p.start();
    let items = p.start();
    p.bump_kw();
    p.eat_kw("DISTINCT");
    loop {
        let item = p.start();
        if expr::expr(p).is_some() {
            query::alias(p, false);
        }
        p.done(item, SELECT_ITEM);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(items, SELECT_CLAUSE);
    if p.at_kw("INTO") {
        let into = p.start();
        p.bump_kw();
        measurement(p, Role::NewName);
        p.done(into, INTO_CLAUSE);
    }
    if p.at_kw("FROM") {
        let from = p.start();
        p.bump_kw();
        loop {
            source(p);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.done(from, FROM_CLAUSE);
    } else {
        p.error(format!("expected `FROM`, found {}", p.describe()));
    }
    if p.at_kw("WHERE") {
        let w = p.start();
        p.bump_kw();
        expr::expr(p);
        p.done(w, WHERE_CLAUSE);
    }
    if p.at_kws(&["GROUP", "BY"]) {
        let group = p.start();
        p.bump_kw();
        p.bump_kw();
        loop {
            if expr::expr(p).is_none() || !p.eat(COMMA) {
                break;
            }
        }
        fill(p);
        p.done(group, GROUP_BY_CLAUSE);
    } else {
        fill(p);
    }
    p.done(core, SELECT_CORE);
}

/// `fill(null | none | previous | linear | value)`
fn fill(p: &mut P<'_>) {
    if !p.at_kw("FILL") || p.nth(1) != L_PAREN {
        return;
    }
    let m = p.start();
    let name = p.start();
    p.bump_as(FUNCTION_NAME);
    p.done(name, OBJECT_NAME);
    forms::args(p, &["NULL", "NONE", "PREVIOUS", "LINEAR"]);
    p.done(m, DIALECT_CLAUSE);
}

/// A source: a measurement, a regular expression or a subquery.
fn source(p: &mut P<'_>) {
    let m = p.start();
    if p.at(L_PAREN) && grammar::starts_query(p, 1) {
        grammar::subquery(p);
    } else if p.at(SyntaxKind::STRING) || p.at(SyntaxKind::UNTERMINATED) {
        let regex = p.start();
        p.bump();
        p.done(regex, LITERAL);
    } else if !measurement(p, Role::Table) {
        p.error(format!("expected a measurement, found {}", p.describe()));
    }
    p.done(m, TABLE_REF);
}

fn is_name(kind: SyntaxKind) -> bool {
    matches!(kind, IDENT | SyntaxKind::QUOTED_NAME)
}

/// `m`, `rp.m`, `db.rp.m` or `db..m` as an `OBJECT_NAME` of the database
/// and the measurement; the retention policy is a word between them.
fn measurement(p: &mut P<'_>, role: Role) -> bool {
    if !p.at_name(role) {
        return false;
    }
    let m = p.start();
    let three = p.nth(1) == DOT
        && ((p.nth(2) == DOT && is_name(p.nth(3))) || (is_name(p.nth(2)) && p.nth(3) == DOT && is_name(p.nth(4))));
    let two = !three && p.nth(1) == DOT && is_name(p.nth(2));
    if three {
        p.name(role);
        p.bump();
        if is_name(p.current()) {
            p.bump_as(SyntaxKind::WORD);
        }
        p.bump();
        p.any_name(role);
    } else if two {
        p.bump_as(SyntaxKind::WORD);
        p.bump();
        p.any_name(role);
    } else {
        p.name(role);
        // Cut short after a dot, for completion to fill in.
        while p.at(DOT) {
            p.bump();
            if !p.at_any_name(role) {
                break;
            }
        }
    }
    p.done(m, OBJECT_NAME);
    true
}

/// `SHOW ...`: one of InfluxQL's listings, with what it may say after it
/// (`ON db`, `FROM m`, `WITH KEY = "k"`, `WHERE`, `LIMIT`, `OFFSET`).
fn show(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "SHOW") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.at_cursor() {
        for form in SHOW_FORMS {
            p.at_kws(form);
        }
    }
    match SHOW_FORMS.iter().find(|form| p.at_kws(form)) {
        Some(form) => {
            for _ in form.iter() {
                p.bump_kw();
            }
        }
        None => p.error(format!("expected what to show, found {}", p.describe())),
    }
    loop {
        if p.at_kw("ON") {
            p.bump_kw();
            if !grammar::object_path(p, Role::Schema) {
                p.error(format!("expected a database, found {}", p.describe()));
            }
        } else if p.at_kw("FROM") {
            let from = p.start();
            p.bump_kw();
            loop {
                source(p);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.done(from, FROM_CLAUSE);
        } else if p.at_kw("WITH") {
            let with = p.start();
            p.bump_kw();
            if p.at_any_kw(&["KEY", "MEASUREMENT"]) {
                p.bump_kw();
            }
            if p.eat_kw("IN") {
                expr::paren(p);
            } else if p.at(OPERATOR) {
                p.bump();
                expr::expr(p);
            }
            p.done(with, OPTIONS);
        } else if p.at_kw("WHERE") {
            let w = p.start();
            p.bump_kw();
            expr::expr(p);
            p.done(w, WHERE_CLAUSE);
        } else if p.at_kws(&["GROUP", "BY"]) {
            let g = p.start();
            p.bump_kw();
            p.bump_kw();
            loop {
                if expr::expr(p).is_none() || !p.eat(COMMA) {
                    break;
                }
            }
            p.done(g, GROUP_BY_CLAUSE);
        } else if p.at_kw("FOR") {
            // `SHOW GRANTS FOR user`, `SHOW STATS FOR 'module'`.
            p.bump_kw();
            if p.at(SyntaxKind::STRING) {
                p.bump();
            } else {
                grammar::object_path(p, Role::NewName);
            }
        } else if p.at_kw("LIMIT") || p.at_kw("OFFSET") {
            let clause = p.start();
            let limit = p.at_kw("LIMIT");
            p.bump_kw();
            expr::expr(p);
            p.done(clause, if limit { LIMIT_CLAUSE } else { OFFSET_CLAUSE });
        } else if p.at_kws(&["ORDER", "BY"]) {
            query::order_by(p);
        } else {
            break;
        }
    }
    p.done(m, SHOW_STMT);
    true
}

/// `EXPLAIN [ANALYZE] SELECT ...`
fn explain(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "EXPLAIN") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.eat_kw("ANALYZE");
    if !select(p) {
        p.error(format!("expected `SELECT`, found {}", p.describe()));
    }
    p.done(m, EXPLAIN_STMT);
    true
}

// ---------------------------------------------------------------------------
// Completion of measurements and semantic tokens
// ---------------------------------------------------------------------------

/// Where a measurement goes: those of every database, written `m` or
/// `db..m` (`db.m` would read `db` as a retention policy), and after
/// `db..` or `db.rp.` those of the database. Anything else as the SQL
/// service answers it.
fn completion(sql: &SqlService, q: &Query<'_>, at: usize) -> CompletionList {
    use crate::lsp::service::LanguageService;
    let Some((database, prefix)) = measurement_typed(q, at) else {
        let (expected, typed) = tailored::expected_at(&INFLUXQL, q, at);
        let mut list = sql.completion(q, at);
        if expected.contains(&Expected::Name(Role::Table)) {
            list.items.retain(|item| {
                let qualified = item.filter_text.as_deref().is_some_and(|f| f.contains(' '));
                !(qualified && matches!(item.kind, CompletionKind::Class | CompletionKind::Interface))
            });
            let lookup = Lookup::new(q.catalog, Fetch::Always);
            let (hits, more) = lookup.view.search_relations(&typed, MAX_COMPLETIONS);
            for hit in hits {
                let [db, name] = hit.path.as_slice() else { continue };
                let label = format!(
                    "{}..{}",
                    quote_if_needed(&INFLUXQL, db),
                    quote_if_needed(&INFLUXQL, name)
                );
                list.items.push(Completion {
                    filter_text: Some(format!("{name} {db}..{name}")),
                    label,
                    kind: CompletionKind::Class,
                    detail: format!("measurement in {db}"),
                    rank: 1,
                    snippet: None,
                });
            }
            list.incomplete |= more;
        }
        return list;
    };
    let lookup = Lookup::new(q.catalog, Fetch::Always);
    let path = lookup.view.canonical(&[database]);
    let mut out = Vec::new();
    for node in lookup.children(&path) {
        if !matches!(node.kind, NodeKind::Table | NodeKind::View) {
            continue;
        }
        let Some(rank) = match_rank(&node.name, &prefix) else {
            continue;
        };
        let label = quote_if_needed(&INFLUXQL, &node.name);
        out.push(Completion {
            filter_text: (label != node.name).then(|| node.name.clone()),
            label,
            kind: CompletionKind::Class,
            detail: format!("measurement in {}", path.join(".")),
            rank,
            snippet: None,
        });
    }
    completion_list(out)
}

/// The database named before the retention policy of the measurement
/// being typed (`FROM "db".."cp` or `FROM db.autogen.cp`), and what is
/// typed of the measurement.
fn measurement_typed(q: &Query<'_>, at: usize) -> Option<(String, String)> {
    let statement = statement_before(q, at)?;
    let before = q.text().get(statement.start..at)?;
    let prefix_len: usize = before
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .map(char::len_utf8)
        .sum();
    let mut head = &before[..before.len() - prefix_len];
    head = head.strip_suffix('"').unwrap_or(head);
    let head = head.strip_suffix('.')?;
    // The retention policy, or nothing between two dots.
    let head = match head.strip_suffix('.') {
        Some(rest) => rest,
        None => {
            let (_, rest) = last_name(head)?;
            rest.strip_suffix('.')?
        }
    };
    let (database, rest) = last_name(head)?;
    if !rest.trim_end().to_ascii_uppercase().ends_with("FROM") && !rest.trim_end().ends_with(',') {
        return None;
    }
    Some((database, before[before.len() - prefix_len..].to_string()))
}

/// The name at the end of `text` (bare or in double quotes), and the text
/// before it.
fn last_name(text: &str) -> Option<(String, &str)> {
    if let Some(quoted) = text.strip_suffix('"') {
        let open = quoted.rfind('"')?;
        return Some((quoted[open + 1..].to_string(), &quoted[..open]));
    }
    let len: usize = text
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .map(char::len_utf8)
        .sum();
    (len > 0).then(|| (text[text.len() - len..].to_string(), &text[..text.len() - len]))
}

/// Regular expressions as such, and retention policies as namespaces.
fn semantic_tokens(q: &Query<'_>, tokens: &mut Vec<SemanticToken>) {
    for token in tokens.iter_mut() {
        if token.token_type == TokenType::String && q.text()[token.range.clone()].starts_with('/') {
            token.token_type = TokenType::Regexp;
        }
    }
    let mut stack: Vec<(&Node, usize, bool)> = vec![(&q.analysis.tree, 0, false)];
    while let Some((node, start, in_name)) = stack.pop() {
        let in_name = in_name || node.kind == OBJECT_NAME;
        let mut at = start;
        for child in node.children() {
            match child {
                Element::Node(inner) => stack.push((inner, at, in_name)),
                Element::Token(token) if in_name && token.kind == SyntaxKind::WORD => tokens.push(SemanticToken {
                    range: at..at + token.len(),
                    token_type: TokenType::Namespace,
                }),
                Element::Token(_) => {}
            }
            at += child.len();
        }
    }
}
