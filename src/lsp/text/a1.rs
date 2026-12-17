//! A1 ranges, one per line, as Google Sheets and Excel Online read them:
//! a sheet and, after `!`, at most one rectangle of cells. (EDIT-005,
//! D-052)
//!
//! The guard (`guard::a1`) is the authority on what a range may be, and its
//! verdict already says what is wrong with one it refuses; this service
//! adds what only the catalog knows. Sheet names complete from the cached
//! catalog, quoted when they need it; after `!` or `:` the columns
//! complete by letter with their header names. Hover shows the sheet and
//! the rectangle a range resolves to. A sheet the cached catalog does not
//! hold, or a range that starts past a Google Sheets grid, is a warning.

use std::ops::Range;
use std::sync::Arc;

use super::toolkit::{self, COLLECTION, OPERATOR, closest, own_token, statement_at, unknown};
use crate::backend::{CatalogNode, NodeKind};
use crate::guard::QueryLanguage;
use crate::guard::a1::{self, MAX_COLUMN};
use crate::lsp::catalog::{Fetch, View};
use crate::lsp::complete::{best, completion_list};
use crate::lsp::features::{KindTable, SymbolKind, TokenType};
use crate::lsp::service::{
    CodeAction, Completion, CompletionKind, CompletionList, Diagnostic, Edit, Features, Hover, LanguageService, Query,
};
use crate::lsp::syntax::parser::{Lexeme, Parser, SyntaxError};
use crate::lsp::syntax::{Node, SyntaxKind};
use crate::lsp::words;

/// A cell, column or row: `B2`, `D`, `5`.
pub const CELL: SyntaxKind = own_token(0);

pub static A1_KINDS: KindTable = KindTable {
    tokens: &[
        (COLLECTION, TokenType::Class),
        (CELL, TokenType::Variable),
        (OPERATOR, TokenType::Operator),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

/// Lexemes of one line: a quoted sheet name, runs of letters, digits and
/// `_`, whitespace, and single characters.
fn lex(text: &str) -> Vec<Lexeme> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let (kind, len) = if c == ' ' || c == '\t' {
            (
                SyntaxKind::WHITESPACE,
                rest.find(|c: char| c != ' ' && c != '\t').unwrap_or(rest.len()),
            )
        } else if c == '\'' {
            let mut j = 1;
            let mut closed = false;
            while j < rest.len() {
                if rest[j..].starts_with("''") {
                    j += 2;
                } else if rest[j..].starts_with('\'') {
                    j += 1;
                    closed = true;
                    break;
                } else {
                    j += rest[j..].chars().next().map_or(1, char::len_utf8);
                }
            }
            let kind = if closed {
                SyntaxKind::QUOTED_NAME
            } else {
                SyntaxKind::UNTERMINATED
            };
            (kind, j)
        } else if c.is_ascii_alphanumeric() || c == '_' {
            (
                SyntaxKind::WORD,
                rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len()),
            )
        } else {
            (SyntaxKind::PUNCT, c.len_utf8())
        };
        out.push(Lexeme { kind, len });
        i += len;
    }
    out
}

/// `sheet [! cell [: cell]]`, anything else in `ERROR` nodes.
fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lex(text);
    let mut p = Parser::new(text, &lexemes);
    let root = p.start();
    match p.current() {
        SyntaxKind::QUOTED_NAME | SyntaxKind::UNTERMINATED | SyntaxKind::WORD => p.bump_as(COLLECTION),
        SyntaxKind::EOF => {}
        _ => p.err_and_bump("a range starts with a sheet name"),
    }
    if p.at(SyntaxKind::PUNCT) && p.current_text() == "!" {
        p.bump_as(OPERATOR);
        cell(&mut p);
        if p.at(SyntaxKind::PUNCT) && p.current_text() == ":" {
            p.bump_as(OPERATOR);
            cell(&mut p);
        }
    }
    if !p.at_end() {
        p.recover(&[], "a range ends after its cells");
    }
    root.complete(&mut p, SyntaxKind::STATEMENT);
    p.finish()
}

fn cell(p: &mut Parser<'_>) {
    if p.at(SyntaxKind::WORD) {
        p.bump_as(CELL);
    } else {
        p.error("expected a cell, column or row, such as A1, A or 1");
    }
}

