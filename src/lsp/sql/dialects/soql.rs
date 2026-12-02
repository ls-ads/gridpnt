//! SOQL, Salesforce's query language.
//!
//! A query reads one object (`FROM Account`), its fields by API name and
//! its parents' fields through relationships (`Owner.Name`,
//! `Account.Owner.Email`); a subquery in the field list reads a child
//! relationship (`(SELECT LastName FROM Contacts)`) and one in `WHERE` a
//! semi-join. Names are never quoted and an alias takes no `AS`. Beyond
//! the shared grammar SOQL has `TYPEOF ... WHEN ... THEN ... END`,
//! `FIELDS(ALL | STANDARD | CUSTOM)`, date literals (`TODAY`,
//! `LAST_N_DAYS:7`), date-times and currency amounts written bare
//! (`2024-01-01T00:00:00Z`, `USD5000`), `INCLUDES` and `EXCLUDES`, `USING
//! SCOPE`, `WITH SECURITY_ENFORCED` (and `USER_MODE`, `SYSTEM_MODE`, `DATA
//! CATEGORY`), `GROUP BY ROLLUP | CUBE`, `FOR VIEW | REFERENCE | UPDATE`,
//! `UPDATE TRACKING | VIEWSTAT`, and `:apexVariables`.
//!
//! Completion and hover follow relationships through the catalog's
//! reference fields (`OwnerId`, `reference(User)`), and name a child
//! relationship's object by its name (`Contacts` reads `Contact`).

use std::ops::Range;

use super::forms;
use super::tailored::{self, Hooks, Tailored, is_plain};
use crate::backend::NodeKind;
use crate::lsp::catalog::Fetch;
use crate::lsp::complete::{completion_list, match_rank};
use crate::lsp::service::{
    CodeAction, Completion, CompletionKind, CompletionList, Diagnostic, Edit, Hover, Query, Severity,
};
use crate::lsp::sql::catalog::{self, Lookup};
use crate::lsp::sql::grammar::expr;
use crate::lsp::sql::info;
use crate::lsp::sql::model;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::{SqlService, statement_at, statement_before, statements};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};
use crate::lsp::syntax::{Element, Node, SyntaxKind};

pub static SOQL: Profile = Profile {
    id: "soql",
    // Salesforce matches object and field names in any case, and SOQL has
    // no quoted names.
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
            dollar_name: false,
            question: false,
            colon_name: true,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["!=", "<=", ">="],
        free_operators: false,
        digit_words: false,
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
        file_tables: false,
        empty_select_list: false,
    },
    reserved: &[
        "AND", "ASC", "DESC", "EXCLUDES", "FIRST", "FROM", "GROUP", "HAVING", "IN", "INCLUDES", "LAST", "LIKE",
        "LIMIT", "NOT", "NULL", "NULLS", "OR", "SELECT", "WHERE", "WITH",
    ],
    clause_words: &["FOR", "OFFSET", "ORDER", "TYPEOF", "UPDATE", "USING"],
    types: &[],
    bare_functions: &[],
    pseudo_columns: &[],
    system_names: &[],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &SoqlGrammar,
};

pub static SERVICE: Tailored = Tailored {
    sql: SqlService { profile: &SOQL },
    hooks: Hooks {
        completion: Some(completion),
        hover: Some(hover),
        actions: Some(actions),
        diagnostics: Some(diagnostics),
        rename: Some(plain_name),
        ..Hooks::NONE
    },
};

/// Date literals, which stand for a range of dates.
const DATES: &[&str] = &[
    "LAST_90_DAYS",
    "LAST_FISCAL_QUARTER",
    "LAST_FISCAL_YEAR",
    "LAST_MONTH",
    "LAST_QUARTER",
    "LAST_WEEK",
    "LAST_YEAR",
    "NEXT_90_DAYS",
    "NEXT_FISCAL_QUARTER",
    "NEXT_FISCAL_YEAR",
    "NEXT_MONTH",
    "NEXT_QUARTER",
    "NEXT_WEEK",
    "NEXT_YEAR",
    "THIS_FISCAL_QUARTER",
    "THIS_FISCAL_YEAR",
    "THIS_MONTH",
    "THIS_QUARTER",
    "THIS_WEEK",
    "THIS_YEAR",
    "TODAY",
    "TOMORROW",
    "YESTERDAY",
];

