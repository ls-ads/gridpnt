//! The guard for KQL, the query language of Azure Data Explorer (Kusto) and
//! Microsoft Fabric Eventhouse. (DB-024, D-035)
//!
//! A KQL request is a list of statements separated by `;`. gridpnt allows
//! `let` statements followed by exactly one query, and refuses, fail closed:
//!
//! - control commands (`.drop`, `.set`, `.ingest`, ...), except six `.show`
//!   reads typed on their own;
//! - `set` statements, which change request properties such as the row cap
//!   or truncation that gridpnt sets itself, and the statements meant for
//!   applications that wrap Kusto (`alias`, `declare`, `restrict`);
//! - more than one query (a batch), `fork` and `facet`, which return several
//!   results;
//! - any operator after `|` that is not on a list of reading operators, and
//!   any `evaluate` plugin that is not on a list of harmless ones (`python`,
//!   `r`, `sql_request`, `http_request` and the like run code or reach other
//!   services);
//! - data from outside the cluster (`externaldata`, `external_table`) and
//!   other clusters (`cluster()`);
//! - a query that does not start like one: a table or function name, a
//!   bracketed name, `(...)`, or print, range, datatable, union, search,
//!   find or evaluate. So SQL such as `DELETE FROM t` is refused here.
//!
//! The lexer refuses text that Kusto could split differently. The server
//! also runs every request read-only (see the backend), so this guard is not
//! the only barrier.

mod lexer;

use lexer::{Kind as Lexed, Token};

use super::{Kind, Verdict};

/// Commands that may start a query instead of a table or function name.
const SOURCE_COMMANDS: &[&str] = &["print", "range", "datatable", "union", "search", "find", "evaluate"];

/// Query operators allowed after `|`. Each one reads and reshapes rows.
const OPERATORS: &[&str] = &[
    "as",
    "assert-schema",
    "consume",
    "count",
    "distinct",
    "evaluate",
    "extend",
    "filter",
    "getschema",
    "graph-mark-components",
    "graph-match",
    "graph-shortest-paths",
    "graph-to-table",
    "graph-where-edges",
    "graph-where-nodes",
    "invoke",
    "join",
    "limit",
    "lookup",
    "make-graph",
    "make-series",
    "mv-apply",
    "mv-expand",
    "mvapply",
    "mvexpand",
    "order",
    "parse",
    "parse-kv",
    "parse-where",
    "partition",
    "project",
    "project-away",
    "project-keep",
    "project-rename",
    "project-reorder",
    "reduce",
    "render",
    "sample",
    "sample-distinct",
    "scan",
    "search",
    "serialize",
    "sort",
    "summarize",
    "take",
    "top",
    "top-hitters",
    "top-nested",
    "union",
    "where",
];

/// `evaluate` plugins that only compute over the rows they are given.
/// Plugins that run code (`python`, `r`), query other services
/// (`sql_request`, `http_request`, `cosmosdb_sql_request`, ...), read
/// storage (`infer_storage_schema`) or call a model (`ai_*`) are left out,
/// as is `preview`, which returns two results.
const PLUGINS: &[&str] = &[
    "active_users_count",
    "activity_counts_metrics",
    "activity_engagement",
    "activity_metrics",
    "autocluster",
    "bag_unpack",
    "basket",
    "dcount_intersect",
    "diffpatterns",
    "diffpatterns_text",
    "funnel_sequence",
    "funnel_sequence_completion",
    "ipv4_lookup",
    "ipv6_lookup",
    "narrow",
    "new_activity_metrics",
    "pivot",
    "rolling_percentile",
    "rows_near",
    "schema_merge",
    "sequence_detect",
    "session_count",
    "sliding_window_counts",
];

/// Plugins whose result columns are named after values in the data.
const DATA_NAMED_PLUGINS: &[&str] = &["pivot", "bag_unpack"];

/// Words refused wherever they stand: they read data from outside the
/// cluster, group other databases or clusters, or are internal operators.
const REFUSED_WORDS: &[&str] = &[
    "externaldata",
    "external_table",
    "inline_external_table",
    "entity_group",
    "__contextual_datatable",
    "__executeandcache",
    "__partitionby",
];

/// Statements that change the request or are meant for applications that
/// wrap Kusto. A `set` statement could undo gridpnt's own row cap.
const REFUSED_STATEMENTS: &[(&str, Kind, &str)] = &[
    (
        "set",
        Kind::Session,
        "set statements change request properties, which gridpnt sets itself",
    ),
    (
        "alias",
        Kind::Session,
        "alias statements point names at other databases or clusters",
    ),
    (
        "declare",
        Kind::Unknown,
        "declare statements are for applications that wrap Kusto; gridpnt sends no parameters",
    ),
    (
        "restrict",
        Kind::Unknown,
        "restrict statements are for applications that wrap Kusto",
    ),
];