/// A line's parts: the sheet name as written and its range, and the text
/// after `!` with its range.
struct Parts<'a> {
    sheet: &'a str,
    sheet_range: Range<usize>,
    cells: Option<(&'a str, Range<usize>)>,
}

/// What a completion at `rel` replaces, from where it starts to `rel`:
/// in the cells, the letters and digits typed; before them, the sheet's
/// name as typed so far, quote and spaces included.
fn typed_part(text: &str, rel: usize) -> (usize, &str) {
    match parts(text).cells {
        Some((_, cells)) if rel >= cells.start => toolkit::typed_prefix(text, rel, |c| c.is_ascii_alphanumeric()),
        _ => toolkit::typed_prefix(text, rel, |c| c != '!'),
    }
}

fn parts(text: &str) -> Parts<'_> {
    let sheet_len = match text.strip_prefix('\'') {
        Some(_) => lex(text).first().map_or(text.len(), |l| l.len),
        None => text.find('!').unwrap_or(text.len()),
    };
    let sheet = &text[..sheet_len];
    let cells = text[sheet_len..]
        .strip_prefix('!')
        .map(|cells| (cells, sheet_len + 1..text.len()));
    Parts {
        sheet,
        sheet_range: 0..sheet_len,
        cells,
    }
}

/// A sheet name as written: unquoted with doubled quotes undone.
fn sheet_name(written: &str) -> String {
    match written.strip_prefix('\'') {
        Some(inner) => inner.strip_suffix('\'').unwrap_or(inner).replace("''", "'"),
        None => written.to_string(),
    }
}

/// A sheet name as a range writes it: as it is when that reads as a sheet,
/// otherwise quoted.
pub fn written(name: &str) -> String {
    let plain = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !looks_like_reference(name);
    if plain { name.to_string() } else { a1::quote_sheet(name) }
}

/// Whether a spreadsheet would read `name` as a cell (`A1`) or an R1C1
/// reference (`R2C3`, `RC`), as the guard decides it.
fn looks_like_reference(name: &str) -> bool {
    let letters = name.chars().take_while(char::is_ascii_alphabetic).count();
    let rest = &name[letters..];
    let cell = (1..=3).contains(&letters) && !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    let upper = name.to_ascii_uppercase();
    let r1c1 = upper.strip_prefix('R').is_some_and(|after_r| {
        let digits = after_r.bytes().take_while(u8::is_ascii_digit).count();
        let after = &after_r[digits..];
        after.is_empty()
            || after
                .strip_prefix('C')
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
    }) || upper
        .strip_prefix('C')
        .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
    cell || r1c1
}

/// The size of a Google Sheets grid, from its catalog detail
/// (`1000 rows × 26 columns`).
fn grid(node: &CatalogNode) -> Option<(u32, u32)> {
    let (rows, rest) = node.detail.split_once(" rows × ")?;
    let columns = rest.split(' ').next()?;
    Some((rows.parse().ok()?, columns.parse().ok()?))
}

/// The cached sheet called `name`, in any case.
fn sheet(view: &View, name: &str) -> Option<CatalogNode> {
    toolkit::top_node(view, name).filter(|n| n.kind == NodeKind::Table)
}

/// A sheet's columns, by letter, as the catalog names them.
fn columns(view: &View, sheet: &str, fetch: Fetch) -> Vec<CatalogNode> {
    view.children(&[sheet.to_string()], fetch)
        .into_iter()
        .filter(|n| n.kind == NodeKind::Column)
        .collect()
}

pub struct A1Service;

impl LanguageService for A1Service {
    fn features(&self) -> Features {
        Features::COMPLETION.union(Features::HOVER)
    }

    fn parse_statement(&self, text: &str, _language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        parse(text)
    }