/// Date literals that take a number: `LAST_N_DAYS:7`.
const N_DATES: &[&str] = &[
    "LAST_N_DAYS",
    "LAST_N_FISCAL_QUARTERS",
    "LAST_N_FISCAL_YEARS",
    "LAST_N_MONTHS",
    "LAST_N_QUARTERS",
    "LAST_N_WEEKS",
    "LAST_N_YEARS",
    "NEXT_N_DAYS",
    "NEXT_N_FISCAL_QUARTERS",
    "NEXT_N_FISCAL_YEARS",
    "NEXT_N_MONTHS",
    "NEXT_N_QUARTERS",
    "NEXT_N_WEEKS",
    "NEXT_N_YEARS",
    "N_DAYS_AGO",
    "N_FISCAL_QUARTERS_AGO",
    "N_FISCAL_YEARS_AGO",
    "N_MONTHS_AGO",
    "N_QUARTERS_AGO",
    "N_WEEKS_AGO",
    "N_YEARS_AGO",
];

pub struct SoqlGrammar;

impl Grammar for SoqlGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        // Only `SELECT` starts a SOQL query.
        if p.at_cursor() {
            p.at_kw("SELECT");
            return true;
        }
        false
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::AfterFrom => using_scope(p),
            Site::AfterWhere => with(p),
            Site::QueryEnd => for_clause(p) || update_clause(p),
            Site::AfterGroupBy | Site::Into | Site::InSelect => false,
        }
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        if p.at_cursor() {
            for word in DATES.iter().chain(N_DATES) {
                p.at_kw(word);
            }
            p.at_kw("TYPEOF");
            return None;
        }
        if p.nth_kw(0, "TYPEOF") && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
            return Some(typeof_(p));
        }
        if p.nth_kw(0, "FIELDS") && p.nth(1) == L_PAREN {
            let m = p.start();
            expr::callee(p);
            forms::args(p, &["ALL", "STANDARD", "CUSTOM"]);
            return Some(p.done(m, CALL_EXPR));
        }
        if p.at(IDENT) && contains(DATES, p.text()) {
            let m = p.start();
            p.bump_kw();
            return Some(p.done(m, LITERAL));
        }
        if p.at(IDENT) && contains(N_DATES, p.text()) && p.nth_op(1, ":") {
            let m = p.start();
            p.bump_kw();
            p.bump();
            p.expect(SyntaxKind::NUMBER, "a number");
            return Some(p.done(m, LITERAL));
        }
        None
    }

    fn infix(&self, p: &P<'_>) -> Option<(usize, u8)> {
        // `Type__c INCLUDES ('a;b')`: a multi-select picklist's values.
        (p.nth_kw(0, "INCLUDES") || p.nth_kw(0, "EXCLUDES")).then_some((1, expr::power::LIKE))
    }

    fn lex(&self, text: &str, rules: &Lexing) -> Option<Vec<Lexeme>> {
        Some(forms::lex_with(text, rules, |rest, _| {
            date_time(rest)
                .or_else(|| currency(rest))
                .map(|len| (SyntaxKind::NUMBER, len))
        }))
    }

    fn bare_name(&self, _name: &str) -> Option<bool> {
        // SOQL cannot quote a name; API names never need it.
        Some(true)
    }
}

fn contains(list: &[&str], word: &str) -> bool {
    list.iter().any(|w| w.eq_ignore_ascii_case(word))
}