/// Control commands by what they do, for the audit log.
const WRITE_COMMANDS: &[&str] = &[
    "append",
    "clear",
    "delete",
    "ingest",
    "merge",
    "move",
    "purge",
    "replace",
    "set",
    "set-or-append",
    "set-or-replace",
    "update",
];
const DDL_COMMANDS: &[&str] = &[
    "add",
    "alter",
    "alter-merge",
    "attach",
    "create",
    "create-merge",
    "create-or-alter",
    "detach",
    "drop",
    "drop-pretend",
    "rename",
    "undo",
];
const SESSION_COMMANDS: &[&str] = &[
    "cancel",
    "disable",
    "dup-next-failed-ingest",
    "dup-next-ingest",
    "enable",
    "execute",
    "export",
];

type Refusal = (Kind, String);

pub(super) fn classify(text: &str) -> Verdict {
    match check(text) {
        Ok(()) => Verdict::new(Kind::Read, "read"),
        Err((kind, reason)) => Verdict::new(kind, reason),
    }
}

/// Whether `text` is a control command (it starts with `.`), which goes to
/// Kusto's management endpoint instead of the query endpoint.
pub(crate) fn is_command(text: &str) -> bool {
    lexer::lex(text).is_ok_and(|tokens| tokens.first().is_some_and(|t| t.is(".")))
}

/// Whether `text` calls a plugin that names result columns after values in
/// the data (`pivot`, `bag_unpack`), which privacy mode must not return.
/// Text that cannot be read counts as doing so.
pub(crate) fn names_columns_from_data(text: &str) -> bool {
    let Ok(tokens) = lexer::lex(text) else {
        return true;
    };
    (0..tokens.len()).any(|i| {
        tokens[i].is_word("evaluate")
            && plugin_at(&tokens, i).is_some_and(|name| DATA_NAMED_PLUGINS.iter().any(|p| p.eq_ignore_ascii_case(name)))
    })
}

fn check(text: &str) -> Result<(), Refusal> {
    let tokens = lexer::lex(text).map_err(|reason| (Kind::Unknown, reason))?;
    if tokens.first().is_some_and(|t| t.is(".")) {
        return check_command(&tokens);
    }
    let statements: Vec<&[Token]> = split_statements(&tokens)
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    if statements.is_empty() {
        return Err((Kind::Empty, "nothing to run".into()));
    }
    for statement in &statements {
        check_statement_start(statement)?;
    }
    let queries: Vec<usize> = (0..statements.len())
        .filter(|&i| !statements[i][0].is_word("let"))
        .collect();
    match queries.as_slice() {
        [] => {
            return Err((Kind::Unknown, "there is no query after the let statements".into()));
        }
        [only] if *only == statements.len() - 1 => {}
        [_] => {
            return Err((Kind::Unknown, "the query must come after its let statements".into()));
        }
        _ => {
            return Err((
                Kind::Multiple,
                "only one query may be run at a time (a batch returns several results)".into(),
            ));
        }
    }
    check_everywhere(&tokens)?;
    check_source(statements[statements.len() - 1])
}