    fn kinds(&self) -> &'static KindTable {
        &A1_KINDS
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        let (statement, rel) = statement_at(q, at)?;
        let text = &*statement.text;
        let (start, prefix) = typed_part(text, rel.min(text.len()));
        Some(statement.range.start + start..statement.range.start + start + prefix.len())
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        let line = statement_at(q, at);
        let text = line.map_or("", |(s, _)| &*s.text);
        let rel = line.map_or(0, |(_, rel)| rel.min(text.len()));
        let parts = parts(text);
        let (_, prefix) = typed_part(text, rel);
        let mut out = Vec::new();
        let mut more_sheets = false;
        match &parts.cells {
            Some((_, cells)) if rel >= cells.start => {
                // Columns by letter, with their header names.
                let name = sheet_name(parts.sheet);
                for column in columns(q.catalog, &name, Fetch::Always) {
                    let letter = if column.detail.is_empty() {
                        &column.name
                    } else {
                        &column.detail
                    };
                    if toolkit::starts_with_ignore_case(letter, prefix) {
                        out.push(Completion {
                            label: letter.clone(),
                            kind: CompletionKind::Field,
                            detail: column.name.clone(),
                            filter_text: None,
                            rank: 1,
                            snippet: None,
                        });
                    }
                }
                // The whole grid, when the catalog knows its size.
                let first_cell = rel - prefix.len() == cells.start;
                if first_cell
                    && let Some(node) = sheet(q.catalog, &name)
                    && let Some((rows, cols)) = grid(&node)
                {
                    let whole = format!("A1:{}{rows}", a1::column_name(cols.clamp(1, MAX_COLUMN)));
                    out.extend(toolkit::name_item(
                        &whole,
                        CompletionKind::Keyword,
                        "every cell of the sheet",
                        prefix,
                        0,
                    ));
                }
            }
            _ => {
                let wanted = prefix.trim_start_matches('\'');
                if let Some(sheets) = q.catalog.listing(&[], Fetch::Always) {
                    // Select candidates before allocating labels and descriptions.
                    let (found, more) = best(sheets.iter().filter(|n| n.kind == NodeKind::Table), |n| &n.name, wanted);
                    more_sheets = more;
                    for (_, node) in found {
                        if let Some(mut item) = toolkit::name_item(
                            &node.name,
                            CompletionKind::Class,
                            &toolkit::node_detail(node),
                            wanted,
                            0,
                        ) {
                            item.label = written(&node.name);
                            out.push(item);
                        }
                    }
                }
            }
        }
        let mut result = completion_list(out);
        result.incomplete |= more_sheets;
        result
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        let (statement, rel) = statement_at(q, at)?;
        let text = &*statement.text;
        let parts = parts(text);
        let name = sheet_name(parts.sheet);
        let node = sheet(q.catalog, &name);
        let start = statement.range.start;
        if rel <= parts.sheet_range.end {
            let node = node?;
            let columns = columns(q.catalog, &node.name, Fetch::Always);
            let mut md = format!("**sheet** `{}`", node.name);
            if !node.detail.is_empty() {
                md.push_str(&format!(" — {}", node.detail));
            }
            if !columns.is_empty() {
                md.push_str("\n\n");
                md.push_str(&column_list(&columns, 1, columns.len() as u32));
            }
            return Some(Hover {
                markdown: md,
                range: Some(start..start + parts.sheet_range.end),
            });
        }
        let (_, cells) = parts.cells?;
        let range = a1::parse(text).ok()?;
        let mut md = format!("**sheet** `{}`, {}", range.sheet, describe(&range));
        if let Some(node) = &node {
            let columns = columns(q.catalog, &node.name, Fetch::Never);
            let (first, last) = range.columns.unwrap_or((1, columns.len() as u32));
            if !columns.is_empty() && first as usize <= columns.len() {
                md.push_str("\n\n");
                md.push_str(&column_list(&columns, first, last));
            }
        }
        Some(Hover {
            markdown: md,
            range: Some(start + cells.start..start + cells.end),
        })
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        // A sheet is called unknown only against a listing of every sheet.
        let every_sheet = q.catalog.complete(&[]).is_some();
        for statement in &q.analysis.statements {
            // The guard's verdict says what is wrong with a range it refuses.
            let Ok(range) = a1::parse(&statement.text) else {
                continue;
            };
            let parts = parts(&statement.text);
            let at = statement.range.start + parts.sheet_range.start..statement.range.start + parts.sheet_range.end;
            let found = q
                .catalog
                .cached_child(&[], &range.sheet, false)
                .filter(|n| n.kind == NodeKind::Table);
            let Some(node) = found else {
                if every_sheet {
                    out.push(unknown(
                        at,
                        format!("no sheet called `{}` in the cached catalog", range.sheet),
                    ));
                }
                continue;
            };
            if let Some((rows, columns)) = grid(node)
                && let Some(cells) = &parts.cells
            {
                let cells = statement.range.start + cells.1.start..statement.range.start + cells.1.end;
                let first_column = range.columns.map_or(1, |(first, _)| first);
                if range.rows.0 > rows {
                    out.push(past(
                        cells,
                        format!("the range starts below the sheet's last row ({rows}), where there are no cells"),
                    ));
                } else if first_column > columns {
                    out.push(past(
                        cells,
                        format!(
                            "the range starts right of the sheet's last column ({}), where there are no cells",
                            a1::column_name(columns)
                        ),
                    ));
                }
            }
        }
        out
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        let Some((statement, _)) = statement_at(q, range.start) else {
            return Vec::new();
        };
        let text = &*statement.text;
        let start = statement.range.start;
        let parts = parts(text);
        let sheet_range = start + parts.sheet_range.start..start + parts.sheet_range.end;
        let mut out = Vec::new();
        let edit = |title: String, kind: &'static str, range: Range<usize>, new_text: String| CodeAction {
            title,
            kind,
            edits: vec![Edit { range, new_text }],
            command: None,
        };
        // A sheet name that must be quoted.
        if !parts.sheet.starts_with('\'') && !parts.sheet.is_empty() {
            let name = parts.sheet.trim_end();
            if written(name) != name {
                out.push(edit(
                    format!("Quote the sheet name: {}", words::code(&a1::quote_sheet(name))),
                    "quickfix",
                    sheet_range.clone(),
                    a1::quote_sheet(name),
                ));
            }
        }
        // A sheet the catalog spells differently.
        let name = sheet_name(parts.sheet);
        if let Some(sheets) = q.catalog.complete(&[])
            && !sheets.iter().any(|n| n.name.eq_ignore_ascii_case(&name))
            && let Some(near) = closest(
                &name,
                sheets
                    .iter()
                    .filter(|n| n.kind == NodeKind::Table)
                    .map(|n| n.name.as_str()),
            )
        {
            out.push(edit(words::change_to(near), "quickfix", sheet_range, written(near)));
        }
        // Corners written bottom-right first.
        if let (Ok(parsed), Some((cells, cells_range))) = (a1::parse(text), &parts.cells)
            && let Some((first, last)) = cells.split_once(':')
        {
            let ordered = ordered_cells(&parsed, first, last);
            if let Some(ordered) = ordered
                && ordered != *cells
            {
                out.push(edit(
                    format!("Write the range top-left first: {}", words::code(&ordered)),
                    "refactor",
                    start + cells_range.start..start + cells_range.end,
                    ordered,
                ));
            }
        }
        out
    }
}

