//! Variables: the names procedural code declares (T-SQL's `@total`, a
//! PL/SQL or SQL PL variable, a routine's parameters, a cursor, a loop's
//! record) and the places each is named again, for definition,
//! references, highlights, rename, hover, completion and the outline.
//! (EDIT-005)
//!
//! A variable lives in its batch: the statements between two separators
//! (T-SQL's `GO`, SQL*Plus's `/`, a script's `@` or `^`). It is named again
//! as `@name` (T-SQL), as a bind `:name` (PSQL, SQLScript, SQL PL), or bare
//! where the language allows (PL/SQL, SQL PL): a bare name counts when it
//! is a lone name where a column could stand, or the target of an
//! assignment or `INTO`.

use std::ops::Range;

use super::service::statements;
use super::syntax::*;
use crate::lsp::service::{Completion, CompletionKind, CompletionList, Edit, Highlight, Hover, Query};
use crate::lsp::syntax::{Element, Node, SyntaxKind};

/// A declared variable.
#[derive(Debug, Clone)]
pub struct Declared {
    /// As written: `@total`, `v_total`.
    pub name: String,
    pub range: Range<usize>,
    /// Its type or what it is (`int`, `cursor`), as written.
    pub detail: String,
    pub batch: usize,
}

/// One place a variable is named.
#[derive(Debug, Clone)]
struct Use {
    /// The name without its sigil, lower case.
    key: String,
    range: Range<usize>,
    batch: usize,
    /// Where the declaration's name stands, rather than a use.
    declaration: bool,
    /// The sigil written before the name (`@`, `:`), if any.
    sigil: &'static str,
}

/// Everything the document declares and every place a variable is named.
struct Scan {
    declared: Vec<Declared>,
    uses: Vec<Use>,
}

/// What tells variables apart, in lower case: T-SQL's `@total` is its own
/// (no bare `total` names it), while a PL/SQL or SQL PL `total` is named
/// bare or as the bind `:total`.
fn key(name: &str) -> String {
    match name.strip_prefix('@') {
        Some(rest) => format!("@{}", rest.to_lowercase()),
        None => name.trim_start_matches(':').to_lowercase(),
    }
}

fn scan(q: &Query<'_>) -> Scan {
    let mut out = Scan {
        declared: Vec::new(),
        uses: Vec::new(),
    };
    let mut batch = 0;
    for statement in statements(q) {
        walk(statement.tree, statement.start, &mut batch, &mut out);
    }
    // A bare name counts only where a variable of that name is declared in
    // the batch: otherwise it is a column.
    let declared: Vec<(String, usize)> = out.declared.iter().map(|d| (key(&d.name), d.batch)).collect();
    out.uses
        .retain(|u| !u.sigil.is_empty() || u.declaration || declared.contains(&(u.key.clone(), u.batch)));
    out
}

/// Walk `node`, which starts at `start`.
fn walk(node: &Node, start: usize, batch: &mut usize, out: &mut Scan) {
    let mut at = start;
    let children = node.children();
    for (i, child) in children.iter().enumerate() {
        match child {
            Element::Node(inner) => {
                match inner.kind {
                    BATCH_SEPARATOR => *batch += 1,
                    VARIABLE => declare(inner, at, children.get(i + 1..), *batch, out),
                    COLUMN_REF => bare_use(inner, at, *batch, out),
                    OBJECT_NAME if node.kind == SET_STMT => bare_use(inner, at, *batch, out),
                    _ => {}
                }
                if inner.kind != VARIABLE {
                    walk(inner, at, batch, out);
                }
            }
            Element::Token(token) => {
                let text = &*token.text;
                if token.kind == PARAMETER && !text.starts_with("@@") && text.len() > 1 {
                    let sigil = if text.starts_with('@') {
                        "@"
                    } else if text.starts_with(':') {
                        ":"
                    } else {
                        ""
                    };
                    if !sigil.is_empty() && !text[1..].chars().all(|c| c.is_ascii_digit()) {
                        out.uses.push(Use {
                            key: key(text),
                            range: at..at + text.len(),
                            batch: *batch,
                            declaration: false,
                            sigil,
                        });
                    }
                } else if token.kind == IDENT && node.kind == INTO_CLAUSE {
                    // PL/SQL's and SQL PL's `INTO v_total`.
                    out.uses.push(Use {
                        key: key(text),
                        range: at..at + text.len(),
                        batch: *batch,
                        declaration: false,
                        sigil: "",
                    });
                }
            }
        }
        at += child.len();
    }
}