/// Split at the `;` that stand outside every bracket.
fn split_statements<'t, 'a>(tokens: &'t [Token<'a>]) -> Vec<&'t [Token<'a>]> {
    let mut statements = Vec::new();
    let (mut depth, mut start) = (0usize, 0);
    for (i, token) in tokens.iter().enumerate() {
        if token.kind != Lexed::Symbol {
            continue;
        }
        match token.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            ";" if depth == 0 => {
                statements.push(&tokens[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    statements.push(&tokens[start..]);
    statements
}

fn check_statement_start(statement: &[Token]) -> Result<(), Refusal> {
    let first = &statement[0];
    if first.is(".") {
        return Err((Kind::Multiple, "a control command must be sent on its own".into()));
    }
    for (word, kind, reason) in REFUSED_STATEMENTS {
        if first.is_word(word) {
            return Err((*kind, (*reason).into()));
        }
    }
    Ok(())
}

/// Rules that apply to every token, wherever it stands, including inside
/// `let` bodies, subqueries and function bodies.
fn check_everywhere(tokens: &[Token]) -> Result<(), Refusal> {
    for (i, token) in tokens.iter().enumerate() {
        let next = tokens.get(i + 1);
        let previous = i.checked_sub(1).map(|p| &tokens[p]);
        match token.kind {
            Lexed::Word => {
                let word = token.text.to_ascii_lowercase();
                if word == "evaluate" {
                    check_plugin(tokens, i)?;
                }
                if REFUSED_WORDS.contains(&word.as_str()) {
                    return Err((
                        Kind::Session,
                        format!("{word} reads data from outside the cluster or is not one gridpnt allows"),
                    ));
                }
                if word == "cluster" && next.is_some_and(|n| n.is("(")) {
                    return Err((Kind::Session, "cluster() reaches another cluster".into()));
                }
                if hyphenated_name(tokens, i) == "macro-expand" {
                    return Err((
                        Kind::Session,
                        "macro-expand runs a query across other databases or clusters".into(),
                    ));
                }
                // A statement inside a `{ }` body.
                if previous.is_some_and(|p| p.is("{") || p.is(";")) {
                    check_statement_start(&tokens[i..])?;
                }
            }
            Lexed::Symbol => match token.text {
                "|" => check_operator(tokens, i)?,
                "<|" => {
                    return Err((Kind::Unknown, "`<|` feeds rows to a control command".into()));
                }
                "." if previous.is_some_and(|p| p.is("{") || p.is(";")) => {
                    return Err((Kind::Multiple, "a control command must be sent on its own".into()));
                }
                // `['name'](...)`: a call through a quoted name could reach
                // anything; built-ins and stored functions need no quotes.
                "]" if next.is_some_and(|n| n.is("("))
                    && i >= 2
                    && tokens[i - 1].kind == Lexed::Str
                    && tokens[i - 2].is("[") =>
                {
                    return Err((
                        Kind::Unknown,
                        "calling a function through a quoted name is not allowed".into(),
                    ));
                }
                _ => {}
            },
            Lexed::Str | Lexed::Number => {}
        }
    }
    Ok(())
}

/// The operator after the `|` at `pipe` must be one that reads.
fn check_operator(tokens: &[Token], pipe: usize) -> Result<(), Refusal> {
    if !tokens.get(pipe + 1).is_some_and(|t| t.kind == Lexed::Word) {
        return Err((
            Kind::Unknown,
            "a `|` must be followed by the name of a query operator".into(),
        ));
    }
    let name = hyphenated_name(tokens, pipe + 1);
    if name == "fork" || name == "facet" {
        return Err((
            Kind::Multiple,
            format!("{name} returns several results; run one query at a time"),
        ));
    }
    if !OPERATORS.contains(&name.as_str()) {
        return Err((Kind::Unknown, format!("{name} is not a query operator gridpnt allows")));
    }
    Ok(())
}

/// The word at `i`, joined with any `-word` parts that touch it (as in
/// `project-away` or `graph-shortest-paths`), in lower case.
fn hyphenated_name(tokens: &[Token], i: usize) -> String {
    let mut name = tokens[i].text.to_ascii_lowercase();
    let mut j = i;
    while let (Some(dash), Some(part)) = (tokens.get(j + 1), tokens.get(j + 2)) {
        if !(dash.is("-") && part.kind == Lexed::Word && tokens[j].touches(dash) && dash.touches(part)) {
            break;
        }
        name.push('-');
        name.push_str(&part.text.to_ascii_lowercase());
        j += 2;
    }
    name
}

/// `evaluate [hint.name = value ...] plugin(` with the plugin on the list.
fn check_plugin(tokens: &[Token], evaluate: usize) -> Result<(), Refusal> {
    let name = plugin_at(tokens, evaluate).ok_or_else(|| {
        (
            Kind::Unknown,
            "evaluate must be followed by a plugin call such as bag_unpack(...)".to_string(),
        )
    })?;
    if PLUGINS.iter().any(|p| p.eq_ignore_ascii_case(name)) {
        Ok(())
    } else {
        Err((
            Kind::Session,
            format!("the {name} plugin is not one gridpnt allows (it may run code or reach other services)"),
        ))
    }
}

/// The name of the plugin that the `evaluate` at `i` calls, if it calls one
/// by a plain name.
fn plugin_at<'a>(tokens: &[Token<'a>], i: usize) -> Option<&'a str> {
    let mut j = i + 1;
    // Evaluate parameters, such as `hint.distribution = per_node`.
    while tokens.get(j).is_some_and(|t| t.is_word("hint"))
        && tokens.get(j + 1).is_some_and(|t| t.is("."))
        && tokens.get(j + 2).is_some_and(|t| t.kind == Lexed::Word)
        && tokens.get(j + 3).is_some_and(|t| t.is("="))
        && tokens.get(j + 4).is_some_and(|t| t.kind != Lexed::Symbol)
    {
        j += 5;
    }
    let name = tokens.get(j).filter(|t| t.kind == Lexed::Word)?;
    tokens.get(j + 1).filter(|t| t.is("("))?;
    Some(name.text)
}

/// A query starts with a source command, or with a name (`T`, `['T']`,
/// `f(1)`, `database('d').T`) or `( ... )` followed by `|` or nothing.
fn check_source(query: &[Token]) -> Result<(), Refusal> {
    let refusal = || {
        (
            Kind::Unknown,
            "a KQL query starts with a table or function name, or with print, range, datatable, union, search, find or evaluate".to_string(),
        )
    };
    let first = &query[0];
    if first.kind == Lexed::Word && SOURCE_COMMANDS.iter().any(|c| first.is_word(c)) {
        return Ok(());
    }
    let mut i = 0;
    if first.is("(") {
        i = closing(query, 0) + 1;
    } else {
        loop {
            // One part of a dotted name: a word or `['name']`.
            match (query.get(i), query.get(i + 1), query.get(i + 2)) {
                (Some(t), _, _) if t.kind == Lexed::Word => i += 1,
                (Some(open), Some(name), Some(close)) if open.is("[") && name.kind == Lexed::Str && close.is("]") => {
                    i += 3
                }
                _ => return Err(refusal()),
            }
            if query.get(i).is_some_and(|t| t.is("(")) {
                i = closing(query, i) + 1;
            }
            if query.get(i).is_some_and(|t| t.is(".")) {
                i += 1;
            } else {
                break;
            }
        }
    }
    match query.get(i) {
        None => Ok(()),
        Some(t) if t.is("|") => Ok(()),
        Some(_) => Err(refusal()),
    }
}

/// The index of the bracket that closes the one at `open`. The lexer has
/// already checked that brackets pair up.
fn closing(tokens: &[Token], open: usize) -> usize {
    let mut depth = 0usize;
    for (j, token) in tokens.iter().enumerate().skip(open) {
        if token.kind != Lexed::Symbol {
            continue;
        }
        match token.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth -= 1;
                if depth == 0 {
                    return j;
                }
            }
            _ => {}
        }
    }
    tokens.len()
}