fn past(range: Range<usize>, message: String) -> Diagnostic {
    Diagnostic {
        range,
        severity: crate::lsp::service::Severity::Warning,
        message,
        code: Some("outside-grid".into()),
    }
}

/// The cells of `range` top-left first, keeping each corner's shape (a
/// cell, a column or a row) and its letters' case.
fn ordered_cells(range: &a1::Range, first: &str, last: &str) -> Option<String> {
    let has_letters = |s: &str| s.starts_with(|c: char| c.is_ascii_alphabetic());
    let has_digits = |s: &str| s.ends_with(|c: char| c.is_ascii_digit());
    let upper = first.chars().chain(last.chars()).any(|c| c.is_ascii_uppercase());
    let column = |n: u32| {
        let name = a1::column_name(n);
        if upper { name } else { name.to_lowercase() }
    };
    match (
        has_letters(first),
        has_digits(first),
        has_letters(last),
        has_digits(last),
    ) {
        (true, true, true, true) => {
            let (c1, c2) = range.columns?;
            Some(format!(
                "{}{}:{}{}",
                column(c1),
                range.rows.0,
                column(c2),
                range.rows.1?
            ))
        }
        (true, false, true, false) => {
            let (c1, c2) = range.columns?;
            Some(format!("{}:{}", column(c1), column(c2)))
        }
        (false, true, false, true) => Some(format!("{}:{}", range.rows.0, range.rows.1?)),
        _ => None,
    }
}