/// A `VARIABLE` node: the name it declares, and its type from what follows
/// it among its siblings.
fn declare(node: &Node, at: usize, after: Option<&[Element]>, batch: usize, out: &mut Scan) {
    let Some(token) = node.tokens(at).into_iter().find(|t| !t.item.kind.is_trivia()) else {
        return;
    };
    let quoted = token.item.kind == SyntaxKind::QUOTED_NAME;
    let name = super::model::name_of(&token.item.text, token.start, quoted).text;
    let detail = after.map(declared_detail).unwrap_or_default();
    let range = token.start..token.start + token.item.len();
    out.uses.push(Use {
        key: key(&name),
        range: range.clone(),
        batch,
        declaration: true,
        sigil: "",
    });
    out.declared.push(Declared {
        name,
        range,
        detail,
        batch,
    });
}

/// What the siblings after a declared name say it is: its type, or
/// `cursor`, `exception`, `table`.
fn declared_detail(after: &[Element]) -> String {
    for element in after {
        match element {
            Element::Token(t) if t.kind.is_trivia() => continue,
            Element::Token(t) if t.kind == KEYWORD || t.kind == SOFT_KEYWORD || t.kind == IDENT => {
                let word = t.text.to_ascii_uppercase();
                match word.as_str() {
                    "AS" | "CONSTANT" | "IN" | "OUT" | "INOUT" | "NOCOPY" => continue,
                    "CURSOR" | "EXCEPTION" | "TABLE" | "CONDITION" => return word.to_lowercase(),
                    _ => return String::new(),
                }
            }
            Element::Node(n) if n.kind == TYPE => return n.text().trim().to_string(),
            _ => return String::new(),
        }
    }
    String::new()
}

/// A lone name where a column could stand, or the target of an
/// assignment: a use of a variable of that name, if one is declared.
fn bare_use(node: &Node, at: usize, batch: usize, out: &mut Scan) {
    let names: Vec<_> = node
        .tokens(at)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia())
        .collect();
    if let [only] = names.as_slice()
        && matches!(only.item.kind, IDENT | SyntaxKind::QUOTED_NAME)
    {
        let quoted = only.item.kind == SyntaxKind::QUOTED_NAME;
        let name = super::model::name_of(&only.item.text, only.start, quoted).text;
        out.uses.push(Use {
            key: key(&name),
            range: only.start..only.start + only.item.len(),
            batch,
            declaration: false,
            sigil: "",
        });
    }
}

/// The variable named at `at`: its key and batch.
fn at_variable(scan: &Scan, at: usize) -> Option<(String, usize)> {
    scan.uses
        .iter()
        .find(|u| u.range.start <= at && at <= u.range.end)
        .map(|u| (u.key.clone(), u.batch))
}

fn named<'a>(scan: &'a Scan, key: &str, batch: usize) -> impl Iterator<Item = &'a Use> {
    scan.uses.iter().filter(move |u| u.key == key && u.batch == batch)
}

/// Where the variable at `at` is declared; `None` when no variable is
/// there.
pub fn definition(q: &Query<'_>, at: usize) -> Option<Vec<Range<usize>>> {
    let scan = scan(q);
    let (key, batch) = at_variable(&scan, at)?;
    let found: Vec<Range<usize>> = named(&scan, &key, batch)
        .filter(|u| u.declaration)
        .map(|u| u.range.clone())
        .collect();
    (!found.is_empty()).then_some(found)
}