/// A control command: a `.` touching its name. Only six `.show` reads run.
fn check_command(tokens: &[Token]) -> Result<(), Refusal> {
    let named = tokens
        .get(1)
        .is_some_and(|t| t.kind == Lexed::Word && tokens[0].touches(t));
    if !named {
        return Err((
            Kind::Unknown,
            "a control command is a `.` followed by its name, such as .show tables".into(),
        ));
    }
    let verb = hyphenated_name(tokens, 1);
    if verb == "show" {
        return if is_allowed_show(&tokens[2..]) {
            Ok(())
        } else {
            Err((
                Kind::Unknown,
                "gridpnt runs only .show databases, .show tables, .show table T schema as json, \
                 .show table T cslschema, .show materialized-views and .show functions"
                    .into(),
            ))
        };
    }
    let kind = if WRITE_COMMANDS.contains(&verb.as_str()) {
        Kind::Write
    } else if DDL_COMMANDS.contains(&verb.as_str()) {
        Kind::Ddl
    } else if SESSION_COMMANDS.contains(&verb.as_str()) {
        Kind::Session
    } else {
        Kind::Unknown
    };
    Err((kind, format!(".{verb} is a control command gridpnt does not run")))
}

/// The words after `.show`, for the forms gridpnt allows.
fn is_allowed_show(rest: &[Token]) -> bool {
    let word = |i: usize, w: &str| rest.get(i).is_some_and(|t| t.is_word(w));
    match rest.len() {
        1 => word(0, "databases") || word(0, "tables") || word(0, "functions"),
        3 if word(0, "materialized") && word(2, "views") => {
            rest[1].is("-") && rest[0].touches(&rest[1]) && rest[1].touches(&rest[2])
        }
        _ if word(0, "table") => {
            // `.show table T ...` or `.show table ['T'] ...`
            let after = match rest.get(1) {
                Some(t) if t.kind == Lexed::Word => 2,
                Some(t)
                    if t.is("[")
                        && rest.get(2).is_some_and(|n| n.kind == Lexed::Str)
                        && rest.get(3).is_some_and(|c| c.is("]")) =>
                {
                    4
                }
                _ => return false,
            };
            let tail = &rest[after..];
            (tail.len() == 1 && tail[0].is_word("cslschema"))
                || (tail.len() == 3 && tail[0].is_word("schema") && tail[1].is_word("as") && tail[2].is_word("json"))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_named_plugins_are_found_wherever_they_are_called() {
        for text in [
            "T | evaluate pivot(k)",
            "T | evaluate hint.distribution = per_node bag_unpack(d)",
            "let f = () { T | EVALUATE Pivot(k) }; f()",
            "T | where a == '", // unreadable text counts as naming columns from data
        ] {
            assert!(names_columns_from_data(text), "{text}");
        }
        for text in [
            "T | evaluate narrow()",
            "T | extend pivot = 1 | project bag_unpack",
            "T | where a == 'evaluate pivot(k)'",
        ] {
            assert!(!names_columns_from_data(text), "{text}");
        }
    }

    #[test]
    fn commands_are_told_apart_from_queries() {
        assert!(is_command(".show tables"));
        assert!(is_command("// x\n .show tables"));
        assert!(!is_command("T | take 1"));
        assert!(!is_command("print '.show tables'"));
    }
}