/// The rectangle a checked range covers, in words.
fn describe(range: &a1::Range) -> String {
    let rows = match range.rows {
        (1, None) => "every row".to_string(),
        (first, None) => format!("rows {first} down"),
        (first, Some(last)) if first == last => format!("row {first}"),
        (first, Some(last)) => format!("rows {first} to {last}"),
    };
    let (columns, count) = match range.columns {
        None => ("every column".to_string(), None),
        Some((first, last)) if first == last => (format!("column {}", a1::column_name(first)), Some(1)),
        Some((first, last)) => (
            format!("columns {} to {}", a1::column_name(first), a1::column_name(last)),
            Some(last - first + 1),
        ),
    };
    match (count, range.rows) {
        (Some(1), (first, Some(last))) if first == last => {
            format!("cell {}{first}", a1::column_name(range.columns.map_or(1, |c| c.0)))
        }
        (Some(width), (first, Some(last))) => {
            format!("{columns}, {rows}: {width} × {} cells", last - first + 1)
        }
        _ => format!("{columns}, {rows}"),
    }
}

/// The columns from `first` to `last` (1 is A) with their header names.
fn column_list(columns: &[CatalogNode], first: u32, last: u32) -> String {
    const MAX: usize = 26;
    let shown: Vec<String> = columns
        .iter()
        .enumerate()
        .skip(first.saturating_sub(1) as usize)
        .take((last.saturating_sub(first) + 1) as usize)
        .map(|(i, column)| {
            let letter = a1::column_name(i as u32 + 1);
            if column.name == letter {
                format!("- `{letter}`")
            } else {
                format!("- `{letter}` {}", column.name)
            }
        })
        .collect();
    let mut md = shown.iter().take(MAX).cloned().collect::<Vec<_>>().join("\n");
    if shown.len() > MAX {
        md.push_str(&format!(
            "\n\n*… and {}*",
            words::count(shown.len() - MAX, "more column", "more columns")
        ));
    }
    md
}

#[cfg(test)]
mod tests {
    use super::super::toolkit::fixture::{Fixture, Listing};
    use super::*;

    const SHEETS: &[Listing<'static>] = &[
        (
            &[],
            &[
                ("People", NodeKind::Table, "1000 rows × 4 columns"),
                ("My Sheet", NodeKind::Table, "10 rows × 2 columns"),
                ("A1", NodeKind::Table, "5 rows × 5 columns"),
            ],
        ),
        (
            &["People"],
            &[
                ("name", NodeKind::Column, "A"),
                ("email", NodeKind::Column, "B"),
                ("age", NodeKind::Column, "C"),
                ("city", NodeKind::Column, "D"),
            ],
        ),
    ];

    #[test]
    fn every_accepted_range_parses_without_errors() {
        for text in [
            "People",
            "People!A1:D50",
            "'My Sheet'!B:D",
            "'Jon''s Data'!A1:D5",
            "People!1:2",
            "People!A5:D",
            "People!B2",
        ] {
            let (tree, errors) = parse(text);
            assert!(errors.is_empty(), "{text}: {errors:?}");
            assert_eq!(tree.text(), text);
        }
        let (tree, errors) = parse("People!A1:B2,C1");
        assert_eq!(errors.len(), 1);
        assert_eq!(tree.text(), "People!A1:B2,C1");
    }

    #[test]
    fn sheets_complete_quoted_when_they_must_be() {
        let f = Fixture::with_catalog("a1", "‸", SHEETS);
        assert_eq!(f.labels(), ["'A1'", "'My Sheet'", "People"]);
        let f = Fixture::with_catalog("a1", "Peo‸", SHEETS);
        assert_eq!(f.labels(), ["People"]);
        let f = Fixture::with_catalog("a1", "'My‸", SHEETS);
        assert_eq!(f.labels(), ["'My Sheet'"]);
    }