/// Every place the variable at `at` is named.
pub fn references(q: &Query<'_>, at: usize, include_declaration: bool) -> Option<Vec<Range<usize>>> {
    let scan = scan(q);
    let (key, batch) = at_variable(&scan, at)?;
    if !named(&scan, &key, batch).any(|u| u.declaration) {
        return None;
    }
    Some(
        named(&scan, &key, batch)
            .filter(|u| include_declaration || !u.declaration)
            .map(|u| u.range.clone())
            .collect(),
    )
}

pub fn highlights(q: &Query<'_>, at: usize) -> Option<Vec<Highlight>> {
    let scan = scan(q);
    let (key, batch) = at_variable(&scan, at)?;
    if !named(&scan, &key, batch).any(|u| u.declaration) {
        return None;
    }
    Some(
        named(&scan, &key, batch)
            .map(|u| Highlight {
                range: u.range.clone(),
                write: u.declaration,
            })
            .collect(),
    )
}

/// The name a rename at `at` changes: a declared variable's, with its
/// sigil.
pub fn prepare_rename(q: &Query<'_>, at: usize) -> Option<Range<usize>> {
    let scan = scan(q);
    let (key, batch) = at_variable(&scan, at)?;
    if !named(&scan, &key, batch).any(|u| u.declaration) {
        return None;
    }
    scan.uses
        .iter()
        .find(|u| u.range.start <= at && at <= u.range.end)
        .map(|u| u.range.clone())
}

/// Rename the variable at `at` everywhere in its batch; each place keeps
/// its sigil (`@`, `:`). `None` when no declared variable is there.
pub fn rename(q: &Query<'_>, at: usize, new_name: &str) -> Option<Result<Vec<Edit>, String>> {
    let scan = scan(q);
    let (key, batch) = at_variable(&scan, at)?;
    if !named(&scan, &key, batch).any(|u| u.declaration) {
        return None;
    }
    let bare = new_name.trim().trim_start_matches(['@', ':']);
    let valid = bare.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && bare
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '#'));
    if !valid {
        return Some(Err(format!("`{new_name}` is not a variable name")));
    }
    let text = q.text();
    Some(Ok(named(&scan, &key, batch)
        .map(|u| {
            let written = &text[u.range.clone()];
            let sigil = if written.starts_with('@') {
                "@"
            } else if written.starts_with(':') {
                ":"
            } else {
                ""
            };
            Edit {
                range: u.range.clone(),
                new_text: format!("{sigil}{bare}"),
            }
        })
        .collect()))
}

/// A variable's card, or a T-SQL global's (`@@ROWCOUNT`).
pub fn hover(q: &Query<'_>, at: usize, globals: bool) -> Option<Hover> {
    let token = token_at(q, at)?;
    let text = &q.text()[token.clone()];
    if let Some(global) = text.strip_prefix("@@") {
        if !globals {
            return None;
        }
        let (name, doc) = GLOBALS.iter().find(|(name, _)| name.eq_ignore_ascii_case(global))?;
        return Some(Hover {
            markdown: format!("**global** `@@{name}`\n\n{doc}"),
            range: Some(token),
        });
    }
    let scan = scan(q);
    let (key, batch) = at_variable(&scan, at)?;
    let declared = scan
        .declared
        .iter()
        .find(|d| self::key(&d.name) == key && d.batch == batch)?;
    let shown = match &text[..1] {
        "@" | ":" => text.to_string(),
        _ => declared.name.clone(),
    };
    let line = q.text()[..declared.range.start].matches('\n').count() + 1;
    let markdown = if declared.detail.is_empty() {
        format!("**variable** `{shown}` — declared on line {line}")
    } else {
        format!(
            "**variable** `{shown}` (`{}`) — declared on line {line}",
            declared.detail
        )
    };
    Some(Hover {
        markdown,
        range: Some(token),
    })
}