/// The length of a date or date-time at the start of `text`:
/// `2024-01-01`, `2024-01-01T10:00:00Z`, `2024-01-01T10:00:00.000+05:30`.
fn date_time(text: &str) -> Option<usize> {
    let b = text.as_bytes();
    let digits = |from: usize, count: usize| {
        b.get(from..from + count)
            .is_some_and(|d| d.iter().all(u8::is_ascii_digit))
    };
    let at = |i: usize, c: u8| b.get(i) == Some(&c);
    if !(digits(0, 4) && at(4, b'-') && digits(5, 2) && at(7, b'-') && digits(8, 2)) {
        return None;
    }
    let mut end = 10;
    if (at(10, b'T') || at(10, b't')) && digits(11, 2) && at(13, b':') && digits(14, 2) && at(16, b':') && digits(17, 2)
    {
        end = 19;
        if at(end, b'.') {
            end += 1 + b[end + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
        }
        if at(end, b'Z') || at(end, b'z') {
            end += 1;
        } else if (at(end, b'+') || at(end, b'-')) && digits(end + 1, 2) && at(end + 3, b':') && digits(end + 4, 2) {
            end += 6;
        }
    }
    let after = b.get(end).copied().unwrap_or(b' ');
    (!after.is_ascii_alphanumeric() && after != b'_').then_some(end)
}

/// The length of a currency amount at the start of `text`: an ISO code
/// and a number, `USD5000` or `EUR10.5`.
fn currency(text: &str) -> Option<usize> {
    let b = text.as_bytes();
    if b.len() < 4 || !b[..3].iter().all(u8::is_ascii_uppercase) || !b[3].is_ascii_digit() {
        return None;
    }
    let mut end = 3 + b[3..].iter().take_while(|c| c.is_ascii_digit()).count();
    if b.get(end) == Some(&b'.') && b.get(end + 1).is_some_and(u8::is_ascii_digit) {
        end += 1 + b[end + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
    }
    let after = b.get(end).copied().unwrap_or(b' ');
    (!after.is_ascii_alphanumeric() && after != b'_').then_some(end)
}

/// `USING SCOPE everything | mine | team | ...`
fn using_scope(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["USING", "SCOPE"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    if p.at(IDENT) {
        p.bump_kw();
    } else {
        p.error(format!("expected a scope such as `mine`, found {}", p.describe()));
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `WITH SECURITY_ENFORCED | USER_MODE | SYSTEM_MODE`, or `WITH DATA
/// CATEGORY group {AT | ABOVE | BELOW | ABOVE_OR_BELOW} value [AND ...]`.
fn with(p: &mut P<'_>) -> bool {
    if !p.at_kw("WITH") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.at_any_kw(&["SECURITY_ENFORCED", "USER_MODE", "SYSTEM_MODE"]) {
        p.bump_kw();
    } else if p.at_kws(&["DATA", "CATEGORY"]) {
        p.bump_kw();
        p.bump_kw();
        loop {
            if !matches!(p.current(), IDENT) {
                p.error(format!("expected a data category group, found {}", p.describe()));
                break;
            }
            p.bump_as(IDENT);
            if p.at_any_kw(&["AT", "ABOVE", "BELOW", "ABOVE_OR_BELOW"]) {
                p.bump_kw();
            } else {
                p.error(format!(
                    "expected `AT`, `ABOVE`, `BELOW` or `ABOVE_OR_BELOW`, found {}",
                    p.describe()
                ));
                break;
            }
            if p.at(L_PAREN) {
                p.bump_balanced();
            } else if p.at(IDENT) {
                p.bump_as(IDENT);
            }
            if !p.eat_kw("AND") {
                break;
            }
        }
    } else {
        p.error(format!(
            "expected `SECURITY_ENFORCED`, `USER_MODE`, `SYSTEM_MODE` or `DATA CATEGORY`, found {}",
            p.describe()
        ));
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `FOR VIEW`, `FOR REFERENCE` and `FOR UPDATE`.
fn for_clause(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["FOR", "VIEW"]) && !p.at_kws(&["FOR", "REFERENCE"]) && !p.at_kws(&["FOR", "UPDATE"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    p.done(m, LOCK_CLAUSE);
    true
}

/// `UPDATE TRACKING` and `UPDATE VIEWSTAT`.
fn update_clause(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["UPDATE", "TRACKING"]) && !p.at_kws(&["UPDATE", "VIEWSTAT"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `TYPEOF field WHEN Object THEN fields [WHEN ...] [ELSE fields] END`: the
/// fields after `THEN` belong to the object after `WHEN`, so they are
/// names here, not the queried object's columns.
fn typeof_(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump_kw();
    let field = p.start();
    p.any_name(Role::Column);
    p.done(field, COLUMN_REF);
    if !p.enter() {
        return p.done(m, CASE_EXPR);
    }
    while p.at_kw("WHEN") {
        let when = p.start();
        p.bump_kw();
        if !grammar_name(p, Role::Table) {
            p.error(format!("expected an object, found {}", p.describe()));
        }
        if p.expect_kw("THEN") {
            fields(p);
        }
        p.done(when, WHEN_CLAUSE);
    }
    if p.eat_kw("ELSE") {
        fields(p);
    }
    p.leave();
    p.expect_kw("END");
    p.done(m, CASE_EXPR)
}

fn grammar_name(p: &mut P<'_>, role: Role) -> bool {
    crate::lsp::sql::grammar::object_path(p, role)
}

/// `Name, Owner.Email, ...` in a `TYPEOF` branch, as a list of names.
fn fields(p: &mut P<'_>) {
    let m = p.start();
    loop {
        if !p.any_name(Role::NewName) {
            p.error(format!("expected a field, found {}", p.describe()));
            break;
        }
        while p.at(DOT) && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
            p.bump();
            p.any_name(Role::NewName);
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(m, COLUMN_LIST);
}

fn plain_name(name: &str) -> Result<(), String> {
    if is_plain(name) && !SOQL.is_reserved(name) {
        Ok(())
    } else {
        Err("SOQL names an alias with letters, digits and `_` only, and not with a keyword".into())
    }
}

// ---------------------------------------------------------------------------
// Relationships
// ---------------------------------------------------------------------------

/// The objects a relationship of `object` named `name` leads to: through
/// the reference field `nameId` (`Owner` → `OwnerId`), or `name__c` for a
/// custom one (`Region__r` → `Region__c`). Several for a polymorphic one.
fn parents(lookup: &Lookup<'_>, object: &[String], name: &str) -> Vec<String> {
    let field = match name.strip_suffix("__r").or_else(|| name.strip_suffix("__R")) {
        Some(stem) => format!("{stem}__c"),
        None => format!("{name}Id"),
    };
    lookup
        .children(object)
        .into_iter()
        .find(|n| n.kind == NodeKind::Column && n.name.eq_ignore_ascii_case(&field))
        .and_then(|n| targets(&n.detail))
        .unwrap_or_default()
}

/// The objects of a reference field's type: `reference(Account, Lead)`.
fn targets(detail: &str) -> Option<Vec<String>> {
    let inner = detail.strip_prefix("reference(")?.strip_suffix(')')?;
    Some(inner.split(',').map(|t| t.trim().to_string()).collect())
}

/// The relationship a reference field is read through: `OwnerId` →
/// `Owner`, `Region__c` → `Region__r`.
fn relationship(field: &str) -> Option<String> {
    if let Some(stem) = field.strip_suffix("__c") {
        return Some(format!("{stem}__r"));
    }
    field
        .strip_suffix("Id")
        .filter(|stem| !stem.is_empty())
        .map(str::to_string)
}

/// The object a name in `FROM` reads: an object, or a child relationship
/// (`Contacts` → `Contact`, `Opportunities` → `Opportunity`, `Lines__r` →
/// `Line__c`) when no object is called so.
fn object_of(lookup: &Lookup<'_>, written: &str) -> Option<Vec<String>> {
    let path = lookup.table_path(&[written.to_string()]);
    if lookup.view.cached(&path).is_some() || lookup.node(&path).is_some() {
        return Some(path);
    }
    let mut guesses = Vec::new();
    if let Some(stem) = written.strip_suffix("__r") {
        guesses.push(format!("{stem}__c"));
        if let Some(single) = stem.strip_suffix('s') {
            guesses.push(format!("{single}__c"));
        }
    }
    if let Some(stem) = written.strip_suffix("ies") {
        guesses.push(format!("{stem}y"));
    }
    if let Some(stem) = written.strip_suffix('s') {
        guesses.push(stem.to_string());
    }
    guesses.into_iter().find_map(|guess| {
        let path = lookup.table_path(&[guess]);
        lookup.node(&path).map(|_| path)
    })
}

/// The objects a path of relationships from `object` ends at.
fn follow(lookup: &Lookup<'_>, object: Vec<String>, path: &[String]) -> Vec<Vec<String>> {
    let mut objects = vec![object];
    for step in path {
        let mut next = Vec::new();
        for object in &objects {
            for parent in parents(lookup, object, step) {
                let found = lookup.table_path(&[parent]);
                if !next.contains(&found) {
                    next.push(found);
                }
            }
        }
        objects = next;
    }
    objects
}

/// The object the query around `rel` reads, from its `FROM`.
fn queried(lookup: &Lookup<'_>, model: &model::Model, scope: Option<usize>) -> Option<Vec<String>> {
    queried_as(lookup, model, scope).map(|(object, _)| object)
}

/// The object a query reads, and whether its `FROM` names a child
/// relationship rather than the object itself.
fn queried_as(lookup: &Lookup<'_>, model: &model::Model, scope: Option<usize>) -> Option<(Vec<String>, bool)> {
    let id = model.chain(scope).into_iter().next()?;
    let relation = model.scopes[id].relations.first()?;
    let written = relation.table.last()?;
    let object = object_of(lookup, &written.text)?;
    let child = !object.last().is_some_and(|name| written.is(name));
    Some((object, child))
}

/// After `Owner.` or `Account.Owner.`: the fields of the object the
/// relationships lead to, and its own relationships; a bare field also
/// offers the relationships of the queried object. Anything else as the
/// SQL service answers it.
fn completion(sql: &SqlService, q: &Query<'_>, at: usize) -> CompletionList {
    use crate::lsp::service::LanguageService;
    let mut list = sql.completion(q, at);
    let Some(statement) = statement_before(q, at) else {
        return list;
    };
    let before = &q.text()[statement.start..at];
    let typed: usize = before
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .map(char::len_utf8)
        .sum();
    let prefix = &before[before.len() - typed..];
    let mut chain: Vec<String> = Vec::new();
    let mut head = &before[..before.len() - typed];
    while let Some(rest) = head.strip_suffix('.') {
        let len: usize = rest
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .map(char::len_utf8)
            .sum();
        if len == 0 {
            break;
        }
        chain.insert(0, rest[rest.len() - len..].to_string());
        head = &rest[..rest.len() - len];
    }
    let (expected, _) = tailored::expected_at(&SOQL, q, at);
    let wants_field = expected
        .iter()
        .any(|e| matches!(e, crate::lsp::sql::parser::Expected::Name(Role::Column)));
    if !wants_field && chain.is_empty() {
        return list;
    }
    let model = statement.model();
    let scope = model
        .scope_at(head.len().saturating_sub(1))
        .or_else(|| model.scope_at(before.len()));
    let lookup = Lookup::new(q.catalog, Fetch::Always);
    let Some((object, child)) = queried_as(&lookup, &model, scope) else {
        return list;
    };
    // An alias of the object is no relationship.
    let chain: Vec<String> = match chain.first() {
        Some(first) if model.relation_named(scope, first).is_some() => chain[1..].to_vec(),
        _ => chain,
    };
    let objects = follow(&lookup, object, &chain);
    let mut out = Vec::new();
    for object in &objects {
        let shown = object.join(".");
        for node in lookup.children(object) {
            if node.kind != NodeKind::Column {
                continue;
            }
            // The shared list has the fields of an object named as one,
            // not of a child relationship's.
            if (!chain.is_empty() || child)
                && let Some(rank) = match_rank(&node.name, prefix)
            {
                out.push(Completion {
                    label: node.name.clone(),
                    kind: CompletionKind::Field,
                    detail: format!("{} ({shown})", node.detail),
                    filter_text: None,
                    rank,
                    snippet: None,
                });
            }
            if let Some(targets) = targets(&node.detail)
                && let Some(name) = relationship(&node.name)
                && let Some(rank) = match_rank(&name, prefix)
            {
                out.push(Completion {
                    label: name,
                    kind: CompletionKind::Module,
                    detail: format!("relationship to {}", targets.join(", ")),
                    filter_text: None,
                    rank,
                    snippet: None,
                });
            }
        }
    }
    if chain.is_empty() {
        list.items.extend(out);
        let incomplete = list.incomplete;
        let mut merged = completion_list(list.items);
        merged.incomplete |= incomplete;
        merged
    } else {
        completion_list(out)
    }
}

/// A field read through relationships (`Owner.Name`): its type and the
/// object it is in; a relationship (`Owner`): the objects it leads to.
fn hover(sql: &SqlService, q: &Query<'_>, at: usize) -> Option<Hover> {
    use crate::lsp::service::LanguageService;
    relationship_hover(q, at).or_else(|| sql.hover(q, at))
}

fn relationship_hover(q: &Query<'_>, at: usize) -> Option<Hover> {
    let statement = statement_at(q, at)?;
    let rel = at - statement.start;
    let cover = info::name_at(statement.tree, rel)?;
    let place = info::place(&cover)?;
    if place.holder != COLUMN_REF || place.parts.len() < 2 {
        return None;
    }
    let model = statement.model();
    let scope = model.scope_at(rel);
    let lookup = Lookup::new(q.catalog, Fetch::Always);
    let object = queried(&lookup, &model, scope)?;
    let mut parts: Vec<String> = place.parts[..=place.index].iter().map(|n| n.text.clone()).collect();
    if model.relation_named(scope, &parts[0]).is_some() {
        parts.remove(0);
        if parts.is_empty() {
            return None;
        }
    }
    let (name, steps) = parts.split_last()?;
    let objects = follow(&lookup, object, steps);
    let range = Some(statement.doc(cover.token_range()));
    // Not the last part: a relationship.
    if place.index + 1 < place.parts.len() {
        let leads: Vec<String> = objects.iter().flat_map(|o| parents(&lookup, o, name)).collect();
        if leads.is_empty() {
            return None;
        }
        return Some(Hover {
            markdown: format!("**relationship** `{name}` — to `{}`", leads.join("`, `")),
            range,
        });
    }
    for object in &objects {
        if let Some(field) = lookup
            .children(object)
            .into_iter()
            .find(|n| n.kind == NodeKind::Column && n.name.eq_ignore_ascii_case(name))
        {
            return Some(Hover {
                markdown: catalog::column_card(&field.name, &field.detail, &object.join(".")),
                range,
            });
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Diagnostics and code actions
// ---------------------------------------------------------------------------

/// SOQL writes an alias without `AS`; and a subquery in the field list
/// reads a child relationship, which the catalog does not list as an
/// object, so it is never reported unknown.
fn diagnostics(q: &Query<'_>, found: &mut Vec<Diagnostic>) {
    let mut children: Vec<Range<usize>> = Vec::new();
    for statement in statements(q) {
        let mut stack: Vec<(&Node, usize, bool)> = vec![(statement.tree, 0, false)];
        while let Some((node, start, in_list)) = stack.pop() {
            if node.kind == SUBQUERY && in_list {
                children.push(statement.doc(start..start + node.len()));
            }
            if node.kind == ALIAS
                && let Some(first) = node.tokens(start).into_iter().find(|t| !t.item.kind.is_trivia())
                && first.item.text.eq_ignore_ascii_case("AS")
            {
                found.push(Diagnostic {
                    range: statement.doc(first.start..first.start + first.item.len()),
                    severity: Severity::Error,
                    message: "SOQL writes an alias without `AS`".into(),
                    code: Some("syntax".into()),
                });
            }
            let in_list = in_list || node.kind == SELECT_CLAUSE;
            let mut at = start;
            for child in node.children() {
                if let Element::Node(inner) = child {
                    stack.push((inner, at, in_list));
                }
                at += child.len();
            }
        }
    }
    found.retain(|d| {
        d.code.as_deref() != Some("unknown-table")
            || !children
                .iter()
                .any(|r| r.start <= d.range.start && d.range.end <= r.end)
    });
}

/// SOQL quotes no name, and spells a whole object's fields out from
/// `FIELDS(ALL | STANDARD | CUSTOM)`.
fn actions(q: &Query<'_>, range: Range<usize>, out: &mut Vec<CodeAction>) {
    out.retain(|a| !a.title.starts_with("Quote"));
    let Some(statement) = statement_at(q, range.start) else {
        return;
    };
    let rel = range.start - statement.start;
    let Some(cover) = statement.tree.covering(rel, crate::lsp::syntax::Bias::Right) else {
        return;
    };
    let Some(call) = cover.ancestors().find(|a| a.item.kind == CALL_EXPR) else {
        return;
    };
    let words: Vec<String> = call
        .item
        .tokens(call.start)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| t.item.text.to_ascii_uppercase())
        .collect();
    let which = match words.as_slice() {
        [fields, _, which, _] if fields == "FIELDS" => which.clone(),
        _ => return,
    };
    let model = statement.model();
    let lookup = Lookup::cached_or_local(q.catalog);
    let Some(object) = queried(&lookup, &model, model.scope_at(rel)) else {
        return;
    };
    let names: Vec<String> = lookup
        .children(&object)
        .into_iter()
        .filter(|n| n.kind == NodeKind::Column)
        .map(|n| n.name)
        .filter(|name| match which.as_str() {
            "CUSTOM" => name.ends_with("__c"),
            "STANDARD" => !name.ends_with("__c"),
            _ => true,
        })
        .collect();
    if names.is_empty() {
        return;
    }
    let span = model::trimmed(call.item, call.start);
    out.push(CodeAction {
        title: format!(
            "Expand `FIELDS({which})` into {}",
            crate::lsp::words::count(names.len(), "field", "fields")
        ),
        kind: "refactor.rewrite",
        edits: vec![Edit {
            range: statement.doc(span),
            new_text: names.join(", "),
        }],
        command: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_amounts_are_whole_tokens() {
        assert_eq!(date_time("2024-01-01 AND"), Some(10));
        assert_eq!(date_time("2024-01-01T00:00:00Z"), Some(20));
        assert_eq!(date_time("2024-01-01T00:00:00.000+05:30)"), Some(29));
        assert_eq!(date_time("2024-01-0"), None);
        assert_eq!(currency("USD5000 "), Some(7));
        assert_eq!(currency("EUR10.5"), Some(7));
        assert_eq!(currency("Abc1__c"), None);
        assert_eq!(currency("USD5000x"), None);
    }

    #[test]
    fn relationships_follow_reference_fields() {
        assert_eq!(relationship("OwnerId"), Some("Owner".into()));
        assert_eq!(relationship("Region__c"), Some("Region__r".into()));
        assert_eq!(relationship("Id"), None);
        assert_eq!(targets("reference(Account, Lead)").unwrap(), ["Account", "Lead"]);
        assert!(targets("string(80)").is_none());
    }
}