    #[test]
    fn large_sheet_lists_are_capped_and_still_resolve_the_last_sheet() {
        let names: Vec<_> = (0..600).rev().map(|i| format!("Ledger_{i:03}")).collect();
        let sheets: Vec<_> = names.iter().map(|s| (s.as_str(), NodeKind::Table, "")).collect();
        let f = Fixture::with_catalog("a1", "‸", &[(&[], &sheets)]);
        let list = f.service().completion(&f.query(), 0);
        assert!(list.incomplete);
        assert_eq!(list.items.len(), crate::lsp::complete::MAX_COMPLETIONS);
        assert_eq!(list.items[0].label, "Ledger_000");
        let f = Fixture::with_catalog("a1", "ledger_000!A1", &[(&[], &sheets)]);
        assert!(f.service().diagnostics(&f.query()).is_empty());
    }

    #[test]
    fn columns_complete_by_letter_with_their_headers() {
        let f = Fixture::with_catalog("a1", "People!‸", SHEETS);
        assert_eq!(f.labels(), ["A1:D1000", "A", "B", "C", "D"]);
        let f = Fixture::with_catalog("a1", "People!A1:‸", SHEETS);
        assert!(f.offers("D"), "{:?}", f.labels());
    }

    #[test]
    fn hover_shows_the_sheet_and_the_rectangle() {
        let f = Fixture::with_catalog("a1", "Peo‸ple!B2:C5", SHEETS);
        assert!(
            f.hover().starts_with("**sheet** `People` — 1000 rows × 4 columns"),
            "{}",
            f.hover()
        );
        let f = Fixture::with_catalog("a1", "People!B2:C‸5", SHEETS);
        assert_eq!(
            f.hover(),
            "**sheet** `People`, columns B to C, rows 2 to 5: 2 × 4 cells\n\n- `B` email\n- `C` age"
        );
        let f = Fixture::new("a1", "'My Sheet'!B‸:D");
        assert_eq!(f.hover(), "**sheet** `My Sheet`, columns B to D, every row");
        let f = Fixture::new("a1", "People!B‸2");
        assert_eq!(f.hover(), "**sheet** `People`, cell B2");
    }

    #[test]
    fn unknown_sheets_and_ranges_past_the_grid_are_warnings() {
        let f = Fixture::with_catalog(
            "a1",
            "Peeple!A1\nPeople!A2000:B2001\nPeople!F1\npeople!A1\nPeople!A0",
            SHEETS,
        );
        assert_eq!(
            f.messages(),
            [
                "no sheet called `Peeple` in the cached catalog",
                "the range starts below the sheet's last row (1000), where there are no cells",
                "the range starts right of the sheet's last column (D), where there are no cells",
            ]
        );
    }

    #[test]
    fn actions_quote_names_fix_spellings_and_order_corners() {
        let f = Fixture::with_catalog("a1", "My Sheet!A1‸", SHEETS);
        assert_eq!(f.apply(f.actions()[0].edits.clone()), "'My Sheet'!A1");
        let f = Fixture::with_catalog("a1", "Peeple!A1‸", SHEETS);
        assert_eq!(f.apply(f.actions()[0].edits.clone()), "People!A1");
        let f = Fixture::new("a1", "People!d50:a1‸");
        assert_eq!(f.apply(f.actions()[0].edits.clone()), "People!a1:d50");
        let f = Fixture::new("a1", "People!A1:D50‸");
        assert!(f.actions().is_empty());
    }

    #[test]
    fn the_corpus_formats_stably_and_every_prefix_reads() {
        super::super::toolkit::fixture::corpus(
            "a1",
            &[
                "People",
                "People!A1:D50",
                "'My Sheet'!B:D",
                "'Jon''s Data'!A1:D5",
                "people!a1:d5",
                "People!A:A",
                "People!1:2",
                "People!A5:A",
                "People!A5:D",
                "People!B2",
                "People!D50:A1",
                "People!A1:ZZZ10000000",
                "'2024 Q1'!A1:Z1000",
                "'Données'!A1",
                "'People'",
                "'a!b'!A1",
                "_private",
                "Sheet1",
                "Sheet_2024!C3:F",
            ],
        );
    }

    #[test]
    fn deep_nesting_and_two_mebibytes_are_read() {
        let deep = |depth: usize| format!("'{}'!A1", "''".repeat(depth));
        let big = |size: usize| format!("'{}'!A1", "x".repeat(size));
        super::super::toolkit::fixture::robustness("a1", deep, big);
    }
}