/// The range of the parameter or name token at `at`.
fn token_at(q: &Query<'_>, at: usize) -> Option<Range<usize>> {
    let statement = super::service::statement_at(q, at)?;
    let rel = at - statement.start;
    let cover = statement
        .tree
        .covering(rel, crate::lsp::syntax::Bias::Right)
        .filter(|c| matches!(c.token.item.kind, PARAMETER | IDENT | SyntaxKind::QUOTED_NAME))
        .or_else(|| {
            statement
                .tree
                .covering(rel, crate::lsp::syntax::Bias::Left)
                .filter(|c| matches!(c.token.item.kind, PARAMETER | IDENT | SyntaxKind::QUOTED_NAME))
        })?;
    Some(statement.doc(cover.token_range()))
}

/// Completion after `@`, `@@` or `:`: the variables declared in the batch,
/// or T-SQL's globals (`globals`). `None` when no sigil comes before the
/// word, or nothing of the kind is declared, so completion goes on as
/// anywhere else (a MySQL `@variable`, a bind no code declares).
pub fn complete(q: &Query<'_>, at: usize, globals: bool) -> Option<CompletionList> {
    let before = q.text().get(..at)?;
    let word_start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | '$' | '#'))
        .last()
        .map_or(before.len(), |(i, _)| i);
    let prefix = &before[word_start..];
    let head = &before[..word_start];
    let sigil = if head.ends_with("@@") {
        "@@"
    } else if head.ends_with('@') {
        "@"
    } else if head.ends_with(':') && !head.ends_with("::") {
        ":"
    } else {
        return None;
    };
    let mut items = Vec::new();
    if sigil == "@@" {
        if !globals {
            return None;
        }
        for (name, doc) in GLOBALS {
            items.extend(crate::lsp::complete::candidate(
                name,
                CompletionKind::Variable,
                doc.split(['.', ';']).next().unwrap_or("").to_string(),
                None,
                prefix,
            ));
        }
        return Some(crate::lsp::complete::completion_list(items));
    }
    let scan = scan(q);
    let batch = batch_at(q, at);
    // `@` names T-SQL's `@` variables; `:` the others.
    let of_kind = |name: &str| (sigil == "@") == name.starts_with('@');
    if !scan.declared.iter().any(|d| d.batch == batch && of_kind(&d.name)) {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    for declared in scan.declared.iter().filter(|d| d.batch == batch) {
        let bare = declared.name.trim_start_matches(['@', ':']);
        if !of_kind(&declared.name) || !seen.insert(key(&declared.name)) {
            continue;
        }
        let detail = if declared.detail.is_empty() {
            "variable".to_string()
        } else {
            declared.detail.clone()
        };
        items.extend(crate::lsp::complete::candidate(
            bare,
            CompletionKind::Variable,
            detail,
            None,
            prefix,
        ));
    }
    Some(crate::lsp::complete::completion_list(items))
}

/// The variables in scope at `at` with their sigil, as expressions there
/// may name them (`@total`): for completion where no sigil is typed.
pub fn in_scope(q: &Query<'_>, at: usize) -> Vec<Completion> {
    let scan = scan(q);
    let batch = batch_at(q, at);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for declared in scan.declared.iter().filter(|d| d.batch == batch && d.range.start < at) {
        if !seen.insert(key(&declared.name)) {
            continue;
        }
        out.push(Completion {
            label: declared.name.clone(),
            kind: CompletionKind::Variable,
            detail: if declared.detail.is_empty() {
                "variable".into()
            } else {
                declared.detail.clone()
            },
            filter_text: None,
            rank: 1,
            snippet: None,
        });
    }
    out
}

/// The batch `at` falls in: how many separators end before it.
fn batch_at(q: &Query<'_>, at: usize) -> usize {
    let mut count = 0;
    for statement in statements(q) {
        if statement.start > at {
            break;
        }
        let mut offset = statement.start;
        separators(statement.tree, &mut offset, at, &mut count);
    }
    count
}

/// Count the separators that end before `limit`.
fn separators(node: &Node, offset: &mut usize, limit: usize, count: &mut usize) {
    for child in node.children() {
        if *offset >= limit {
            return;
        }
        match child {
            Element::Node(inner) if inner.kind == BATCH_SEPARATOR => {
                if *offset + inner.len() <= limit {
                    *count += 1;
                }
                *offset += inner.len();
            }
            Element::Node(inner) => separators(inner, offset, limit, count),
            Element::Token(token) => *offset += token.len(),
        }
    }
}

/// The variables each statement declares, for the outline.
pub fn declared_in(q: &Query<'_>) -> Vec<Declared> {
    scan(q).declared
}

/// T-SQL's global variables, with what each holds.
const GLOBALS: &[(&str, &str)] = &[
    ("CONNECTIONS", "The connection attempts since the server last started."),
    (
        "CPU_BUSY",
        "The time the server has spent working since it last started, in ticks.",
    ),
    ("CURSOR_ROWS", "The rows in the last cursor opened on the connection."),
    (
        "DATEFIRST",
        "The first day of the week, as `SET DATEFIRST` set it (7 is Sunday).",
    ),
    ("DBTS", "The current `rowversion` value of the database."),
    (
        "ERROR",
        "The error number of the last statement, or 0 when it succeeded.",
    ),
    (
        "FETCH_STATUS",
        "The status of the last `FETCH`: 0 for a row, -1 past the end, -2 a missing row.",
    ),
    (
        "IDENTITY",
        "The last identity value inserted on the connection, in any scope.",
    ),
    (
        "IDLE",
        "The time the server has been idle since it last started, in ticks.",
    ),
    (
        "IO_BUSY",
        "The time the server has spent on input and output, in ticks.",
    ),
    ("LANGID", "The local language identifier of the language in use."),
    ("LANGUAGE", "The name of the language in use."),
    (
        "LOCK_TIMEOUT",
        "The lock timeout of the session in milliseconds, -1 for none.",
    ),
    (
        "MAX_CONNECTIONS",
        "The most simultaneous connections the server allows.",
    ),
    (
        "MAX_PRECISION",
        "The precision of `decimal` and `numeric` on the server.",
    ),
    ("MICROSOFTVERSION", "The server's internal version number."),
    ("NESTLEVEL", "The nesting level of the procedure running."),
    ("OPTIONS", "The `SET` options of the session, as bits."),
    (
        "PACK_RECEIVED",
        "The network packets read since the server last started.",
    ),
    (
        "PACK_SENT",
        "The network packets written since the server last started.",
    ),
    (
        "PACKET_ERRORS",
        "The network packet errors since the server last started.",
    ),
    ("PROCID", "The object identifier of the module running."),
    (
        "REMSERVER",
        "The name of the remote server a remote procedure call came from.",
    ),
    ("ROWCOUNT", "The rows the last statement read or changed."),
    ("SERVERNAME", "The name of the local server."),
    ("SERVICENAME", "The name of the registry key the server runs under."),
    ("SPID", "The session identifier of the connection."),
    (
        "TEXTSIZE",
        "The `TEXTSIZE` option: the most bytes of a large value a `SELECT` returns.",
    ),
    ("TIMETICKS", "The microseconds in a tick."),
    ("TOTAL_ERRORS", "The disk write errors since the server last started."),
    ("TOTAL_READ", "The disk reads since the server last started."),
    ("TOTAL_WRITE", "The disk writes since the server last started."),
    ("TRANCOUNT", "How many transactions the connection has open."),
    ("VERSION", "The server's version, edition and operating system."),
];
